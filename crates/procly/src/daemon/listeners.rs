//! The TCP ports a process group listens on, to tell whether a Service listens on its Lease, and every process
//! listening on TCP, to name what holds a port or runs in a Worktree.

use super::process_group::Pid;
use crate::spawn;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};

/// Where `lsof` lives on macOS and on Linux, tried after the `PATH` of the Daemon, which may lack `/usr/sbin`.
const LSOF: [&str; 3] = ["lsof", "/usr/sbin/lsof", "/usr/bin/lsof"];
/// How long a lookup with `lsof` or `docker ps` may run, and a `git` other Repositories wait for, so that a stuck
/// Docker engine or file system never holds up `up` or `status`.
pub(crate) const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a running lookup is checked for its end.
const LOOKUP_POLL: Duration = Duration::from_millis(10);
/// How long the end of a killed lookup is waited for before the caller goes on without it.
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

/// The TCP ports the members of the process groups `groups` listen on, sorted, read with `lsof`. `None` when `lsof`
/// cannot run, the caller then cannot tell. Nothing listens in no group: an empty set lists no port.
pub(super) fn listening_ports(groups: &BTreeSet<Pid>) -> Option<Vec<u16>> {
    if groups.is_empty() {
        return Some(Vec::new());
    }
    let groups = groups.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
    let output = lsof(&["-nP", "-a", "-g", &groups, "-iTCP", "-sTCP:LISTEN", "-Fn"])?;
    Some(ports(&String::from_utf8_lossy(&output.stdout)))
}

/// A process listening on TCP, as `lsof` sees it: only the processes of the user on macOS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Listener {
    pub(super) pid: i32,
    pub(super) pgid: i32,
    pub(super) command: String,
    /// Sorted, each once.
    pub(super) ports: Vec<u16>,
}

/// Every process listening on TCP, on `port` only when given. `None` when `lsof` cannot run.
pub(super) fn listeners(port: Option<u16>) -> Option<Vec<Listener>> {
    let address = port.map_or_else(|| "-iTCP".to_owned(), |port| format!("-iTCP:{port}"));
    // `+c 0` prints the whole command name instead of its first 9 characters.
    let output = lsof(&["+c", "0", "-nP", &address, "-sTCP:LISTEN", "-Fpgcn"])?;
    let mut listeners = parse_listeners(&String::from_utf8_lossy(&output.stdout));
    let pids: Vec<i32> = listeners.iter().map(|listener| listener.pid).collect();
    let mut programs = program_names(&pids);
    for listener in &mut listeners {
        match programs.remove(&listener.pid) {
            Some(program) => listener.command = program,
            #[cfg(target_os = "linux")]
            None => listener.command = widen_command(listener.pid, &listener.command),
            #[cfg(not(target_os = "linux"))]
            None => {}
        }
    }
    Some(listeners)
}

/// The name of the program of each of the processes `pids` whose first argument can be read and holds no whitespace:
/// the file name of their `argv[0]`, which is the name a command was run by, such as `claude` for a CLI installed as a
/// file named after its version, where `lsof` prints the name of the executable file. Only that word is read, never
/// the rest of the command line, which can carry secrets. Blocking.
fn program_names(pids: &[i32]) -> BTreeMap<i32, String> {
    first_arguments(pids)
        .into_iter()
        .filter_map(|(pid, argument)| Some((pid, program_name(&argument)?.to_owned())))
        .collect()
}

/// The file name of `argument`, the first argument of a process, `None` when it has none or holds whitespace.
///
/// A first argument with whitespace is a title the process gave itself, as Puma's `puma 6.4.0 (tcp://127.0.0.1:3000)
/// [myapp]` or a `$0` set in Perl or Ruby, and it may hold the rest of its command line: the caller names the process
/// by its executable file instead.
fn program_name(argument: &str) -> Option<&str> {
    if argument.contains(char::is_whitespace) {
        return None;
    }
    argument
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
}

/// The first argument of each of the processes `pids` that `/proc` shows, the part of its command line before the
/// first NUL.
#[cfg(target_os = "linux")]
fn first_arguments(pids: &[i32]) -> BTreeMap<i32, String> {
    pids.iter()
        .filter_map(|&pid| {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let first = cmdline.split(|byte| *byte == 0).next()?;
            Some((pid, String::from_utf8_lossy(first).into_owned()))
        })
        .collect()
}

