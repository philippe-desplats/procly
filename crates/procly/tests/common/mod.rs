//! Test harness shared by the integration tests: one isolated Daemon per test.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "each integration test binary compiles this module and uses a different part of it"
)]

use std::ffi::OsStr;
use std::fs::TryLockError;
use std::io::{Read as _, Seek as _, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, Once, PoisonError};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tempfile::TempDir;

pub mod port_holders;
pub mod released;
pub mod remains;

/// How long a test waits for an asynchronous effect before failing.
pub const DEADLINE: Duration = Duration::from_secs(10);

/// How long a test waits for what the Daemon does with Docker on its own, a chain of `docker` commands that takes
/// seconds on an idle machine and much longer while other test runs keep the engine busy.
pub const DOCKER_DEADLINE: Duration = Duration::from_mins(1);

/// The rule Cursor always applies that a local install for Cursor writes, relative to the root of the Worktree.
pub const CURSOR_RULE: &str = ".cursor/rules/procly.mdc";

/// A temporary state directory, so the Daemon started by the first command never touches the user's real one.
///
/// Dropping it stops the Daemon, which kills every Job it still runs.
///
/// Its directories are recorded in the shared lock directory, so that a later test process stops the Daemon and
/// removes them when this one dies without dropping it, see [`remains`].
#[derive(Debug)]
pub struct Procly {
    state_dir: TempDir,
    config_dir: TempDir,
    scratch: TempDir,
    /// The file the Daemon reads its clock from, set by [`Procly::with_clock`].
    clock: Option<PathBuf>,
    /// The record of the directories, last so that it goes once they are gone.
    record: remains::Record,
}

impl Procly {
    pub fn new() -> Self {
        static SWEPT: Once = Once::new();
        let locks = shared_locks();
        remains::hold_owner_lock(&locks);
        // Before this process records anything, so that a record of its pid is one a dead process left.
        SWEPT.call_once(|| remains::print_report(&remains::sweep_records(&locks, remains::OwnPid::Swept)));
        // A short prefix under the system temp dir keeps the socket path below the 104-byte limit of macOS.
        let state_dir = tempfile::Builder::new()
            .prefix("pcl")
            .tempdir()
            .expect("create state dir");
        let config_dir = tempfile::Builder::new()
            .prefix("pcl-config")
            .tempdir()
            .expect("create config dir");
        let scratch = tempfile::Builder::new()
            .prefix("pcl-work")
            .tempdir()
            .expect("create scratch dir");
        let record = remains::Record::write(&locks, [state_dir.path(), config_dir.path(), scratch.path()]);
        Self {
            state_dir,
            config_dir,
            scratch,
            clock: None,
            record,
        }
    }

    /// Like [`Procly::new`], with a Daemon whose clock stands still until [`Procly::advance_clock`] moves it, so
    /// that backoff and idle stop are tested without waiting.
    pub fn with_clock() -> Self {
        let mut procly = Self::new();
        let clock = procly.state_dir().join("test-clock");
        procly.clock = Some(clock);
        procly.advance_clock(Duration::ZERO);
        procly
    }

    /// Moves the clock of the Daemon forward by `by`. The file is replaced, so the Daemon never reads half of it.
    pub fn advance_clock(&self, by: Duration) {
        let clock = self.clock.as_ref().expect("the test was built with Procly::with_clock");
        let now: u64 = std::fs::read_to_string(clock).map_or(0, |text| text.trim().parse().unwrap_or(0));
        let next = now + u64::try_from(by.as_millis()).expect("a duration in milliseconds fits in u64");
        let pending = clock.with_extension("next");
        std::fs::write(&pending, next.to_string()).expect("write the next clock reading");
        std::fs::rename(&pending, clock).expect("replace the clock reading");
    }

    /// What the Daemon logged so far.
    pub fn daemon_log(&self) -> String {
        std::fs::read_to_string(self.state_dir().join("daemon.log")).unwrap_or_default()
    }

    pub fn state_dir(&self) -> &Path {
        self.state_dir.path()
    }

