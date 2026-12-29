//! Leases: the port each Port name of each Service gets in each Worktree, or for each Pinned branch (ADR 0006).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::TcpSocket;

use super::clock::Clock;
use super::compose::shell_word;
use super::doctor::occupant_text;
use super::foreign;
use super::store::{self, StoreError};
use crate::config::PortConfig;
use crate::ports::Range;
use crate::protocol::{KeptBecause, KeptLease, LeaseHeld, Occupant, StaleLease};
use crate::topology::Topology;

/// The version of the format of the Lease document, bumped when a field changes meaning or disappears.
///
/// Version 2 binds the Lease of a Pinned branch to `branch` instead of `worktree`, and records `last_used_ms`.
const DOCUMENT_VERSION: u32 = 2;

/// How long 1 request waits at most, all its grants together, for the ports they prefer when those cannot be bound and
/// nothing answers on them. A process that is being started holds a copy of every socket of the Daemon until it runs its
/// program, the socket a port was last looked at with included, which takes a few milliseconds.
const SETTLE: Duration = Duration::from_millis(500);
/// How long after one look such a port is looked at again.
const SETTLE_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, thiserror::Error)]
pub(crate) enum LeaseError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(
        "no port of the Range {range} is free for Port name {port_name} of service {service}, widen settings.port_range"
    )]
    RangeExhausted {
        service: String,
        port_name: String,
        range: Range,
    },
    #[error(
        "the declared port {declared} of Port name {port_name} of service {service} is held by {what}, so its Lease \
         stays on port {current}: {free}, then run this command again",
        what = .holder.what(),
        free = .holder.free(*.declared, .worktree)
    )]
    DeclaredPortHeld {
        service: String,
        port_name: String,
        declared: u16,
        current: u16,
        /// The Main worktree the Lease is bound to.
        worktree: PathBuf,
        holder: Box<Holder>,
    },
}

/// The fix of a refused move that stops nothing outside Procly: releasing the Leases of the Main worktree `worktree`,
/// so that the next start draws a port again, falling back to the Pool or the Range while the declared port is held.
fn release_main(worktree: &Path) -> String {
    format!(
        "release the Leases of the Main worktree with `cd {} && procly worktree release`, which stops its services, \
         so that the next start takes another port",
        shell_word(&worktree.to_string_lossy())
    )
}

/// What holds the declared port a Lease of the Main worktree cannot move to.
#[derive(Debug)]
pub(crate) enum Holder {
    /// Another Lease.
    Lease {
        key: LeaseKey,
        /// Whether it is bound to the same Worktree as the Lease that cannot move.
        here: bool,
        /// Whether its Service runs.
        running: bool,
        /// Whether the port is its own declared port too.
        declares: bool,
    },
    /// Something Procly holds no Lease for, as the Daemon names it with the command that stops it, `None` when nothing
    /// answers on the port.
    Process(Option<(Occupant, Option<String>)>),
}

impl Holder {
    /// What holds the port, as the error names it.
    fn what(&self) -> String {
        match self {
            Self::Lease {
                key,
                here: true,
                declares: true,
                ..
            } => {
                format!("the Lease of service {}, which declares it too", key.service)
            }
            Self::Lease {
                key,
                here: true,
                running: true,
                ..
            } => {
                format!("the Lease of service {}, which runs on it", key.service)
            }
            Self::Lease { key, here: true, .. } => format!("the Lease of service {}", key.service),
            Self::Lease { key, .. } => match &key.scope {
                Scope::Worktree(worktree) => {
                    format!(
                        "the Lease of service {} of the Worktree {}",
                        key.service,
                        worktree.display()
                    )
                }
                Scope::Branch(branch) => format!("the Lease of service {} of the Pinned branch {branch}", key.service),
            },
            Self::Process(Some((occupant, _))) => occupant_text(occupant),
            Self::Process(None) => "something that does not answer on it".to_owned(),
        }
    }

    /// How to free the port, as the error tells it, `worktree` being the Main worktree of the Lease that cannot move.
    /// Releasing the Leases of the Main worktree comes first wherever it helps, before any command that stops
    /// something Procly did not start.
    fn free(&self, port: u16, worktree: &Path) -> String {
        let release = release_main(worktree);
        match self {
            Self::Lease {
                here: true,
                declares: true,
                ..
            } => format!("declare another port for one of the 2 services in procly.toml, or {release}"),
            Self::Lease { key, here: true, .. } => format!("stop it with `procly down {}`", shell_word(&key.service)),
            Self::Lease { key, .. } => match &key.scope {
                Scope::Worktree(other) => format!(
                    "release it with `cd {} && procly worktree release`",
                    shell_word(&other.to_string_lossy())
                ),
                Scope::Branch(_) => format!(
                    "{release}, or declare another port in procly.toml, the Lease of a Pinned branch is never released"
                ),
            },
            Self::Process(Some((_, Some(stop)))) => format!("{release}, or stop it with `{stop}`"),
            Self::Process(Some((Occupant::Unknown { find, .. }, None))) => {
                format!("{release}, or find it with `{find}`")
            }
            // A process found on the port listens there, it never frees the port by itself.
            Self::Process(Some((_, None))) => {
                format!("{release}, or find it with `lsof -nP -iTCP:{port} -sTCP:LISTEN`")
            }
            Self::Process(None) => format!(
                "a port a Service released a moment ago frees itself within a minute, and `procly up` can be run \
                 again then. Otherwise something holds it without answering: {release}, or find it with \
                 `lsof -nP -iTCP:{port}`"
            ),
        }
    }
}

/// What a Lease is bound to within its Repository: the Worktree, or the branch for a Pinned branch, so that the
/// Lease survives the Worktree being removed and recreated.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scope {
    /// The root of the Worktree, for a branch that is not pinned, so that 2 Worktrees never share a Lease.
    Worktree(PathBuf),
    /// The name of the Pinned branch, so that whichever Worktree checks it out gets its Leases.
    Branch(String),
}

/// What a Lease binds: one Port name of one Service in one Worktree, or one Pinned branch, of one Repository.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct LeaseKey {
    /// The common git directory identifying the Repository.
    pub(super) repository: PathBuf,
    #[serde(flatten)]
    pub(super) scope: Scope,
    pub(super) service: String,
    pub(super) port_name: String,
}

/// A granted port, and when a Service last used it, read on [`Clock::since_epoch`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Granted {
    port: u16,
    /// Compared with `settings.lease_expiry` to drop a Lease no Service used for that long.
    last_used: Duration,
    /// For a Lease of the Main worktree, the declared port it was granted under, so that a declaration that changed is
    /// told from a declared port that was taken at the first grant. `None` for any other Lease, and for a Lease
    /// stored before the declaration was.
    declared: Option<u16>,
    /// The declared ports before the changes the Lease followed, the oldest first, without the one it follows now. A
    /// compose file that still publishes one of them is then told about the change.
    declared_before: Vec<u16>,
}

type Table = BTreeMap<LeaseKey, Granted>;

/// One Lease as the document stores it.
#[derive(Debug, Serialize, Deserialize)]
struct Lease {
    #[serde(flatten)]
    key: LeaseKey,
    port: u16,
    /// Milliseconds since the Unix epoch, absent from a document of version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_used_ms: Option<u64>,
    /// The declared port a Lease of the Main worktree was granted under. Absent from a document written before it was
    /// stored, and ignored by a procly that does not know it, so the version of the document stays the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    declared: Option<u16>,
    /// The declared ports before the changes the Lease followed. Optional and ignored as `declared` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    declared_before: Vec<u16>,
}

/// The document holding every Lease.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct LeaseDocument {
    leases: Vec<Lease>,
}

impl store::Stored for LeaseDocument {
    const VERSION: u32 = DOCUMENT_VERSION;
}

/// A Lease bound to a Worktree rather than to a Pinned branch, as `procly gc` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeLease {
    /// The common git directory identifying the Repository.
    pub(crate) repository: PathBuf,
    /// The root of the Worktree.
    pub(crate) worktree: PathBuf,
    pub(crate) service: String,
    pub(crate) port_name: String,
    pub(crate) port: u16,
}

/// A Lease of the Main worktree that is not on its declared port because that port changed since it was granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutdatedLease {
    pub(crate) lease: StaleLease,
    /// The declared port it was granted under, which its own port differs from when that one was a fallback.
    pub(crate) declared_before: u16,
}

/// Every Lease the Daemon granted, across all Repositories, so that no 2 of them share a port. They persist in a
/// document of the state directory, so they survive restarts of the Daemon.
#[derive(Debug)]
pub(crate) struct Leases {
    path: PathBuf,
    clock: Clock,
    /// Read from the document on the first request, so that an unreadable document fails that request, naming the
    /// file, instead of keeping the Daemon from starting. `None` until then.
    table: Mutex<Option<Table>>,
}

/// What a Service asks Leases for.
#[derive(Debug)]
pub(crate) struct LeaseRequest<'a> {
    pub(crate) topology: &'a Topology,
    pub(crate) service: &'a str,
    /// The declared port and the Pool of each Port name of the Service.
    pub(crate) ports: &'a BTreeMap<String, PortConfig>,
    pub(crate) range: Range,
    /// Every port the configuration declares, which the Range skips.
    pub(crate) declared: &'a BTreeSet<u16>,
    /// The declared port of each Service and Port name of the configuration, so that the Lease of a stopped Service
    /// that is no longer on its own declared port yields it to the Service that declares it now.
    pub(crate) declarations: &'a BTreeMap<(String, String), u16>,
    /// The Pinned branch the Worktree is on, `None` when its branch is not pinned.
    pub(crate) pinned: Option<PinnedBranch<'a>>,
    /// How long a Lease no Service used is kept, Pinned branches aside.
    pub(crate) expiry: Duration,
    /// The Services that run, whose Leases are in use and never expire.
    pub(crate) running: Running<'a>,
    /// For a Compose service, how far its container, counted as running, holds its Leases in place. `None` for any other
    /// Service, whose Leases stay while it runs.
    pub(crate) hold: Option<ReadHold<'a>>,
    /// Which Leases of the Main worktree the declarations of the request may move. A Lease they may not stays on its
    /// port, whatever runs, and yields it to no other.
    pub(crate) may_move: MayMove<'a>,
    /// Keeps a Lease already granted as it is, even where a freed preferred port would take it back. For a request
    /// that does not start the Service, as the Service may run on that Lease right now. A Lease of the Main worktree
    /// follows its declaration instead whenever its Service does not run, whatever the request.
    pub(crate) keep: bool,
    /// For a Compose service, whether a preferred port that is not free is held by its own container started outside
    /// Procly, so that the Lease is the port Adoption then finds the container on.
    pub(crate) claimed: Option<Claimed<'a>>,
    /// What is left to wait of the request the Leases are granted for.
    pub(crate) budget: &'a WaitBudget,
}

/// How long the grants of 1 request may still wait, in all, for a port they prefer that cannot be bound and that
/// nothing answers on: [`SETTLE`] when the request begins. It counts the time spent waiting and no other, so that the
/// health check of a Service leaves it whole for the Services started after it.
#[derive(Debug)]
pub(crate) struct WaitBudget(Mutex<Duration>);

impl Default for WaitBudget {
    fn default() -> Self {
        Self(Mutex::new(SETTLE))
    }
}

impl WaitBudget {
    fn left(&self) -> Duration {
        *self.lock()
    }

    fn spend(&self, waited: Duration) {
        let mut left = self.lock();
        *left = left.saturating_sub(waited);
    }

    fn lock(&self) -> MutexGuard<'_, Duration> {
        self.0
            .lock()
            .expect("the mutex of a wait budget is never poisoned, no code panics while holding it")
    }
}

/// Reads the Worktree root and the name of every running Service. Read again at each look at the ports, under the lock
/// of the Leases, so that a Service started during a wait keeps the Lease it runs on. It must therefore never ask for
/// the Leases itself.
#[derive(Clone, Copy)]
pub(crate) struct Running<'a>(pub(crate) &'a dyn Fn() -> BTreeSet<(PathBuf, String)>);

impl fmt::Debug for Running<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Running(..)")
    }
}