/// The first argument of each of the processes `pids` that `ps` shows, which on macOS prints it whole as the `comm`
/// of a process, spaces included, and the name of its executable file when it cannot read it.
#[cfg(not(target_os = "linux"))]
fn first_arguments(pids: &[i32]) -> BTreeMap<i32, String> {
    if pids.is_empty() {
        return BTreeMap::new();
    }
    let pids: Vec<String> = pids.iter().map(i32::to_string).collect();
    let mut command = spawn::command("ps");
    // `-ww` so that the column is never cut at the width of a terminal.
    command
        .args(["-ww", "-o", "pid=,comm=", "-p", &pids.join(",")])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    // `ps` exits with 1 when one of the processes has ended since, and still prints the others.
    let Ok(Some(output)) = bounded_output(&mut command) else {
        return BTreeMap::new();
    };
    parse_first_arguments(&String::from_utf8_lossy(&output.stdout))
}

/// The lines of `ps -o pid=,comm=`, a pid then the first argument of its process.
#[cfg(any(not(target_os = "linux"), test))]
fn parse_first_arguments(output: &str) -> BTreeMap<i32, String> {
    output
        .lines()
        .filter_map(|line| {
            let (pid, argument) = line.trim_start().split_once(char::is_whitespace)?;
            let argument = argument.trim_start();
            if argument.is_empty() {
                return None;
            }
            Some((pid.parse().ok()?, argument.to_owned()))
        })
        .collect()
}

/// The kernel keeps 15 characters of the name of a command, in `comm`, which is all `lsof` reads on Linux.
#[cfg(any(target_os = "linux", test))]
const COMM_LIMIT: usize = 15;

/// The name `comm` stands for when the kernel cut it, read from the executable or the first argument of the process
/// `pid`, `comm` itself when neither tells more, such as for a process of another user or one that has exited.
#[cfg(target_os = "linux")]
fn widen_command(pid: i32, comm: &str) -> String {
    let executable = std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let executable = executable.as_deref().and_then(std::path::Path::to_str);
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok();
    let first_argument = cmdline
        .as_deref()
        .and_then(|cmdline| cmdline.split(|byte| *byte == 0).next())
        .and_then(|argument| std::str::from_utf8(argument).ok());
    full_command(comm, executable, first_argument)
}

/// `comm` when it is whole, else the file name of `executable` or of `first_argument` that it is the start of.
///
/// A name that `comm` is not the start of is another program, such as the interpreter of a script, or a name the
/// process gave itself, and it never replaces `comm`, nor does a first argument with whitespace. A deleted executable
/// shows as `/path/name (deleted)`.
#[cfg(any(target_os = "linux", test))]
fn full_command(comm: &str, executable: Option<&str>, first_argument: Option<&str>) -> String {
    if comm.len() < COMM_LIMIT {
        return comm.to_owned();
    }
    [
        executable.map(|path| path.strip_suffix(" (deleted)").unwrap_or(path)),
        // A first argument with whitespace is a title that may hold the rest of the command line.
        first_argument.filter(|argument| !argument.contains(char::is_whitespace)),
    ]
    .into_iter()
    .flatten()
    .filter_map(|path| path.rsplit('/').next())
    .find(|name| name.len() > comm.len() && name.starts_with(comm))
    .unwrap_or(comm)
    .to_owned()
}

/// The working directory of each of the processes `pids` that `lsof` can read.
pub(super) fn working_directories(pids: &[i32]) -> BTreeMap<i32, PathBuf> {
    if pids.is_empty() {
        return BTreeMap::new();
    }
    let pids: Vec<String> = pids.iter().map(i32::to_string).collect();
    let Some(output) = lsof(&["-nP", "-a", "-d", "cwd", "-p", &pids.join(","), "-Fpn"]) else {
        return BTreeMap::new();
    };
    let mut directories = BTreeMap::new();
    let mut pid = None;
    // A line break in a name is always escaped, so a line is never cut inside one, and the name stays bytes since it
    // need not be UTF-8.
    for line in output.stdout.split(|byte| *byte == b'\n') {
        match line {
            [b'p', value @ ..] => pid = std::str::from_utf8(value).ok().and_then(|value| value.parse().ok()),
            [b'n', name @ ..] => {
                if let Some(pid) = pid {
                    directories.insert(pid, PathBuf::from(OsStr::from_bytes(&unescape_lsof_name(name))));
                }
            }
            _ => {}
        }
    }
    directories
}

