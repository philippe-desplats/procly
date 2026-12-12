//! What the harness does for the Docker tests, checked without a Docker engine: the turns are lock files, and a
//! published port is a listening socket.

mod common;

use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::{DOCKER_TESTS_AT_ONCE, DockerTurn, eventually, try_docker_turn, wait_until_host_port_closes};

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
        .args(["--exact", "hold_every_docker_turn_when_asked"])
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
fn hold_every_docker_turn_when_asked() {
    let Some(directory) = std::env::var_os(HOLD_IN) else {
        return;
    };
    let directory = Path::new(&directory);
    let _turns = every_turn(directory);
    std::fs::write(directory.join(HELD), "").unwrap();
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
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

    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "port {port} still listens"
    );
    closing.join().unwrap();
}