/// How far a container counted as running holds its Leases in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// A Worktree needs it, or it is being started: they stay.
    Needed,
    /// It runs with no Worktree needing it, as in its Grace period: they follow a declared port that changed.
    LetGo,
    /// It stopped from outside Procly, and no other Worktree than the one asking needs it: they are those of a stopped
    /// Service.
    Stopped,
}

/// Reads the [`Hold`] of the container of the Service, asked only when a Lease is not on its declared port, since it may
/// run `docker`. Read as [`Running`] is, under the lock of the Leases, so it must never ask for the Leases itself.
#[derive(Clone, Copy)]
pub(crate) struct ReadHold<'a>(pub(crate) &'a dyn Fn() -> Hold);

impl fmt::Debug for ReadHold<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReadHold(..)")
    }
}

/// Tells whether the declarations of a request may move the Lease of a Service and a Port name of the Main worktree. Those
/// of another Worktree may not when the Main worktree itself does not declare it.
#[derive(Clone, Copy)]
pub(crate) struct MayMove<'a>(pub(crate) &'a dyn Fn(&str, &str) -> bool);

impl fmt::Debug for MayMove<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MayMove(..)")
    }
}

/// Tells whether the container of the Service itself holds a port. Asked about the preferred port only, since each
/// question runs `docker`.
#[derive(Clone, Copy)]
pub(crate) struct Claimed<'a>(pub(crate) &'a dyn Fn(u16) -> bool);

impl fmt::Debug for Claimed<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Claimed(..)")
    }
}

/// The Pinned branch a Worktree is on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PinnedBranch<'a> {
    pub(crate) name: &'a str,
    /// The explicit port of some Port names of the Service.
    pub(crate) ports: Option<&'a BTreeMap<String, u16>>,
}

impl Leases {
    /// The Leases stored in the document at `path`, whose use is dated on `clock`.
    pub(crate) fn new(path: PathBuf, clock: Clock) -> Self {
        Self {
            path,
            clock,
            table: Mutex::new(None),
        }
    }

    /// The leased port of each Port name of the Service, granting the Leases it lacks and storing them before it
    /// returns. Leases of the Repository that expired are dropped first, so that their ports return to the Range.
    /// Each grant dates the Leases it hands out, so the document is rewritten on every start of a Service. Blocking: it reads and writes the document, and binds the candidate ports to check that nothing else holds
    /// them.
    ///
    /// A Lease of the Main worktree whose Service does not run follows its declared port, and the Lease of a stopped
    /// Service that is no longer on its own declared port yields that port to it, which the Daemon logs. When the
    /// declaration changed and its port is held otherwise, a grant for a start fails naming what holds it, rather
    /// than keep the old port.
    pub(crate) fn grant(&self, request: &LeaseRequest<'_>) -> Result<BTreeMap<String, u16>, LeaseError> {
        // Named once the table is let go of, since asking Docker and `lsof` takes a while.
        name_holder(self.grant_looking(request, is_free, foreign::answers_within))
    }

    /// A copy of the Leases to grant on without storing anything, so that a request about to stop or start several
    /// Services tells beforehand whether a start would be refused. The ports of the Leases that the Services `stopping`
    /// of `worktree` hold count as free, as the request stops them first, whatever their tree still listens on.
    /// Blocking: it reads the document on the first request.
    pub(crate) fn rehearsal(&self, worktree: &Path, stopping: &[String]) -> Result<Rehearsal, StoreError> {
        let table = self.with_table(Clone::clone)?;
        let freed = table
            .iter()
            .filter(|(key, _)| {
                matches!(&key.scope, Scope::Worktree(path) if path == worktree) && stopping.contains(&key.service)
            })
            .map(|(_, granted)| granted.port)
            .collect();
        Ok(Rehearsal {
            table,
            now: self.clock.since_epoch(),
            freed,
        })
    }

    /// [`Leases::grant`], a process holding a declared port left unnamed, where `is_free` tells whether nothing outside
    /// Procly holds a port and `answers` whether something accepts connections on it, within a bound.
    fn grant_looking(
        &self,
        request: &LeaseRequest<'_>,
        is_free: impl Fn(u16) -> bool,
        answers: impl Fn(u16, Duration) -> bool,
    ) -> Result<BTreeMap<String, u16>, LeaseError> {
        let now = self.clock.since_epoch();
        let (granted, yielded) = settle(request.budget, |settling| {
            // Held for 1 attempt, so that every other request reads the Leases between 2 of them.
            let mut table = self
                .table
                .lock()
                .expect("the lease table mutex is never poisoned, no code panics while holding it");
            let table = match &mut *table {
                Some(table) => table,
                None => match self.read(now) {
                    Ok(read) => table.insert(read),
                    Err(error) => return Some(Err(error.into())),
                },
            };
            // Granted on a copy, so that a Lease the document failed to store is not handed out.
            let attempted = attempt(table, request, now, &is_free, &answers, settling)?;
            Some(attempted.and_then(|attempted| {
                if attempted.table != *table {
                    self.write(&attempted.table)?;
                    *table = attempted.table;
                }
                Ok((attempted.granted, attempted.yielded))
            }))
        })?;
        for Yielded { from, port, to } in yielded {
            eprintln!(
                "lease {}.{} of {} yielded its port {port} to {}.{}, which declares it, as its service is stopped and \
                 no longer declares that port",
                from.service,
                from.port_name,
                scope_text(&from.scope),
                to.service,
                to.port_name,
            );
        }
        Ok(granted)
    }