/// The bytes of a name as `lsof` printed it in a `-F` output, with the escapes of `man lsof` undone: `\\` into `\`, `\b`,
/// `\f`, `\n`, `\r` and `\t` into their control characters, and `\xNN` into the byte `NN`.
///
/// The name is read once from left to right, so `\\n` is a backslash then the letter n, never a line break. A trailing
/// backslash, a `\x` without 2 hex digits and any other sequence stay as printed. The `^` form `lsof` gives the other
/// control characters (`^@`, `^A`) stays as printed too, since it cannot be undone: a literal `^A` of 2 printable
/// characters is printed exactly like a control A, so a name holding either is not matched to its directory.
fn unescape_lsof_name(escaped: &[u8]) -> Vec<u8> {
    let mut name = Vec::with_capacity(escaped.len());
    let mut rest = escaped;
    while let Some((&byte, tail)) = rest.split_first() {
        let decoded = match (byte, tail) {
            (b'\\', [b'\\', ..]) => Some((b'\\', 1)),
            (b'\\', [b'b', ..]) => Some((0x08, 1)),
            (b'\\', [b'f', ..]) => Some((0x0c, 1)),
            (b'\\', [b'n', ..]) => Some((b'\n', 1)),
            (b'\\', [b'r', ..]) => Some((b'\r', 1)),
            (b'\\', [b't', ..]) => Some((b'\t', 1)),
            (b'\\', [b'x', high, low, ..]) => {
                let digit = |digit: &u8| char::from(*digit).to_digit(16);
                digit(high)
                    .zip(digit(low))
                    .and_then(|(high, low)| u8::try_from(high * 16 + low).ok())
                    .map(|byte| (byte, 3))
            }
            _ => None,
        };
        if let Some((decoded, consumed)) = decoded {
            name.push(decoded);
            rest = &tail[consumed..];
        } else {
            name.push(byte);
            rest = tail;
        }
    }
    name
}

/// Runs `lsof` with `args`. `None` when it cannot run or fails, `lsof` exiting with 1 when no file matches.
fn lsof(args: &[&str]) -> Option<Output> {
    for lsof in LSOF {
        let mut command = spawn::command(lsof);
        command.args(args).stdin(Stdio::null()).stderr(Stdio::null());
        match bounded_output(&mut command) {
            // Not at this place, try the next one.
            Err(_) => {}
            Ok(output) => {
                return output.filter(|output| output.status.success() || output.status.code() == Some(1));
            }
        }
    }
    None
}

/// [`bounded_output_within`] [`LOOKUP_TIMEOUT`].
pub(super) fn bounded_output(command: &mut Command) -> io::Result<Option<Output>> {
    bounded_output_within(command, LOOKUP_TIMEOUT)
}

/// Runs `command` and returns what it printed on stdout, `Ok(None)` when it ran past `timeout` and was killed, or when
/// another process still held its pipes by then, and the error when it could not start. It returns at most
/// [`REAP_TIMEOUT`] past `timeout`, also when the command does not end once killed, see [`stop`]. Its stderr is the
/// caller's to redirect, and is returned when the caller pipes it. Blocking.
pub(crate) fn bounded_output_within(command: &mut Command, timeout: Duration) -> io::Result<Option<Output>> {
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().expect("stdout is piped above");
    let stderr = child.stderr.take();
    let pipes = [
        Some(File::from(OwnedFd::from(stdout))),
        stderr.map(|stderr| File::from(OwnedFd::from(stderr))),
    ];
    Ok(output_within(child, pipes, timeout))
}