    /// The output files and their previous files the Daemon holds in the state directory, in the directory of their
    /// Worktree or, written before those directories existed, in the output directory itself. The record of each
    /// Worktree directory is not one of them.
    pub fn output_files(&self) -> Vec<PathBuf> {
        let output = self.state_dir().join("output");
        let mut files = Vec::new();
        let mut dirs = vec![output];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let path = entry.expect("read the output directory").path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.file_name().is_some_and(|name| name != "worktree.json") {
                    files.push(path);
                }
            }
        }
        files
    }

    /// The directory of the user settings, so that no test reads the developer's real ones.
    pub fn config_dir(&self) -> &Path {
        self.config_dir.path()
    }

    /// A directory the test may use as a working directory or to exchange files with a Job.
    pub fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    /// The `procly` binary, pointed at this test's state directory and run from the scratch directory.
    ///
    /// Side effect: it records this test's directories in a thread-local registry, so that a failure diagnostic can
    /// ask the Daemon of the test which Service holds a port, see [`port_holders`].
    pub fn command(&self) -> Command {
        port_holders::remember_daemon(self.state_dir(), self.config_dir(), self.clock.as_deref());
        let mut command = procly_binary(self.state_dir(), self.config_dir(), self.clock.as_deref());
        command.current_dir(self.scratch());
        command
    }

    pub fn procly(&self, args: &[&str]) -> Output {
        self.command().args(args).output().expect("the procly binary runs")
    }

    /// Runs `procly` with the given arguments from `dir`.
    pub fn procly_in(&self, dir: &Path, args: &[&str]) -> Output {
        self.command()
            .current_dir(dir)
            .args(args)
            .output()
            .expect("the procly binary runs")
    }

    /// Runs `procly run` with the given arguments and returns the Job identifier it printed.
    pub fn run(&self, args: &[&str]) -> String {
        self.start(args).0
    }

    /// Runs `procly run` with the given arguments and returns the Job identifier and the outcome it printed.
    pub fn start(&self, args: &[&str]) -> (String, String) {
        let output = self.procly(&[&["run"], args].concat());
        assert_success(&output);
        started(&output)
    }

    fn daemon_pid(&self) -> Option<Pid> {
        let pid = std::fs::read_to_string(self.state_dir().join("daemon.pid")).ok()?;
        Some(Pid::from_raw(pid.trim().parse().ok()?))
    }
}

/// The `procly` binary with the environment every command of the harness carries, shared by [`Procly::command`] and
/// the lookups of [`port_holders`], which must not record a Daemon a second time.
fn procly_binary(state_dir: &Path, config_dir: &Path, clock: Option<&Path>) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_procly"));
    command
        .env("PROCLY_STATE_DIR", state_dir)
        .env("PROCLY_CONFIG_DIR", config_dir);
    if let Some(clock) = clock {
        // Set on every command: the Daemon takes the environment of the one that starts it.
        command.env("PROCLY_TEST_CLOCK", clock);
    }
    command
}

impl Drop for Procly {
    fn drop(&mut self) {
        let Some(pid) = self.daemon_pid() else { return };
        if kill(pid, Signal::SIGTERM).is_ok() {
            wait_until_gone(pid);
        }
    }
}

/// Reads what `procly run` printed: the Job identifier alone on stdout, and the outcome alone on stderr.
pub fn started(output: &Output) -> (String, String) {
    let (job, outcome) = (stdout(output), stderr(output));
    assert!(
        job.ends_with('\n') && job.lines().count() == 1 && !job.trim().is_empty() && !job.trim().contains(' '),
        "unexpected run stdout {job:?}"
    );
    assert!(
        matches!(outcome.as_str(), "started\n" | "reused\n"),
        "unexpected run stderr {outcome:?}"
    );
    (job.trim().to_owned(), outcome.trim().to_owned())
}

pub fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub fn assert_success(output: &Output) {
    assert!(output.status.success(), "{}", failure_message(output));
}

/// What a failing command printed, followed by what held the ports `free_port()` handed out that its Port mismatch
/// is about.
pub fn failure_message(output: &Output) -> String {
    let report = format!(
        "exit status: {}\nstdout: {}\nstderr: {}",
        output.status,
        stdout(output),
        stderr(output)
    );
    let holders = port_holders::for_port_mismatch(&report);
    format!("{report}{holders}")
}

/// Polls `condition` until it holds, failing the test after [`DEADLINE`].
pub fn eventually(what: &str, condition: impl FnMut() -> bool) {
    eventually_within(DEADLINE, what, condition, String::new);
}

/// Replaces `from` by `to` in `file`, failing the test when the file does not hold it.
pub fn replace_in(file: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(file).expect("read the file to edit");
    let edited = text.replace(from, to);
    assert_ne!(edited, text, "{} does not hold {from}", file.display());
    std::fs::write(file, edited).expect("write the edited file");
}

