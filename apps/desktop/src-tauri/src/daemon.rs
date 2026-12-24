//! The app's one way to the Daemon: a [`DaemonClient`] sends a `Request` through `procly-client` and hands back the
//! `Response` as the Daemon wrote it. It only ever connects, it never starts a Daemon (`docs/rules/tauri.md`).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use procly_client::protocol::{DecodeError, PROTOCOL_VERSION, Request, Response};
use procly_client::state_dir::{StateDir, StateDirError};
use procly_client::{ClientError, Responses, connect};
use serde::{Serialize, Serializer};

use crate::failure::{self, AppFailureKind, PROTOCOL_MISMATCH, ProtocolMismatch};
use crate::poller::Source;

/// The name of the embedded `procly`, which sits beside the executable of the app.
const SIDECAR: &str = "procly";

/// How long the Daemon may say nothing before a `Status` is given up. It is above the 5 s the Daemon allows each of
/// its own lookups with `lsof` or `docker ps`, which a `Status` may wait for, so that a slow answer is not taken for
/// a missing one.
const STATUS_DEADLINE: Duration = Duration::from_secs(8);

/// Where the embedded `procly` is, given the executable of the app: beside it, `Procly.app/Contents/MacOS/procly` in
/// a bundle, `target/<profile>/procly` when the app runs from the workspace. Never looked up on the `PATH`.
pub(crate) fn sidecar_beside(app: &Path) -> PathBuf {
    app.with_file_name(SIDECAR)
}

