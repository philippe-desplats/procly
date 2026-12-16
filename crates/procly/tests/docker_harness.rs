//! What the harness does for the Docker tests and for the test processes that die without cleaning up: the turns are
//! lock files, a published port is a listening socket, and only the remains of a dead test process are swept.

mod common;

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::remains::{self, OwnPid};
use common::{
    DOCKER_TESTS_AT_ONCE, DockerTurn, Procly, eventually, eventually_within, listens, shared_locks, try_docker_turn,
    wait_until_host_port_answers, wait_until_host_port_closes,
};
use nix::libc;
use tokio::net::TcpSocket;

/// Set for the test process that [`a_test_process_holds_its_docker_turns_until_it_is_killed`] starts: the directory
/// whose turns it holds.
const HOLD_IN: &str = "PROCLY_TEST_HOLD_DOCKER_TURNS_IN";

/// The file that process writes in the directory once it holds every turn.
const HELD: &str = "held";

fn every_turn(directory: &Path) -> Vec<DockerTurn> {
    (0..DOCKER_TESTS_AT_ONCE)
        .map(|_| try_docker_turn(directory).expect("a free turn"))
        .collect()
}

#[test]
fn a_docker_turn_is_free_again_once_it_is_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let mut turns = every_turn(directory.path());
    assert!(
        try_docker_turn(directory.path()).is_none(),
        "more than {DOCKER_TESTS_AT_ONCE} turns were given"
    );

    turns.pop();

    // A process another test is starting holds a copy of the lock until it runs its program.
    eventually("the dropped turn to be free", || {
        try_docker_turn(directory.path()).is_some()
    });
}

#[test]
fn a_test_process_holds_its_docker_turns_until_it_is_killed() {
    let directory = tempfile::tempdir().unwrap();
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--ignored", "hold_every_docker_turn_when_asked"])
        .env(HOLD_IN, directory.path())
        // It exits once this pipe closes, so it never outlives a failure of this test.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    eventually("the other test process to hold every turn", || {
        directory.path().join(HELD).exists()
    });
    assert!(
        try_docker_turn(directory.path()).is_none(),
        "a turn another test process holds was given"
    );

    // `SIGKILL`, so that the process releases nothing itself.
    holder.kill().unwrap();
    holder.wait().unwrap();

    let turns = every_turn(directory.path());
    assert_eq!(turns.len(), DOCKER_TESTS_AT_ONCE);
}

/// Not a test of its own: the other test process of [`a_test_process_holds_its_docker_turns_until_it_is_killed`].
#[test]
#[ignore = "the holder process that a_test_process_holds_its_docker_turns_until_it_is_killed starts"]
fn hold_every_docker_turn_when_asked() {
    let Some(directory) = std::env::var_os(HOLD_IN) else {
        return;
    };
    let directory = Path::new(&directory);
    let _turns = every_turn(directory);
    std::fs::write(directory.join(HELD), "").unwrap();
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
}

/// A socket bound to `address` and not listening: it holds the port, and no connection to it succeeds.
fn hold(address: SocketAddr) -> std::io::Result<TcpSocket> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.bind(address)?;
    Ok(socket)
}

/// Waits for the port `socket` holds to answer, while that same socket starts to listen a moment after the call, so
/// that no other process can take the port in between.
fn assert_the_wait_ends_once_it_listens(socket: TcpSocket) {
    let address = socket.local_addr().expect("the address of the held port");
    // Linux refuses a connection to a bound socket that does not listen, and macOS leaves it unanswered.
    assert!(
        TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err(),
        "{address} answers already"
    );
    let listening = Arc::new(AtomicBool::new(false));
    let about_to_listen = Arc::clone(&listening);
    // A Tokio socket only listens inside a runtime.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .expect("a Tokio runtime");
    let opening = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        let _in_runtime = runtime.enter();
        about_to_listen.store(true, Ordering::SeqCst);
        socket
            .listen(16)
            .and_then(tokio::net::TcpListener::into_std)
            .expect("listen on the held port")
    });

    wait_until_host_port_answers(address.port());

    // A connection alone cannot tell a wait that ended too early: the system sends an unanswered one again, and it
    // succeeds once the port listens.
    assert!(
        listening.load(Ordering::SeqCst),
        "the wait ended before {address} listened"
    );
    assert!(TcpStream::connect(address).is_ok(), "{address} does not answer");
    drop(opening.join().expect("the listening thread"));
}

