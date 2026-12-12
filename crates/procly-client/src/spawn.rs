//! How Procly starts a process that must hold nothing of the process that starts it: the Daemon, and every process the
//! Daemon starts.
//!
//! A descriptor survives the `exec` of a child unless it is marked close-on-exec. On macOS nothing opens a socket or a
//! pipe with that mark: the standard library, `mio` and `socket2` set it with a second call, and a process that another
//! thread starts between the 2 calls keeps the descriptor for its whole life. A Service then holds a port the Daemon
//! only probed, or the write end of a pipe the Daemon reads until its end. On every system, whoever runs `procly` can
//! leave a descriptor open for the commands it runs.

use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// The first descriptor after stdin, stdout and stderr.
const FIRST: libc::c_int = 3;

/// The descriptors looked at when the system cannot tell which ones are open. High enough for any process that starts
/// another through [`command`], and never the limit of open files, which can be a billion.
const FALLBACK_BOUND: libc::c_int = 65_536;

use nix::libc;

/// A command whose process holds its stdin, its stdout and its stderr once it runs, and no other descriptor of this
/// process.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    command_marked_by(program, mark_inherited)
}

/// The command whose process runs `mark`, one of the functions below, right before its program.
///
/// The descriptors are marked, never closed: the standard library reports a program that cannot run through a
/// descriptor of its own, which has to live until the `exec` and is marked already.
#[expect(
    unsafe_code,
    reason = "std has no safe way to act on the descriptors of a command between its fork and its exec"
)]
fn command_marked_by(program: impl AsRef<OsStr>, mark: fn()) -> Command {
    let mut command = Command::new(program);
    // SAFETY: the closure runs between fork and exec and only calls `mark`, which makes system calls that are
    // async-signal-safe, allocates nothing and takes no lock. The child has a descriptor table of its own by then, so
    // the marks never reach this process.
    unsafe {
        command.pre_exec(move || {
            mark();
            Ok(())
        });
    }
    command
}

/// Marks every open descriptor from [`FIRST`] on close-on-exec, in 1 system call where the kernel has it, Linux 5.11.
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "nix has no wrapper for close_range")]
fn mark_inherited() {
    // SAFETY: close_range takes 3 integers and touches no memory. With this flag it closes nothing either.
    let marked = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            FIRST.cast_unsigned(),
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    if marked != 0 {
        mark_below(FALLBACK_BOUND);
    }
}

/// Marks every open descriptor from [`FIRST`] on close-on-exec.
#[cfg(not(target_os = "linux"))]
fn mark_inherited() {
    mark_below(descriptor_bound().unwrap_or(FALLBACK_BOUND));
}

/// A number above every open descriptor of this process, close to the highest one whatever the limit of open files.
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "nix has no wrapper for proc_pidinfo")]
fn descriptor_bound() -> Option<libc::c_int> {
    // SAFETY: without a buffer, proc_pidinfo writes nothing and returns the size of the one that would list the
    // descriptors, which the kernel counts up to the highest open one. It is a bare system call, as getpid is.
    let size = unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    (size > 0).then_some(size / libc::PROC_PIDLISTFD_SIZE)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn descriptor_bound() -> Option<libc::c_int> {
    None
}

/// Marks the open descriptors from [`FIRST`] to `bound` close-on-exec, one by one.
#[expect(
    unsafe_code,
    reason = "nix only takes a descriptor it can borrow, and most of these numbers are none"
)]
fn mark_below(bound: libc::c_int) {
    for fd in FIRST..bound {
        // SAFETY: F_SETFD takes an integer and touches no memory. On a number that is no open descriptor it fails with
        // EBADF, which is what is wanted.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::os::fd::RawFd;

    use nix::fcntl::{FcntlArg, fcntl};

    use super::*;

    /// A descriptor of this process that a process it starts inherits, numbered at least `at_least`.
    fn inheritable(at_least: RawFd) -> RawFd {
        let null = std::fs::File::open("/dev/null").unwrap();
        // Unlike `F_DUPFD_CLOEXEC`, this leaves the copy open across an `exec`.
        fcntl(&null, FcntlArg::F_DUPFD(at_least)).unwrap()
    }

    /// What `command`, a shell, tells of the descriptor `fd` once it runs.
    fn told(mut command: Command, fd: RawFd) -> String {
        let output = command
            .arg("-c")
            .arg(format!("if [ -e /dev/fd/{fd} ]; then echo held; else echo clean; fi"))
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn a_command_holds_no_descriptor_of_this_process_however_high_its_number() {
        // Far above the number of open descriptors, so that counting them instead of reaching the highest one misses it.
        for at_least in [FIRST, 200] {
            let fd = inheritable(at_least);
            // What a command started without the helper inherits, or the next line would prove nothing.
            let plain = told(Command::new("sh"), fd);
            let own = told(command("sh"), fd);
            nix::unistd::close(fd).unwrap();
            assert_eq!(plain, "held\n", "descriptor {fd}");
            assert_eq!(own, "clean\n", "descriptor {fd}");
        }
    }

    #[test]
    fn a_command_holds_no_descriptor_either_when_the_system_cannot_tell_which_ones_are_open() {
        let fd = inheritable(200);
        let own = told(command_marked_by("sh", || mark_below(FALLBACK_BOUND)), fd);
        nix::unistd::close(fd).unwrap();
        assert_eq!(own, "clean\n");
    }

    #[test]
    fn a_program_that_does_not_exist_is_the_error_of_a_plain_command() {
        let plain = Command::new("/nonexistent/program").spawn().unwrap_err();
        let own = command("/nonexistent/program").spawn().unwrap_err();
        assert_eq!(own.kind(), io::ErrorKind::NotFound);
        assert_eq!(own.to_string(), plain.to_string());
    }
}
