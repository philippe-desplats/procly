//! What the Daemon and the processes it starts hold of the descriptors of whoever started them, told by a pipe the
//! test leaves open across the start: its reader gets the end of file once no process holds the write end.

mod common;

use std::fs::Permissions;
use std::io::{self, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::{DEADLINE, Procly, assert_success, free_port, git_repository, test_server};

/// Keeps the tests of this file one after the other: on macOS a process that one starts can inherit the pipe that
/// another one is opening, and would hold it for its whole life.
fn alone() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The command `procly args` of `procly`, started by a shell that leaves it the write end of a pipe as descriptor 9,
/// and what receives the end of file of that pipe once every process that holds the write end is gone or closed it.
fn with_inherited_pipe(procly: &Procly, args: &[&str]) -> (Command, Receiver<()>) {
    let (mut reader, writer) = io::pipe().expect("open a pipe");
    let plain = procly.command();
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg("exec \"$0\" \"$@\" 9>&1 >/dev/null 2>&1")
        .arg(plain.get_program())
        .args(args)
        .envs(plain.get_envs().filter_map(|(name, value)| Some((name, value?))))
        .current_dir(procly.scratch())
        .stdin(Stdio::null())
        .stdout(writer);
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = reader.read_to_end(&mut Vec::new());
        let _ = ended.send(());
    });
    (command, end)
}

/// Puts a stand-in `name` in `bin` that writes whether it was started with descriptor 9 open in `<bin>/<name>.held`,
/// then runs `then`.
fn telling_program(bin: &Path, name: &str, then: &str) {
    let program = bin.join(name);
    let script = format!(
        "#!/bin/sh\nif [ -e /dev/fd/9 ]; then echo held; else echo clean; fi >> '{}.held'\n{then}\n",
        program.display()
    );
    std::fs::write(&program, script).expect("write the stand-in program");
    std::fs::set_permissions(&program, Permissions::from_mode(0o755)).expect("make the stand-in program executable");
}

/// A process the test started, stopped when the test ends, before its end included.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The first of `paths` that exists, the program a stand-in passes its call to.
fn real(paths: [&'static str; 2]) -> &'static str {
    paths
        .into_iter()
        .find(|path| Path::new(path).exists())
        .expect("the program is installed")
}

#[test]
fn no_process_a_daemon_starts_holds_a_descriptor_of_the_daemon() {
    let _alone = alone();
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (bin, pid) = (procly.scratch().join("bin"), procly.scratch().join("pid"));
    std::fs::create_dir(&bin).expect("create the directory of the stand-in programs");
    telling_program(&bin, "docker", "exit 1");
    let lsof = real(["/usr/sbin/lsof", "/usr/bin/lsof"]);
    telling_program(&bin, "lsof", &format!("exec {lsof} \"$@\""));
    telling_program(&bin, "ps", &format!("exec {} \"$@\"", real(["/bin/ps", "/usr/bin/ps"])));
    telling_program(
        &bin,
        "git",
        &format!("exec {} \"$@\"", real(["/usr/bin/git", "/bin/git"])),
    );
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display());
    // Held by a Foreign process, so that Docker is asked whether the container of `db` publishes it.
    let foreign_port = free_port();
    let config = format!(
        "[services.web]\nrun = 'echo $$ > {}; exec {}'\nports = {{ http = {} }}\n\n\
         [services.db]\ncompose = \"db\"\nports = {{ db = {foreign_port} }}\n",
        pid.display(),
        test_server().display(),
        free_port()
    );
    std::fs::write(main.join("procly.toml"), config).expect("write the configuration");
    let run = |args: &[&str]| {
        let mut command = procly.command();
        command.current_dir(&main).env("PATH", &path).args(args);
        command.output().expect("the procly binary runs")
    };
    // Listens from the Worktree, so that `up` looks up whose process it is.
    let foreign = Started(
        Command::new(test_server())
            .env("PORT", foreign_port.to_string())
            .current_dir(&main)
            .stdout(Stdio::null())
            .spawn()
            .expect("the Foreign process starts"),
    );
    common::eventually("the Foreign process to listen", || {
        std::net::TcpStream::connect(("127.0.0.1", foreign_port)).is_ok()
    });
    // Started here and not by a command of the CLI, which hands the Daemon no descriptor of its own.
    let (mut daemon, end) = with_inherited_pipe(&procly, &["daemon"]);
    let mut running = daemon.env("PATH", &path).spawn().expect("the Daemon starts");
    drop(daemon);
    let socket = procly.state_dir().join("procly.sock");
    common::eventually("the Daemon to listen", || {
        std::os::unix::net::UnixStream::connect(&socket).is_ok()
    });

    let web = run(&["up", "web"]);
    let db = run(&["up", "db"]);
    let (job, _) = common::started(&run(&[
        "run",
        "if [ -e /dev/fd/9 ]; then echo held; else echo clean; fi",
    ]));
    let job = run(&["wait", &job]);
    // Looks up who asked, for the log.
    assert_success(&run(&["down", "db"]));
    drop(foreign);
    let while_it_runs = end.try_recv();
    // As a crash would end it: the Service and the writer of its output outlive it, and nothing else does.
    running.kill().expect("the Daemon still runs");
    running.wait().expect("the Daemon is reaped");
    let once_it_is_gone = end.recv_timeout(DEADLINE);
    let service_runs = common::is_alive(common::read_pid(&pid));
    let down = run(&["down", "web"]);

    assert_success(&web);
    assert!(!db.status.success(), "the stand-in docker fails every lookup");
    assert_success(&down);
    assert_eq!(
        while_it_runs,
        Err(TryRecvError::Empty),
        "the Daemon itself holds the pipe, or this test proves nothing"
    );
    assert!(service_runs, "the Service ended with the Daemon, so it proves nothing");
    assert_eq!(
        once_it_is_gone,
        Ok(()),
        "the Service or its output writer holds the pipe"
    );
    assert_eq!(common::stdout(&job), "clean\n");
    for program in ["docker", "lsof", "ps", "git"] {
        let told = std::fs::read_to_string(bin.join(format!("{program}.held"))).unwrap_or_default();
        assert!(!told.is_empty(), "the Daemon never ran {program}");
        assert!(!told.contains("held"), "{program} holds the pipe: {told}");
    }
}

#[test]
fn a_daemon_started_by_a_command_holds_no_descriptor_that_command_inherited() {
    let _alone = alone();
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let config = format!(
        "[services.web]\nrun = '{}'\nports = {{ http = {} }}\n",
        test_server().display(),
        free_port()
    );
    std::fs::write(main.join("procly.toml"), config).expect("write the configuration");
    let (mut up, end) = with_inherited_pipe(&procly, &["up", "web"]);

    let status = up.current_dir(&main).status().expect("procly runs");
    // The write end this test held goes with the command.
    drop(up);

    assert!(status.success(), "{status}: {}", procly.daemon_log());
    let end = end.recv_timeout(DEADLINE);
    let running = procly.procly_in(&main, &["up", "web"]);
    assert_success(&running);
    assert!(
        common::stdout(&running).starts_with("web reused "),
        "the Daemon the first command started still runs its Service: {running:?}"
    );
    assert_eq!(end, Ok(()), "the Daemon or its Service holds the pipe of the command");
}
