//! The client side of the Daemon socket: a connection carries one request, then the stream of responses to it.

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::net::Shutdown;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Serialize, Serializer};

use crate::protocol::{self, DecodeError, Request, Response};
use crate::spawn;
use crate::state_dir::{StateDir, StateDirError};

/// How long [`connect_or_start`] waits for a Daemon it just started to accept connections.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// The variables a Daemon started on demand keeps of the command that starts it, see [`daemon_environment`].
/// `SSH_AUTH_SOCK` is for a Docker engine reached over SSH.
const DAEMON_VARIABLES: [&str; 9] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "TZ",
    "SSH_AUTH_SOCK",
];

/// How the other variables it keeps start: those of Procly itself, where its directories are, the language of
/// messages, and what the `docker` and the `portless` it runs read.
const DAEMON_VARIABLE_PREFIXES: [&str; 6] = ["PROCLY_", "XDG_", "LC_", "DOCKER_", "COMPOSE_", "PORTLESS_"];

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    StateDir(#[from] StateDirError),
    #[error("cannot open the daemon log {path}")]
    OpenLog {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot start the daemon with {exe} daemon")]
    StartDaemon {
        exe: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the daemon did not answer on {path}")]
    Unreachable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("lost the connection to the daemon on {path}")]
    Connection {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot send the request, a path in it is not valid UTF-8")]
    Encode(#[source] serde_json::Error),
    #[error("the daemon closed the connection without answering")]
    NoResponse,
    #[error("unreadable answer from the daemon")]
    Decode(#[from] DecodeError),
}

/// Which [`ClientError`] a [`ClientFailure`] stands for, so that a client in another language can tell a Daemon that
/// does not run from one that answers badly without reading the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub enum ClientFailureKind {
    StateDir,
    OpenLog,
    StartDaemon,
    Unreachable,
    Connection,
    Encode,
    NoResponse,
    Decode,
}

/// A [`ClientError`] as it crosses a process boundary, such as the one between the Rust side of the desktop app and
/// its webview. The source chain stays on this side, the message is the top level one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ClientFailure {
    pub kind: ClientFailureKind,
    pub message: String,
}

impl ClientError {
    /// Whether nothing came before the read deadline of the connection, see [`Connection::with_read_deadline`]. The
    /// stream that gave this error is still open and can be read again.
    #[must_use]
    pub fn is_deadline_passed(&self) -> bool {
        matches!(
            self,
            Self::Connection { source, .. }
                if matches!(source.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
        )
    }

    /// The kind of this error, as a [`ClientFailure`] carries it.
    #[must_use]
    pub fn kind(&self) -> ClientFailureKind {
        match self {
            Self::StateDir(_) => ClientFailureKind::StateDir,
            Self::OpenLog { .. } => ClientFailureKind::OpenLog,
            Self::StartDaemon { .. } => ClientFailureKind::StartDaemon,
            Self::Unreachable { .. } => ClientFailureKind::Unreachable,
            Self::Connection { .. } => ClientFailureKind::Connection,
            Self::Encode(_) => ClientFailureKind::Encode,
            Self::NoResponse => ClientFailureKind::NoResponse,
            Self::Decode(_) => ClientFailureKind::Decode,
        }
    }
}

impl Serialize for ClientError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ClientFailure {
            kind: self.kind(),
            message: self.to_string(),
        }
        .serialize(serializer)
    }
}

/// A connection to the Daemon, ready to carry one request.
#[derive(Debug)]
pub struct Connection {
    stream: UnixStream,
    socket: PathBuf,
}

/// Connects to the Daemon if one runs, and never starts it: starting a Daemon reconciles what the previous one left,
/// and a caller that promises to change nothing cannot have that effect.
///
/// # Errors
///
/// [`ClientError::Unreachable`] when no Daemon accepts the connection.
pub fn connect(state: &StateDir) -> Result<Connection, ClientError> {
    let socket = state.socket();
    match UnixStream::connect(&socket) {
        Ok(stream) => Ok(Connection { stream, socket }),
        Err(source) => Err(ClientError::Unreachable { path: socket, source }),
    }
}

/// Connects to the Daemon, starting it first with `exe daemon` if no one answers. `exe` is the `procly` executable
/// the caller vouches for, never guessed here: the CLI passes itself, the desktop app the copy it embeds.
///
/// # Errors
///
/// When the state directory or the log of the Daemon cannot be created, when `exe` cannot be started, or when the
/// Daemon it started does not accept connections within 5 seconds.
pub fn connect_or_start(state: &StateDir, exe: &Path) -> Result<Connection, ClientError> {
    if let Ok(connection) = connect(state) {
        return Ok(connection);
    }
    start_daemon(state, exe)?;
    // Several callers may start a Daemon at once, the one holding the lock serves them all.
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match connect(state) {
            Ok(connection) => return Ok(connection),
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

impl Connection {
    /// Stops waiting when nothing comes from the Daemon for `deadline`: the read fails with
    /// [`ClientError::Connection`], and [`Responses`] stays open to be read again. A connection has no deadline unless
    /// this sets one, so that a request which legitimately waits, on a health check, a Job or a followed Output, waits
    /// as long as it takes.
    ///
    /// # Errors
    ///
    /// When the socket refuses the deadline, which a `deadline` of zero does.
    pub fn with_read_deadline(self, deadline: Duration) -> Result<Self, ClientError> {
        self.stream
            .set_read_timeout(Some(deadline))
            .map_err(|source| ClientError::Connection {
                path: self.socket.clone(),
                source,
            })?;
        Ok(self)
    }

    /// Sends `request`, the one request of this connection, and returns the stream of responses to it.
    ///
    /// # Errors
    ///
    /// When `request` cannot be encoded or the connection breaks while it is written.
    pub fn send(self, request: &Request) -> Result<Responses, ClientError> {
        let line = protocol::encode(request).map_err(ClientError::Encode)?;
        (&self.stream)
            .write_all(line.as_bytes())
            .map_err(|source| ClientError::Connection {
                path: self.socket.clone(),
                source,
            })?;
        Ok(Responses {
            reader: BufReader::new(self.stream),
            socket: self.socket,
            line: Vec::new(),
            ended: false,
        })
    }
}

/// The responses of the Daemon to one request, one per line, in the order it sent them. The stream ends when the
/// Daemon closes the connection, or after the first error other than a read deadline that passed: the next read then
/// goes on where that one stopped. Dropping it closes the connection.
#[derive(Debug)]
pub struct Responses {
    reader: BufReader<UnixStream>,
    socket: PathBuf,
    /// The start of a line whose end has not come yet.
    line: Vec<u8>,
    ended: bool,
}

/// A handle that closes the connection of a [`Responses`] from another thread, which ends the stream even while a
/// reader waits on a Daemon that says nothing. It is how a caller cancels a followed request.
#[derive(Debug)]
pub struct Closer {
    stream: UnixStream,
}

impl Closer {
    /// Closes both halves of the connection. The reader blocked on it sees the end of the stream, and the Daemon sees
    /// its client gone. Closing a connection already closed does nothing.
    pub fn close(&self) {
        // A connection the Daemon already closed has nothing left to shut down.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Responses {
    /// A handle that closes this connection from another thread.
    ///
    /// # Errors
    ///
    /// When the socket cannot be duplicated.
    pub fn closer(&self) -> io::Result<Closer> {
        Ok(Closer {
            stream: self.reader.get_ref().try_clone()?,
        })
    }

    /// Returns the answer, the first response that is not a [`Response::SetupProgress`], handing each one sent ahead
    /// of it to `on_progress`.
    ///
    /// # Errors
    ///
    /// [`ClientError::NoResponse`] when the Daemon closes the connection before answering, and any error of the
    /// stream.
    pub fn answer(self, mut on_progress: impl FnMut(&Response)) -> Result<Response, ClientError> {
        for response in self {
            let response = response?;
            if matches!(response, Response::SetupProgress { .. }) {
                on_progress(&response);
            } else {
                return Ok(response);
            }
        }
        Err(ClientError::NoResponse)
    }

    fn read(&mut self) -> Option<Result<Response, ClientError>> {
        // Into bytes and not into a `String`: what was read before an error stays, even cut inside a character.
        let line = self.reader.read_until(b'\n', &mut self.line).and_then(|_| {
            String::from_utf8(std::mem::take(&mut self.line))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        });
        match line {
            Ok(line) if line.is_empty() => None,
            Ok(line) => Some(protocol::decode(&line).map_err(ClientError::from)),
            Err(source) => Some(Err(ClientError::Connection {
                path: self.socket.clone(),
                source,
            })),
        }
    }
}

impl Iterator for Responses {
    type Item = Result<Response, ClientError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return None;
        }
        let next = self.read();
        self.ended = match &next {
            Some(Ok(_)) => false,
            Some(Err(error)) => !error.is_deadline_passed(),
            None => true,
        };
        next
    }
}

/// What a Daemon started on demand keeps of `variables`, the environment of the command that starts it.
///
/// The Daemon serves every session and outlives the one that happened to start it, so it must carry nothing of that
/// session: some tools mark the processes of a session with a variable and kill whatever carries it when the session
/// ends, as Orca does with `ORCA_PROVIDER_TREE`, and the Daemon then took every Service down with it (#304). What is
/// kept is listed rather than what is removed, since each tool names its mark its own way. Services and Jobs lose
/// nothing, they run in the environment their request carries.
fn daemon_environment(
    variables: impl Iterator<Item = (OsString, OsString)>,
) -> impl Iterator<Item = (OsString, OsString)> {
    variables.filter(|(name, _)| {
        DAEMON_VARIABLES.iter().any(|kept| name == OsStr::new(kept))
            || DAEMON_VARIABLE_PREFIXES
                .iter()
                .any(|prefix| name.as_bytes().starts_with(prefix.as_bytes()))
    })
}

fn start_daemon(state: &StateDir, exe: &Path) -> Result<(), ClientError> {
    state.create()?;
    let open_error = |source| ClientError::OpenLog {
        path: state.log(),
        source,
    };
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.log())
        .map_err(open_error)?;
    let log_err = log.try_clone().map_err(open_error)?;

    // The Daemon must not inherit the stdout and stderr of the caller, nor any other descriptor the caller was left: it
    // outlives the caller, and whoever reads one of them until end of file would hang on it. It detaches into its own
    // session, and init reaps it once the caller has exited, which is why the child handle is not waited for.
    spawn::command(exe)
        .arg("daemon")
        .current_dir("/")
        .env_clear()
        .envs(daemon_environment(std::env::vars_os()))
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log_err)
        .spawn()
        .map_err(|source| ClientError::StartDaemon {
            exe: exe.to_path_buf(),
            source,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn a_request_that_waits_is_read_with_no_deadline() {
        let dir = tempfile::Builder::new()
            .prefix("pcd")
            .tempdir()
            .expect("the temporary directory can be created");
        let state = StateDir::at(dir.path());
        let _listener = UnixListener::bind(state.socket()).expect("the stand-in Daemon binds the socket");
        let cwd = PathBuf::from("/p/work/acme/web");
        // `up` waiting on health, `run` and `wait` on a Job, and a followed Output.
        let waiting = [
            Request::Up {
                service: None,
                cwd: cwd.clone(),
                env: Vec::new(),
                gitignore: false,
            },
            Request::Run {
                command: "make build".to_owned(),
                cwd: cwd.clone(),
                env: Vec::new(),
                timeout_ms: 600_000,
            },
            Request::Wait {
                job: "3f9a1c2e".to_owned(),
            },
            Request::Logs {
                name: "api".to_owned(),
                cwd,
                env: Vec::new(),
                follow: true,
            },
        ];

        for request in waiting {
            let responses = connect(&state)
                .expect("the socket takes the connection")
                .send(&request)
                .expect("the request is sent");

            let deadline = responses
                .reader
                .get_ref()
                .read_timeout()
                .expect("the socket tells its deadline");
            assert_eq!(deadline, None, "{request:?}");
        }
    }
}
