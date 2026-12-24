//! The client through its public interface, against a stand-in Daemon bound on the socket of a temporary state
//! directory: framing, streams of responses, `connect` and `connect_or_start`.

use std::fs;
use std::io::{BufRead as _, BufReader, ErrorKind, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use procly_client::protocol::{self, DecodeError, Request, Response};
use procly_client::state_dir::StateDir;
use procly_client::{ClientError, connect, connect_or_start};
use tempfile::TempDir;

/// How long a test waits for something a process it started does. A freshly written script can take long on its
/// first exec, so this is far beyond what a fast machine needs.
const DEADLINE: Duration = Duration::from_secs(60);

/// A state directory of its own, short enough for the socket path limit of macOS.
fn state() -> (TempDir, StateDir) {
    let dir = tempfile::Builder::new()
        .prefix("pcc")
        .tempdir()
        .expect("the temporary directory can be created");
    let state = StateDir::at(dir.path());
    (dir, state)
}

/// A stand-in Daemon: accepts one connection, reads its one request line, writes `lines` and closes. Returns the
/// request line it read.
fn daemon(state: &StateDir, lines: Vec<String>) -> JoinHandle<String> {
    let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
    thread::spawn(move || answer(&listener, &lines))
}

/// Writes `lines` to the first client, and stops early when that client has closed the connection, as a client that
/// has its answer does: what is left of the script has nobody to read it.
fn answer(listener: &UnixListener, lines: &[String]) -> String {
    let (stream, _) = listener.accept().expect("the client connects");
    let mut request = String::new();
    BufReader::new(&stream)
        .read_line(&mut request)
        .expect("the client sends its request");
    for line in lines {
        match (&stream).write_all(line.as_bytes()) {
            Ok(()) => {}
            Err(error) if matches!(error.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => break,
            Err(error) => panic!("the client reads the responses: {error}"),
        }
    }
    request
}

fn line(response: Response) -> String {
    protocol::encode(response).expect("a response without a path always encodes")
}

fn progress(command: &str) -> Response {
    Response::SetupProgress {
        command: command.to_owned(),
        elapsed_ms: 10,
        log: PathBuf::from("/tmp/setup.log"),
    }
}

fn logs(output: &str) -> Response {
    Response::Logs {
        output: output.to_owned(),
        group: None,
    }
}

fn wait() -> Request {
    Request::Wait {
        job: "3f9a1c2e".to_owned(),
    }
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// An executable that records the arguments it was started with in `marker`, and does nothing else.
fn recording_exe(dir: &Path, marker: &Path) -> PathBuf {
    let exe = dir.join("fake-procly");
    // Written by this process, the executable could still be open for writing in a child that another test forks at
    // that moment, and running it would fail with "Text file busy" until that child execs. `cp` writes it in a
    // process of its own, which no test forks from.
    let source = dir.join("fake-procly.sh");
    fs::write(&source, format!("#!/bin/sh\necho \"$@\" > '{}'\n", marker.display()))
        .expect("the source of the executable can be written");
    let copied = Command::new("cp").arg(&source).arg(&exe).status().expect("cp can run");
    assert!(copied.success(), "cp writes the executable: {copied}");
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("the executable can be made executable");
    exe
}

#[test]
fn the_request_is_one_line_and_every_response_line_is_read_in_order_until_the_daemon_closes() {
    let (_dir, state) = state();
    let daemon = daemon(
        &state,
        vec![line(progress("bun install")), line(logs("a\n")), line(logs("b\n"))],
    );

    let responses: Vec<Response> = connect(&state)
        .unwrap()
        .send(&wait())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    assert_eq!(
        daemon.join().unwrap(),
        "{\"version\":27,\"request\":\"wait\",\"job\":\"3f9a1c2e\"}\n"
    );
    assert!(matches!(&responses[..], [
        Response::SetupProgress { command, .. },
        Response::Logs { output: a, .. },
        Response::Logs { output: b, .. },
    ] if command == "bun install" && a == "a\n" && b == "b\n"));
}

#[test]
fn the_answer_is_the_first_response_that_is_not_setup_progress() {
    let (_dir, state) = state();
    let daemon = daemon(
        &state,
        vec![
            line(progress("bun install")),
            line(progress("make build")),
            line(logs("done\n")),
            line(logs("never read\n")),
        ],
    );

    let mut seen = Vec::new();
    let answer = connect(&state)
        .unwrap()
        .send(&wait())
        .unwrap()
        .answer(|response| {
            if let Response::SetupProgress { command, .. } = response {
                seen.push(command.clone());
            }
        })
        .unwrap();

    daemon.join().unwrap();
    assert_eq!(seen, ["bun install", "make build"]);
    assert!(matches!(answer, Response::Logs { output, .. } if output == "done\n"));
}

#[test]
fn a_daemon_that_closes_before_answering_is_no_response() {
    let (_dir, state) = state();
    let daemon = daemon(&state, vec![line(progress("bun install"))]);

    let result = connect(&state).unwrap().send(&wait()).unwrap().answer(|_| ());

    daemon.join().unwrap();
    assert!(matches!(result, Err(ClientError::NoResponse)), "{result:?}");
}

#[test]
fn a_response_of_another_protocol_version_ends_the_stream_with_its_version() {
    let (_dir, state) = state();
    let daemon = daemon(
        &state,
        vec![
            "{\"version\":99,\"response\":\"teleported\"}\n".to_owned(),
            line(logs("never read\n")),
        ],
    );

    let mut responses = connect(&state).unwrap().send(&wait()).unwrap();

    assert!(matches!(
        responses.next(),
        Some(Err(ClientError::Decode(DecodeError::Version(99))))
    ));
    assert!(responses.next().is_none());
    daemon.join().unwrap();
}

#[test]
fn a_read_deadline_fails_the_read_of_a_daemon_that_never_answers() {
    let (_dir, state) = state();
    // Bound and never accepting: the system takes the connection and the request, nobody reads them.
    let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
    let connection = connect(&state)
        .unwrap()
        .with_read_deadline(Duration::from_millis(100))
        .unwrap();
    let (sent, received) = mpsc::channel();

    thread::spawn(move || {
        let result = connection.send(&wait()).unwrap().answer(|_| ());
        sent.send(result).expect("the test waits for the result");
    });
    let result = received.recv_timeout(DEADLINE).expect("the client gives up");

    let error = result.expect_err("a silent Daemon gives no answer");
    assert!(error.is_deadline_passed());
    assert!(
        matches!(
            &error,
            ClientError::Connection { path, source }
                if *path == state.socket()
                    && matches!(source.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
        ),
        "{error:?}"
    );
}

#[test]
fn a_read_that_passed_the_deadline_goes_on_where_it_stopped() {
    let (_dir, state) = state();
    let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
    let answer = line(logs("café\n")).into_bytes();
    // Cut inside the 2 bytes of the accented letter, which a read into a `String` would lose.
    let cut = answer
        .iter()
        .position(|byte| !byte.is_ascii())
        .expect("the answer holds a character of 2 bytes")
        + 1;
    let (go, gone) = mpsc::channel::<()>();
    let daemon = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the client connects");
        BufReader::new(&stream)
            .read_line(&mut String::new())
            .expect("the client sends its request");
        (&stream).write_all(&answer[..cut]).expect("the first half is written");
        gone.recv().expect("the client has given up once");
        (&stream).write_all(&answer[cut..]).expect("the second half is written");
    });
    let mut responses = connect(&state)
        .unwrap()
        .with_read_deadline(Duration::from_millis(100))
        .unwrap()
        .send(&wait())
        .unwrap();

    let first = responses
        .next()
        .expect("a silence is told, it is not the end of the stream");
    go.send(()).expect("the stand-in Daemon waits");
    daemon.join().unwrap();
    let second = responses.next().expect("the rest of the answer is read");

    assert!(first.is_err_and(|error| error.is_deadline_passed()));
    assert!(
        matches!(&second, Ok(Response::Logs { output, .. }) if output == "café\n"),
        "{second:?}"
    );
    assert!(responses.next().is_none());
}

#[test]
fn a_read_deadline_of_zero_is_refused() {
    let (_dir, state) = state();
    let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");

    let result = connect(&state).unwrap().with_read_deadline(Duration::ZERO);

    assert!(matches!(result, Err(ClientError::Connection { .. })), "{result:?}");
}

#[test]
fn connect_without_a_daemon_fails_and_starts_nothing() {
    let (_dir, state) = state();

    let result = connect(&state);

    assert!(matches!(result, Err(ClientError::Unreachable { ref path, .. }) if *path == state.socket()));
    assert!(!state.log().exists(), "connect must not prepare a Daemon start");
}

#[test]
fn connect_or_start_starts_the_executable_it_is_given_with_the_daemon_argument() {
    let (dir, state) = state();
    let marker = dir.path().join("started");
    let exe = recording_exe(dir.path(), &marker);
    // The stand-in binds the socket only once the call opened the log of the Daemon, which it does after finding no
    // Daemon and before starting the executable.
    let (socket, log) = (state.socket(), state.log());
    let daemon = thread::spawn(move || {
        eventually("the call to prepare a Daemon start", || log.exists());
        let listener = UnixListener::bind(socket).unwrap();
        answer(&listener, &[line(logs("ok\n"))])
    });

    let answer = connect_or_start(&state, &exe)
        .unwrap()
        .send(&wait())
        .unwrap()
        .answer(|_| ())
        .unwrap();

    daemon.join().unwrap();
    assert!(matches!(answer, Response::Logs { output, .. } if output == "ok\n"));
    eventually("the executable to record its arguments", || {
        fs::read_to_string(&marker).is_ok_and(|args| args == "daemon\n")
    });
    assert!(
        state.log().exists(),
        "the Daemon writes its output to the log of the state directory"
    );
}

#[test]
fn connect_or_start_with_a_daemon_running_starts_nothing() {
    let (dir, state) = state();
    let marker = dir.path().join("started");
    let exe = recording_exe(dir.path(), &marker);
    let daemon = daemon(&state, vec![line(logs("ok\n"))]);

    let answer = connect_or_start(&state, &exe)
        .unwrap()
        .send(&wait())
        .unwrap()
        .answer(|_| ())
        .unwrap();

    daemon.join().unwrap();
    assert!(matches!(answer, Response::Logs { .. }));
    assert!(!marker.exists(), "a running Daemon is never started again");
}

#[test]
fn connect_or_start_names_an_executable_that_cannot_start() {
    let (dir, state) = state();
    let exe = dir.path().join("missing-procly");

    let result = connect_or_start(&state, &exe);

    assert!(
        matches!(result, Err(ClientError::StartDaemon { exe: ref named, .. }) if *named == exe),
        "{result:?}"
    );
}

#[test]
fn an_error_serializes_as_its_kind_and_its_message() {
    let (_dir, state) = state();
    let error = connect(&state).expect_err("no Daemon runs here");
    assert!(matches!(error, ClientError::Unreachable { .. }));
    let json = serde_json::to_value(&error).expect("an error serializes");
    assert_eq!(json["kind"], "unreachable");
    assert_eq!(json["message"], error.to_string());

    let json = serde_json::to_value(ClientError::NoResponse).expect("an error serializes");
    assert_eq!(json["kind"], "no_response");
}

#[test]
fn closing_a_connection_ends_a_stream_whose_daemon_stays_silent() {
    let (_dir, state) = state();
    let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
    let silent = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the client connects");
        let mut request = String::new();
        BufReader::new(&stream)
            .read_line(&mut request)
            .expect("the client sends its request");
        (&stream)
            .write_all(line(logs("backlog\n")).as_bytes())
            .expect("the client reads the backlog");
        // The stand-in answers nothing more and waits for the client to let go: it reads end of file.
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut &stream, &mut rest).expect("the client closes the connection");
    });

    let mut responses = connect(&state).unwrap().send(&wait()).unwrap();
    let closer = responses.closer().expect("the connection can be closed from elsewhere");
    assert!(matches!(responses.next(), Some(Ok(Response::Logs { .. }))));
    // A reader blocked on the silent Daemon in another thread, as a followed Service that prints nothing.
    let reader = thread::spawn(move || responses.next().is_none());
    thread::sleep(Duration::from_millis(100));

    closer.close();

    assert!(reader.join().unwrap(), "the blocked reader sees the end of the stream");
    silent.join().unwrap();
}
