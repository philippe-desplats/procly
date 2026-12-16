//! What the harness does for the Docker tests, checked without a Docker engine: the turns are lock files, and a
//! published port is a listening socket.

mod common;

use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::{
    DOCKER_TESTS_AT_ONCE, DockerTurn, eventually, listens, try_docker_turn, wait_until_host_port_answers,
    wait_until_host_port_closes,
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