    /// Drops the Leases of the Repository `repository` that no Service used for `expiry`, as a grant does first, for an
    /// `up` that may grant none. The document is written only when a Lease was dropped. Blocking: it reads the document
    /// on the first request.
    pub(crate) fn sweep(&self, repository: &Path, expiry: Duration, running: Running<'_>) -> Result<(), StoreError> {
        let now = self.clock.since_epoch();
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(now)?),
        };
        let mut swept = table.clone();
        expire(&mut swept, repository, expiry, &(running.0)(), now);
        if swept.len() != table.len() {
            self.write(&swept)?;
            *table = swept;
        }
        Ok(())
    }

    /// Dates the Leases of the Service `service` of `worktree` as used now, for a Service that just ended. Leases of
    /// a Pinned branch are left alone, they never expire. Blocking: it reads the document on the first request and writes
    /// it.
    pub(crate) fn touch(&self, worktree: &Path, service: &str) -> Result<(), StoreError> {
        let now = self.clock.since_epoch();
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        // Not read yet when a previous Daemon started the Service and this one was asked for no Lease since.
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(now)?),
        };
        let mut touched = table.clone();
        for (key, granted) in &mut touched {
            if matches!(&key.scope, Scope::Worktree(path) if path == worktree) && key.service == service {
                granted.last_used = now;
            }
        }
        if touched != *table {
            self.write(&touched)?;
            *table = touched;
        }
        Ok(())
    }

    /// Every Lease bound to a Worktree, those of Pinned branches left out, in the order of the document. Blocking: it
    /// reads the document on the first request.
    pub(crate) fn bound_to_worktrees(&self) -> Result<Vec<WorktreeLease>, StoreError> {
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(self.clock.since_epoch())?),
        };
        Ok(table
            .iter()
            .filter_map(|(key, granted)| match &key.scope {
                Scope::Worktree(worktree) => Some(WorktreeLease {
                    repository: key.repository.clone(),
                    worktree: worktree.clone(),
                    service: key.service.clone(),
                    port_name: key.port_name.clone(),
                    port: granted.port,
                }),
                Scope::Branch(_) => None,
            })
            .collect())
    }

    /// Every Lease with its port, those of Pinned branches included, in the order of the document. Blocking: it reads
    /// the document on the first request.
    pub(super) fn all(&self) -> Result<Vec<(LeaseKey, u16)>, StoreError> {
        self.with_table(|table| table.iter().map(|(key, granted)| (key.clone(), granted.port)).collect())
    }

    /// What binds the Lease on `port` in the Repository `repository`, `None` when no Lease holds it. A port is held by
    /// one Lease at most. Blocking: it reads the document on the first request.
    pub(super) fn bound_to(&self, repository: &Path, port: u16) -> Result<Option<LeaseKey>, StoreError> {
        self.with_table(|table| {
            table
                .iter()
                .find(|(key, granted)| key.repository == repository && granted.port == port)
                .map(|(key, _)| key.clone())
        })
    }

    /// What binds the Lease on each of `ports`, whatever the Repository, `None` when no Lease holds one of them.
    /// Blocking: it reads the document on the first request.
    pub(super) fn bound_to_all(&self, ports: &[u16]) -> Result<Option<Vec<LeaseKey>>, StoreError> {
        self.with_table(|table| {
            ports
                .iter()
                .map(|port| {
                    table
                        .iter()
                        .find(|(_, granted)| granted.port == *port)
                        .map(|(key, _)| key.clone())
                })
                .collect()
        })
    }

    /// The Leases `request` would keep, by Port name, as they are granted now: nothing is granted, dated nor stored,
    /// and a Port name without a Lease is left out. Blocking: it reads the document on the first request.
    pub(crate) fn granted(&self, request: &LeaseRequest<'_>) -> Result<BTreeMap<String, u16>, StoreError> {
        let scope = scope_of(request);
        self.with_table(|table| {
            request
                .ports
                .keys()
                .filter_map(|port_name| {
                    let key = LeaseKey {
                        repository: request.topology.git_common_dir.clone(),
                        scope: scope.clone(),
                        service: request.service.to_owned(),
                        port_name: port_name.clone(),
                    };
                    table.get(&key).map(|granted| (port_name.clone(), granted.port))
                })
                .collect()
        })
    }

    /// Whether the Lease `key` is granted `port` right now. Blocking: it reads the document on the first request.
    pub(super) fn holds(&self, key: &LeaseKey, port: u16) -> Result<bool, StoreError> {
        self.with_table(|table| table.get(key).map(|granted| granted.port) == Some(port))
    }

    /// The Leases of `services` in the Main worktree of `topology` whose port differs from the declared port
    /// `declarations` gives their Port name, in the order of the document. Blocking: it reads the document on the first
    /// request.
    pub(crate) fn stale(
        &self,
        topology: &Topology,
        services: &[String],
        declarations: &BTreeMap<(String, String), u16>,
    ) -> Result<Vec<StaleLease>, StoreError> {
        let scope = Scope::Worktree(topology.worktree.path.clone());
        self.with_table(|table| {
            table
                .iter()
                .filter(|(key, _)| {
                    key.repository == topology.git_common_dir && key.scope == scope && services.contains(&key.service)
                })
                .filter_map(|(key, granted)| {
                    let declared = *declarations.get(&(key.service.clone(), key.port_name.clone()))?;
                    (declared != granted.port).then(|| StaleLease {
                        service: key.service.clone(),
                        port_name: key.port_name.clone(),
                        port: granted.port,
                        declared,
                    })
                })
                .collect()
        })
    }

    /// The Leases of the Service `service` bound to the Main worktree `main` of the Repository `repository` that are not
    /// on their declared port because it changed since they were granted, `ports` being what the Service declares now. A
    /// Lease on a fallback port under the same declaration is not one of them. Blocking: it reads the document on the
    /// first request.
    pub(super) fn outdated(
        &self,
        repository: &Path,
        main: &Path,
        service: &str,
        ports: &BTreeMap<String, PortConfig>,
    ) -> Result<Vec<OutdatedLease>, StoreError> {
        self.with_table(|table| {
            of_service(table, repository, main, service)
                .filter_map(|(port_name, granted)| {
                    let declared = ports.get(port_name)?.port;
                    let before = granted.declared.filter(|&before| before != declared)?;
                    (granted.port != declared).then(|| OutdatedLease {
                        declared_before: before,
                        lease: StaleLease {
                            service: service.to_owned(),
                            port_name: port_name.to_owned(),
                            port: granted.port,
                            declared,
                        },
                    })
                })
                .collect()
        })
    }

    /// The declared ports before the changes each Lease of the Service `service` bound to the Main worktree `main` of the
    /// Repository `repository` followed, the oldest first, by Port name, a Lease that followed none left out. Blocking:
    /// it reads the document on the first request.
    pub(super) fn declared_before(
        &self,
        repository: &Path,
        main: &Path,
        service: &str,
    ) -> Result<BTreeMap<String, Vec<u16>>, StoreError> {
        self.with_table(|table| {
            of_service(table, repository, main, service)
                .filter(|(_, granted)| !granted.declared_before.is_empty())
                .map(|(port_name, granted)| (port_name.to_owned(), granted.declared_before.clone()))
                .collect()
        })
    }

    /// The Leases the Worktree `worktree` of the Repository `repository` holds, in the order of the document: those bound
    /// to it, and those of the Pinned branch `branch` when it is set. Blocking: it reads the document on the first
    /// request.
    pub(super) fn held_by(
        &self,
        repository: &Path,
        worktree: &Path,
        branch: Option<&str>,
    ) -> Result<Vec<LeaseHeld>, StoreError> {
        self.with_table(|table| {
            table
                .iter()
                .filter(|(key, _)| {
                    key.repository == repository
                        && match &key.scope {
                            Scope::Worktree(path) => path == worktree,
                            Scope::Branch(pinned) => Some(pinned.as_str()) == branch,
                        }
                })
                .map(|(key, granted)| lease_held(key, granted))
                .collect()
        })
    }

    /// The Leases bound to a Pinned branch of the Repository `repository`, in the order of the document. Blocking: it
    /// reads the document on the first request.
    pub(super) fn pinned(&self, repository: &Path) -> Result<Vec<LeaseHeld>, StoreError> {
        self.with_table(|table| {
            table
                .iter()
                .filter(|(key, _)| key.repository == repository && matches!(key.scope, Scope::Branch(_)))
                .map(|(key, granted)| lease_held(key, granted))
                .collect()
        })
    }

    /// Runs `read` on the Leases, reading the document first if no request did.
    fn with_table<T>(&self, read: impl FnOnce(&Table) -> T) -> Result<T, StoreError> {
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(self.clock.since_epoch())?),
        };
        Ok(read(table))
    }

    /// Releases `lease`, so that its port returns to the Range, and stores the Leases left before it returns. A Lease
    /// granted another port since it was read is left as it is. Blocking: it writes the document.
    pub(crate) fn release(&self, lease: &WorktreeLease) -> Result<(), StoreError> {
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(self.clock.since_epoch())?),
        };
        let key = LeaseKey {
            repository: lease.repository.clone(),
            scope: Scope::Worktree(lease.worktree.clone()),
            service: lease.service.clone(),
            port_name: lease.port_name.clone(),
        };
        if table.get(&key).map(|granted| granted.port) != Some(lease.port) {
            return Ok(());
        }
        let mut released = table.clone();
        released.remove(&key);
        self.write(&released)?;
        *table = released;
        Ok(())
    }

    /// Releases the Leases of `worktree` in the Repository `repository`, so that any Worktree can be granted their
    /// ports at once, and returns them with the Leases it kept: those of the Pinned branch `branch` the Worktree is
    /// on, and those a Service of `running` still uses, such as a container that serves other Worktrees. Blocking:
    /// it reads and writes the document.
    pub(crate) fn release_worktree(
        &self,
        repository: &Path,
        worktree: &Path,
        branch: Option<&str>,
        running: &BTreeSet<(PathBuf, String)>,
    ) -> Result<(Vec<LeaseHeld>, Vec<KeptLease>), StoreError> {
        let now = self.clock.since_epoch();
        let mut table = self
            .table
            .lock()
            .expect("the lease table mutex is never poisoned, no code panics while holding it");
        let table = match &mut *table {
            Some(table) => table,
            None => table.insert(self.read(now)?),
        };
        // Released on a copy, so that a Lease the document still holds is not reported as released.
        let mut released_table = table.clone();
        let released = release_in(&mut released_table, repository, worktree, branch, running);
        if released_table != *table {
            self.write(&released_table)?;
            *table = released_table;
        }
        Ok(released)
    }

    /// What [`Leases::release_worktree`] would return for the same arguments, without releasing any Lease: the
    /// release is computed on a copy that is dropped. Blocking: it reads the document on the first request.
    pub(crate) fn would_release_worktree(
        &self,
        repository: &Path,
        worktree: &Path,
        branch: Option<&str>,
        running: &BTreeSet<(PathBuf, String)>,
    ) -> Result<(Vec<LeaseHeld>, Vec<KeptLease>), StoreError> {
        self.with_table(|table| release_in(&mut table.clone(), repository, worktree, branch, running))
    }

    /// Reads the document, a Lease of a document of version 1 counting as used at `now`.
    fn read(&self, now: Duration) -> Result<Table, StoreError> {
        let document = store::load::<LeaseDocument>(&self.path, DOCUMENT_VERSION)?;
        Ok(document
            .map(|document| {
                document
                    .leases
                    .into_iter()
                    .map(|lease| {
                        let last_used = lease.last_used_ms.map_or(now, Duration::from_millis);
                        (
                            lease.key,
                            Granted {
                                port: lease.port,
                                last_used,
                                declared: lease.declared,
                                declared_before: lease.declared_before,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn write(&self, table: &Table) -> Result<(), StoreError> {
        let leases = table
            .iter()
            .map(|(key, granted)| Lease {
                key: key.clone(),
                port: granted.port,
                // Saturated, a reading past year 500 million is no date anyway.
                last_used_ms: Some(u64::try_from(granted.last_used.as_millis()).unwrap_or(u64::MAX)),
                declared: granted.declared,
                declared_before: granted.declared_before.clone(),
            })
            .collect();
        store::save(&self.path, DOCUMENT_VERSION, &LeaseDocument { leases })
    }
}

/// Drops the Leases of the Repository `repository` that no Service used for `expiry`, after marking the Leases of the
/// Services of `running` as used at `now`. A Lease of a Pinned branch never expires.
///
/// Leases of other Repositories are left to their own settings, they expire on the next grant or `up` from them.
fn expire(
    table: &mut Table,
    repository: &Path,
    expiry: Duration,
    running: &BTreeSet<(PathBuf, String)>,
    now: Duration,
) {
    for (key, granted) in table.iter_mut() {
        if let Scope::Worktree(worktree) = &key.scope
            && key.repository == *repository
            && running.contains(&(worktree.clone(), key.service.clone()))
        {
            granted.last_used = now;
        }
    }
    table.retain(|key, granted| {
        key.repository != *repository
            || matches!(key.scope, Scope::Branch(_))
            || now.saturating_sub(granted.last_used) < expiry
    });
}

/// The Leases of the Service `service` bound to the Worktree `worktree` of the Repository `repository`, by Port name.
fn of_service<'a>(
    table: &'a Table,
    repository: &'a Path,
    worktree: &'a Path,
    service: &'a str,
) -> impl Iterator<Item = (&'a str, &'a Granted)> {
    table.iter().filter_map(move |(key, granted)| {
        let bound = key.repository == repository
            && key.service == service
            && matches!(&key.scope, Scope::Worktree(path) if path == worktree);
        bound.then_some((key.port_name.as_str(), granted))
    })
}

/// The Lease of `key` as the protocol reports it.
fn lease_held(key: &LeaseKey, granted: &Granted) -> LeaseHeld {
    LeaseHeld {
        service: key.service.clone(),
        port_name: key.port_name.clone(),
        port: granted.port,
    }
}

/// Drops the Leases of `worktree` in the Repository `repository` from `table`, apart from those a Service of `running`
/// uses, and returns them, then the Leases kept: those still used, and those of the Pinned branch `branch`.
fn release_in(
    table: &mut Table,
    repository: &Path,
    worktree: &Path,
    branch: Option<&str>,
    running: &BTreeSet<(PathBuf, String)>,
) -> (Vec<LeaseHeld>, Vec<KeptLease>) {
    let (mut released, mut kept) = (Vec::new(), Vec::new());
    table.retain(|key, granted| {
        if key.repository != repository {
            return true;
        }
        match &key.scope {
            Scope::Worktree(path) if path == worktree => {
                if running.contains(&(path.clone(), key.service.clone())) {
                    kept.push(KeptLease {
                        lease: lease_held(key, granted),
                        reason: KeptBecause::ContainerRunning,
                    });
                    return true;
                }
                released.push(lease_held(key, granted));
                false
            }
            Scope::Branch(pinned) if Some(pinned.as_str()) == branch => {
                kept.push(KeptLease {
                    lease: lease_held(key, granted),
                    reason: KeptBecause::PinnedBranch { branch: pinned.clone() },
                });
                true
            }
            Scope::Worktree(_) | Scope::Branch(_) => true,
        }
    });
    (released, kept)
}

/// Grants made on a copy of the Leases, in turn, and never stored, see [`Leases::rehearsal`].
#[derive(Debug)]
pub(crate) struct Rehearsal {
    table: Table,
    now: Duration,
    /// The ports of the Leases of the Services the request stops before it starts any.
    freed: BTreeSet<u16>,
}

impl Rehearsal {
    /// What [`Leases::grant`] would grant for `request` after the grants rehearsed before it. Blocking: it binds the
    /// candidate ports to check that nothing else holds them.
    pub(crate) fn grant(&mut self, request: &LeaseRequest<'_>) -> Result<BTreeMap<String, u16>, LeaseError> {
        name_holder(self.grant_looking(request, is_free, foreign::answers_within))
    }

    /// [`Rehearsal::grant`], a process holding a declared port left unnamed, looking at the ports as
    /// [`Leases::grant_looking`] does. The Leases are left as they were on an error.
    fn grant_looking(
        &mut self,
        request: &LeaseRequest<'_>,
        is_free: impl Fn(u16) -> bool,
        answers: impl Fn(u16, Duration) -> bool,
    ) -> Result<BTreeMap<String, u16>, LeaseError> {
        let is_free = |port: u16| self.freed.contains(&port) || is_free(port);
        let attempted = settle(request.budget, |settling| {
            attempt(&self.table, request, self.now, is_free, &answers, settling)
        })?;
        self.table = attempted.table;
        Ok(attempted.granted)
    }
}

/// The attempts at 1 grant, made again while a port it prefers is silent: it cannot be bound and nothing answers on it.
/// It may be a connection left in `TIME_WAIT`, a socket bound without listening, or the copy of a socket the Daemon
/// closed, for the instant a process it starts takes to run its program.
#[derive(Debug)]
struct Settling<'a> {
    budget: &'a WaitBudget,
    /// When this grant began to look at the first port it found silent, which it waits since.
    since: Cell<Option<Instant>>,
    /// The ports it found silent. Only a bind is tried on them after that: telling that nothing answers takes 200 ms on
    /// macOS, under the lock of the Leases.
    found_silent: RefCell<BTreeSet<u16>>,
    /// Whether this attempt took a silent port for a free one, so that its outcome does not count.
    silent: Cell<bool>,
}

impl Settling<'_> {
    /// How long this grant has waited.
    fn waited(&self) -> Duration {
        self.since.get().map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// How long this grant may still wait.
    fn left(&self) -> Duration {
        self.budget.left().saturating_sub(self.waited())
    }

    /// Whether the preferred port `port` counts as free in this attempt. A silent one does as long as the attempt can be
    /// made again, so that nothing further is looked up for it, such as the container that may hold it. Once the request
    /// has no time left to wait, a port that cannot be bound is held, whether or not something answers on it.
    fn is_free(&self, port: u16, is_free: impl Fn(u16) -> bool, answers: impl Fn(u16, Duration) -> bool) -> bool {
        if is_free(port) {
            return true;
        }
        let (began, left) = (Instant::now(), self.left());
        if left.is_zero() {
            return false;
        }
        let mut found_silent = self.found_silent.borrow_mut();
        if !found_silent.contains(&port) {
            if answers(port, left) {
                return false;
            }
            found_silent.insert(port);
        }
        self.since.set(self.since.get().or(Some(began)));
        self.silent.set(true);
        true
    }
}

/// Makes `attempt`, which returns `None` when it took a silent port for a free one, until its outcome counts, waiting
/// between 2 attempts. What it waited is taken from `budget`. Blocking.
fn settle<T>(budget: &WaitBudget, mut attempt: impl FnMut(&Settling<'_>) -> Option<T>) -> T {
    let settling = Settling {
        budget,
        since: Cell::default(),
        found_silent: RefCell::default(),
        silent: Cell::default(),
    };
    loop {
        if let Some(outcome) = attempt(&settling) {
            budget.spend(settling.waited());
            return outcome;
        }
        settling.silent.set(false);
        std::thread::sleep(SETTLE_POLL.min(settling.left()));
    }
}

/// What an attempt at a grant came to.
struct Attempted {
    /// The Leases with the grant made.
    table: Table,
    /// The Lease of each Port name of the request.
    granted: BTreeMap<String, u16>,
    yielded: Vec<Yielded>,
}

/// Attempts the grant of `request` on a copy of `table`, once the Leases that expired are dropped from it, with the
/// Services that run now. `None` when it took a silent port for a free one, see [`Settling`].
fn attempt(
    table: &Table,
    request: &LeaseRequest<'_>,
    now: Duration,
    is_free: impl Fn(u16) -> bool,
    answers: impl Fn(u16, Duration) -> bool,
    settling: &Settling<'_>,
) -> Option<Result<Attempted, LeaseError>> {
    let mut running = (request.running.0)();
    let mut table = table.clone();
    let repository = &request.topology.git_common_dir;
    expire(&mut table, repository, request.expiry, &running, now);
    if follows_while_counted(&table, request) {
        running.remove(&(request.topology.worktree.path.clone(), request.service.to_owned()));
    }
    let preferred_is_free = |port| settling.is_free(port, &is_free, &answers);
    let granted = grant_in(&mut table, request, &running, now, &is_free, preferred_is_free);
    (!settling.silent.get()).then(|| {
        granted.map(|(granted, yielded)| Attempted {
            table,
            granted,
            yielded,
        })
    })
}

/// Whether the Leases of `request` follow their declared ports although their container counts as running: it stopped, or
/// one of these ports changed and no Worktree needs it. Without a change nothing moves under a container that runs, a
/// fallback port included.
fn follows_while_counted(table: &Table, request: &LeaseRequest<'_>) -> bool {
    let Topology {
        git_common_dir,
        worktree,
    } = request.topology;
    let Some(hold) = request.hold.filter(|_| worktree.main && request.pinned.is_none()) else {
        return false;
    };
    let (mut elsewhere, mut changed) = (false, false);
    for (port_name, granted) in of_service(table, git_common_dir, &worktree.path, request.service) {
        if let Some(declared) = request.ports.get(port_name)
            && declared.port != granted.port
            && (request.may_move.0)(request.service, port_name)
        {
            elsewhere = true;
            changed |= declaration_changed(Some(granted), declared.port);
        }
    }
    elsewhere
        && match (hold.0)() {
            Hold::Needed => false,
            Hold::LetGo => changed,
            Hold::Stopped => true,
        }
}

/// Names the process holding the declared port of a refused move, which a grant leaves unnamed. Blocking: it asks
/// Docker and `lsof`.
fn name_holder(mut granted: Result<BTreeMap<String, u16>, LeaseError>) -> Result<BTreeMap<String, u16>, LeaseError> {
    if let Err(LeaseError::DeclaredPortHeld { declared, holder, .. }) = &mut granted
        && matches!(**holder, Holder::Process(None))
    {
        **holder = Holder::Process(foreign::occupant(*declared, None));
    }
    granted
}

/// A Lease of a stopped Service that gave its port up to the Service that declares it now.
#[derive(Debug, PartialEq, Eq)]
struct Yielded {
    from: LeaseKey,
    port: u16,
    to: LeaseKey,
}

/// What a Lease is bound to, as the Daemon log tells it.
fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::Worktree(worktree) => worktree.display().to_string(),
        Scope::Branch(branch) => format!("the Pinned branch {branch}"),
    }
}

/// Whether the Lease `other`, granted `granted`, yields its port to the Lease `key` of `request`: in the Main worktree,
/// the Lease of a stopped Service of the same Worktree that its own declaration no longer gives that port, when the
/// request may move it.
fn yields(
    request: &LeaseRequest<'_>,
    running: &BTreeSet<(PathBuf, String)>,
    key: &LeaseKey,
    other: &LeaseKey,
    granted: &Granted,
) -> bool {
    request.pinned.is_none()
        && request.topology.worktree.main
        && other.repository == key.repository
        && other.scope == key.scope
        && !running.contains(&(request.topology.worktree.path.clone(), other.service.clone()))
        && (request.may_move.0)(&other.service, &other.port_name)
        && request
            .declarations
            .get(&(other.service.clone(), other.port_name.clone()))
            != Some(&granted.port)
}

/// What holds the declared port the Lease `key` of `request` cannot move to: `holder`, the other Lease on it, unless
/// that Lease yields it, or else a process, named later.
fn holder_of(
    request: &LeaseRequest<'_>,
    running: &BTreeSet<(PathBuf, String)>,
    key: &LeaseKey,
    holder: Option<(LeaseKey, Granted)>,
) -> Holder {
    let Some((other, granted)) = holder else {
        return Holder::Process(None);
    };
    // A Lease that would yield the port is not what keeps it, a process listening on it is.
    if yields(request, running, key, &other, &granted) {
        return Holder::Process(None);
    }
    Holder::Lease {
        here: other.repository == key.repository && other.scope == key.scope,
        running: matches!(&other.scope, Scope::Worktree(path)
            if running.contains(&(path.clone(), other.service.clone()))),
        declares: request
            .declarations
            .get(&(other.service.clone(), other.port_name.clone()))
            == Some(&granted.port),
        key: other,
    }
}

/// Whether the Lease `previous` was granted under another declaration than `declared`. A Lease stored without its
/// declaration has an unknown one, which never counts as changed, so it keeps a fallback silently as procly 0.5.0 did.
fn declaration_changed(previous: Option<&Granted>, declared: u16) -> bool {
    previous
        .and_then(|granted| granted.declared)
        .is_some_and(|declared_then| declared_then != declared)
}

/// The declared ports before the changes a Lease followed, once granted on `declared`, `previous` being what it was before.
fn declared_before(previous: Option<&Granted>, declared: u16) -> Vec<u16> {
    let Some(previous) = previous else {
        return Vec::new();
    };
    let left = previous.declared.filter(|&port| port != declared);
    let mut before = previous.declared_before.clone();
    // Each port once, where it was declared last.
    before.retain(|&port| port != declared && Some(port) != left);
    before.extend(left);
    before
}

/// What the Leases of `request` are bound to: its Pinned branch, else its Worktree.
fn scope_of(request: &LeaseRequest<'_>) -> Scope {
    match request.pinned {
        Some(pinned) => Scope::Branch(pinned.name.to_owned()),
        None => Scope::Worktree(request.topology.worktree.path.clone()),
    }
}

/// Grants the Leases of `request` in `table`, dated `now`, where `is_free` tells whether nothing outside Procly
/// holds a port and `running` which Services run, and returns them with the Leases that yielded their port.
/// `preferred_is_free` tells it for the preferred port alone, which is worth a wait where a port of the Pool or of the
/// Range gives way to the next one.
///
/// A Lease already granted is kept as it is, so the port stays the same across restarts. The preferred port, the
/// explicit port of a Pinned branch or else the declared port in the Main worktree, is taken whenever no other
/// Lease and nothing else holds it, even when the Lease held another one before, so that editing it takes effect,
/// unless the request asks to keep its Lease. Without a Lease nor a free preferred port, the Pool is tried in order,
/// then the Range.
///
/// In the Main worktree, the Lease follows its declaration: it is kept as it is only while its Service runs, whatever
/// the request asks, and the Lease of a stopped Service of the Main worktree that is no longer on its own declared
/// port yields it. A Lease the request may not move is kept as it is, its declaration included. A Lease whose
/// declaration changed and whose declared port is held otherwise is an error, the old port is not kept silently. A declared port taken when it was first granted under that declaration stays a
/// fallback, as it always was, and so does the Lease of an unknown declaration.
fn grant_in(
    table: &mut Table,
    request: &LeaseRequest<'_>,
    running: &BTreeSet<(PathBuf, String)>,
    now: Duration,
    is_free: impl Fn(u16) -> bool,
    preferred_is_free: impl Fn(u16) -> bool,
) -> Result<(BTreeMap<String, u16>, Vec<Yielded>), LeaseError> {
    let scope = scope_of(request);
    let worktree = &request.topology.worktree.path;
    // The Main worktree never takes branch-scoped Leases, so this is the Main worktree with Leases of its own.
    let follows_declaration = request.pinned.is_none() && request.topology.worktree.main;
    let runs = |service: &str| running.contains(&(worktree.clone(), service.to_owned()));
    let mut granted = BTreeMap::new();
    let mut yielded = Vec::new();
    for (port_name, declared) in request.ports {
        let key = LeaseKey {
            repository: request.topology.git_common_dir.clone(),
            scope: scope.clone(),
            service: request.service.to_owned(),
            port_name: port_name.clone(),
        };
        let previous = table.get(&key).cloned();
        let current = previous.as_ref().map(|granted| granted.port);
        let fixed = follows_declaration && current.is_some() && !(request.may_move.0)(request.service, port_name);
        let holder = |port: u16| {
            table
                .iter()
                .find(|(other, granted)| granted.port == port && **other != key)
                .map(|(other, granted)| (other.clone(), granted.clone()))
        };
        let available = |port: u16| holder(port).is_none() && is_free(port);
        // Only the preferred port is taken from a Lease that yields it, the Pool and the Range skip every Lease.
        let yielding =
            |port: u16| holder(port).is_none_or(|(other, granted)| yields(request, running, &key, &other, &granted));
        let preferable = |port: u16| {
            yielding(port) && (preferred_is_free(port) || request.claimed.is_some_and(|claimed| (claimed.0)(port)))
        };
        let explicit = request
            .pinned
            .and_then(|pinned| pinned.ports)
            .and_then(|ports| ports.get(port_name).copied());
        let preferred = explicit.or_else(|| request.topology.worktree.main.then_some(declared.port));
        let keep = current.is_some()
            && if follows_declaration {
                fixed || runs(request.service)
            } else {
                request.keep
            };
        let port = if let Some(preferred) = preferred.filter(|&port| !keep && current != Some(port) && preferable(port))
        {
            if let Some((other, _)) = holder(preferred) {
                table.remove(&other);
                yielded.push(Yielded {
                    from: other,
                    port: preferred,
                    to: key.clone(),
                });
            }
            preferred
        } else if let Some(current) = current {
            // Refused on a start only: a request that only reads the Lease, such as the Env file rendering the
            // Derived variables of every Service, shows it where it stands rather than fail for another Service.
            if follows_declaration
                && !keep
                && !request.keep
                && current != declared.port
                && declaration_changed(previous.as_ref(), declared.port)
            {
                return Err(LeaseError::DeclaredPortHeld {
                    service: request.service.to_owned(),
                    port_name: port_name.clone(),
                    declared: declared.port,
                    current,
                    worktree: worktree.clone(),
                    holder: Box::new(holder_of(request, running, &key, holder(declared.port))),
                });
            }
            current
        } else if let Some(pooled) = declared.pool.iter().copied().find(|&port| available(port)) {
            pooled
        } else {
            request
                .range
                .ports()
                .find(|&port| !request.declared.contains(&port) && available(port))
                .ok_or_else(|| LeaseError::RangeExhausted {
                    service: request.service.to_owned(),
                    port_name: port_name.clone(),
                    range: request.range,
                })?
        };
        let settled = match previous {
            // A Lease kept as it is keeps the declaration it was granted under, so that a running Service that keeps it
            // still moves once it stops. One stored without its declaration, by procly 0.5.0 or older, has an unknown
            // one, so it takes the current declaration as its own, unless that one may not move it.
            Some(previous) if previous.port == port => Granted {
                last_used: now,
                declared: previous
                    .declared
                    .or_else(|| (follows_declaration && !fixed).then_some(declared.port)),
                ..previous
            },
            previous => Granted {
                port,
                last_used: now,
                declared: follows_declaration.then_some(declared.port),
                declared_before: declared_before(previous.as_ref(), declared.port),
            },
        };
        table.insert(key, settled);
        granted.insert(port_name.clone(), port);
    }
    Ok((granted, yielded))
}

/// Whether no socket holds `port` on any address, IPv4 or IPv6.
///
/// The probe binds the wildcard addresses without `SO_REUSEADDR`, which the standard library sets: with it, macOS
/// lets a bind to one address succeed while a Foreign process listens on the wildcard, or the other way round.
fn is_free(port: u16) -> bool {
    let v4 = TcpSocket::new_v4().and_then(|socket| socket.bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))));
    if v4.is_err() {
        return false;
    }
    match TcpSocket::new_v6().and_then(|socket| socket.bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)))) {
        Ok(()) => true,
        // A host without IPv6 has nothing listening on it.
        Err(error) => {
            matches!(
                error.raw_os_error(),
                Some(nix::libc::EAFNOSUPPORT | nix::libc::EADDRNOTAVAIL)
            ) || error.kind() == io::ErrorKind::Unsupported
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::Worktree;

    fn topology(worktree: &str, main: bool) -> Topology {
        Topology {
            git_common_dir: PathBuf::from("/src/app/.git"),
            worktree: Worktree {
                path: PathBuf::from(worktree),
                slug: worktree.trim_start_matches('/').replace('/', "-"),
                main,
            },
        }
    }

    const RANGE: Range = Range {
        start: 24000,
        end: 24009,
    };

    /// The unit of `settings.lease_expiry` in the defaults.
    const DAY: Duration = Duration::from_hours(24);

    /// A configuration that declares no other Service than the one asking.
    static NO_DECLARATIONS: BTreeMap<(String, String), u16> = BTreeMap::new();

    /// What is left of a request that has waited for its ports already.
    static NO_WAIT: WaitBudget = WaitBudget(Mutex::new(Duration::ZERO));

    /// What [`super::grant_in`] grants, and the Leases that yielded their port, where nothing waits for a port.
    fn grant_yielding(
        table: &mut Table,
        request: &LeaseRequest<'_>,
        now: Duration,
        is_free: impl Fn(u16) -> bool,
    ) -> Result<(BTreeMap<String, u16>, Vec<Yielded>), LeaseError> {
        let running = (request.running.0)();
        super::grant_in(table, request, &running, now, &is_free, &is_free)
    }

    /// [`grant_yielding`], without the Leases that yielded their port.
    fn grant_in(
        table: &mut Table,
        request: &LeaseRequest<'_>,
        now: Duration,
        is_free: impl Fn(u16) -> bool,
    ) -> Result<BTreeMap<String, u16>, LeaseError> {
        grant_yielding(table, request, now, is_free).map(|(granted, _)| granted)
    }

    /// A request of `web` in `topology`, for the declared ports `ports`, expiring after 30 days.
    fn request<'a>(
        topology: &'a Topology,
        ports: &'a BTreeMap<String, PortConfig>,
        declared: &'a BTreeSet<u16>,
        running: &'a dyn Fn() -> BTreeSet<(PathBuf, String)>,
    ) -> LeaseRequest<'a> {
        LeaseRequest {
            topology,
            service: "web",
            ports,
            range: RANGE,
            declared,
            declarations: &NO_DECLARATIONS,
            pinned: None,
            expiry: 30 * DAY,
            running: Running(running),
            hold: None,
            may_move: MayMove(&|_, _| true),
            keep: false,
            claimed: None,
            budget: &NO_WAIT,
        }
    }

    /// `request`, which may wait what is left of `budget`.
    fn waiting<'a>(request: &LeaseRequest<'a>, budget: &'a WaitBudget) -> LeaseRequest<'a> {
        LeaseRequest { budget, ..*request }
    }

    fn port_configs(ports: &[(&str, u16)]) -> BTreeMap<String, PortConfig> {
        ports
            .iter()
            .map(|&(name, port)| (name.to_owned(), PortConfig::declared(port)))
            .collect()
    }

    fn grant(table: &mut Table, topology: &Topology, ports: &[(&str, u16)], is_free: impl Fn(u16) -> bool) -> Vec<u16> {
        let ports = port_configs(ports);
        let declared = ports.values().map(|port| port.port).collect();
        let running = BTreeSet::new;
        let request = request(topology, &ports, &declared, &running);
        grant_in(table, &request, Duration::ZERO, is_free)
            .unwrap()
            .into_values()
            .collect()
    }

    /// Grants the Leases of `request` in `table` as a request that has not waited yet does, where `is_free` tells
    /// whether nothing outside Procly holds a port and `answers` whether something accepts connections on it.
    fn grant_settled(
        table: &mut Table,
        request: &LeaseRequest<'_>,
        is_free: impl Fn(u16) -> bool,
        answers: impl Fn(u16, Duration) -> bool,
    ) -> Result<BTreeMap<String, u16>, LeaseError> {
        let mut rehearsal = Rehearsal {
            table: std::mem::take(table),
            now: Duration::ZERO,
            freed: BTreeSet::new(),
        };
        let granted = rehearsal.grant_looking(request, is_free, answers);
        *table = rehearsal.table;
        granted
    }

    #[test]
    fn a_declared_port_released_without_ever_answering_is_the_lease() {
        let directory = tempfile::tempdir().unwrap();
        let leases = Leases::new(directory.path().join("leases.json"), Clock::real());
        let (main, ports) = (topology("/src/app", true), port_configs(&[("http", 3000)]));
        let (declared, running, budget) = (BTreeSet::from([3000]), BTreeSet::new, WaitBudget::default());
        let request = waiting(&request(&main, &ports, &declared, &running), &budget);
        let began = Instant::now();
        let released = |_| began.elapsed() >= Duration::from_millis(200);

        let granted = leases.grant_looking(&request, released, |_, _| false).unwrap();

        assert_eq!(granted["http"], 3000);
        assert!(budget.left() < SETTLE, "the request did not wait");
    }

    #[test]
    fn a_rehearsal_counts_the_port_of_a_service_the_request_stops_first_as_free_whatever_answers_on_it() {
        let (main, ports) = (topology("/src/app", true), port_configs(&[("http", 3000)]));
        let (declared, running, budget) = (BTreeSet::from([3000]), BTreeSet::new, WaitBudget::default());
        let request = waiting(&request(&main, &ports, &declared, &running), &budget);
        for (freed, leased) in [(BTreeSet::from([3000]), 3000), (BTreeSet::new(), 24000)] {
            let mut rehearsal = Rehearsal {
                table: Table::new(),
                now: Duration::ZERO,
                freed,
            };
            let granted = rehearsal.grant_looking(&request, |port| port != 3000, |_, _| true);
            assert_eq!(granted.unwrap()["http"], leased);
        }
    }

    #[test]
    fn a_declared_port_that_answers_is_held_at_once() {
        let (main, ports) = (topology("/src/app", true), port_configs(&[("http", 3000)]));
        let (declared, running, budget) = (BTreeSet::from([3000]), BTreeSet::new, WaitBudget::default());
        let request = waiting(&request(&main, &ports, &declared, &running), &budget);
        let asked = RefCell::new(Vec::new());
        let answers = |port, _| {
            asked.borrow_mut().push(port);
            true
        };
        let granted = grant_settled(&mut Table::new(), &request, |port| port != 3000, answers).unwrap();
        assert_eq!(granted["http"], 24000);
        assert_eq!(*asked.borrow(), [3000]);
        assert_eq!(budget.left(), SETTLE);
    }

    #[test]
    fn an_explicit_port_of_a_pinned_branch_that_is_silent_for_an_instant_is_the_lease() {
        let (feature, ports) = (topology("/src/app-a", false), port_configs(&[("http", 3000)]));
        let (declared, running, budget) = (BTreeSet::from([3000, 3200]), BTreeSet::new, WaitBudget::default());
        let explicit = BTreeMap::from([("http".to_owned(), 3200)]);
        let request = LeaseRequest {
            pinned: Some(PinnedBranch {
                name: "develop",
                ports: Some(&explicit),
            }),
            ..waiting(&request(&feature, &ports, &declared, &running), &budget)
        };
        let looks = Cell::new(0);
        let third_look = |_| {
            looks.set(looks.get() + 1);
            looks.get() >= 3
        };
        let granted = grant_settled(&mut Table::new(), &request, third_look, |_, _| false).unwrap();
        assert_eq!(granted["http"], 3200);
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn a_port_of_the_pool_or_of_the_range_that_cannot_be_bound_is_skipped_at_the_first_look() {
        let other = topology("/src/app-a", false);
        let ports = BTreeMap::from([(
            "http".to_owned(),
            PortConfig {
                port: 3000,
                pool: vec![3100, 3101],
                foreign: false,
            },
        )]);
        let (declared, running, budget) = (BTreeSet::from([3000]), BTreeSet::new, WaitBudget::default());
        let asked = RefCell::new(Vec::new());
        let is_free = |port| {
            asked.borrow_mut().push(port);
            port == 24003
        };
        let request = waiting(&request(&other, &ports, &declared, &running), &budget);
        // Only a preferred port is asked whether it answers.
        let answers = |port, _| panic!("port {port} is not the preferred one");
        let granted = grant_settled(&mut Table::new(), &request, is_free, answers).unwrap();
        assert_eq!(granted["http"], 24003);
        assert_eq!(*asked.borrow(), [3100, 3101, 24000, 24001, 24002, 24003]);
        assert_eq!(budget.left(), SETTLE);
    }

    #[test]
    fn the_silent_ports_of_every_grant_of_a_request_share_one_wait_then_each_is_looked_at_once() {
        let (main, declared) = (topology("/src/app", true), (3000..3016).collect());
        let (running, budget) = (BTreeSet::new, WaitBudget::default());
        let mut table = Table::new();
        let began = Instant::now();
        for service in 0..8u16 {
            let name = format!("s{service}");
            let ports = port_configs(&[("http", 3000 + 2 * service), ("test", 3001 + 2 * service)]);
            let request = LeaseRequest {
                service: &name,
                range: Range {
                    start: 24000,
                    end: 24015,
                },
                ..waiting(&request(&main, &ports, &declared, &running), &budget)
            };
            let looks = RefCell::new(Vec::new());
            let is_free = |port| {
                looks.borrow_mut().push(port);
                port >= 24000
            };
            let granted = grant_settled(&mut table, &request, is_free, |_, _| false).unwrap();
            assert!(
                granted.values().copied().eq([24000 + 2 * service, 24001 + 2 * service]),
                "{granted:?}"
            );
            assert_eq!(budget.left(), Duration::ZERO);
            if service > 0 {
                let each_once = [
                    3000 + 2 * service,
                    24000 + 2 * service,
                    3001 + 2 * service,
                    24001 + 2 * service,
                ];
                assert_eq!(*looks.borrow(), each_once);
            }
        }
        let took = began.elapsed();
        // A wait for each grant would make it 4 s, and one for each port 8 s.
        assert!(took >= SETTLE && took < 4 * SETTLE, "{took:?}");
    }

    #[test]
    fn telling_that_a_port_does_not_answer_is_part_of_the_wait_and_bound_by_what_is_left_of_it() {
        let (main, ports) = (
            topology("/src/app", true),
            port_configs(&[("a", 3000), ("b", 3001), ("c", 3002), ("d", 3003)]),
        );
        let (declared, running, budget) = (
            BTreeSet::from([3000, 3001, 3002, 3003]),
            BTreeSet::new,
            WaitBudget::default(),
        );
        let request = waiting(&request(&main, &ports, &declared, &running), &budget);
        let asked = RefCell::new(Vec::new());
        // As macOS does for a socket that is bound and does not listen: the connection runs to the end of its bound.
        let told_after = Duration::from_millis(200);
        let answers = |port, bound: Duration| {
            asked.borrow_mut().push((port, bound));
            std::thread::sleep(bound.min(told_after));
            false
        };

        let granted = grant_settled(&mut Table::new(), &request, |port| port >= 24000, answers).unwrap();

        assert!(granted.values().copied().eq(24000..24004), "{granted:?}");
        let asked = asked.into_inner();
        // Nothing is left of the 500 ms for the fourth port.
        assert!(
            asked
                .iter()
                .map(|&(port, _)| port)
                .eq(3000..3000 + u16::try_from(asked.len()).unwrap())
                && asked.len() <= 3,
            "{asked:?}"
        );
        for (before, (_, bound)) in (0u32..).zip(&asked) {
            assert!(*bound <= SETTLE.saturating_sub(before * told_after), "{asked:?}");
        }
    }

    #[test]
    fn a_service_that_starts_while_a_grant_waits_keeps_the_lease_it_runs_on() {
        let directory = tempfile::tempdir().unwrap();
        let leases = Leases::new(directory.path().join("leases.json"), Clock::real());
        let (main, ports) = (topology("/src/app", true), port_configs(&[("http", 3000)]));
        let declared = BTreeSet::from([3000]);
        let first = WaitBudget::default();
        let fallback = waiting(&request(&main, &ports, &declared, &BTreeSet::new), &first);
        let granted = leases
            .grant_looking(&fallback, |port| port != 3000, |_, _| true)
            .unwrap();
        assert_eq!(granted["http"], 24000);

        // The port is silent at the first look, then the Service starts on its Lease and the port is free.
        let started = Cell::new(false);
        let running = || {
            assert!(leases.table.try_lock().is_err(), "read without the lock of the Leases");
            let web = (PathBuf::from("/src/app"), "web".to_owned());
            started.get().then_some(web).into_iter().collect()
        };
        let budget = WaitBudget::default();
        let read = LeaseRequest {
            keep: true,
            ..waiting(&request(&main, &ports, &declared, &running), &budget)
        };
        let is_free = |_| started.replace(true);
        let granted = leases.grant_looking(&read, is_free, |_, _| false).unwrap();

        assert!(started.get(), "the declared port was never looked at");
        assert_eq!(granted["http"], 24000);
    }

    #[test]
    fn a_silent_port_is_connected_to_once_then_asked_of_the_container_of_the_service_once_the_wait_is_over() {
        let (main, ports) = (topology("/src/app", true), port_configs(&[("db", 5432)]));
        let (declared, running, budget) = (BTreeSet::from([5432]), BTreeSet::new, WaitBudget::default());
        let (looks, connections, asked) = (Cell::new(0), Cell::new(0), Cell::new(0));
        let holds = |_| {
            asked.set(asked.get() + 1);
            true
        };
        let is_free = |_| {
            looks.set(looks.get() + 1);
            false
        };
        let answers = |_, _| {
            connections.set(connections.get() + 1);
            false
        };
        let request = LeaseRequest {
            claimed: Some(Claimed(&holds)),
            ..waiting(&request(&main, &ports, &declared, &running), &budget)
        };
        let granted = grant_settled(&mut Table::new(), &request, is_free, answers).unwrap();
        assert_eq!(granted["db"], 5432);
        assert!(looks.get() > 1, "the port was looked at once");
        assert_eq!((connections.get(), asked.get()), (1, 1));
    }

    #[test]
    fn the_main_worktree_gets_the_declared_port_and_another_worktree_the_first_of_the_range() {
        let mut table = Table::new();
        assert_eq!(
            grant(&mut table, &topology("/src/app", true), &[("http", 3000)], |_| true),
            [3000]
        );
        assert_eq!(
            grant(&mut table, &topology("/src/app-a", false), &[("http", 3000)], |_| true),
            [24000]
        );
        assert_eq!(
            grant(&mut table, &topology("/src/app-b", false), &[("http", 3000)], |_| true),
            [24001]
        );
    }

    #[test]
    fn a_lease_is_kept_even_once_its_port_is_busy() {
        let mut table = Table::new();
        let other = topology("/src/app-a", false);
        assert_eq!(grant(&mut table, &other, &[("http", 3000)], |_| true), [24000]);
        // The Service itself holds its port while it runs.
        assert_eq!(
            grant(&mut table, &other, &[("http", 3000)], |port| port != 24000),
            [24000]
        );
    }

    #[test]
    fn a_busy_port_is_skipped_and_the_main_worktree_falls_back_to_the_range() {
        let mut table = Table::new();
        let busy = |port| port != 3000 && port != 24000;
        assert_eq!(
            grant(&mut table, &topology("/src/app", true), &[("http", 3000)], busy),
            [24001]
        );
    }

    #[test]
    fn the_main_worktree_gets_its_declared_port_back_once_it_is_free() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        assert_eq!(
            grant(&mut table, &main, &[("http", 3000)], |port| port != 3000),
            [24000]
        );
        assert_eq!(grant(&mut table, &main, &[("http", 3000)], |_| true), [3000]);
        assert_eq!(grant(&mut table, &main, &[("http", 4000)], |_| true), [4000]);
    }

    #[test]
    fn a_declared_port_the_container_of_the_service_holds_is_its_lease_and_no_other_port_is_asked_about() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        let ports = port_configs(&[("db", 5432)]);
        let (declared, running) = (BTreeSet::from([5432]), BTreeSet::new);
        let asked = RefCell::new(Vec::new());
        let holds = |port: u16| {
            asked.borrow_mut().push(port);
            port == 5432
        };
        let request = LeaseRequest {
            claimed: Some(Claimed(&holds)),
            ..request(&main, &ports, &declared, &running)
        };
        assert_eq!(
            grant_in(&mut table, &request, Duration::ZERO, |_| false).unwrap()["db"],
            5432
        );
        assert_eq!(*asked.borrow(), [5432]);
    }

    #[test]
    fn a_lease_of_the_main_worktree_stays_while_its_service_runs_and_follows_its_declaration_once_it_stops() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        assert_eq!(
            grant(&mut table, &main, &[("http", 3000)], |port| port != 3000),
            [24000]
        );
        let ports = port_configs(&[("http", 3000)]);
        let declared = BTreeSet::from([3000]);
        let running = || BTreeSet::from([(PathBuf::from("/src/app"), "web".to_owned())]);
        // A Service that runs on its Lease must not see it move, whatever the request.
        let while_running = request(&main, &ports, &declared, &running);
        assert_eq!(
            grant_in(&mut table, &while_running, Duration::ZERO, |_| true).unwrap()["http"],
            24000
        );
        // Once it stops, a request that only reads the Lease moves it as a start would.
        let stopped = BTreeSet::new;
        let read = LeaseRequest {
            keep: true,
            ..request(&main, &ports, &declared, &stopped)
        };
        assert_eq!(
            grant_in(&mut table, &read, Duration::ZERO, |_| true).unwrap()["http"],
            3000
        );
    }

    /// A request of `service` in the Main worktree `/src/app`, for one Port name `http` declared as `port`, in a
    /// configuration declaring `declarations`.
    fn main_request<'a>(
        service: &'a str,
        ports: &'a BTreeMap<String, PortConfig>,
        declared: &'a BTreeSet<u16>,
        declarations: &'a BTreeMap<(String, String), u16>,
        running: &'a dyn Fn() -> BTreeSet<(PathBuf, String)>,
        topology: &'a Topology,
    ) -> LeaseRequest<'a> {
        LeaseRequest {
            service,
            declarations,
            ..request(topology, ports, declared, running)
        }
    }

    fn declaring(services: &[(&str, u16)]) -> BTreeMap<(String, String), u16> {
        services
            .iter()
            .map(|&(service, port)| ((service.to_owned(), "http".to_owned()), port))
            .collect()
    }

    #[test]
    fn the_stale_lease_of_a_stopped_service_yields_its_port_to_the_service_that_declares_it_now() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        let (no_one, declared) = (BTreeSet::new, BTreeSet::from([3000, 3001]));
        let first = declaring(&[("api", 3000), ("admin", 3001)]);
        for (service, port) in [("api", 3000), ("admin", 3001)] {
            let ports = port_configs(&[("http", port)]);
            let request = main_request(service, &ports, &declared, &first, &no_one, &main);
            grant_yielding(&mut table, &request, Duration::ZERO, |_| true).unwrap();
        }

        let swapped = declaring(&[("api", 3001), ("admin", 3000)]);
        let ports = port_configs(&[("http", 3000)]);
        let request = main_request("admin", &ports, &declared, &swapped, &no_one, &main);
        let (granted, yielded) = grant_yielding(&mut table, &request, Duration::ZERO, |_| true).unwrap();

        assert_eq!(granted["http"], 3000);
        let key = |service: &str| LeaseKey {
            repository: PathBuf::from("/src/app/.git"),
            scope: Scope::Worktree("/src/app".into()),
            service: service.to_owned(),
            port_name: "http".to_owned(),
        };
        assert_eq!(
            yielded,
            [Yielded {
                from: key("api"),
                port: 3000,
                to: key("admin"),
            }]
        );
        assert!(!table.contains_key(&key("api")));
        let ports = port_configs(&[("http", 3001)]);
        let request = main_request("api", &ports, &declared, &swapped, &no_one, &main);
        assert_eq!(
            grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap()["http"],
            3001
        );
    }

    #[test]
    fn a_lease_on_the_range_never_yields_its_port_to_another_lease_drawn_from_the_range() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        let (no_one, declared) = (BTreeSet::new, BTreeSet::from([3000, 3001]));
        let declarations = declaring(&[("web", 3000), ("api", 3001)]);
        let taken = |port| port != 3000 && port != 3001;
        let granted: Vec<u16> = [("web", 3000), ("api", 3001)]
            .into_iter()
            .map(|(service, port)| {
                let ports = port_configs(&[("http", port)]);
                let request = main_request(service, &ports, &declared, &declarations, &no_one, &main);
                grant_in(&mut table, &request, Duration::ZERO, taken).unwrap()["http"]
            })
            .collect();
        assert_eq!(granted, [24000, 24001]);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn a_running_service_or_one_on_its_own_declared_port_never_yields_and_the_move_is_refused_naming_it() {
        let main = topology("/src/app", true);
        let (declared, no_one) = (BTreeSet::from([3000, 3001]), BTreeSet::new);
        let first = declaring(&[("api", 3000), ("admin", 3001)]);
        let grant_both = |table: &mut Table| {
            for (service, port) in [("api", 3000), ("admin", 3001)] {
                let ports = port_configs(&[("http", port)]);
                let request = main_request(service, &ports, &declared, &first, &no_one, &main);
                grant_yielding(table, &request, Duration::ZERO, |_| true).unwrap();
            }
        };
        let ports = port_configs(&[("http", 3000)]);

        // api runs on 3000, which admin declares now.
        let mut table = Table::new();
        grant_both(&mut table);
        let swapped = declaring(&[("api", 3001), ("admin", 3000)]);
        let api_runs = || BTreeSet::from([(PathBuf::from("/src/app"), "api".to_owned())]);
        let request = main_request("admin", &ports, &declared, &swapped, &api_runs, &main);
        let refused = grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap_err();
        let LeaseError::DeclaredPortHeld {
            declared: 3000,
            current: 3001,
            holder,
            ..
        } = &refused
        else {
            panic!("refused for another reason: {refused}");
        };
        assert!(matches!(
            &**holder,
            Holder::Lease { key, here: true, running: true, declares: false } if key.service == "api"
        ));
        assert_eq!(
            refused.to_string(),
            "the declared port 3000 of Port name http of service admin is held by the Lease of service api, which runs \
             on it, so its Lease stays on port 3001: stop it with `procly down api`, then run this command again"
        );

        // api is stopped, but 3000 is still its own declared port.
        let mut table = Table::new();
        grant_both(&mut table);
        let both = declaring(&[("api", 3000), ("admin", 3000)]);
        let request = main_request("admin", &ports, &declared, &both, &no_one, &main);
        let refused = grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap_err();
        assert!(
            refused.to_string().contains(
                "held by the Lease of service api, which declares it too, so its Lease stays on port 3001: declare \
                 another port for one of the 2 services in procly.toml"
            ),
            "{refused}"
        );
    }

    #[test]
    fn a_yielding_lease_on_a_port_a_process_listens_on_names_the_process() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        let (no_one, declared) = (BTreeSet::new, BTreeSet::from([3000, 3001]));
        let first = declaring(&[("api", 3000), ("admin", 3001)]);
        for (service, port) in [("api", 3000), ("admin", 3001)] {
            let ports = port_configs(&[("http", port)]);
            let request = main_request(service, &ports, &declared, &first, &no_one, &main);
            grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap();
        }
        let swapped = declaring(&[("api", 3001), ("admin", 3000)]);
        let ports = port_configs(&[("http", 3000)]);
        let request = main_request("admin", &ports, &declared, &swapped, &no_one, &main);

        let refused = grant_in(&mut table, &request, Duration::ZERO, |port| port != 3000).unwrap_err();

        assert!(matches!(
            refused,
            LeaseError::DeclaredPortHeld { ref holder, .. } if matches!(**holder, Holder::Process(None))
        ));
        assert_eq!(table.len(), 2, "nothing yielded since nothing moved");
    }

    #[test]
    fn a_changed_declaration_held_by_a_process_is_refused_while_an_unchanged_one_stays_a_fallback() {
        let main = topology("/src/app", true);
        let mut table = Table::new();
        assert_eq!(
            grant(&mut table, &main, &[("http", 3000)], |port| port != 3000),
            [24000]
        );
        // Unchanged: the declared port was already taken at the first grant, the fallback stays.
        assert_eq!(
            grant(&mut table, &main, &[("http", 3000)], |port| port != 3000),
            [24000]
        );

        let ports = port_configs(&[("http", 4000)]);
        let (declared, running) = (BTreeSet::from([4000]), BTreeSet::new);
        let request = request(&main, &ports, &declared, &running);
        let refused = grant_in(&mut table, &request, Duration::ZERO, |port| port != 4000).unwrap_err();
        assert!(matches!(
            refused,
            LeaseError::DeclaredPortHeld {
                declared: 4000,
                current: 24000,
                ref holder,
                ..
            } if matches!(**holder, Holder::Process(None))
        ));
        // Nothing was stored, the Lease stays on its old port until the new one is free.
        assert_eq!(table.values().map(|granted| granted.port).collect::<Vec<_>>(), [24000]);
        // A request that only reads the Lease shows it where it stands.
        let read = LeaseRequest { keep: true, ..request };
        assert_eq!(
            grant_in(&mut table, &read, Duration::ZERO, |port| port != 4000).unwrap()["http"],
            24000
        );
        assert_eq!(grant(&mut table, &main, &[("http", 4000)], |_| true), [4000]);
    }

    #[test]
    fn a_lease_stored_without_its_declaration_keeps_its_port_silently_learns_the_declaration_and_moves_once_free() {
        let main = topology("/src/app", true);
        let key = LeaseKey {
            repository: PathBuf::from("/src/app/.git"),
            scope: Scope::Worktree("/src/app".into()),
            service: "web".to_owned(),
            port_name: "http".to_owned(),
        };
        let mut table = Table::from([(
            key.clone(),
            Granted {
                port: 3001,
                last_used: Duration::ZERO,
                declared: None,
                declared_before: Vec::new(),
            },
        )]);
        let ports = port_configs(&[("http", 3000)]);
        let (declared, running) = (BTreeSet::from([3000]), BTreeSet::new);
        let request = request(&main, &ports, &declared, &running);
        // An unknown declaration never counts as changed: the fallback stays, as procly 0.5.0 kept it.
        for _ in 0..2 {
            assert_eq!(
                grant_in(&mut table, &request, Duration::ZERO, |port| port != 3000).unwrap()["http"],
                3001
            );
        }
        assert_eq!(table[&key].declared, Some(3000));
        assert_eq!(
            grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap()["http"],
            3000
        );
    }

    #[test]
    fn only_a_holder_that_does_not_answer_is_said_to_free_the_port_by_itself() {
        let worktree = Path::new("/src/app");
        let silent = Holder::Process(None).free(3000, worktree);
        let frees = silent
            .find("a port a Service released a moment ago frees itself within a minute, and `procly up` can be run")
            .expect(&silent);
        let find = silent
            .find("Otherwise something holds it without answering: release the Leases of the Main worktree")
            .expect(&silent);
        assert!(frees < find, "{silent}");
        assert!(silent.ends_with("or find it with `lsof -nP -iTCP:3000`"), "{silent}");

        let process = Occupant::Process {
            pid: 42,
            command: "node".to_owned(),
        };
        let live = [
            Holder::Process(Some((process.clone(), Some("kill 42".to_owned())))),
            Holder::Process(Some((process, None))),
            Holder::Process(Some((
                Occupant::Unknown {
                    find: "lsof -nP -iTCP:3000 -sTCP:LISTEN".to_owned(),
                    container: false,
                },
                None,
            ))),
        ];
        for holder in live {
            let free = holder.free(3000, worktree);
            assert!(!free.contains("frees itself"), "{free}");
            assert!(free.starts_with("release the Leases of the Main worktree"), "{free}");
        }
    }

    #[test]
    fn another_worktree_and_a_pinned_branch_keep_their_lease_as_before() {
        let mut table = Table::new();
        let other = topology("/src/app-a", false);
        assert_eq!(grant(&mut table, &other, &[("http", 3000)], |_| true), [24000]);
        assert_eq!(grant(&mut table, &other, &[("http", 4000)], |_| true), [24000]);
        assert!(table.values().all(|granted| granted.declared.is_none()));
    }

    #[test]
    fn each_port_name_gets_its_own_lease_and_the_range_skips_declared_ports() {
        let mut table = Table::new();
        let ports = [("http", 24000), ("test", 24001)];
        assert_eq!(
            grant(&mut table, &topology("/src/app-a", false), &ports, |_| true),
            [24002, 24003]
        );
        assert_eq!(
            grant(&mut table, &topology("/src/app", true), &ports, |_| true),
            [24000, 24001]
        );
    }

    #[test]
    fn a_full_range_is_an_error() {
        let mut table = Table::new();
        let ports = port_configs(&[("http", 3000)]);
        let (topology, declared, running) = (topology("/src/app-a", false), BTreeSet::new(), BTreeSet::new);
        let request = request(&topology, &ports, &declared, &running);
        assert!(matches!(
            grant_in(&mut table, &request, Duration::ZERO, |_| false),
            Err(LeaseError::RangeExhausted { port_name, .. }) if port_name == "http"
        ));
    }

    #[test]
    fn the_pool_comes_before_the_range_outside_the_main_worktree() {
        let mut table = Table::new();
        let ports = BTreeMap::from([(
            "http".to_owned(),
            PortConfig {
                port: 3000,
                pool: vec![3100, 3101],
                foreign: false,
            },
        )]);
        let declared = BTreeSet::from([3000, 3100, 3101]);
        let running = BTreeSet::new;
        let mut grant = |topology: &Topology, is_free: &dyn Fn(u16) -> bool| {
            grant_in(
                &mut table,
                &request(topology, &ports, &declared, &running),
                Duration::ZERO,
                is_free,
            )
            .unwrap()["http"]
        };
        assert_eq!(grant(&topology("/src/app", true), &|_| true), 3000);
        assert_eq!(grant(&topology("/src/app-a", false), &|port| port != 3100), 3101);
        assert_eq!(grant(&topology("/src/app-b", false), &|_| true), 3100);
        assert_eq!(grant(&topology("/src/app-c", false), &|_| true), 24000);
    }

    #[test]
    fn a_pinned_branch_binds_its_lease_to_the_branch_and_prefers_its_explicit_port() {
        let mut table = Table::new();
        let ports = port_configs(&[("http", 3000), ("test", 3001)]);
        let declared = BTreeSet::from([3000, 3001, 3200]);
        let running = BTreeSet::new;
        let explicit = BTreeMap::from([("http".to_owned(), 3200)]);
        let mut grant = |worktree: &str| {
            let topology = topology(worktree, false);
            let request = LeaseRequest {
                pinned: Some(PinnedBranch {
                    name: "develop",
                    ports: Some(&explicit),
                }),
                ..request(&topology, &ports, &declared, &running)
            };
            grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap()
        };
        let first = grant("/src/app-develop");
        assert_eq!(
            first,
            BTreeMap::from([("http".to_owned(), 3200), ("test".to_owned(), 24000)])
        );
        assert_eq!(grant("/src/app-develop-again"), first);
        assert!(table.keys().all(|key| key.scope == Scope::Branch("develop".to_owned())));
    }

    #[test]
    fn a_lease_asked_to_be_kept_stays_even_when_the_explicit_port_of_its_pinned_branch_is_free_again() {
        let mut table = Table::new();
        let ports = port_configs(&[("http", 3000)]);
        let declared = BTreeSet::from([3000, 3200]);
        let running = BTreeSet::new;
        let explicit = BTreeMap::from([("http".to_owned(), 3200)]);
        let topology = topology("/src/app-develop", false);
        let request = LeaseRequest {
            pinned: Some(PinnedBranch {
                name: "develop",
                ports: Some(&explicit),
            }),
            ..request(&topology, &ports, &declared, &running)
        };
        assert_eq!(
            grant_in(&mut table, &request, Duration::ZERO, |port| port != 3200).unwrap()["http"],
            24000
        );
        let kept = LeaseRequest { keep: true, ..request };
        assert_eq!(
            grant_in(&mut table, &kept, Duration::ZERO, |_| true).unwrap()["http"],
            24000
        );
        assert_eq!(
            grant_in(&mut table, &request, Duration::ZERO, |_| true).unwrap()["http"],
            3200
        );
    }

    #[test]
    fn an_unused_lease_expires_while_a_running_or_pinned_one_does_not() {
        let lease = |scope: Scope, service: &str| LeaseKey {
            repository: PathBuf::from("/src/app/.git"),
            scope,
            service: service.to_owned(),
            port_name: "http".to_owned(),
        };
        let unused = lease(Scope::Worktree("/src/app-a".into()), "web");
        let running = lease(Scope::Worktree("/src/app-a".into()), "api");
        let pinned = lease(Scope::Branch("develop".to_owned()), "web");
        let elsewhere = LeaseKey {
            repository: PathBuf::from("/src/other/.git"),
            ..unused.clone()
        };
        let mut table: Table = [&unused, &running, &pinned, &elsewhere]
            .into_iter()
            .zip(24000..)
            .map(|(key, port)| {
                (
                    key.clone(),
                    Granted {
                        port,
                        last_used: Duration::ZERO,
                        declared: None,
                        declared_before: Vec::new(),
                    },
                )
            })
            .collect();
        let (topology, ports, declared) = (topology("/src/app", true), BTreeMap::new(), BTreeSet::new());
        let in_use = BTreeSet::from([(PathBuf::from("/src/app-a"), "api".to_owned())]);
        let request = request(&topology, &ports, &declared, &BTreeSet::new);

        let repository = &request.topology.git_common_dir;

        expire(&mut table, repository, request.expiry, &in_use, 29 * DAY);
        assert_eq!(table.len(), 4);
        expire(&mut table, repository, request.expiry, &in_use, 30 * DAY);

        assert_eq!(
            table.keys().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([running.clone(), pinned, elsewhere])
        );
        assert_eq!(table[&running].last_used, 30 * DAY);
    }

    #[test]
    fn a_release_drops_the_leases_of_the_worktree_and_keeps_those_of_its_pinned_branch_and_of_running_containers() {
        let lease = |scope: Scope, service: &str| LeaseKey {
            repository: PathBuf::from("/src/app/.git"),
            scope,
            service: service.to_owned(),
            port_name: "http".to_owned(),
        };
        let released = lease(Scope::Worktree("/src/app-a".into()), "web");
        let container = lease(Scope::Worktree("/src/app-a".into()), "db");
        let pinned = lease(Scope::Branch("develop".to_owned()), "web");
        let other_branch = lease(Scope::Branch("staging".to_owned()), "web");
        let other_worktree = lease(Scope::Worktree("/src/app-b".into()), "web");
        let elsewhere = LeaseKey {
            repository: PathBuf::from("/src/other/.git"),
            ..released.clone()
        };
        let mut table: Table = [
            &released,
            &container,
            &pinned,
            &other_branch,
            &other_worktree,
            &elsewhere,
        ]
        .into_iter()
        .zip(24000..)
        .map(|(key, port)| {
            (
                key.clone(),
                Granted {
                    port,
                    last_used: Duration::ZERO,
                    declared: None,
                    declared_before: Vec::new(),
                },
            )
        })
        .collect();
        let running = BTreeSet::from([(PathBuf::from("/src/app-a"), "db".to_owned())]);

        let (dropped, kept) = release_in(
            &mut table,
            Path::new("/src/app/.git"),
            Path::new("/src/app-a"),
            Some("develop"),
            &running,
        );

        let held = |service: &str, port| LeaseHeld {
            service: service.to_owned(),
            port_name: "http".to_owned(),
            port,
        };
        assert_eq!(dropped, [held("web", 24000)]);
        assert_eq!(
            kept,
            [
                KeptLease {
                    lease: held("db", 24001),
                    reason: KeptBecause::ContainerRunning,
                },
                KeptLease {
                    lease: held("web", 24002),
                    reason: KeptBecause::PinnedBranch {
                        branch: "develop".to_owned()
                    },
                },
            ]
        );
        assert_eq!(
            table.keys().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([container, pinned, other_branch, other_worktree, elsewhere])
        );
        assert_eq!(
            release_in(
                &mut table,
                Path::new("/src/app/.git"),
                Path::new("/src/app-a"),
                None,
                &BTreeSet::new()
            )
            .0,
            [held("db", 24001)]
        );
    }

    /// Grants the Leases of `web` in the Main worktree for the declared ports `ports` while its container counts as
    /// running and holds them as `hold` tells, as a start does.
    fn grant_under_container(table: &mut Table, ports: &[(&str, u16)], hold: Hold) -> BTreeMap<String, u16> {
        let main = topology("/src/app", true);
        let ports = port_configs(ports);
        let declared = ports.values().map(|port| port.port).collect();
        let running = || BTreeSet::from([(PathBuf::from("/src/app"), "web".to_owned())]);
        let hold = || hold;
        let request = LeaseRequest {
            hold: Some(ReadHold(&hold)),
            ..request(&main, &ports, &declared, &running)
        };
        grant_settled(table, &request, |_| true, |_, _| false).unwrap()
    }

    #[test]
    fn a_lease_follows_a_changed_declared_port_under_a_running_container_only_once_no_worktree_needs_it() {
        let mut table = Table::new();
        grant(&mut table, &topology("/src/app", true), &[("http", 3000)], |_| true);

        assert_eq!(
            grant_under_container(&mut table, &[("http", 4000)], Hold::Needed)["http"],
            3000
        );
        assert_eq!(
            grant_under_container(&mut table, &[("http", 4000)], Hold::LetGo)["http"],
            4000
        );
        assert_eq!(
            grant_under_container(&mut table, &[("http", 5000)], Hold::Stopped)["http"],
            5000
        );
    }

    #[test]
    fn a_fallback_lease_moves_under_a_counted_container_only_once_it_stopped_while_its_declaration_stays() {
        let mut table = Table::new();
        let main = topology("/src/app", true);
        grant(&mut table, &main, &[("http", 3000)], |port| port != 3000);

        for hold in [Hold::Needed, Hold::LetGo] {
            assert_eq!(
                grant_under_container(&mut table, &[("http", 3000)], hold)["http"],
                24000,
                "{hold:?}"
            );
        }
        assert_eq!(
            grant_under_container(&mut table, &[("http", 3000)], Hold::Stopped)["http"],
            3000
        );
    }

    #[test]
    fn the_hold_of_a_container_is_read_only_when_one_of_its_leases_could_move() {
        let main = topology("/src/app", true);
        let mut table = Table::new();
        grant(&mut table, &main, &[("http", 3000)], |_| true);
        let read = Cell::new(0);
        let hold = || {
            read.set(read.get() + 1);
            Hold::Stopped
        };
        let running = || BTreeSet::from([(PathBuf::from("/src/app"), "web".to_owned())]);
        for (port, may_move, reads) in [(3000, true, 0), (4000, false, 0), (4000, true, 1)] {
            let (ports, declared) = (port_configs(&[("http", port)]), BTreeSet::from([port]));
            let request = LeaseRequest {
                hold: Some(ReadHold(&hold)),
                may_move: MayMove(&|_, _| may_move),
                ..request(&main, &ports, &declared, &running)
            };

            grant_settled(&mut table, &request, |_| true, |_, _| false).unwrap();

            assert_eq!(read.get(), reads, "{port}, may move: {may_move}");
        }
    }

    #[test]
    fn a_lease_the_request_may_not_move_stays_with_its_declaration_and_yields_its_port_to_no_other() {
        let main = topology("/src/app", true);
        let mut table = Table::new();
        grant(&mut table, &main, &[("http", 3000)], |_| true);
        let key = table.keys().next().unwrap().clone();
        let (ports, declared) = (port_configs(&[("http", 4000)]), BTreeSet::from([4000]));
        let request = LeaseRequest {
            may_move: MayMove(&|service, port_name| (service, port_name) != ("web", "http")),
            ..request(&main, &ports, &declared, &BTreeSet::new)
        };

        // A declaration stored before procly 0.5.0 stays unknown, the one of the request is not the one it follows.
        for stored in [Some(3000), None] {
            table.get_mut(&key).unwrap().declared = stored;
            let granted = grant_in(&mut table, &request, DAY, |_| true).unwrap();
            assert_eq!(granted["http"], 3000);
            let expected = Granted {
                port: 3000,
                last_used: DAY,
                declared: stored,
                declared_before: Vec::new(),
            };
            assert_eq!(table[&key], expected);
        }
        let other = LeaseRequest {
            service: "api",
            ports: &port_configs(&[("http", 3000)]),
            ..request
        };
        let (granted, yielded) = grant_yielding(&mut table, &other, DAY, |_| true).unwrap();
        assert_eq!((granted["http"], yielded), (24000, Vec::new()));
        assert_eq!(table[&key].port, 3000);
    }

    #[test]
    fn a_lease_remembers_every_port_it_was_declared_on_before_once_and_never_the_one_declared_now() {
        let main = topology("/src/app", true);
        let mut table = Table::new();
        for (declared, before) in [
            (3000, vec![]),
            (4000, vec![3000]),
            (5000, vec![3000, 4000]),
            (3000, vec![4000, 5000]),
            (4000, vec![5000, 3000]),
        ] {
            assert_eq!(grant(&mut table, &main, &[("http", declared)], |_| true), [declared]);
            assert_eq!(table.values().next().unwrap().declared_before, before, "{declared}");
        }
    }

    #[test]
    fn a_sweep_stores_the_drop_of_the_expired_leases_and_keeps_those_in_use_or_of_another_repository() {
        let directory = tempfile::tempdir().unwrap();
        let (path, clock) = (directory.path().join("leases.json"), directory.path().join("clock"));
        let (unused, running) = (topology("/src/app-a", false), topology("/src/app-b", false));
        let elsewhere = Topology {
            git_common_dir: PathBuf::from("/src/other/.git"),
            ..topology("/src/other", true)
        };
        let mut table = Table::new();
        for topology in [&unused, &running, &elsewhere] {
            grant(&mut table, topology, &[("http", 3000)], |_| true);
        }
        for granted in table.values_mut() {
            granted.last_used = Duration::ZERO;
        }
        let stored = || Leases::new(path.clone(), Clock::file(clock.clone()));
        stored().write(&table).unwrap();
        std::fs::write(&clock, (30 * DAY).as_millis().to_string()).unwrap();
        let in_use = || BTreeSet::from([(running.worktree.path.clone(), "web".to_owned())]);

        stored()
            .sweep(&unused.git_common_dir, 30 * DAY, Running(&in_use))
            .unwrap();

        let kept: BTreeSet<PathBuf> = stored()
            .bound_to_worktrees()
            .unwrap()
            .into_iter()
            .map(|lease| lease.worktree)
            .collect();
        assert_eq!(
            kept,
            BTreeSet::from([running.worktree.path.clone(), elsewhere.worktree.path.clone()])
        );
    }

    #[test]
    fn a_lease_that_did_not_follow_its_declared_port_tells_the_one_it_was_granted_under_and_one_that_did_too() {
        let directory = tempfile::tempdir().unwrap();
        let (repository, main) = (Path::new("/src/app/.git"), topology("/src/app", true));
        let (root, web) = (&main.worktree.path, "web");
        let mut table = Table::new();
        // `http` falls back to the Range, `test` gets its declared port.
        grant(&mut table, &main, &[("http", 3000), ("test", 3001)], |port| {
            port != 3000
        });
        let write = |table: &Table| {
            let leases = Leases::new(directory.path().join("leases.json"), Clock::real());
            leases.write(table).unwrap();
            leases
        };
        let leases = write(&table);

        let outdated = leases
            .outdated(repository, root, web, &port_configs(&[("http", 4000), ("test", 3001)]))
            .unwrap();

        let lease = StaleLease {
            service: web.to_owned(),
            port_name: "http".to_owned(),
            port: 24000,
            declared: 4000,
        };
        let expected = OutdatedLease {
            lease,
            declared_before: 3000,
        };
        assert_eq!(outdated, [expected]);
        // On its fallback under the same declaration, it is not outdated.
        let unchanged = port_configs(&[("http", 3000), ("test", 3001)]);
        assert_eq!(leases.outdated(repository, root, web, &unchanged).unwrap(), []);
        // Nor is it once the port it is on is the one declared.
        let caught_up = port_configs(&[("http", 24000), ("test", 3001)]);
        assert_eq!(leases.outdated(repository, root, web, &caught_up).unwrap(), []);
        assert_eq!(leases.declared_before(repository, root, web).unwrap(), BTreeMap::new());

        // Kept by the grants that follow the move, and by the document.
        let moved = [("http", 4000), ("test", 3001)];
        for _ in 0..2 {
            assert_eq!(grant(&mut table, &main, &moved, |_| true), [4000, 3001]);
            let before = write(&table).declared_before(repository, root, web).unwrap();
            assert_eq!(before, BTreeMap::from([("http".to_owned(), vec![3000])]));
        }
    }

    #[test]
    fn a_lease_of_a_document_of_version_1_reads_as_bound_to_its_worktree() {
        let lease: Lease = serde_json::from_str(
            r#"{"repository": "/src/app/.git", "worktree": "/src/app-a", "service": "web", "port_name": "http", "port": 24000}"#,
        )
        .unwrap();
        assert_eq!(lease.key.scope, Scope::Worktree("/src/app-a".into()));
        assert_eq!((lease.port, lease.last_used_ms), (24000, None));
        let pinned = serde_json::to_value(Lease {
            key: LeaseKey {
                scope: Scope::Branch("develop".to_owned()),
                ..lease.key
            },
            port: 24000,
            last_used_ms: Some(5),
            declared: None,
            declared_before: Vec::new(),
        })
        .unwrap();
        assert_eq!(pinned["branch"], "develop");
        assert!(pinned.get("worktree").is_none());
        assert!(pinned.get("declared").is_none());
    }

    #[test]
    fn a_document_storing_the_declaration_stays_at_version_2_and_reads_with_the_lease_of_the_previous_release() {
        /// A Lease as the release before the declaration was stored reads it, unknown keys ignored.
        #[derive(Debug, Deserialize)]
        struct PreviousLease {
            #[serde(flatten)]
            key: LeaseKey,
            port: u16,
            #[serde(default)]
            last_used_ms: Option<u64>,
        }
        #[derive(Debug, Deserialize)]
        struct PreviousDocument {
            leases: Vec<PreviousLease>,
        }
        impl store::Stored for PreviousDocument {
            const VERSION: u32 = 2;
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("leases.json");
        let mut table = Table::new();
        grant(&mut table, &topology("/src/app", true), &[("http", 3000)], |_| true);
        Leases::new(path.clone(), Clock::real()).write(&table).unwrap();

        let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["version"], 2);
        assert_eq!(written["leases"][0]["declared"], 3000);
        let previous = store::load::<PreviousDocument>(&path, 2).unwrap().unwrap();
        assert_eq!(previous.leases.len(), 1);
        assert_eq!(previous.leases[0].key.scope, Scope::Worktree("/src/app".into()));
        assert_eq!(previous.leases[0].port, 3000);
        assert!(previous.leases[0].last_used_ms.is_some());
    }
}