/// What waiting for the process of a lookup needs of it: a [`Child`], or in a test one that never ends.
trait Process: Send + 'static {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    fn kill(&mut self) -> io::Result<()>;
    fn wait(&mut self) -> io::Result<ExitStatus>;
}

impl Process for Child {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }

    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        Child::wait(self)
    }
}

/// What `child` printed on `pipes` with its status, `None` when it has not ended within `timeout` and was killed.
fn output_within(mut child: impl Process, pipes: [Option<File>; 2], timeout: Duration) -> Option<Output> {
    let deadline = Instant::now() + timeout;
    // Read before its end is waited for, so that a command printing more than the pipe holds never blocks.
    if let Some([stdout, stderr]) = read_until(pipes, deadline) {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Some(Output { status, stdout, stderr });
                }
                Ok(None) if Instant::now() < deadline => std::thread::sleep(LOOKUP_POLL),
                _ => break,
            }
        }
    }
    stop(child);
    None
}

/// Kills `child`, started here, and reaps it, returning after [`REAP_TIMEOUT`] even when it has not ended: a process in
/// an uninterruptible system call, as on a file system that hangs, takes the kill only once the call returns. A thread
/// of its own then waits for that end, so that no zombie is left.
fn stop(mut child: impl Process) {
    let _ = child.kill();
    let deadline = Instant::now() + REAP_TIMEOUT;
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= deadline {
            // With no thread to be had, the process is left unreaped rather than waited for here.
            let _ = std::thread::Builder::new().spawn(move || child.wait());
            return;
        }
        std::thread::sleep(LOOKUP_POLL);
    }
}

