//! The app's one way to the Daemon: a [`DaemonClient`] sends a `Request` through `procly-client` and hands back the
//! `Response` as the Daemon wrote it. It only ever connects, it never starts a Daemon (`docs/rules/tauri.md`).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use procly_client::protocol::{DecodeError, PROTOCOL_VERSION, Request, Response};
use procly_client::state_dir::{StateDir, StateDirError};
use procly_client::{ClientError, Responses, connect};
use serde::{Serialize, Serializer};
use tokio::time::Instant;

use crate::failure::{self, AppFailureKind, PROTOCOL_MISMATCH, ProtocolMismatch};
use crate::poller::{Slowness, Source};

/// The name of the embedded `procly`, which sits beside the executable of the app.
const SIDECAR: &str = "procly";

/// How long the Daemon may say nothing before a read of a `Status` is given up. It is above the 5 s the Daemon allows
/// each of its own lookups with `lsof`, `docker ps` or `git`, which a `Status` may wait for, so that a slow answer is
/// not taken for a missing one. A `Status` just sent is waited on for 2 of these before it is told as unanswered,
/// longer for a Daemon that was slow (see [`fresh_patience`]).
const STATUS_DEADLINE: Duration = Duration::from_secs(8);

/// How long a `Status` is waited on before one more is sent beside it, in case the Daemon answers new requests and
/// never that one, as when a `docker ps` hangs under it. Short enough for the window to recover within a minute.
const FIRST_NEW_ASK_AFTER: Duration = Duration::from_secs(45);

/// The same for each request after that one. Each leaves a connection queued on a frozen Daemon, of the 128 macOS
/// holds, so they are far enough apart for hours of it.
const NEXT_NEW_ASK_AFTER: Duration = Duration::from_secs(120);

/// How often the read of an unanswered `Status` looks whether a refresh was asked.
const REFRESH_SLICE: Duration = Duration::from_millis(100);

/// The longest a `Status` just sent is waited on before it is told as unanswered, however slow the Daemon was.
const LONGEST_PATIENCE: Duration = Duration::from_secs(60);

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
    /// The `Status` the Daemon has not answered yet, which the next one waits on.
    unanswered: Arc<Mutex<Option<Unanswered>>>,
    /// Set by a refresh, so that an unanswered `Status` is asked again, also while it is being read.
    refresh: Arc<AtomicBool>,
    /// How slow the Daemon is, which says how long a `Status` just sent is waited on.
    slowness: Arc<Mutex<Slowness>>,
}

/// A `Status` the Daemon took and has not answered.
#[derive(Debug)]
struct Unanswered {
    responses: Responses,
    /// When it was sent.
    sent: Instant,
    /// When it was sent, or when a new one was last tried in its place.
    since: Instant,
    /// Whether one was tried already, after which the next waits longer.
    retried: bool,
}