/// Polls `condition` until it holds, failing the test after `deadline` with what `context` tells then, such as the
/// Daemon log.
pub fn eventually_within(
    deadline: Duration,
    what: &str,
    mut condition: impl FnMut() -> bool,
    context: impl Fn() -> String,
) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < deadline,
            "timed out waiting for {what}\n{}",
            context()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn is_alive(pid: Pid) -> bool {
    // A zombie still answers signal 0, it is gone once its parent or init reaps it.
    !matches!(kill(pid, None), Err(Errno::ESRCH))
}

pub fn wait_until_gone(pid: Pid) {
    eventually(&format!("process {pid} to exit"), || !is_alive(pid));
}

/// Reads a pid a Job wrote into a file, waiting for the file to appear.
pub fn read_pid(path: &Path) -> Pid {
    read_pid_within(path, DEADLINE, String::new)
}

/// Like [`read_pid`], waiting up to `deadline` and printing what `context` tells when the file never comes, for a test
/// whose pid file is written by a process that may start slowly.
pub fn read_pid_within(path: &Path, deadline: Duration, context: impl Fn() -> String) -> Pid {
    let mut pid = None;
    eventually_within(
        deadline,
        &format!("pid file {}", path.display()),
        || {
            pid = std::fs::read_to_string(path).ok().and_then(|s| s.trim().parse().ok());
            pid.is_some()
        },
        context,
    );
    Pid::from_raw(pid.expect("the pid was read"))
}

/// `git` isolated from the developer's configuration and from any `GIT_*` variable of a calling hook.
pub fn git(dir: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=Procly Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .expect("git runs");
    assert_success(&output);
}

/// Creates a Repository with one commit in `parent/name`, and returns its Main worktree, canonicalized.
pub fn git_repository(parent: &Path, name: &str) -> PathBuf {
    git(parent, &["init", "--quiet", name]);
    let main = parent.join(name).canonicalize().expect("canonicalize the repository");
    git(&main, &["commit", "--quiet", "--allow-empty", "--message", "initial"]);
    main
}

/// Adds a Worktree next to the Main worktree, on a new branch, and returns it canonicalized.
pub fn git_worktree_add(main: &Path, name: &str) -> PathBuf {
    let path = main.parent().expect("the Main worktree has a parent").join(name);
    git(main, &["worktree", "add", "--quiet", &path.to_string_lossy()]);
    path.canonicalize().expect("canonicalize the worktree")
}

/// The path of the bundled test server fixture.
pub fn test_server() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_procly-test-server"))
}

/// A port nothing listens on right now, and that the Daemon will accept as a Lease when a test declares it.
///
/// The ports come from 10000 to 19999, below the ephemeral ports of macOS and Linux, below the slots of
/// [`Procly::narrow_range`] and the default Range. An ephemeral port is one the suite's own connections may take as
/// their source port between the moment a test is handed it and the moment the Daemon or Docker binds it, and under load
/// that sent the Lease of a test to the Range or failed the bind of its container. The ports are handed out in turn
/// among the test runs of the machine, see [`next_slot`].
///
/// A port is also reserved against the other test processes of the machine, which `make check` runs in other
/// worktrees at the same time: probing alone left a window in which another run took the port before the Daemon
/// checked it, and the Lease went to the Range. See [`reserve`].
///
/// The Daemon checks a port by binding the wildcard addresses without `SO_REUSEADDR`, so a port still in `TIME_WAIT`
/// is skipped. The same bind is made here by a process of its own, see [`port_is_free`].
pub fn free_port() -> u16 {
    first_free_port(&test_server(), ports_in_turn()).unwrap_or_else(|error| panic!("{error}"))
}

/// The ports of [`free_port`], 10000 to 19999, in turn. They are below the ephemeral ports, so no connection takes one
/// as its source port.
fn ports_in_turn() -> impl Iterator<Item = u16> {
    std::iter::repeat_with(|| {
        let slot = next_slot("next-port", 10_000);
        10_000 + u16::try_from(slot).expect("10000 slots fit in a port")
    })
}

/// A port of [`free_port`] that is free now and that this test process does not keep reserved: for a test that holds
/// it, releases it and asks [`first_free_port`] for it, which refuses a port this process reserved. No other test
/// draws it before all the others were, and a port with a connection left in `TIME_WAIT` is not drawn.
///
/// A lock on the port, closed here or by an earlier look, can hold for an instant more in a process that another test
/// thread is starting. A test that expects the port to be handed out waits for it.
pub fn unreserved_port() -> u16 {
    let helper = test_server();
    ports_in_turn()
        .find(|&port| reserve(port).is_some() && port_is_free(&helper, port).unwrap_or_else(|error| panic!("{error}")))
        .expect("the ports never run out")
}