#[test]
fn the_wait_for_a_host_port_to_answer_ends_once_a_listener_opened() {
    let socket = hold(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();

    assert_the_wait_ends_once_it_listens(socket);
}

#[test]
fn the_wait_for_a_host_port_to_answer_ends_on_a_listener_of_the_ipv6_loopback_alone() {
    // The port is held on `127.0.0.1` too: the wait tries that address first, and a listener another process opened
    // there would end it.
    let (socket, _on_ipv4) = loop {
        let socket = match hold(SocketAddr::from((Ipv6Addr::LOCALHOST, 0))) {
            Ok(socket) => socket,
            Err(error) if matches!(error.raw_os_error(), Some(libc::EAFNOSUPPORT | libc::EADDRNOTAVAIL)) => {
                eprintln!("skipped: this host has no IPv6 loopback: {error}");
                return;
            }
            Err(error) => panic!("hold a port on the IPv6 loopback: {error}"),
        };
        let port = socket.local_addr().unwrap().port();
        match hold(SocketAddr::from((Ipv4Addr::LOCALHOST, port))) {
            Ok(on_ipv4) => break (socket, on_ipv4),
            // Another process holds this number on `127.0.0.1`: take another one.
            Err(error) if error.kind() == ErrorKind::AddrInUse => {}
            Err(error) => panic!("hold the port {port} on the IPv4 loopback: {error}"),
        }
    };

    assert_the_wait_ends_once_it_listens(socket);
}

#[test]
fn the_wait_for_a_host_port_ends_once_it_closed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(listener);
    });

    wait_until_host_port_closes(port);

    assert!(!listens(port), "port {port} still listens");
    closing.join().unwrap();
}

/// Set for the test process that the tests of the sweep start: the directory where it writes [`LEFT`] once it holds
/// its owner lock and, with [`WITH_DAEMON`], has a Daemon running.
const REMAINS_IN: &str = "PROCLY_TEST_LEAVE_REMAINS_IN";
/// Set with [`REMAINS_IN`] for that process to start a Daemon.
const WITH_DAEMON: &str = "PROCLY_TEST_LEAVE_A_DAEMON";
/// The file that process writes: the state, config and scratch directories of its Daemon, one per line, nothing
/// without one.
const LEFT: &str = "left";
/// How long that process may take to start: its first [`common::Procly`] sweeps the remains of dead test processes
/// first, and each of their Daemons may take seconds to stop.
const LEAVING_DEADLINE: Duration = Duration::from_mins(2);

/// A test process that holds its owner lock, and a Daemon when `with_daemon`, until it is killed, with the
/// directories of its Daemon.
fn leaving_process(directory: &Path, with_daemon: bool) -> (Child, Vec<PathBuf>) {
    let mut command = Command::new(std::env::current_exe().expect("the path of this test binary"));
    command
        .args(["--exact", "--ignored", "leave_remains_when_asked"])
        .env(REMAINS_IN, directory)
        // It exits once this pipe closes, so it never outlives a failure of this test.
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    if with_daemon {
        command.env(WITH_DAEMON, "1");
    }
    let child = command.spawn().expect("the other test process starts");
    let left = directory.join(LEFT);
    eventually_within(
        LEAVING_DEADLINE,
        "the other test process to hold its owner lock",
        || left.exists(),
        String::new,
    );
    let directories = std::fs::read_to_string(&left)
        .expect("read what the other test process left")
        .lines()
        .map(PathBuf::from)
        .collect();
    (child, directories)
}

/// Not a test of its own: the other test process of the tests of the sweep.
#[test]
#[ignore = "the test process that the tests of the sweep of the remains of dead test processes start"]
fn leave_remains_when_asked() {
    let Some(directory) = std::env::var_os(REMAINS_IN) else {
        return;
    };
    let directory = Path::new(&directory);
    remains::hold_owner_lock(&shared_locks());
    let procly = std::env::var_os(WITH_DAEMON).map(|_| {
        let procly = Procly::new();
        procly.run(&["sleep 600"]);
        procly
    });
    let directories = procly
        .as_ref()
        .map(|procly| {
            [procly.state_dir(), procly.config_dir(), procly.scratch()]
                .map(|path| format!("{}\n", path.display()))
                .concat()
        })
        .unwrap_or_default();
    let pending = directory.join("left.next");
    std::fs::write(&pending, directories).unwrap();
    std::fs::rename(&pending, directory.join(LEFT)).unwrap();
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
}