impl DaemonClient {
    #[must_use]
    pub(crate) fn new(state: StateDir, procly: PathBuf) -> Self {
        Self {
            state,
            procly,
            status_deadline: STATUS_DEADLINE,
            unanswered: Arc::default(),
            refresh: Arc::default(),
            slowness: Arc::default(),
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

    /// The answer of [`DaemonClient::timed_status`] alone.
    #[cfg(test)]
    pub(crate) async fn status(&self) -> Result<Response, CommandError> {
        self.timed_status().await.0
    }

    /// Asks a `Status` the Daemon has not answered again, the read of it that runs included: a new one is sent beside
    /// it and takes its place once the Daemon takes the connection.
    pub(crate) fn stop_waiting(&self) {
        self.refresh.store(true, Ordering::SeqCst);
    }

    /// Asks for the status of every Worktree the Daemon knows, and returns with the answer how long the `Status` it
    /// answers has taken since it was sent.
    ///
    /// A Daemon that has not answered at the deadline keeps the request, and the next call waits for its answer
    /// rather than asking again: each connection given up would stay in the queue of a frozen Daemon, which refuses
    /// the next one once the queue is full. A request the Daemon may never answer is not waited on alone: after
    /// [`FIRST_NEW_ASK_AFTER`], then every [`NEXT_NEW_ASK_AFTER`], and at once after [`DaemonClient::stop_waiting`],
    /// a new one is sent and takes its place. The held one is only let go once the new one is taken, so that a refusal
    /// by a full queue still reads as a Daemon that does not answer, while a Daemon that is gone has closed the held
    /// one and reads as one that does not run.
    ///
    /// # Errors
    ///
    /// As [`DaemonClient::send`], and [`ClientError::Connection`] when the Daemon accepts the connection and says
    /// nothing for [`fresh_patience`] on a `Status` just sent, then for 1 [`STATUS_DEADLINE`] at each further call: it
    /// runs, and does not answer.
    async fn timed_status(&self) -> (Result<Response, CommandError>, Duration) {
        let (state, deadline) = (self.state.clone(), self.status_deadline);
        let (unanswered, refresh) = (Arc::clone(&self.unanswered), Arc::clone(&self.refresh));
        let slowness = Arc::clone(&self.slowness);
        // Read here and not on the blocking thread, so that the paused clock of a test counts.
        let now = Instant::now();
        tauri::async_runtime::spawn_blocking(move || {
            let called = std::time::Instant::now();
            let time = || now + called.elapsed();
            let keep = |held: Unanswered| *lock(&unanswered) = Some(held);
            let answered = |answer: &Result<Response, ClientError>, took: Duration| {
                lock(&slowness).observe(answer.as_ref().err(), took);
            };
            let ask = || -> Result<Responses, ClientError> {
                // With `all` the directory only has to exist, the answer does not depend on it.
                let request = Request::Status {
                    cwd: PathBuf::from("/"),
                    all: true,
                };
                let sent = connect(&state)?
                    .with_read_deadline(deadline.min(REFRESH_SLICE))?
                    .send(&request);
                if sent.is_ok() {
                    // What a refresh asked for before this one was sent is done.
                    refresh.store(false, Ordering::SeqCst);
                }
                sent
            };
            let held = lock(&unanswered).take();
            if let Some(mut held) = held {
                let mut answer = response_within(&mut held.responses, deadline, Some(&refresh));
                if is_still_awaited(&answer) {
                    let patience = if held.retried {
                        NEXT_NEW_ASK_AFTER
                    } else {
                        FIRST_NEW_ASK_AFTER
                    };
                    if refresh.swap(false, Ordering::SeqCst) || now.duration_since(held.since) >= patience {
                        (held.since, held.retried) = (now, true);
                        // Refused when the queue of a frozen Daemon is full: what is held is then all to wait on.
                        let sent = time();
                        if let Ok(new) = ask() {
                            (held.responses, held.sent) = (new, sent);
                            answer = response_within(&mut held.responses, deadline, None);
                        }
                    }
                }
                let took = time().duration_since(held.sent);
                if is_still_awaited(&answer) {
                    keep(held);
                    return (answer, took);
                }
                // Unless the request is gone without an answer, closed by the Daemon, this is the answer. A Daemon
                // may serve the socket now.
                if !matches!(answer, Err(ClientError::NoResponse | ClientError::Connection { .. })) {
                    answered(&answer, took);
                    return (answer, took);
                }
            }
            let sent = time();
            let patience = fresh_patience(deadline, *lock(&slowness));
            let answer = ask().and_then(|mut responses| {
                let answer = response_within(&mut responses, patience, None);
                if is_still_awaited(&answer) {
                    keep(Unanswered {
                        responses,
                        sent,
                        since: now,
                        retried: false,
                    });
                }
                answer
            });
            let took = time().duration_since(sent);
            answered(&answer, took);
            (answer, took)
        })
        .await
        .map_or_else(
            |error| (Err(CommandError::Task(error)), Duration::ZERO),
            |(answer, took)| (answer.map_err(CommandError::from), took),
        )
    }
}

fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock()
        .expect("no thread panics while it holds a lock of the client")
}

/// How long a `Status` just sent is waited on, given how slow the Daemon is: 2 deadlines, since a Daemon that is only
/// slow answers within the second one, and longer when its last 2 answers were both slower than that, up to
/// [`LONGEST_PATIENCE`].
fn fresh_patience(deadline: Duration, slowness: Slowness) -> Duration {
    (slowness.both() + deadline).clamp(2 * deadline, LONGEST_PATIENCE.max(2 * deadline))
}

/// The response on `responses` within `patience`, a `Status` has no progress to tell, so its first response is its
/// answer. It is read by slices of the deadline of the connection, so that a refresh asked meanwhile, when `refresh` is
/// given, ends the wait at once.
fn response_within(
    responses: &mut Responses,
    patience: Duration,
    refresh: Option<&AtomicBool>,
) -> Result<Response, ClientError> {
    let until = std::time::Instant::now() + patience;
    loop {
        let answer = responses.next().unwrap_or(Err(ClientError::NoResponse));
        let asked = refresh.is_some_and(|asked| asked.load(Ordering::SeqCst));
        if !is_still_awaited(&answer) || asked || std::time::Instant::now() >= until {
            return answer;
        }
    }
}

/// Whether the deadline passed before `answer` came, which the connection may still bring.
fn is_still_awaited(answer: &Result<Response, ClientError>) -> bool {
    answer.as_ref().is_err_and(ClientError::is_deadline_passed)
}

impl Source for DaemonClient {
    async fn reachable(&self) -> bool {
        let state = self.state.clone();
        // A refused connection is the answer, and a thread that broke tells nothing about the Daemon.
        tauri::async_runtime::spawn_blocking(move || connect(&state).is_ok())
            .await
            .unwrap_or(false)
    }