/// The first of `ports` that no other test process reserved and that `helper` finds free, reserved for this process.
/// Fails at once when `helper` cannot check a port, rather than taking it as held and going on for ever.
pub fn first_free_port(helper: &Path, ports: impl IntoIterator<Item = u16>) -> Result<u16, String> {
    static RESERVED: Mutex<Vec<std::fs::File>> = Mutex::new(Vec::new());
    for port in ports {
        if let Some(lock) = reserve(port)
            && port_is_free(helper, port)?
        {
            RESERVED.lock().unwrap_or_else(PoisonError::into_inner).push(lock);
            port_holders::handed_out(port);
            return Ok(port);
        }
    }
    Err("none of the ports is free".to_owned())
}

/// Takes the lock of `port` among the test processes of the user, or `None` when another one holds it.
///
/// The lock is on a file named after the port, in a directory every test run of the user shares whatever its `TMPDIR`.
/// It is held until the test process exits.
fn reserve(port: u16) -> Option<std::fs::File> {
    try_lock(&shared_locks().join(port.to_string()))
}

/// Takes an advisory lock on the file at `path`, or `None` when it is held already. The system releases it once the
/// returned file is closed, at the latest when the process exits, even after a crash.
fn try_lock(path: &Path) -> Option<std::fs::File> {
    let file = std::fs::File::create(path).expect("create a test lock file");
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock) => None,
        // A wait for a Docker turn has no deadline, so it must not retry a lock that can never be taken.
        Err(TryLockError::Error(error)) => panic!("lock {}: {error}", path.display()),
    }
}

/// The next of `slots` slots counted in the file `counter`, which every test run of the user shares, so that a slot
/// is handed out again only once all the others were.
///
/// A port a test leaves is not free at once: Colima forwards the ports a container publishes to the host from an ssh
/// process, which opens and closes them seconds after the container did, and a test handed that port in between saw
/// its Lease go to the Range. In turn, a port comes back long after.
fn next_slot(counter: &str, slots: u32) -> u32 {
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(shared_locks().join(counter))
        .expect("open a test slot counter");
    file.lock().expect("lock a test slot counter");
    let mut text = String::new();
    file.read_to_string(&mut text).expect("read a test slot counter");
    let slot = text.trim().parse::<u32>().unwrap_or(0) % slots;
    file.set_len(0).expect("empty a test slot counter");
    file.seek(std::io::SeekFrom::Start(0))
        .expect("rewind a test slot counter");
    write!(file, "{}", (slot + 1) % slots).expect("write a test slot counter");
    slot
}

/// The directory of the locks the test processes of the user share whatever their `TMPDIR`: the ports, the slot
/// counters and the Docker turns.
///
/// Its path keeps the name it had when it held the ports only, so that a run of an older branch and a run of a newer
/// one on the same machine still share their locks.
pub fn shared_locks() -> PathBuf {
    let directory = PathBuf::from(format!("/tmp/procly-test-ports-{}", nix::unistd::getuid()));
    std::fs::create_dir_all(&directory).expect("create the shared test lock directory");
    directory
}

/// How long the check of a port may take, generous for the first run of a freshly built helper on a loaded machine.
const PORT_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// What the `--check` mode of the test server exits with, see `procly-test-server.rs`.
const PORT_FREE: i32 = 10;
const PORT_TAKEN: i32 = 11;

/// Whether the bind the Daemon checks a Lease with succeeds on `port`, asked to `helper`, or why it could not be asked.
///
/// The test process opens no socket for it. A process that another test thread starts while a socket of this one is
/// open gets a copy of it, for its whole life on macOS and until its `exec` elsewhere, and the Daemon then finds the
/// port taken. The helper has one thread and starts nothing, so nobody inherits its socket.
pub fn port_is_free(helper: &Path, port: u16) -> Result<bool, String> {
    let mut command = Command::new(helper);
    command.args(["--check", &port.to_string()]);
    let failed = |reason: String| format!("cannot check port {port}: {} {reason}", helper.display());
    match port_holders::run_bounded(&mut command, PORT_CHECK_TIMEOUT) {
        Ok((status, _)) if status.code() == Some(PORT_FREE) => Ok(true),
        Ok((status, _)) if status.code() == Some(PORT_TAKEN) => Ok(false),
        Ok((status, output)) => Err(failed(format!("ended with {status}: {}", output.trim()))),
        Err(reason) => Err(failed(reason.to_string())),
    }
}