/// The pid of a process that ran and is gone.
fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().expect("true starts");
    child.wait().expect("true exits");
    child.id()
}

#[test]
fn the_pid_of_a_docker_object_is_read_after_the_prefix_of_its_test() {
    let owner_pid = remains::owner_pid;

    assert_eq!(owner_pid("pcl-21571-12-db-1"), Some(21571));
    assert_eq!(owner_pid("pcl-21571-12_default"), Some(21571));
    assert_eq!(owner_pid("pcl-21571-11-occupant"), Some(21571));
    assert_eq!(owner_pid("pcl-sub-7-0"), Some(7));
    assert_eq!(owner_pid("pcl-iso-93752-18-app_feature_data"), Some(93752));
    assert_eq!(owner_pid("pcl-iso-sub-8-1"), Some(8));
    assert_eq!(owner_pid("pcd-44-3-db-1"), Some(44));
    for foreign in [
        "pcl-iso-fixed-db",
        "pcl-config",
        "pcl-",
        "pcl-12",
        "procly-db-1",
        "app-pcl-1-0",
        "pcl--1-0",
    ] {
        assert_eq!(owner_pid(foreign), None, "{foreign}");
    }
}

#[test]
fn the_daemon_and_directories_of_a_killed_test_process_are_swept_and_those_of_a_live_one_kept() {
    let exchange = tempfile::tempdir().unwrap();
    let (mut holder, directories) = leaving_process(exchange.path(), true);
    assert_eq!(directories.len(), 3, "{directories:?}");
    let daemon = nix::unistd::Pid::from_raw(
        std::fs::read_to_string(directories[0].join("daemon.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    );
    let locks = shared_locks();
    let record_prefix = format!("procly-{}-", holder.id());
    let records = || {
        std::fs::read_dir(&locks)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&record_prefix))
            .count()
    };

    remains::sweep_records(&locks, OwnPid::Kept);
    assert!(
        common::is_alive(daemon),
        "the Daemon of a live test process was stopped"
    );
    for directory in &directories {
        assert!(
            directory.exists(),
            "{} of a live test process was removed",
            directory.display()
        );
    }
    assert_eq!(records(), 1);

    // `SIGKILL`, so that the process removes nothing itself.
    holder.kill().unwrap();
    holder.wait().unwrap();
    let report = remains::sweep_records(&locks, OwnPid::Kept);

    // Another test process starting meanwhile may be the one that sweeps them.
    eventually_within(
        LEAVING_DEADLINE,
        "the Daemon, the directories and the record of a killed test process to go",
        || !common::is_alive(daemon) && directories.iter().all(|directory| !directory.exists()) && records() == 0,
        || format!("{report:?}"),
    );
}

#[test]
fn a_record_whose_directories_are_gone_is_told_and_one_of_other_directories_is_left_alone() {
    let locks = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let dead = dead_pid();
    let gone: String = (0..3)
        .map(|n| {
            std::env::temp_dir()
                .join(format!("pcl-gone-{dead}-{n}"))
                .display()
                .to_string()
                + "\n"
        })
        .collect();
    std::fs::write(locks.path().join(format!("procly-{dead}-0")), gone).unwrap();
    let foreign = format!("{}\n", elsewhere.path().display()).repeat(3);
    std::fs::write(locks.path().join(format!("procly-{dead}-1")), foreign).unwrap();

    let report = remains::sweep_records(locks.path(), OwnPid::Kept);

    assert_eq!(
        report.iter().filter(|line| line.ends_with("was gone already")).count(),
        3,
        "{report:?}"
    );
    assert!(!locks.path().join(format!("procly-{dead}-0")).exists());
    assert!(report.iter().any(|line| line.ends_with("left as it is")), "{report:?}");
    assert!(locks.path().join(format!("procly-{dead}-1")).exists());
    assert!(
        elsewhere.path().exists(),
        "a directory a record names outside the tests was removed"
    );
}

/// A stand-in `docker` that lists the containers named in `names`, no network and no volume, fails every removal, and
/// logs each call in `calls`.
fn failing_docker(directory: &Path) -> PathBuf {
    let script = directory.join("docker");
    let dir = directory.display();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{dir}/calls'\ncase \"$1 $2\" in\n  'ps --all') cat '{dir}/names' ;;\n  'network ls' | 'volume ls') ;;\n  *) echo 'Error response from daemon: No such container' >&2; exit 1 ;;\nesac\n"
        ),
    )
    .expect("write the stand-in docker");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in docker executable");
    script
}

