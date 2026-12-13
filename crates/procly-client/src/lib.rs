//! Everything a client needs to speak to the Procly Daemon: the protocol, the framing of its socket and the state
//! directory that holds it. Shared by the `procly` CLI and the desktop app (ADR 0009), it renders nothing and knows no
//! `--json` document nor exit code.
//!
//! [`spawn`] makes the command of a process that holds none of the descriptors of the one that starts it. The client
//! starts the Daemon with it, and the Daemon every process of its own.
//!
//! The client is blocking, built on `std::os::unix::net`: an async caller runs it on a thread that may block, such as
//! one of `tokio::task::spawn_blocking`.

mod client;
pub mod protocol;
pub mod spawn;
pub mod state_dir;

pub use client::{
    ClientError, ClientFailure, ClientFailureKind, Closer, Connection, Responses, connect, connect_or_start,
};