/// What each of `pipes` carries until its end, nothing for a pipe not given, `None` when an end has not come by
/// `deadline`. An end only comes once every process that holds the other side is gone, which a child of the command
/// that printed can put off for ever. Closing the pipes on return, whatever the outcome, leaves nothing behind that
/// waits for them.
fn read_until(mut pipes: [Option<File>; 2], deadline: Instant) -> Option<[Vec<u8>; 2]> {
    let mut printed = [Vec::new(), Vec::new()];
    let mut chunk = vec![0; 64 * 1024];
    while pipes.iter().any(Option::is_some) {
        let left = deadline.checked_duration_since(Instant::now())?;
        let left = PollTimeout::try_from(left).unwrap_or(PollTimeout::MAX);
        let mut polled: Vec<PollFd<'_>> = pipes
            .iter()
            .flatten()
            .map(|pipe| PollFd::new(pipe.as_fd(), PollFlags::POLLIN))
            .collect();
        match poll(&mut polled, left) {
            Ok(0) | Err(Errno::EINTR) => continue,
            Ok(_) => {}
            Err(_) => return None,
        }
        let ready: Vec<bool> = polled.iter().map(|pipe| pipe.any().unwrap_or(true)).collect();
        drop(polled);
        let mut ready = ready.into_iter();
        for (slot, printed) in pipes.iter_mut().zip(&mut printed) {
            let Some(pipe) = slot else { continue };
            if !ready.next().unwrap_or(false) {
                continue;
            }
            // Never blocks, the pipe has something to read or is at its end.
            match pipe.read(&mut chunk) {
                Ok(0) => *slot = None,
                Ok(read) => printed.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
    Some(printed)
}

/// The processes of `lsof -F pgcn` output, one `p` field opening each, sorted by pid.
fn parse_listeners(output: &str) -> Vec<Listener> {
    let mut listeners: Vec<Listener> = Vec::new();
    for line in output.lines() {
        let Some(field) = line.chars().next() else { continue };
        let value = &line[field.len_utf8()..];
        if field == 'p' {
            if let Ok(pid) = value.parse() {
                listeners.push(Listener {
                    pid,
                    pgid: pid,
                    command: String::new(),
                    ports: Vec::new(),
                });
            }
            continue;
        }
        let Some(listener) = listeners.last_mut() else { continue };
        match field {
            'g' => listener.pgid = value.parse().unwrap_or(listener.pid),
            'c' => value.clone_into(&mut listener.command),
            'n' => listener.ports.extend(ports(line)),
            _ => {}
        }
    }
    for listener in &mut listeners {
        listener.ports.sort_unstable();
        listener.ports.dedup();
    }
    listeners.sort_by_key(|listener| listener.pid);
    listeners
}

/// The ports of the `n` fields of `lsof -F n` output, such as `n127.0.0.1:3000`, `n*:3000` or `n[::1]:3000`.
fn ports(output: &str) -> Vec<u16> {
    let mut ports: Vec<u16> = output
        .lines()
        .filter_map(|line| line.strip_prefix('n')?.rsplit(':').next()?.parse().ok())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt as _;
    use std::sync::mpsc;

    use super::*;

    /// How long a test waits for what has to happen, far beyond what a loaded machine needs.
    const PATIENCE: Duration = Duration::from_secs(30);

    #[test]
    fn a_command_that_leaves_a_child_holding_its_stdout_counts_as_one_that_ran_past_its_bound() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let pid = dir.path().join("pid");
        let mut command = spawn::command("sh");
        command
            .arg("-c")
            .arg(format!("sleep 30 & echo $! > '{}'; echo printed", pid.display()));
        let began = Instant::now();

        let output = bounded_output(&mut command).expect("sh starts");

        let took = began.elapsed();
        // Started here, so it is ours to stop.
        let holder = std::fs::read_to_string(&pid).expect("the child told its pid");
        let holder = Pid::from_raw(holder.trim().parse().expect("a pid"));
        let held = nix::sys::signal::kill(holder, nix::sys::signal::Signal::SIGKILL);
        assert_eq!(held, Ok(()), "the child ended before the lookup, so it held nothing");
        assert!(output.is_none(), "{output:?}");
        assert!(took >= LOOKUP_TIMEOUT, "gave up after {took:?}");
        assert!(took < LOOKUP_TIMEOUT * 3, "{took:?}");
    }

    #[test]
    fn a_command_that_runs_past_its_bound_is_stopped() {
        stopped_at_the_bound("exec sleep 30");
    }

    #[test]
    fn a_command_that_closes_its_stdout_and_runs_past_its_bound_is_stopped() {
        stopped_at_the_bound("exec sleep 30 >&-");
    }

    /// Checks that a shell running `script`, which never ends in time, is stopped by the lookup and reaped.
    fn stopped_at_the_bound(script: &str) {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let pid = dir.path().join("pid");
        let mut command = spawn::command("sh");
        command
            .arg("-c")
            .arg(format!("echo $$ > '{}'; {script}", pid.display()));

        let output = bounded_output(&mut command).expect("sh starts");

        let stopped = std::fs::read_to_string(&pid).expect("the command told its pid");
        let stopped = Pid::from_raw(stopped.trim().parse().expect("a pid"));
        assert!(output.is_none(), "{output:?}");
        assert_eq!(
            nix::sys::signal::kill(stopped, None),
            Err(nix::errno::Errno::ESRCH),
            "the command still runs, or was never reaped"
        );
    }

    /// A process that no signal ends until the test lets it go, as a `git` in an uninterruptible system call on a
    /// file system that hangs.
    struct Stuck {
        killed: mpsc::Sender<()>,
        released: mpsc::Receiver<()>,
        reaped: mpsc::Sender<()>,
    }

    impl Process for Stuck {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            Ok(None)
        }

        fn kill(&mut self) -> io::Result<()> {
            let _ = self.killed.send(());
            Ok(())
        }

        fn wait(&mut self) -> io::Result<ExitStatus> {
            let _ = self.released.recv();
            let _ = self.reaped.send(());
            Ok(ExitStatus::from_raw(9))
        }
    }

    #[test]
    fn a_command_that_the_kill_does_not_end_is_given_up_at_its_bound_and_reaped_once_it_ends() {
        stuck_process_is_given_up([None, None]);
    }

    #[test]
    fn a_command_that_the_kill_does_not_end_is_given_up_also_while_it_holds_its_stdout() {
        let (read, write) = io::pipe().expect("a pipe");
        stuck_process_is_given_up([Some(File::from(OwnedFd::from(read))), None]);
        drop(write);
    }

    /// Checks that the lookup of a [`Stuck`] process holding `pipes` returns although it has not ended, that the
    /// process was killed, and that it is reaped once it ends.
    fn stuck_process_is_given_up(pipes: [Option<File>; 2]) {
        let (killed, kill) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (reaped, reap) = mpsc::channel();
        let stuck = Stuck {
            killed,
            released,
            reaped,
        };
        let (returned, output) = mpsc::channel();

        std::thread::spawn(move || returned.send(output_within(stuck, pipes, Duration::from_millis(100))));

        let output = output.recv_timeout(PATIENCE).expect("the lookup gives up on its own");
        assert!(output.is_none(), "{output:?}");
        assert_eq!(kill.try_recv(), Ok(()), "the process was not killed");
        assert_eq!(reap.try_recv(), Err(mpsc::TryRecvError::Empty));
        release.send(()).expect("something still waits for the process");
        reap.recv_timeout(PATIENCE).expect("the process is reaped");
    }

    #[test]
    fn a_command_that_prints_more_than_a_pipe_holds_is_read_whole_with_its_status() {
        let mut command = spawn::command("sh");
        command.args(["-c", "head -c 300000 /dev/zero; exit 7"]);

        let output = bounded_output(&mut command)
            .expect("sh starts")
            .expect("it ends in time");

        assert_eq!(output.stdout.len(), 300_000);
        assert_eq!(output.status.code(), Some(7));
    }

    #[test]
    fn reads_the_port_of_every_listening_address_once() {
        let output = "p4242\nf3\nn127.0.0.1:5173\nf4\nn[::1]:5173\nf5\nn*:24000\np4243\nf6\nn*:9229\n";
        assert_eq!(ports(output), [5173, 9229, 24000]);
        assert_eq!(ports(""), Vec::<u16>::new());
    }

    #[test]
    fn the_program_of_a_process_is_the_file_name_of_its_first_argument() {
        assert_eq!(program_name("/Users/me/.local/bin/claude"), Some("claude"));
        assert_eq!(program_name("node"), Some("node"));
        assert_eq!(program_name(""), None);
    }

    #[test]
    fn a_first_argument_with_whitespace_names_no_program_since_it_is_a_title_that_may_hold_the_command_line() {
        assert_eq!(
            program_name("puma 6.4.0 (tcp://127.0.0.1:3000) [myapp] --secret-token=abc"),
            None
        );
        assert_eq!(program_name("next-server (v15.1.0)"), None);
        assert_eq!(program_name("worker\t/srv/app"), None);
        // `lsof` names it as well from its executable file.
        assert_eq!(
            program_name("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            None
        );
    }

    #[test]
    fn reads_the_first_argument_of_each_process_ps_lists_spaces_included() {
        let output = "  4242 /Users/me/.local/bin/claude\n 4243 /Applications/Google Chrome.app/Contents/MacOS/Google \
                      Chrome\n4244 \n";
        assert_eq!(
            parse_first_arguments(output),
            BTreeMap::from([
                (4242, "/Users/me/.local/bin/claude".to_owned()),
                (
                    4243,
                    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned()
                ),
            ])
        );
    }

    #[test]
    fn widens_a_command_the_kernel_cut_to_15_characters_from_its_executable() {
        let cut = "procly-test-ser";
        assert_eq!(
            full_command(cut, Some("/tmp/target/debug/procly-test-server"), None),
            "procly-test-server"
        );
        assert_eq!(
            full_command(cut, Some("/tmp/target/debug/procly-test-server (deleted)"), None),
            "procly-test-server"
        );
    }

    #[test]
    fn widens_a_cut_command_from_the_first_argument_when_the_executable_is_unreadable() {
        let cut = "procly-test-ser";
        assert_eq!(
            full_command(cut, None, Some("./target/debug/procly-test-server")),
            "procly-test-server"
        );
        assert_eq!(
            full_command(cut, None, Some("procly-test-server")),
            "procly-test-server"
        );
    }

    #[test]
    fn keeps_the_command_when_it_is_whole_or_nothing_tells_more() {
        assert_eq!(
            full_command("postgres", Some("/usr/lib/postgresql/16/bin/postgres"), None),
            "postgres"
        );
        assert_eq!(full_command("procly-test-ser", None, None), "procly-test-ser");
        // A first argument with whitespace is a title that may hold the rest of the command line.
        assert_eq!(
            full_command("procly-test-ser", None, Some("procly-test-server --secret-token=abc")),
            "procly-test-ser"
        );
        // The interpreter of a script is another program than the one `comm` names.
        assert_eq!(
            full_command("long-script-name", Some("/usr/bin/python3"), Some("python3")),
            "long-script-name"
        );
        // A name the process gave itself is not the start of its executable.
        assert_eq!(
            full_command("node server", Some("/usr/bin/node"), Some("node")),
            "node server"
        );
    }

    #[test]
    fn undoes_the_escapes_lsof_writes_in_a_name_and_leaves_every_other_form_as_printed() {
        let cases: [(&[u8], &[u8]); 16] = [
            (b"/srv/app", b"/srv/app"),
            (b"/srv/a\\nb", b"/srv/a\nb"),
            (b"/srv/a\\tb", b"/srv/a\tb"),
            (b"/srv/a\\rb", b"/srv/a\rb"),
            (b"/srv/a\\bb", b"/srv/a\x08b"),
            (b"/srv/a\\fb", b"/srv/a\x0cb"),
            // A backslash is printed doubled: this is a backslash then the letter n, never a line break.
            (b"/srv/a\\\\nb", b"/srv/a\\nb"),
            (b"/srv/a\\\\\\nb", b"/srv/a\\\nb"),
            (b"/srv/\\x41", b"/srv/A"),
            (b"/srv/\\x4a\\x4A", b"/srv/JJ"),
            (b"/srv/\\xc3\\xa9", "/srv/é".as_bytes()),
            // A lone backslash at the end names nothing to undo.
            (b"/srv/a\\", b"/srv/a\\"),
            // `\x` needs 2 hex digits.
            (b"/srv/a\\x", b"/srv/a\\x"),
            (b"/srv/a\\x4", b"/srv/a\\x4"),
            (b"/srv/a\\x4g", b"/srv/a\\x4g"),
            // Another sequence stays as printed.
            (b"/srv/a\\qb", b"/srv/a\\qb"),
        ];
        for (escaped, name) in cases {
            assert_eq!(
                unescape_lsof_name(escaped),
                name,
                "{}",
                String::from_utf8_lossy(escaped)
            );
        }
    }

    #[test]
    fn the_caret_form_stays_as_printed_since_a_literal_caret_a_prints_the_same_as_a_control_a() {
        assert_eq!(unescape_lsof_name(b"/srv/^A"), b"/srv/^A");
        assert_eq!(unescape_lsof_name(b"/srv/^@x"), b"/srv/^@x");
    }

    #[test]
    fn reads_the_working_directory_of_a_process_whose_name_holds_a_line_break_a_tab_a_backslash_and_a_non_ascii_character()
     {
        let root = tempfile::tempdir().expect("a temporary directory");
        let directory = root.path().join("a\nb\tc\\nd\u{e9}");
        std::fs::create_dir(&directory).expect("a directory whose name holds control characters");
        let mut child = Command::new("sleep")
            .arg("30")
            .current_dir(&directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sleep starts");
        let pid = i32::try_from(child.id()).expect("a pid fits in i32");
        let directories = working_directories(&[pid]);
        // Started here, so it is ours to stop.
        let _ = child.kill();
        let _ = child.wait();
        // `lsof` prints the real path of the directory, which may differ from the temporary one by a symlink.
        let expected = directory.canonicalize().expect("the directory exists");
        assert_eq!(directories.get(&pid), Some(&expected));
    }

    #[test]
    fn reads_each_listening_process_with_its_group_command_and_ports() {
        let output =
            "p4242\ng4240\ncnode server\nf3\nn127.0.0.1:5173\nf4\nn[::1]:5173\np17\ng17\ncpostgres\nf5\nn*:5432\n";
        assert_eq!(
            parse_listeners(output),
            [
                Listener {
                    pid: 17,
                    pgid: 17,
                    command: "postgres".to_owned(),
                    ports: vec![5432],
                },
                Listener {
                    pid: 4242,
                    pgid: 4240,
                    command: "node server".to_owned(),
                    ports: vec![5173],
                },
            ]
        );
    }
}