#[test]
fn only_the_docker_objects_of_a_dead_owner_are_removed_and_a_failed_removal_is_told() {
    let directory = tempfile::tempdir().unwrap();
    let docker = failing_docker(directory.path());
    // Alive without an owner lock, as a test process of an older branch would be.
    let mut live = Command::new("sleep").arg("60").spawn().unwrap();
    let dead = dead_pid();
    std::fs::write(
        directory.path().join("names"),
        format!("pcl-{}-0-db-1\npcl-{dead}-0-db-1\nredis\n", live.id()),
    )
    .unwrap();

    let report = remains::sweep_docker(directory.path(), docker.as_os_str(), OwnPid::Kept);
    live.kill().unwrap();
    live.wait().unwrap();

    let calls = std::fs::read_to_string(directory.path().join("calls")).unwrap();
    let removals: Vec<&str> = calls.lines().filter(|call| call.starts_with("rm ")).collect();
    assert_eq!(removals, [format!("rm --force --volumes pcl-{dead}-0-db-1")], "{calls}");
    assert!(
        report
            .iter()
            .any(|line| line.contains(&format!("pcl-{dead}-0-db-1")) && line.contains("No such container")),
        "{report:?}"
    );
}

/// Removes a container, a network and a volume of the real engine, whatever is left of them.
struct DockerObjects(String);

impl Drop for DockerObjects {
    fn drop(&mut self) {
        let name = &self.0;
        for args in [
            vec!["rm", "--force", "--volumes", &format!("{name}-db-1")],
            vec!["network", "rm", &format!("{name}_default")],
            vec!["volume", "rm", &format!("{name}_data")],
        ] {
            let _ = Command::new("docker").args(&args).output();
        }
    }
}

fn docker_exists(kind: &str, name: &str) -> bool {
    Command::new("docker")
        .args([kind, "inspect", name])
        .output()
        .expect("docker runs")
        .status
        .success()
}

#[test]
fn docker_the_container_network_and_volume_of_a_killed_test_process_are_swept() {
    let Some(_docker) = common::require_docker() else {
        return;
    };
    let exchange = tempfile::tempdir().unwrap();
    let (mut holder, _) = leaving_process(exchange.path(), false);
    let project = format!("pcl-{}-0", holder.id());
    let objects = DockerObjects(project.clone());
    let docker = |args: &[&str]| {
        let output = Command::new("docker").args(args).output().unwrap();
        assert!(output.status.success(), "docker {args:?}: {}", common::stderr(&output));
    };
    docker(&["network", "create", &format!("{project}_default")]);
    docker(&["volume", "create", &format!("{project}_data")]);
    docker(&[
        "create",
        "--name",
        &format!("{project}-db-1"),
        "--network",
        &format!("{project}_default"),
        "--volume",
        &format!("{project}_data:/data"),
        "alpine",
    ]);
    let locks = shared_locks();
    let every = [
        ("container", format!("{project}-db-1")),
        ("network", format!("{project}_default")),
        ("volume", format!("{project}_data")),
    ];

    remains::sweep_docker(&locks, OsStr::new("docker"), OwnPid::Kept);
    for (kind, name) in &every {
        assert!(
            docker_exists(kind, name),
            "the {kind} {name} of a live test process was removed"
        );
    }

    holder.kill().unwrap();
    holder.wait().unwrap();
    let report = remains::sweep_docker(&locks, OsStr::new("docker"), OwnPid::Kept);

    for (kind, name) in &every {
        assert!(
            !docker_exists(kind, name),
            "the {kind} {name} of a killed test process is left: {report:?}"
        );
    }
    drop(objects);
}