    async fn status(&self) -> (Result<Response, CommandError>, Duration) {
        self.timed_status().await
    }

    fn stop_waiting(&self) {
        DaemonClient::stop_waiting(self);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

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
                pinned_leases: Vec::new(),
                worktrees: vec![WorktreeStatus {
                    worktree: worktree.clone(),
                    branch: Some("main".to_owned()),
                    listed: true,
                    git_unreadable: None,
                    services: Vec::new(),
                    jobs: Vec::new(),
                    foreign: Vec::new(),
                    containers: Vec::new(),
                    stale_leases: Vec::new(),
                    moved_leases: Vec::new(),
                    leases: None,
                    ended_by_daemon_stop: None,
                }],
            }],
            jobs_outside_repositories: Vec::new(),
            unlisted_leases: Vec::new(),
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
            thread::sleep(2 * STATUS_DEADLINE + Duration::from_secs(1));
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

    /// Runs the poller of `client` on a paused clock, behind a visible window, until `enough` says so of what it
    /// published and of the time the clock then reads, counted from the first answer. Returns what it published.
    ///
    /// The waits between 2 ticks take no time, the deadlines of the socket are real ones. A visible window ticks every
    /// 10 s of this clock, as a window in front does once a `Status` takes its 8 s.
    fn polled(client: DaemonClient, enough: fn(&serde_json::Value, Duration) -> bool) -> Vec<(Duration, String)> {
        let (sent, received) = mpsc::channel();
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .expect("the runtime of the test starts");
            let published = runtime.block_on(async {
                let (_messages, inbox) = tokio::sync::mpsc::unbounded_channel();
                let (sender, mut updates) = tokio::sync::watch::channel(None);
                tokio::spawn(poller::run(client, WindowState::Visible, inbox, sender));
                let mut published: Vec<(Duration, String)> = Vec::new();
                let mut first = None;
                loop {
                    updates.changed().await.expect("the poller runs");
                    let update = updates.borrow_and_update().clone().expect("an answer was published");
                    let elapsed = first.get_or_insert_with(tokio::time::Instant::now).elapsed();
                    let answer = serde_json::to_value(&update.answer).expect("the answer serializes");
                    let kind = answer["failure"]["kind"].as_str().unwrap_or("status").to_owned();
                    published.push((elapsed, kind));
                    if enough(&answer, elapsed) {
                        return published;
                    }
                }
            });
            sent.send(published).expect("the test waits for the answers");
        });
        received.recv_timeout(4 * PATIENCE).expect("every tick ends")
    }

    #[test]
    fn a_daemon_that_answers_new_requests_but_never_the_first_is_read_again_within_a_minute() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        thread::spawn(move || {
            // Stuck for as long as the test lasts, as a request caught in a hung `docker ps`.
            let (_stuck, _) = listener.accept().expect("the poller connects");
            loop {
                let (stream, _) = listener.accept().expect("the poller connects again");
                BufReader::new(&stream)
                    .read_line(&mut String::new())
                    .expect("the request line is read");
                (&stream).write_all(answer.as_bytes()).expect("the answer is written");
            }
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);

        let published = polled(client, |answer, elapsed| {
            answer["failure"].is_null() || elapsed > Duration::from_secs(600)
        });

        let (recovered, kind) = published.last().expect("the poller published");
        assert_eq!(kind, "status", "{published:?}");
        assert!(*recovered <= Duration::from_secs(60), "{published:?}");
    }

    #[test]
    fn a_daemon_frozen_for_2_hours_reads_as_not_answering_and_keeps_room_in_its_queue() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client =
            DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(Duration::from_millis(10));

        // Never accepting: every connection the poller opens stays queued, where the end of the test counts it.
        let published = polled(client, |_, elapsed| elapsed >= Duration::from_hours(2));

        listener.set_nonblocking(true).expect("the listener can stop waiting");
        let opened = std::iter::from_fn(|| listener.accept().ok()).count();
        let other = published.iter().find(|(_, kind)| kind != "connection");
        assert_eq!(other, None, "a frozen Daemon runs, it only does not answer");
        // macOS queues 128, `kern.ipc.somaxconn`: what is left is for the CLI and the other requests of the app.
        assert!((2..=64).contains(&opened), "{opened} connections in 2 hours");
    }

    // macOS refuses a connection to a full queue, Linux makes it wait.
    #[cfg(target_os = "macos")]
    #[tokio::test(start_paused = true)]
    async fn a_frozen_daemon_whose_queue_is_full_is_still_waited_on() {
        let (_dir, state) = state();
        let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client = DaemonClient::new(state.clone(), PathBuf::from("/p/bin/procly"))
            .with_status_deadline(Duration::from_millis(10));
        client.status().await.expect_err("nobody answers");
        let queued = std::iter::from_fn(|| UnixStream::connect(state.socket()).ok())
            .take(10_000)
            .count();
        assert!(queued < 10_000, "the queue of the socket fills");

        // Long enough for the client to try a request of its own.
        tokio::time::advance(Duration::from_secs(600)).await;
        let error = client.status().await.expect_err("nobody answers");

        assert!(error.is_unanswered(), "{error}");
    }

    /// Fills the queue of the socket, which nobody accepts from, and returns the connections that fill it.
    #[cfg(target_os = "macos")]
    fn fill_queue(state: &StateDir) -> Vec<UnixStream> {
        let queued: Vec<UnixStream> = std::iter::from_fn(|| UnixStream::connect(state.socket()).ok())
            .take(10_000)
            .collect();
        assert!(queued.len() < 10_000, "the queue of the socket fills");
        queued
    }

    // macOS refuses a connection to a full queue, Linux makes it wait.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_refresh_on_a_frozen_daemon_whose_queue_is_full_keeps_saying_it_does_not_answer() {
        let (_dir, state) = state();
        // Never accepting.
        let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client = DaemonClient::new(state.clone(), PathBuf::from("/p/bin/procly"))
            .with_status_deadline(Duration::from_millis(10));
        failed_status(&client);
        let _queued = fill_queue(&state);

        client.stop_waiting();
        let refreshed = failed_status(&client);
        let following = failed_status(&client);

        assert!(refreshed.is_unanswered(), "{refreshed}");
        assert!(following.is_unanswered(), "{following}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_refresh_on_a_daemon_that_is_gone_with_a_full_queue_says_that_none_runs() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client = DaemonClient::new(state.clone(), PathBuf::from("/p/bin/procly"))
            .with_status_deadline(Duration::from_millis(10));
        failed_status(&client);
        let queued = fill_queue(&state);
        // A child another test is starting holds a copy of each descriptor until it runs its program, so the socket
        // may outlive the drop, as it does here for as long as this copy lives.
        let copy = listener.try_clone().expect("the listener is copied");
        // Gone, its socket file left behind.
        drop(listener);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(copy);
        });
        // Only the closed socket ends a connection still in its queue, so the refresh waits for that.
        let _ = (&queued[0]).read(&mut [0]);

        client.stop_waiting();
        let error = failed_status(&client);

        assert!(error.is_unreachable(), "{error}");
    }

    /// Has a `client` of a Daemon answer 2 `Status` with `first_answers`, each once it has been given up on, after a
    /// time that only the paused clock of the test counts, and far longer than a test machine could take. Returns what
    /// came of those 2, then of a third the Daemon answers after the 2 reads of a `Status` just sent.
    async fn statuses_after_2_slow_answers(first_answers: &[u8]) -> [Result<Response, CommandError>; 3] {
        let slow = Duration::from_secs(30);
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        let mut answered = Vec::new();
        for _ in 0..2 {
            client.status().await.expect_err("nobody answers yet");
            let held = accept_request(&listener);
            tokio::time::advance(slow).await;
            (&held).write_all(first_answers).expect("the answer is written");
            answered.push(client.status().await);
        }
        let daemon = thread::spawn(move || {
            let stream = accept_request(&listener);
            // Past the 2 reads: only a client that counts the slow answers still waits, for longer than they took.
            thread::sleep(SHORT * 5 / 2);
            // A client that gave up has closed the connection, which the assertions of the test report.
            let _ = (&stream).write_all(answer.as_bytes());
        });
        answered.push(client.status().await);
        daemon.join().expect("the stand-in Daemon ends");
        answered.try_into().expect("3 answers")
    }

    #[tokio::test(start_paused = true)]
    async fn a_daemon_that_was_slow_2_times_in_a_row_is_waited_on_for_as_long_before_it_is_told_as_failing() {
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");

        let [first, second, third] = statuses_after_2_slow_answers(answer.as_bytes()).await;

        assert!(first.is_ok() && second.is_ok(), "{first:?} {second:?}");
        assert!(third.is_ok(), "{third:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_the_app_cannot_read_says_as_much_of_how_slow_the_daemon_is_as_any_other() {
        let [first, second, third] = statuses_after_2_slow_answers(b"not an answer\n").await;

        let unreadable = |answer| matches!(answer, Err(CommandError::Client(ClientError::Decode(_))));
        assert!(unreadable(first) && unreadable(second));
        assert!(third.is_ok(), "{third:?}");
    }

    #[test]
    fn a_single_late_answer_leaves_a_silent_daemon_told_as_failing_as_soon_as_before() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let late = SHORT * 4;
        let (go, freeze_over) = mpsc::channel::<()>();
        let (answered, written) = mpsc::channel::<()>();
        thread::spawn(move || {
            // Fast, then frozen once, then silent.
            let first = accept_request(&listener);
            (&first).write_all(answer.as_bytes()).expect("the answer is written");
            let second = accept_request(&listener);
            freeze_over.recv().expect("the app has given up twice");
            (&second).write_all(answer.as_bytes()).expect("the answer is written");
            answered.send(()).expect("the test waits for the answer");
            // Not collected: the size `incoming` announces has no end, and the collection would panic.
            let mut silent = Vec::new();
            for stream in listener.incoming() {
                silent.push(stream);
            }
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        tauri::async_runtime::block_on(client.status()).expect("the first is answered at once");
        // The 2 reads of the Status sent, then 1 more of it, before the answer comes.
        failed_status(&client);
        failed_status(&client);
        // Far later than a deadline, so that waiting as long again would show below.
        thread::sleep(late);
        go.send(()).expect("the stand-in Daemon waits");
        written.recv_timeout(PATIENCE).expect("the stand-in Daemon answers");
        tauri::async_runtime::block_on(client.status()).expect("the late answer comes");

        let began = Instant::now();
        let error = failed_status(&client);

        assert!(began.elapsed() < late, "{:?}", began.elapsed());
        assert!(!error.is_unreachable(), "the Daemon accepted the connection: it runs");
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
    fn a_daemon_that_always_answers_after_the_deadline_is_never_published_as_failing_and_is_spaced_by_4() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let takes = SHORT * 3 / 2;
        let (asked, asks) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let (stream, _) = listener.accept().expect("the poller connects");
                asked.send(Instant::now()).expect("the test waits for the asks");
                BufReader::new(&stream)
                    .read_line(&mut String::new())
                    .expect("the request line is read");
                thread::sleep(takes);
                (&stream).write_all(answer.as_bytes()).expect("the answer is written");
            }
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);

        let poller = Poller::start(client, WindowState::Front);
        let mut updates = poller.subscribe();
        let published = [next_update(&mut updates), next_update(&mut updates)];

        for update in &published {
            assert!(
                matches!(update.answer, Answer::Response(Response::Status(_))),
                "{update:?}"
            );
        }
        let _first = asks.recv_timeout(PATIENCE).expect("the poller asked");
        let second = asks.recv_timeout(PATIENCE).expect("the poller asked again");
        let third = asks.recv_timeout(PATIENCE).expect("the poller asked a third time");
        // The second is answered after `takes` like the first, then 4 times that passes before the third.
        assert!(third - second >= takes * 5, "{:?}", third - second);
        assert!(third - second < takes * 8, "{:?}", third - second);
    }

    #[test]
    fn a_refresh_sends_a_new_status_beside_one_the_daemon_may_never_answer() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        thread::spawn(move || {
            let (_stuck, _) = listener.accept().expect("the poller connects");
            let (stream, _) = listener.accept().expect("the poller connects again");
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .expect("the request line is read");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        let poller = Poller::start(client, WindowState::Front);
        let mut updates = poller.subscribe();
        let first = next_update(&mut updates);

        // Far sooner than the client would send one on its own.
        poller.refresh();
        let second = next_update(&mut updates);

        assert!(matches!(first.answer, Answer::Failure(_)), "{first:?}");
        assert!(
            matches!(second.answer, Answer::Response(Response::Status(_))),
            "{second:?}"
        );
    }

    /// Reads `stream` as the Daemon does after the request, and says whether the client closed the connection: nothing
    /// more is ever sent on it, so a read ends only then.
    fn was_closed(mut stream: &UnixStream) -> bool {
        matches!(stream.read(&mut [0; 1]), Ok(0))
    }

    /// Accepts the next connection of the app and reads its request. A read of it is bounded from now on: macOS
    /// refuses to set the bound once the client has closed.
    fn accept_request(listener: &UnixListener) -> UnixStream {
        let (stream, _) = listener.accept().expect("the app connects");
        stream
            .set_read_timeout(Some(PATIENCE))
            .expect("the read can be bounded");
        BufReader::new(&stream)
            .read_line(&mut String::new())
            .expect("the request line is read");
        stream
    }

    #[test]
    fn a_held_status_that_is_finally_answered_leaves_its_connection_closed() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        failed_status(&client);
        let held = accept_request(&listener);
        (&held).write_all(answer.as_bytes()).expect("the answer is written");

        tauri::async_runtime::block_on(client.status()).expect("the late answer is read");

        assert!(was_closed(&held));
    }

    #[tokio::test(start_paused = true)]
    async fn a_held_status_that_a_new_one_replaces_leaves_its_connection_closed() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        client.status().await.expect_err("nobody answers");
        let replaced = accept_request(&listener);
        let daemon = thread::spawn(move || {
            let new = accept_request(&listener);
            (&new).write_all(answer.as_bytes()).expect("the answer is written");
        });

        // Long enough for the client to send a request of its own beside the held one.
        tokio::time::advance(FIRST_NEW_ASK_AFTER).await;
        client.status().await.expect("the new Status is answered");

        daemon.join().expect("the stand-in Daemon ends");
        assert!(was_closed(&replaced));
    }

    #[test]
    fn stop_waiting_ends_the_read_of_an_unanswered_status_that_runs_and_sends_a_new_one() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        thread::spawn(move || {
            let (_stuck, _) = listener.accept().expect("the app connects");
            let (stream, _) = listener.accept().expect("the app connects again");
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .expect("the request line is read");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        failed_status(&client);
        let reading = client.clone();
        let next = thread::spawn(move || tauri::async_runtime::block_on(reading.status()));
        // The read of the held Status is running, and would fail at its deadline.
        thread::sleep(SHORT / 5);

        client.stop_waiting();

        let response = next.join().expect("the status ends").expect("a new Status is answered");
        assert!(matches!(response, Response::Status(_)));
    }

    #[test]
    fn a_refresh_asked_during_a_read_does_not_wait_for_its_deadline() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let (received, new_request) = mpsc::channel();
        thread::spawn(move || {
            let _held = accept_request(&listener);
            let new = accept_request(&listener);
            received.send(()).expect("the test waits for the new request");
            (&new).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        failed_status(&client);
        // A deadline far longer than the test waits: only the refresh can end the read in time.
        let patient = client.with_status_deadline(Duration::from_hours(1));
        let reading = patient.clone();
        thread::spawn(move || tauri::async_runtime::block_on(reading.status()));
        // The held Status is taken to be read, so that the refresh is asked during its read.
        while lock(&patient.unanswered).is_some() {
            thread::sleep(Duration::from_millis(1));
        }

        patient.stop_waiting();

        new_request
            .recv_timeout(PATIENCE)
            .expect("a new Status is sent without waiting for the deadline");
    }

    #[test]
    fn a_refresh_asked_before_a_status_was_sent_does_not_send_a_second_one() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);

        client.stop_waiting();
        failed_status(&client);
        failed_status(&client);

        listener.set_nonblocking(true).expect("the listener can stop waiting");
        let opened = std::iter::from_fn(|| listener.accept().ok()).count();
        assert_eq!(opened, 1);
    }

    #[test]
    fn however_slow_the_daemon_was_a_status_just_sent_is_waited_on_for_a_minute_at_most() {
        let hour = Duration::from_secs(3_600);
        let mut slowness = Slowness::default();

        // 1 long answer alone says nothing.
        slowness.observe(None, hour);
        assert_eq!(fresh_patience(STATUS_DEADLINE, slowness), 2 * STATUS_DEADLINE);
        slowness.observe(None, hour);
        assert_eq!(fresh_patience(STATUS_DEADLINE, slowness), Duration::from_secs(60));
    }

    #[test]
    fn an_answer_that_came_late_took_since_its_status_was_sent() {
        let (_dir, state) = state();
        let listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let answer = protocol::encode(Response::Status(StatusReport::default())).expect("the answer encodes");
        let (go, resumed) = mpsc::channel::<()>();
        thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the app connects");
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .expect("the request line is read");
            resumed.recv().expect("the app has given up once");
            (&stream).write_all(answer.as_bytes()).expect("the answer is written");
        });
        let client = DaemonClient::new(state, PathBuf::from("/p/bin/procly")).with_status_deadline(SHORT);
        let (first, _) = tauri::async_runtime::block_on(Source::status(&client));
        // The wait of the poller before its next tick.
        thread::sleep(SHORT);
        go.send(()).expect("the stand-in Daemon waits");

        let (second, took) = tauri::async_runtime::block_on(Source::status(&client));

        assert!(first.is_err_and(|error| error.is_unanswered()));
        assert!(second.is_ok(), "{second:?}");
        // The 2 reads of the first call, then the wait.
        assert!(took >= 3 * SHORT, "{took:?}");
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