/// Sends `GET <path>` to the test server on `port`, retrying until it accepts connections, and returns the body.
pub fn http_get(port: u16, path: &str) -> String {
    let response = http_response(port, path);
    let (_, body) = response.split_once("\r\n\r\n").expect("the response has a body");
    body.to_owned()
}

/// Sends `GET <path>` to the test server on `port`, retrying until it accepts connections, and returns the whole
/// response.
pub fn http_response(port: u16, path: &str) -> String {
    let mut response = None;
    eventually(&format!("the test server on port {port}"), || {
        let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return false;
        };
        let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let mut text = String::new();
        if stream.write_all(request.as_bytes()).is_err() || stream.read_to_string(&mut text).is_err() {
            return false;
        }
        response = Some(text);
        true
    });
    response.expect("the response was read")
}

impl Procly {
    /// Gives the Daemon a narrow Range of its own in the user settings, so that tests running in parallel, each with
    /// its own Daemon, never draw the same ports. Returns its bounds.
    ///
    /// The Ranges sit below the ephemeral ports of Linux and macOS, so that [`free_port`] never returns one of them,
    /// and each test gets the next one among the test runs of the machine, see [`next_slot`].
    pub fn narrow_range(&self) -> (u16, u16) {
        let slot = next_slot("next-range", 600);
        let start = 20_000 + u16::try_from(slot * 20).expect("600 slots of 20 ports fit below 32768");
        let end = start + 19;
        std::fs::write(
            self.config_dir().join("config.toml"),
            format!("[settings]\nport_range = \"{start}-{end}\"\n"),
        )
        .expect("write the user settings");
        (start, end)
    }

    /// Stops the Daemon and waits until it has exited, the next command starts a new one.
    pub fn stop_daemon(&self) {
        let pid = self.daemon_pid().expect("a Daemon runs");
        kill(pid, Signal::SIGTERM).expect("signal the Daemon");
        wait_until_gone(pid);
    }
}

impl Procly {
    /// Kills the Daemon with `SIGKILL`, as a crash would, and waits until it has exited. It cleans nothing up, so its
    /// socket, its pid file and the processes it supervised are left behind for the next Daemon to find.
    pub fn kill_daemon(&self) {
        let pid = self.daemon_pid().expect("a Daemon runs");
        kill(pid, Signal::SIGKILL).expect("kill the Daemon");
        wait_until_gone(pid);
    }
}

/// Like [`git`], and returns what the command printed on stdout.
pub fn git_output(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .expect("git runs");
    assert_success(&output);
    stdout(&output)
}

/// How many Docker tests of the user run at once, across every test process: the test binaries of one run and those
/// of the runs of other Worktrees.
///
/// Each Compose project gets a network of its own, carved from the few address pools of the engine, and the engine
/// refuses a network once they are spent. The engine is shared by every test process, so a limit for each one added up
/// as soon as 2 of them ran at once.
pub const DOCKER_TESTS_AT_ONCE: usize = 4;

/// The turn of a Docker test among the [`DOCKER_TESTS_AT_ONCE`] that may run at once, held until it is dropped.
///
/// It is an advisory lock on 1 of that many files, so the system also releases it when the test process exits, even
/// after a crash.
#[derive(Debug)]
pub struct DockerTurn(std::fs::File);

/// Takes a free turn of the Docker tests among those kept in `directory`, or `None` when all of them are held.
pub fn try_docker_turn(directory: &Path) -> Option<DockerTurn> {
    (0..DOCKER_TESTS_AT_ONCE)
        .find_map(|turn| try_lock(&directory.join(format!("docker-turn-{turn}"))))
        .map(DockerTurn)
}