/// What the app cannot do before its window opens.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SetupError {
    #[error(transparent)]
    State(#[from] StateDirError),
    #[error("cannot locate the executable of the app")]
    Executable(#[source] io::Error),
}

/// What a Tauri command fails with. It reaches the webview as a rejected promise holding a `ClientFailure`, an
/// [`AppFailure`](crate::failure::AppFailure) when the thread that talks to the Daemon broke, the embedded `procly`
/// cannot run, `procly daemon stop` failed or `procly doctor` gave no document, or a [`ProtocolMismatch`] when the
/// Daemon speaks another protocol version.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CommandError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("the thread talking to the Daemon stopped: {0}")]
    Task(#[source] tauri::Error),
    #[error("cannot run the embedded procly at {path}")]
    Sidecar {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// `procly daemon stop` failed, `message` is what it wrote on its standard error.
    #[error("{message}")]
    Stop { message: String },
    /// `procly doctor` could not give its document, `message` says why.
    #[error("{message}")]
    Doctor { message: String },
}

impl CommandError {
    /// Whether no Daemon accepted the connection, as opposed to one that answered badly.
    pub(crate) fn is_unreachable(&self) -> bool {
        matches!(self, Self::Client(ClientError::Unreachable { .. }))
    }

    /// Whether the Daemon took the request and had not answered it at the read deadline.
    pub(crate) fn is_unanswered(&self) -> bool {
        matches!(self, Self::Client(error) if error.is_deadline_passed())
    }
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let kind = match self {
            Self::Client(ClientError::Decode(DecodeError::Version(daemon))) => {
                return ProtocolMismatch {
                    kind: PROTOCOL_MISMATCH,
                    message: self.to_string(),
                    daemon_protocol: *daemon,
                    app_protocol: PROTOCOL_VERSION,
                }
                .serialize(serializer);
            }
            Self::Client(error) => return error.serialize(serializer),
            Self::Task(_) => AppFailureKind::Task,
            Self::Sidecar { .. } => AppFailureKind::Sidecar,
            Self::Stop { .. } => AppFailureKind::DaemonStop,
            Self::Doctor { .. } => AppFailureKind::Doctor,
        };
        failure::serialize(kind, self, serializer)
    }
}

/// The connection point of the app to the Daemon, managed by Tauri and shared by every command.
#[derive(Debug, Clone)]
pub(crate) struct DaemonClient {
    state: StateDir,
    /// The `procly` the app embeds, which it passes to every CLI command and to `connect_or_start`.
    procly: PathBuf,
    /// The read deadline of a `Status`, the one request of the app that has one.
    status_deadline: Duration,
    /// The `Status` the Daemon has not answered yet, which the next one waits on instead of asking again.
    unanswered: Arc<Mutex<Option<Responses>>>,
}

impl DaemonClient {
    #[must_use]
    pub(crate) fn new(state: StateDir, procly: PathBuf) -> Self {
        Self {
            state,
            procly,
            status_deadline: STATUS_DEADLINE,
            unanswered: Arc::default(),
        }
    }

    /// The client of the Daemon whose state directory the CLI would use, `$PROCLY_STATE_DIR` first, and of the
    /// `procly` beside the executable of the app.
    ///
    /// # Errors
    ///
    /// When no state directory can be resolved from the environment, or the executable of the app is unknown.
    pub(crate) fn resolve() -> Result<Self, SetupError> {
        let app = std::env::current_exe().map_err(SetupError::Executable)?;
        Ok(Self::new(StateDir::resolve()?, sidecar_beside(&app)))
    }

    /// The same client with another read deadline on `Status`, so that a test does not wait for the real one.
    #[cfg(test)]
    pub(crate) fn with_status_deadline(self, deadline: Duration) -> Self {
        Self {
            status_deadline: deadline,
            ..self
        }
    }

    pub(crate) fn state(&self) -> &StateDir {
        &self.state
    }

    /// The embedded `procly`.
    pub(crate) fn procly(&self) -> &Path {
        &self.procly
    }

    /// Sends `request` to the Daemon that runs and returns its answer unchanged, however long it takes: a restart
    /// waits on a health check.
    ///
    /// # Errors
    ///
    /// [`ClientError::Unreachable`] when no Daemon runs, which this never changes by starting one.
    pub(crate) async fn send(&self, request: Request) -> Result<Response, CommandError> {
        let state = self.state.clone();
        tauri::async_runtime::spawn_blocking(move || connect(&state)?.send(&request)?.answer(|_| {}))
            .await
            .map_err(CommandError::Task)?
            .map_err(CommandError::from)
    }

    /// Asks for the status of every Worktree the Daemon knows.
    ///
    /// A Daemon that has not answered at the deadline keeps the request, and the next call waits for its answer
    /// without asking again: each connection given up would stay in the queue of a frozen Daemon, which refuses the
    /// next one once the queue is full and then reads like a Daemon that does not run.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::send`], and [`ClientError::Connection`] when the Daemon accepts the connection and says
    /// nothing for [`STATUS_DEADLINE`]: it runs, and does not answer.
    pub(crate) async fn status(&self) -> Result<Response, CommandError> {
        let (state, deadline) = (self.state.clone(), self.status_deadline);
        let unanswered = Arc::clone(&self.unanswered);
        tauri::async_runtime::spawn_blocking(move || {
            let held = unanswered_status(&unanswered).take();
            if let Some(held) = held {
                match read_status(held, &unanswered) {
                    // The Daemon that held the request is gone without answering, another may serve the socket now.
                    Err(error @ (ClientError::NoResponse | ClientError::Connection { .. }))
                        if !error.is_deadline_passed() => {}
                    answer => return answer,
                }
            }
            // With `all` the directory only has to exist, the answer does not depend on it.
            let request = Request::Status {
                cwd: PathBuf::from("/"),
                all: true,
            };
            let asked = connect(&state)?.with_read_deadline(deadline)?.send(&request)?;
            read_status(asked, &unanswered)
        })
        .await
        .map_err(CommandError::Task)?
        .map_err(CommandError::from)
    }
}

/// The slot of the `Status` the Daemon has not answered yet.
fn unanswered_status(slot: &Mutex<Option<Responses>>) -> MutexGuard<'_, Option<Responses>> {
    slot.lock()
        .expect("no thread panics while it holds the unanswered Status")
}

/// The answer to the `Status` sent on `responses`, which `unanswered` keeps when the deadline passes first. A `Status`
/// has no progress to tell, so its first response is its answer.
fn read_status(mut responses: Responses, unanswered: &Mutex<Option<Responses>>) -> Result<Response, ClientError> {
    let answer = responses.next().unwrap_or(Err(ClientError::NoResponse));
    if answer.as_ref().is_err_and(ClientError::is_deadline_passed) {
        *unanswered_status(unanswered) = Some(responses);
    }
    answer
}