/// Whether a connection to `port` on `127.0.0.1` succeeds, that is whether something listens on it.
pub fn listens(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

/// Waits for the host port of a container Procly stopped to close, up to [`DOCKER_DEADLINE`].
///
/// The port may outlive its container: with Colima, the `ssh` process of Lima holds it and closes it only after the
/// container stopped, longer after while the machine is busy.
pub fn wait_until_host_port_closes(port: u16) {
    eventually_within(
        DOCKER_DEADLINE,
        &format!("the host port {port} to close after its container stopped"),
        || !listens(port),
        String::new,
    );
}

/// Waits for the host port a container publishes to answer a connection on `127.0.0.1` or `::1`, the check the Daemon
/// makes before it looks for what holds a port, up to [`DOCKER_DEADLINE`].
///
/// The port may open after `docker run` returned: with Colima, the `ssh` process of Lima opens it a few ms later, more
/// while the machine is busy, and the Daemon finds it free in between.
pub fn wait_until_host_port_answers(port: u16) {
    let addresses = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ];
    eventually_within(
        DOCKER_DEADLINE,
        &format!("the host port {port} to answer after its container started"),
        || {
            addresses
                .iter()
                .any(|address| std::net::TcpStream::connect_timeout(address, Duration::from_millis(200)).is_ok())
        },
        String::new,
    );
}

/// Whether `docker compose` v2 and a running Docker engine are available, printing why a Docker test is skipped
/// otherwise. When they are, waits for the turn of the test and returns it. The wait has no deadline, since a turn
/// ends with the test that holds it.
///
/// A Docker test starts with `let Some(_docker) = require_docker() else { return };`, so that its turn is dropped
/// after everything else it holds, once its Daemon and Compose projects are gone.
///
/// The first Docker test of a test process also removes the Docker objects dead test processes left, see
/// [`remains`].
pub fn require_docker() -> Option<DockerTurn> {
    static SWEPT: Once = Once::new();
    let works = |args: &[&str]| {
        Command::new("docker")
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success())
    };
    if !(works(&["compose", "version"]) && works(&["info"])) {
        eprintln!("skipped: docker compose v2 and a running Docker engine are required");
        return None;
    }
    let directory = shared_locks();
    remains::hold_owner_lock(&directory);
    loop {
        if let Some(turn) = try_docker_turn(&directory) {
            // Before any test of this process gets its turn, so that an object named after its pid is one a dead
            // process left.
            SWEPT.call_once(|| {
                remains::print_report(&remains::sweep_docker(
                    &directory,
                    OsStr::new("docker"),
                    remains::OwnPid::Swept,
                ));
            });
            return Some(turn);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The Service of each Lease of the document in the state directory of `procly`, with the day it was last used on, on
/// the test clock, in the order of the names.
pub fn days_last_used(procly: &Procly) -> Vec<(String, u64)> {
    let text = std::fs::read_to_string(procly.state_dir().join("leases.json")).expect("read the Leases");
    let document: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    let mut days: Vec<(String, u64)> = document["leases"]
        .as_array()
        .expect("the Leases")
        .iter()
        .map(|lease| {
            let last_used = lease["last_used_ms"].as_u64().expect("a reading of the clock");
            let service = lease["service"].as_str().expect("the name of a Service");
            (service.to_owned(), last_used / (24 * 3600 * 1000))
        })
        .collect();
    days.sort();
    days
}

/// The one JSON document `output` holds on stdout, which must end with a newline and carry nothing else.
pub fn json_document(output: &Output) -> serde_json::Value {
    let text = stdout(output);
    assert!(text.ends_with('\n'), "no newline after the document in {text:?}");
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("stdout is not one JSON document ({error}): {text:?}"))
}

/// The document of a command that succeeded with `--json`. Stderr stays empty, since the document carries what the
/// text told there.
pub fn json_succeeded(output: &Output) -> serde_json::Value {
    assert_success(output);
    assert_eq!(
        stderr(output),
        "",
        "a successful command prints nothing on stderr with --json"
    );
    json_document(output)
}

/// The `schema_version` that `procly status --json` prints, which every other document must repeat.
pub fn json_schema_version(procly: &Procly) -> serde_json::Value {
    json_succeeded(&procly.procly(&["status", "--json"]))["schema_version"].clone()
}

/// Compares what a command reported about the Lease of a Service with what a test expects when the Lease is on the
/// `declared` port, which [`free_port`] gave the test. Returns the failure message when they differ, which says what
/// held the declared port, and why the Lease may have gone to the Range instead.
pub fn check_declared_port(declared: u16, reported: &str, expected: &str) -> Result<(), String> {
    if reported == expected {
        return Ok(());
    }
    Err(format!(
        "left: {reported:?}\nright: {expected:?}\n{}",
        port_holders::diagnose(declared)
    ))
}

/// Like [`check_declared_port`], failing the test with its message.
pub fn assert_declared_port(declared: u16, reported: &str, expected: &str) {
    if let Err(message) = check_declared_port(declared, reported, expected) {
        panic!("{message}");
    }
}