impl Source for DaemonClient {
    async fn reachable(&self) -> bool {
        let state = self.state.clone();
        // A refused connection is the answer, and a thread that broke tells nothing about the Daemon.
        tauri::async_runtime::spawn_blocking(move || connect(&state).is_ok())
            .await
            .unwrap_or(false)
    }

    async fn status(&self) -> Result<Response, CommandError> {
        DaemonClient::status(self).await
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;
    use std::thread;

    use procly_client::protocol::{self, RepositoryStatus, StatusReport, Worktree, WorktreeStatus};

    use super::*;
    use crate::follow::{self, Follower};
    use crate::glyph::{Glyph, GlyphTracker};
    use crate::poller::{self, Answer, Poller, Update, WindowState};

    /// A state directory of its own, short enough for the socket path limit of macOS.
    fn state() -> (tempfile::TempDir, StateDir) {
        let dir = tempfile::Builder::new()
            .prefix("pdk")
            .tempdir()
            .expect("the temporary directory can be created");
        let state = StateDir::at(dir.path());
        (dir, state)
    }

    #[test]
    fn the_answer_of_a_running_daemon_comes_back_unchanged() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let worktree = Worktree {
            path: PathBuf::from("/p/work/acme/web"),
            slug: "web".to_owned(),
            main: true,
        };
        let report = StatusReport {
            repositories: vec![RepositoryStatus {
                git_common_dir: PathBuf::from("/p/work/acme/web/.git"),
                worktrees: vec![WorktreeStatus {
                    worktree: worktree.clone(),
                    branch: Some("main".to_owned()),
                    listed: true,
                    services: Vec::new(),
                    jobs: Vec::new(),
                    foreign: Vec::new(),
                    containers: Vec::new(),
                    leases: None,
                }],
            }],
            jobs_outside_repositories: Vec::new(),
        };
        let answer = protocol::encode(Response::Status(report)).expect("the answer encodes");
        let daemon = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the app connects");
            let mut request = String::new();
            BufReader::new(&stream)
                .read_line(&mut request)
                .expect("the request line is read");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
            request
        });

        let response =
            tauri::async_runtime::block_on(DaemonClient::new(state, PathBuf::from("/p/bin/procly")).status())
                .expect("a running Daemon answers");

        let Response::Status(report) = response else {
            panic!("the answer of a Status request is a status");
        };
        assert_eq!(report.repositories[0].worktrees[0].worktree, worktree);
        let request = daemon.join().expect("the stand-in Daemon ends");
        assert!(request.contains(r#""request":"status""#), "{request}");
        assert!(request.contains(r#""all":true"#), "{request}");
    }

    /// How long the `Status` of a test client waits, so that a test of a silent Daemon ends quickly. A stand-in that
    /// does answer has this long to do it, which a loaded machine needs.
    const SHORT: Duration = Duration::from_secs(1);

    /// How long a test waits for what has to happen, far beyond what a loaded machine needs.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// The failure of a `Status` of `client`, which the test waits for no longer than [`PATIENCE`].
    fn failed_status(client: &DaemonClient) -> CommandError {
        let client = client.clone();
        let (sent, received) = mpsc::channel();
        thread::spawn(move || {
            let result = tauri::async_runtime::block_on(client.status());
            sent.send(result).expect("the test waits for the result");
        });
        received
            .recv_timeout(PATIENCE)
            .expect("the status gives up on a silent Daemon")
            .expect_err("a silent Daemon gave no status")
    }

    #[test]
    fn a_daemon_that_accepts_and_never_answers_fails_the_status_as_a_lost_connection() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        // The client the app builds, with its real deadline.
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly"));
        // Held to the end of the test: the connection stays open and nothing is ever written on it.
        let held = thread::spawn(move || listener.accept().expect("the app connects"));

        let error = failed_status(&client);
        let _held = held.join().expect("the stand-in Daemon ends");

        assert!(!error.is_unreachable(), "the Daemon accepted the connection: it runs");
        let json = serde_json::to_value(&error).expect("the error serializes");
        assert_eq!(json["kind"], "connection");
    }

    /// A stand-in Daemon that reads one request, says nothing for longer than a `Status` may, then writes `response`.
    fn daemon_that_answers_late(state: &StateDir, response: Response) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(response).expect("the answer encodes");
        thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the app connects");
            let mut request = String::new();
            BufReader::new(&stream)
                .read_line(&mut request)
                .expect("the request line is read");
            thread::sleep(STATUS_DEADLINE + Duration::from_secs(1));
            // A client that gave up has closed the connection, which the assertions of the test report.
            let _ = (&stream).write_all(answer.as_bytes());
        })
    }

    /// The real deadline and no test one, so that it holds whichever way a deadline would reach these 2 requests. They
    /// wait side by side, the test lasts one silence.
    #[test]
    fn a_restart_and_a_followed_output_silent_for_longer_than_a_status_may_be_are_still_awaited() {
        let (_restart_dir, restarting) = state();
        let (_follow_dir, following) = state();
        let daemons = [
            daemon_that_answers_late(&restarting, Response::LogsEnded),
            daemon_that_answers_late(&following, Response::LogsEnded),
        ];
        let follow = thread::spawn(move || {
            let follower = Follower::new();
            assert!(follower.begin(1));
            let request = Request::Logs {
                name: "api".to_owned(),
                cwd: PathBuf::from("/p/work/acme/web"),
                env: Vec::new(),
                follow: true,
            };
            let mut forwarded = Vec::new();
            follow::stream(&following, &follower, 1, &request, |response| {
                forwarded.push(response);
                true
            })
            .map(|()| forwarded)
        });
        let client = DaemonClient::new(restarting, PathBuf::from("/p/bin/procly"));
        let request = Request::Restart {
            service: "api".to_owned(),
            cwd: PathBuf::from("/p/work/acme/web"),
        };

        let restarted = tauri::async_runtime::block_on(client.send(request)).expect("the late answer is awaited");
        let forwarded = follow
            .join()
            .expect("the follow ends")
            .expect("the follow outlives the silence");

        assert!(matches!(restarted, Response::LogsEnded));
        assert!(matches!(&forwarded[..], [Response::LogsEnded]), "{forwarded:?}");
        for daemon in daemons {
            daemon.join().expect("the stand-in Daemon ends");
        }
    }

    #[test]
    fn a_silent_daemon_turns_the_tray_to_the_outline_at_the_second_status_only() {
        let (_dir, state) = state();
        // Bound and never accepting: the system takes the connection, as for a Daemon stopped by a signal.
        let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        let mut tracker = GlyphTracker::launched();
        tracker.observe(&Answer::Response(Response::Status(StatusReport::default())), false);
        let silent = || Answer::Failure(failed_status(&client));

        assert_eq!(tracker.observe(&silent(), true), Glyph::NeedsYou);
        assert_eq!(tracker.observe(&silent(), true), Glyph::Outline);
    }

    /// The next answer the poller publishes.
    fn next_update(updates: &mut tokio::sync::watch::Receiver<Option<Arc<Update>>>) -> Arc<Update> {
        tauri::async_runtime::block_on(async {
            tokio::time::timeout(PATIENCE, updates.changed())
                .await
                .expect("the poller publishes in time")
                .expect("the poller runs");
        });
        updates.borrow_and_update().clone().expect("an answer was published")
    }

    #[test]
    fn a_frozen_daemon_holds_one_connection_of_the_poller_however_many_times_it_asks() {
        // More than the connections macOS queues on a socket nobody accepts, `kern.ipc.somaxconn`.
        const TICKS: usize = 150;
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client =
            DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(Duration::from_millis(10));
        let (sent, received) = mpsc::channel();
        thread::spawn(move || {
            // The paused clock skips the waits between 2 ticks, the deadline of the socket is a real one.
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .expect("the runtime of the test starts");
            let failures = runtime.block_on(async {
                let (_messages, inbox) = tokio::sync::mpsc::unbounded_channel();
                let (sender, mut updates) = tokio::sync::watch::channel(None);
                tokio::spawn(poller::run(client, WindowState::Front, inbox, sender));
                let mut failures = Vec::new();
                while failures.len() < TICKS {
                    updates.changed().await.expect("the poller runs");
                    let update = updates.borrow_and_update().clone().expect("an answer was published");
                    failures.push(serde_json::to_value(&update.answer).expect("the answer serializes"));
                }
                failures
            });
            sent.send(failures).expect("the test waits for the failures");
        });
        // Accepts once and never answers: what else the poller opens stays queued, where the end of the test counts it.
        let _held = listener.accept().expect("the poller connects");

        let failures = received.recv_timeout(PATIENCE).expect("every tick ends");
        listener.set_nonblocking(true).expect("the listener can stop waiting");
        let queued = std::iter::from_fn(|| listener.accept().ok()).count();

        assert_eq!(queued, 0, "one connection for {TICKS} ticks");
        let other = failures.iter().find(|answer| answer["failure"]["kind"] != "connection");
        assert_eq!(other, None, "a frozen Daemon runs, it only does not answer");
    }

    #[test]
    fn a_status_held_on_a_daemon_that_is_gone_is_asked_again_at_once() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let (go, gone) = mpsc::channel::<()>();
        let daemon = thread::spawn(move || {
            let (silent, _) = listener.accept().expect("the app connects");
            gone.recv().expect("the app has given up once");
            // Gone without a word, as a Daemon forced to quit, while another one serves the socket.
            drop(silent);
            let (stream, _) = listener.accept().expect("the app connects again");
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .expect("the request line is read");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        failed_status(&client);
        go.send(()).expect("the stand-in Daemon waits");

        let response = tauri::async_runtime::block_on(client.status()).expect("the new Daemon answers");

        assert!(matches!(response, Response::Status(_)));
        daemon.join().expect("the stand-in Daemon ends");
    }

    #[test]
    fn the_poller_gets_the_status_again_once_a_silent_daemon_answers() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let (go, resumed) = mpsc::channel::<()>();
        let daemon = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the poller connects");
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .expect("the request line is read");
            resumed.recv().expect("the poller has given up once");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);

        let poller = Poller::start(client, WindowState::Front);
        let mut updates = poller.subscribe();
        let first = next_update(&mut updates);
        go.send(()).expect("the stand-in Daemon waits");
        let second = next_update(&mut updates);

        assert!(
            matches!(
                &first.answer,
                Answer::Failure(CommandError::Client(ClientError::Connection { .. }))
            ),
            "{first:?}"
        );
        assert!(
            matches!(&second.answer, Answer::Response(Response::Status(_))),
            "{second:?}"
        );
        daemon.join().expect("the stand-in Daemon ends");
    }

    #[test]
    fn without_a_daemon_the_command_fails_as_unreachable_and_starts_nothing() {
        let (dir, state) = state();

        let error = tauri::async_runtime::block_on(DaemonClient::new(state, PathBuf::from("/p/bin/procly")).status())
            .expect_err("no Daemon runs here");

        let json = serde_json::to_value(&error).expect("the error serializes");
        assert_eq!(json["kind"], "unreachable");
        // Starting a Daemon would leave its socket, lock, pid and log behind.
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .expect("the directory is readable")
            .collect();
        assert!(left.is_empty(), "nothing is created in the state directory: {left:?}");
    }

    #[test]
    fn the_embedded_procly_is_the_file_beside_the_executable_of_the_app() {
        assert_eq!(
            sidecar_beside(Path::new("/Applications/Procly.app/Contents/MacOS/procly-desktop")),
            Path::new("/Applications/Procly.app/Contents/MacOS/procly"),
        );
    }

    #[test]
    fn a_daemon_of_another_protocol_version_reaches_the_window_with_both_versions() {
        let error = CommandError::Client(ClientError::Decode(DecodeError::Version(PROTOCOL_VERSION - 1)));

        let json = serde_json::to_value(&error).expect("the error serializes");

        assert_eq!(json["kind"], "protocol_mismatch");
        assert_eq!(json["daemon_protocol"], PROTOCOL_VERSION - 1);
        assert_eq!(json["app_protocol"], PROTOCOL_VERSION);
        assert!(json["message"].as_str().is_some_and(|message| !message.is_empty()));
    }

    #[test]
    fn an_unreadable_answer_stays_a_decode_failure() {
        let malformed = serde_json::from_str::<u32>("{").expect_err("the text is not JSON");
        let error = CommandError::Client(ClientError::Decode(DecodeError::Malformed(malformed)));

        let json = serde_json::to_value(&error).expect("the error serializes");

        assert_eq!(json["kind"], "decode");
        assert!(json.get("daemon_protocol").is_none());
    }
}
