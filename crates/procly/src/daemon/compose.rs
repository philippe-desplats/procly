//! Compose services in Shared mode: one container of the Repository's compose file serves every Worktree.
//!
//! Procly drives the compose file only through the `docker compose` v2 CLI and never rewrites it (ADR 0004). The
//! container is created from the compose file of the Main worktree under one project name, so that every Worktree
//! finds the same container. Worktrees are counted, and once the last one let go the container is stopped, never
//! removed, after its Grace period.
//!
//! A Compose service with a Driver is Logical: its container also holds a Logical resource per Worktree, which the
//! Driver creates through `docker compose exec` once the container is healthy, whichever Worktree started it.
//!
//! A Compose service that declares Isolated runs one container per Worktree instead, from the compose file of that
//! Worktree and under a compose project name of its own, on the Leases of that Worktree. Its compose file must leave
//! the names of the container and of its networks to compose. The container stops as soon as its Worktree no longer
//! needs it, there is nobody else to wait for.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio::process::Command;
use tokio::task::JoinSet;

use super::clock::Clock;
use super::container_record::{ContainerRecord, ContainerRecords, Key as ContainerKey};
use super::foreign::{self, Container as ListedContainer, Holding};
use super::health::HealthCheck;
use super::isolated_record::{IsolatedRecord, IsolatedRecords};
use super::job::{Fingerprint, JobSpec, Jobs};
use super::lease::{Hold, Leases, OutdatedLease};
use super::store::StoreError;
use crate::config::{Retention, Seed, VERSIONED_FILE};
use crate::derived::Resource;
use crate::driver::{self, Driver, DriverError};
use crate::duration;
use crate::printable;
use crate::protocol::{Conflict, ContainerStatus, Held, JobEnd, Released, ServiceEnd, StartOutcome};
use crate::spawn;
use crate::topology::Topology;

/// Where to install `docker compose` v2, named in the error of a machine that lacks it.
const INSTALL_URL: &str = "https://docs.docker.com/compose/install/";
/// How long the health check waits between 2 probes.
const HEALTH_INTERVAL: Duration = Duration::from_millis(50);
/// How many lines of the logs of a container that never became healthy `up` shows.
const LOG_LINES: &str = "20";
/// How many lines of the logs of a container `procly logs` shows, its recent output as for a Process service.
const RECENT_LOG_LINES: &str = "1000";
/// How long the Driver waits between 2 probes of a container that is not ready to create resources.
const READY_INTERVAL: Duration = Duration::from_millis(250);
/// How long a start keeps looking again at Leases only the Docker engine still listens on, once their container is
/// gone, or that `lsof` could not tell about. The last look starts as it runs out, none after it, and ends on its own,
/// so the wait is longer by that look, which can take seconds when `lsof` runs out of time.
///
/// Colima forwards a published port from an `ssh` process that closes it after `docker stop` returned. Over 76
/// closings under load (16 and 40 busy loops, 2026-12-12, Docker engine 29.5.2) the longest took 9.6 s and 2 took
/// more than 5 s. A later run saw 1 closing of 10.9 s in 88 under 16 busy loops, so the bound covers nearly all of
/// them, not all.
const CLOSING_BOUND: Duration = Duration::from_secs(10);

/// Set to a number of milliseconds, it replaces [`CLOSING_BOUND`] in the Daemon that reads it, so that a test can hold a
/// port longer than a health timeout that still leaves a loaded machine the time to run `docker compose up --wait`.
const TEST_CLOSING_BOUND_ENV: &str = "PROCLY_TEST_CLOSING_BOUND_MS";

/// [`CLOSING_BOUND`], or the span [`TEST_CLOSING_BOUND_ENV`] sets, read once.
fn closing_bound() -> Duration {
    static BOUND: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *BOUND.get_or_init(|| {
        std::env::var(TEST_CLOSING_BOUND_ENV)
            .ok()
            .and_then(|milliseconds| milliseconds.parse().ok())
            .map_or(CLOSING_BOUND, Duration::from_millis)
    })
}
/// How long a start waits before it looks again at a port being closed.
const CLOSING_INTERVAL: Duration = Duration::from_millis(200);
/// How long a start waits before it looks again for the container the engine is still creating.
const CREATE_INTERVAL: Duration = Duration::from_millis(200);
/// How many characters of the output of a failed command an error shows, its end being where the cause is.
const OUTPUT_TAIL: usize = 2000;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ComposeError {
    #[error("docker compose v2 is required by service {service}: {reason}, install it from {INSTALL_URL}")]
    Unavailable { service: String, reason: String },
    /// Installing Docker again would not help, so unlike [`ComposeError::Unavailable`] it names no install page.
    #[error("docker compose v2 is required by service {service}: {reason}")]
    NoPlugin { service: String, reason: String },
    #[error("`docker compose {args}` failed for service {service}: {stderr}")]
    Command {
        service: String,
        args: String,
        stderr: String,
    },
    #[error("`docker compose config` printed a stack Procly cannot read for service {service}")]
    Config {
        service: String,
        #[source]
        source: serde_json::Error,
    },
    #[error(
        "service {service} maps to the compose service {compose}, but there is no service {compose} in the compose file of {dir}"
    )]
    UnknownService {
        service: String,
        compose: String,
        dir: PathBuf,
    },
    #[error(
        "the compose service {compose} of service {service} does not publish port {port}, the Lease of Port name \
         {port_name}: have its `ports` interpolate one of {variables}, such as \"${{PORT_{upper}:-{port}}}:<container \
         port>\""
    )]
    NotPublished {
        service: String,
        compose: String,
        port_name: String,
        port: u16,
        upper: String,
        variables: String,
    },
    /// The declared port of the Lease changed, and the compose file did not follow.
    #[error(
        "the declared port of Port name {port_name} of service {service} changed from {before} to {port}, but the \
         compose service {compose} still publishes port {before}: publish port {port} there, or declare port {before} \
         again in {}",
        printable::path_line(.file)
    )]
    PublishedBefore {
        service: String,
        compose: String,
        port_name: String,
        before: u16,
        port: u16,
        /// The `procly.toml` whose declaration the Lease follows.
        file: PathBuf,
    },
    #[error("{}", still_needed(.outdated, .needed_by))]
    StillNeeded {
        outdated: Vec<OutdatedLease>,
        needed_by: Vec<PathBuf>,
    },
    #[error("the {driver} Driver of service {service} is not ready to create resources: {reason}")]
    NotReady {
        service: String,
        driver: String,
        reason: String,
    },
    #[error(
        "the {driver} Driver of service {service} has no `copy` command, so resource {name} cannot be a copy of {template}"
    )]
    NoCopy {
        service: String,
        driver: String,
        name: String,
        template: String,
    },
    #[error("the {driver} Driver of service {service} could not {step} resource {name}: {reason}")]
    Resource {
        service: String,
        driver: String,
        step: &'static str,
        name: String,
        reason: String,
    },
    #[error("the seed of resource {name} of service {service} failed: {reason}\n{outcome}")]
    SeedFailed {
        service: String,
        name: String,
        reason: String,
        outcome: String,
    },
    #[error(
        "service {service} is set to `isolation = \"isolated\"`, which runs one container per Worktree, but its \
         compose service {compose} fixes {what}, which 2 Worktrees cannot both use: {line}. Remove that line so that \
         compose names it after the project, or make the service Shared"
    )]
    FixedName {
        service: String,
        compose: String,
        what: String,
        line: String,
    },
    #[error("service {service} needs what runs outside Procly, which Procly never stops")]
    Conflict { service: String, conflicts: Vec<Conflict> },
    #[error(
        "the container {container} of service {service} was started outside Procly with the labels of its compose \
         service, but did not answer the health check of Procly within {timeout}, so it was not adopted and was left \
         running"
    )]
    AdoptedUnhealthy {
        service: String,
        container: String,
        timeout: String,
    },
    #[error("the Isolated container of service {service} cannot be recorded, so it was not started")]
    Record {
        service: String,
        #[source]
        source: StoreError,
    },
    #[error("the service could not be started")]
    Prepare(#[source] tokio::task::JoinError),
    #[error("the resources could not be worked out")]
    Plan(#[source] tokio::task::JoinError),
}

/// Why the Leases `outdated` of one Compose service cannot follow their declared ports: the Worktrees `needed_by` need
/// its container, with the command that lets it go in each.
fn still_needed(outdated: &[OutdatedLease], needed_by: &[PathBuf]) -> String {
    let service = outdated
        .first()
        .map(|outdated| outdated.lease.service.as_str())
        .unwrap_or_default();
    let changes: Vec<String> = outdated
        .iter()
        .map(|OutdatedLease { lease, declared_before }| {
            format!(
                "the declared port of Port name {} of service {service} changed from {declared_before} to {}",
                lease.port_name, lease.declared
            )
        })
        .collect();
    let ports: Vec<String> = outdated
        .iter()
        .map(|outdated| outdated.lease.port.to_string())
        .collect();
    let worktrees: Vec<String> = needed_by
        .iter()
        .map(|worktree| printable::path_line(worktree))
        .collect();
    let commands: Vec<String> = needed_by
        .iter()
        .map(|worktree| {
            format!(
                "`cd {} && procly down {}`",
                shell_word(&worktree.to_string_lossy()),
                shell_word(service)
            )
        })
        .collect();
    format!(
        "{}, but its container is still needed on port {} by {}: let it go with {}, then run this command again",
        changes.join(" and "),
        ports.join(" and "),
        worktrees.join(" and "),
        commands.join(" and ")
    )
}

/// Why `gc` could not drop a Logical resource.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DropError {
    #[error(
        "the container of service {service} does not run, start it with `procly up {service}` in the Main worktree \
         and run `{retry}` again"
    )]
    NotRunning { service: String, retry: &'static str },
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error("the {driver} Driver could not {step} it: {reason}, drop it by hand with `{by_hand}`")]
    Failed {
        driver: String,
        step: &'static str,
        reason: String,
        by_hand: String,
    },
    #[error("the drop could not be run: {0}")]
    Blocking(String),
}

/// The Logical resource `gc` drops: `name`, of the Compose service `service` the Worktrees of the Repository
/// `repository` share, on the Driver `driver`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToDrop<'a> {
    pub(crate) repository: &'a Path,
    pub(crate) service: &'a str,
    pub(crate) name: &'a str,
    pub(crate) driver: &'a str,
    /// The command that runs the drop again, named when the container does not run.
    pub(crate) retry: &'static str,
}

/// What [`Composes::drop_resource`] did with a Logical resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropped {
    Dropped,
    /// Not dropped, it is no longer an Orphan.
    Held,
}

/// Runs `work` on a blocking thread.
async fn in_blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, DropError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| DropError::Blocking(error.to_string()))
}

/// What it takes to start the container of one Compose service.
#[derive(Debug)]
pub(crate) struct ComposeSpec {
    /// The name of the Service in `procly.toml`, named in errors.
    pub(crate) name: String,
    /// The service of the compose file the Service maps to.
    pub(crate) compose: String,
    /// The Worktrees that need the container already, stopped from outside Procly.
    pub(crate) needed_by: Vec<PathBuf>,
    /// Where the compose file is read from: the Main worktree, or the Worktree of an Isolated container.
    pub(crate) project_dir: PathBuf,
    /// The compose file `settings.compose_file` declares, relative to `project_dir`, `None` for the one
    /// `docker compose` finds there.
    pub(crate) compose_file: Option<PathBuf>,
    /// `Some` when the container is Isolated, so that it gets a project name of its own.
    pub(crate) isolated: Option<Isolated>,
    /// The environment of the caller, then the Leases and the variables the compose file interpolates.
    pub(crate) env: Vec<(String, String)>,
    /// The Leases of the Service, which the compose file must publish.
    pub(crate) published: Vec<PublishedLease>,
    /// The names of the variables the compose file may interpolate the Leases from.
    pub(crate) variables: Vec<String>,
    /// The names of the variables Procly injected into `env`, which the record of the container keeps.
    pub(crate) injected: Vec<String>,
    pub(crate) health: HealthCheck,
    pub(crate) health_timeout: Duration,
}

/// Where the project name of an Isolated container comes from.
#[derive(Debug, Clone)]
pub(crate) struct Isolated {
    /// The Main worktree, whose compose file gives the project name of the Repository.
    pub(crate) main: PathBuf,
    /// The Worktree slug the project name of the Repository is followed by, `None` in the Main worktree, which keeps
    /// the project name of its compose file as it keeps its declared ports.
    pub(crate) slug: Option<String>,
    /// The Pinned branch the Worktree is on, whose container `gc` never removes.
    pub(crate) pinned: Option<String>,
    /// What the Daemon does with the container and its volumes once it finds the Worktree removed.
    pub(crate) retention: Retention,
}

/// The Logical resources of one Worktree in the container of a Compose service, and what it takes to create them.
#[derive(Debug)]
pub(crate) struct ResourcePlan {
    pub(crate) driver: Driver,
    pub(crate) topology: Topology,
    pub(crate) resources: Vec<PlannedResource>,
    /// The environment of a command Seed: the caller's, then what the Service receives.
    pub(crate) env: Vec<(String, String)>,
    /// Where command Seeds run, as Jobs so that their process tree is killed on timeout or when the Daemon stops.
    pub(crate) jobs: Arc<Jobs>,
    /// How long the container may take to accept the commands of the Driver.
    pub(crate) ready_timeout: Duration,
    /// How long one command of the Driver may run in the container.
    pub(crate) command_timeout: Duration,
}

/// A Logical resource a Worktree needs.
#[derive(Debug)]
pub(crate) struct PlannedResource {
    pub(crate) key: String,
    pub(crate) resource: Resource,
    pub(crate) seed: Seed,
}

/// A Lease the compose file must publish on the host.
#[derive(Debug)]
pub(crate) struct PublishedLease {
    pub(crate) port_name: String,
    pub(crate) port: u16,
    /// The declared ports before the changes the Lease followed, the oldest first.
    pub(crate) declared_before: Vec<u16>,
    /// Set when the declared port changed in the Main worktree and the Lease did not follow it, for the Worktrees that
    /// need the container.
    pub(crate) outdated: Option<OutdatedLease>,
}

/// The container a start request finds counted as running, before it is a Reuse.
#[derive(Debug)]
pub(crate) struct Counted {
    /// Whether it runs, `false` too when Docker cannot tell.
    pub(crate) runs: bool,
    /// The Worktrees that need it, without those whose directory no longer exists.
    pub(crate) needed_by: BTreeSet<PathBuf>,
    docker: Docker,
}

impl Counted {
    /// See [`Docker::started_on`].
    pub(crate) fn started_on(&self, port_name: &str) -> Option<u16> {
        self.docker.started_on(port_name)
    }
}

/// A container counted as running, with the Leases it started on.
#[derive(Debug)]
pub(crate) struct StartedContainer {
    pub(crate) service: String,
    /// The Worktree whose Leases it holds.
    pub(crate) holder: PathBuf,
    docker: Docker,
}

impl StartedContainer {
    /// See [`Docker::started_on`].
    pub(crate) fn started_on(&self, port_name: &str) -> Option<u16> {
        self.docker.started_on(port_name)
    }
}

/// What becomes of the container a start request finds counted as running, with what `up` says of it.
#[derive(Debug)]
pub(crate) enum Verdict {
    /// It stays on its Leases: a Reuse while it runs, and otherwise started again on them.
    Keep(Vec<String>),
    /// Its Leases moved and no Worktree needs it: it is stopped, and started again on them.
    Replace(Vec<String>),
}

/// What `up` found out about a container.
#[derive(Debug)]
pub(crate) struct Brought {
    pub(crate) outcome: StartOutcome,
    pub(crate) port: Option<u16>,
    /// `Err` when the container never answered its health check, carrying its recent logs.
    pub(crate) health: Result<(), (ServiceEnd, String)>,
    /// What `up` says of a container that was already counted as running, see [`Verdict`].
    pub(crate) warnings: Vec<String>,
}

/// A Compose service is shared by the Worktrees of one Repository, so it is keyed by the Repository and its name, and
/// by the Worktree too when it is Isolated.
pub(crate) type ComposeKey = ContainerKey;

/// What [`Composes::stop_worktree`] did.
#[derive(Debug)]
pub(crate) struct WorktreeContainers {
    /// The Compose services whose container it stopped, with the Worktree of an Isolated one.
    pub(crate) stopped: Vec<(String, Option<PathBuf>)>,
    /// The Compose services whose container keeps running because other Worktrees still need it, with how many.
    pub(crate) spared: Vec<(String, usize)>,
}

/// A Compose service as the configuration declares it now, whatever its running container started from.
#[derive(Debug)]
pub(crate) struct DeclaredCompose {
    /// The container it maps to.
    pub(crate) key: ComposeKey,
    /// The service of the compose file it maps to.
    pub(crate) compose: String,
    /// The Main worktree, or the Worktree of an Isolated container.
    pub(crate) project_dir: PathBuf,
    /// The compose file `settings.compose_file` declares, relative to `project_dir`.
    pub(crate) compose_file: Option<PathBuf>,
    pub(crate) isolated: Option<Isolated>,
}

impl DeclaredCompose {
    /// The commands that drive its container in `env`, under the project name the compose file gives there.
    async fn resolve(self, env: Vec<(String, String)>) -> Result<Docker, ComposeError> {
        let (_, service, _) = self.key;
        let mut docker = Docker {
            service,
            compose: self.compose,
            project_dir: self.project_dir,
            compose_file: self.compose_file,
            project: String::new(),
            env,
            recorded_env: Vec::new(),
        };
        docker.check_available().await?;
        docker.stack(self.isolated.as_ref()).await?;
        Ok(docker)
    }
}

/// Every container Procly started from a compose file.
#[derive(Debug)]
pub(crate) struct Composes {
    ledger: Ledger,
    table: Mutex<HashMap<ComposeKey, Arc<Container>>>,
}

/// What a container is accounted in besides the table: the clock its Grace period runs on, the Leases dated when it
/// stops, and the record the next Daemon reconciles.
#[derive(Debug, Clone)]
struct Ledger {
    clock: Clock,
    /// Dated again when a container stops, so that its Leases do not expire the moment it does.
    leases: Arc<Leases>,
    records: Arc<ContainerRecords>,
    /// Where every Isolated container is recorded before it starts, so that `gc` finds it once its Worktree is
    /// removed, stopped or not.
    isolated: Arc<IsolatedRecords>,
}

#[derive(Debug, Default)]
struct Container {
    /// Held through every `docker compose` command on the container, so that a start and a stop never overlap.
    commands: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// `None` when the container was never started by Procly or has been stopped.
    alive: Option<Alive>,
    /// The Worktrees that need the container.
    worktrees: BTreeSet<PathBuf>,
    /// Bumped whenever a Worktree starts needing the container, so that a stop waiting out its Grace period knows it
    /// was overtaken.
    generation: u64,
    /// When the running Grace period ends, as time since the Unix epoch on the clock, `None` while a Worktree needs
    /// the container.
    deadline: Option<Duration>,
}

#[derive(Debug, Clone)]
struct Alive {
    docker: Docker,
    port: Option<u16>,
    grace: Duration,
}

/// Where and how `docker compose` is run for one project.
#[derive(Debug, Clone)]
struct Docker {
    service: String,
    compose: String,
    project_dir: PathBuf,
    /// The compose file `settings.compose_file` declares, relative to `project_dir`, given with `--file`. With `None`,
    /// `docker compose` finds one in `project_dir`, or reads none for a command given the project name, see
    /// [`Docker::by_project_name`].
    compose_file: Option<PathBuf>,
    project: String,
    env: Vec<(String, String)>,
    /// The part of `env` the record keeps: what reaches the engine, and the variables Procly injected.
    recorded_env: Vec<(String, String)>,
}

impl Composes {
    pub(crate) fn new(
        clock: Clock,
        leases: Arc<Leases>,
        records: ContainerRecords,
        isolated: Arc<IsolatedRecords>,
    ) -> Self {
        Self {
            ledger: Ledger {
                clock,
                leases,
                records: Arc::new(records),
                isolated,
            },
            table: Mutex::default(),
        }
    }

    /// Reconciles the containers recorded by the previous Daemon with the ones Docker runs, before any request
    /// counts them. One that still runs with the labels of its compose service is re-attached with the Worktrees
    /// that need it, and its Grace period resumes from its recorded deadline, stopping it at once when the deadline
    /// passed while no Daemon ran. Any other is forgotten and never stopped, it is no longer the container Procly
    /// started.
    pub(crate) async fn reconcile(&self) -> Result<(), StoreError> {
        let records = Arc::clone(&self.ledger.records);
        // Docker is asked about each one, and whether its Worktrees still exist is read from the disk.
        let kept = tokio::task::spawn_blocking(move || -> Result<_, StoreError> {
            Ok(records.load()?.into_iter().filter_map(judge).collect::<Vec<_>>())
        })
        .await
        .expect("loading the container records never panics")?;
        let now = self.ledger.clock.since_epoch();
        let mut expiring = Vec::new();
        let mut recorded = Vec::new();
        for record in kept {
            let key = record.key();
            let container = Arc::new(Container::reattached(record, now));
            recorded.extend(container.record(&key));
            if let Some(deadline) = container.state().deadline {
                expiring.push((key.clone(), Arc::clone(&container), deadline));
            }
            self.table().insert(key, container);
        }
        let records = Arc::clone(&self.ledger.records);
        let _ = tokio::task::spawn_blocking(move || records.replace(recorded)).await;
        for (key, container, deadline) in expiring {
            let stopping = stop_after(self.ledger.clone(), key, container, deadline, 0);
            if deadline <= now {
                stopping.await;
            } else {
                tokio::spawn(stopping);
            }
        }
        Ok(())
    }

    /// Makes sure the container of the Compose service `key` runs for `worktree`, and waits until it is healthy.
    ///
    /// A container that Procly started and that still runs is a Reuse, whatever the Worktree, unless `judge` finds
    /// that its Leases moved while no Worktree needs it: it is then stopped, once the compose file is known to publish
    /// them, and started again. Otherwise `prepare` builds what it takes to start it, on a blocking thread as `judge`
    /// runs. Either way, `plan` builds the Logical resources of the Worktree, which are created in the container when it
    /// lacks them. A failure of `judge`, `prepare` or `plan` is returned as it is, so that the caller keeps its own
    /// error type.
    pub(crate) async fn up<E, J, P, R>(
        &self,
        key: ComposeKey,
        worktree: PathBuf,
        grace: Duration,
        judge: J,
        prepare: P,
        plan: R,
    ) -> Result<Brought, E>
    where
        E: From<ComposeError> + Send + 'static,
        J: FnOnce(&Counted) -> Result<Verdict, E> + Send + 'static,
        P: FnOnce() -> Result<ComposeSpec, E> + Send + 'static,
        R: FnOnce() -> Result<Option<ResourcePlan>, E> + Send + 'static,
    {
        let container = self.container(&key);
        let _commands = container.commands.lock().await;
        let alive = container.state().alive.clone();
        let mut warnings = Vec::new();
        let mut replaced = None;
        // A container stopped from outside Procly is started again below, for the Worktrees that already needed it too.
        if let Some(mut alive) = alive {
            let runs = alive.docker.is_running().await;
            match container.judged(&alive, runs, &worktree, judge).await? {
                Verdict::Keep(said) if runs => {
                    alive.grace = grace;
                    return self.reused(&key, &container, alive, worktree, plan, said).await;
                }
                Verdict::Keep(said) => warnings = said,
                Verdict::Replace(said) => {
                    warnings = said;
                    replaced = Some(&container);
                }
            }
        }

        let spec = tokio::task::spawn_blocking(prepare)
            .await
            .map_err(ComposeError::Prepare)??;
        let port = spec.health.port;
        let began = Instant::now();
        let (docker, found) = start(&spec, &key, &self.ledger, replaced).await?;
        let (waited_out, closing) = match found {
            Begun::Started { waited_out, closing } => (waited_out, closing),
            Begun::Adopted(adopted) => {
                // Not adopted until it answers, so that a container Procly does not own is never stopped.
                if !healthy_within(&spec.health, spec.health_timeout).await {
                    return Err(ComposeError::AdoptedUnhealthy {
                        service: spec.name.clone(),
                        container: adopted.name,
                        timeout: duration::format(spec.health_timeout),
                    }
                    .into());
                }
                self.ledger.isolated(&key, &spec, &docker).await?;
                docker.create_resources(planned(plan).await?.as_ref()).await?;
                eprintln!(
                    "adopted the container {} of service {}, started outside Procly with the labels of its compose \
                     service",
                    adopted.name, spec.name
                );
                container.needed_by(Alive { docker, port, grace }, worktree);
                self.ledger.recorded(&key, &container).await;
                return Ok(Brought {
                    outcome: StartOutcome::Reused,
                    port,
                    health: Ok(()),
                    warnings,
                });
            }
        };
        let health = if let Some(end) = waited_out {
            Err(end)
        } else {
            // The health timeout covers `docker compose up --wait` and the probes together, and not the wait for a port
            // the Docker engine was still closing.
            let spent = began.elapsed().saturating_sub(closing);
            if healthy_within(&spec.health, spec.health_timeout.saturating_sub(spent)).await {
                Ok(())
            } else {
                // The timeout declared, not what was left of it, with how much of it the start took.
                Err(health_timeout(spec.health_timeout, spent))
            }
        };
        if health.is_ok() {
            let created = match planned(plan).await {
                Ok(planned) => docker.create_resources(planned.as_ref()).await.map_err(E::from),
                Err(error) => Err(error),
            };
            if let Err(error) = created {
                let needed = !container.state().worktrees.is_empty();
                if needed {
                    // Restarted after it was stopped from outside Procly: the Worktrees that already need it keep it,
                    // whatever one Worktree could not create in it.
                    container.state().alive = Some(Alive { docker, port, grace });
                    self.ledger.recorded(&key, &container).await;
                } else {
                    // A container that started but cannot hold the resources would be left running with nobody
                    // counting it.
                    let _ = docker.stop().await;
                }
                return Err(error);
            }
        }
        if let Err(end) = health {
            let logs = docker.logs(LOG_LINES).await;
            // Stopped, never removed: the data stays, and the next `up` starts it again.
            let _ = docker.stop().await;
            return Ok(Brought {
                outcome: StartOutcome::Started,
                port,
                health: Err((end, logs)),
                warnings,
            });
        }
        container.needed_by(Alive { docker, port, grace }, worktree);
        self.ledger.recorded(&key, &container).await;
        Ok(Brought {
            outcome: StartOutcome::Started,
            port,
            health: Ok(()),
            warnings,
        })
    }

    /// The Reuse of the container `key`, which runs as `alive`, by `worktree`, saying `warnings`.
    async fn reused<E, R>(
        &self,
        key: &ComposeKey,
        container: &Arc<Container>,
        alive: Alive,
        worktree: PathBuf,
        plan: R,
        warnings: Vec<String>,
    ) -> Result<Brought, E>
    where
        E: From<ComposeError> + Send + 'static,
        R: FnOnce() -> Result<Option<ResourcePlan>, E> + Send + 'static,
    {
        // A Worktree whose resources cannot be created is not counted, it is not up.
        alive.docker.create_resources(planned(plan).await?.as_ref()).await?;
        let port = alive.port;
        container.needed_by(alive, worktree);
        self.ledger.recorded(key, container).await;
        Ok(Brought {
            outcome: StartOutcome::Reused,
            port,
            health: Ok(()),
            warnings,
        })
    }

    /// The recent output of the container of `service`, whether it runs or not.
    ///
    /// A container Procly counts as running is read under the project name and in the environment it started with, or
    /// in what its record keeps of that environment once a Daemon re-attached it, whatever `env` is. It is found by its
    /// project name alone, with no compose file to read: the file may need a variable the record leaves out, or have
    /// changed since. Any other is read in `env`, in which the compose file gives the project name.
    pub(crate) async fn logs(
        &self,
        service: DeclaredCompose,
        env: Vec<(String, String)>,
    ) -> Result<String, ComposeError> {
        let docker = match self.running_docker(&service.key) {
            Some(docker) => {
                docker.check_available().await?;
                docker.by_project_name()
            }
            None => service.resolve(env).await?,
        };
        Ok(docker.logs(RECENT_LOG_LINES).await)
    }

    /// The command following the output of the container of `service`, which Procly does not follow itself:
    /// `docker compose logs -f` in the project directory, on the declared compose file when there is one, under the
    /// project name [`Composes::logs`] reads it with.
    pub(crate) async fn follow_command(
        &self,
        service: DeclaredCompose,
        env: Vec<(String, String)>,
    ) -> Result<String, ComposeError> {
        let docker = match self.running_docker(&service.key) {
            Some(docker) => docker,
            None => service.resolve(env).await?,
        };
        let file = docker
            .compose_file
            .as_ref()
            .map(|file| format!("--file {} ", shell_word(&file.to_string_lossy())))
            .unwrap_or_default();
        Ok(format!(
            "cd {} && docker compose {file}--project-name {} logs -f {}",
            shell_word(&docker.project_dir.to_string_lossy()),
            shell_word(&docker.project),
            shell_word(&docker.compose)
        ))
    }

    /// The commands that drive the container `key`, as it started, `None` when Procly counts none as running.
    fn running_docker(&self, key: &ComposeKey) -> Option<Docker> {
        let container = Arc::clone(self.table().get(key)?);
        let state = container.state();
        state.alive.as_ref().map(|alive| alive.docker.clone())
    }

    /// Lets `worktree` go of the containers every Worktree of the Repository `repository` shares, of the Compose
    /// service `name` only when given. A Worktree whose directory no longer exists stops counting too. A container no
    /// Worktree needs anymore stops once its Grace period has passed on the clock. Blocking, it reads the disk and
    /// writes the record.
    pub(crate) fn release(&self, repository: &Path, worktree: &Path, name: Option<&str>) -> Vec<Released> {
        let mut released = Vec::new();
        for (key, container) in self.shared(repository, name) {
            let let_go = {
                let mut state = container.state();
                let Some(grace) = state.alive.as_ref().map(|alive| alive.grace) else {
                    // Counted for a container that did not start again after it was stopped from outside Procly.
                    state.worktrees.remove(worktree);
                    continue;
                };
                let removed = forget_removed(&mut state.worktrees, &key.1);
                let let_go = state.worktrees.remove(worktree);
                if !let_go && !removed {
                    continue;
                }
                let others = state.worktrees.len();
                if others == 0 {
                    let deadline = self.ledger.clock.since_epoch().saturating_add(grace);
                    state.generation += 1;
                    state.deadline = Some(deadline);
                    tokio::spawn(stop_after(
                        self.ledger.clone(),
                        key.clone(),
                        Arc::clone(&container),
                        deadline,
                        state.generation,
                    ));
                }
                let_go.then(|| Released {
                    service: key.1.clone(),
                    others,
                    grace_ms: millis(grace),
                })
            };
            self.ledger.record(&key, &container);
            released.extend(let_go);
        }
        released.sort_by(|a, b| a.service.cmp(&b.service));
        released
    }

    /// What [`Composes::release`] would answer for the same arguments, without letting go of anything: no Worktree is
    /// forgotten, no stop is scheduled, nothing is recorded. Blocking, it reads the disk.
    pub(crate) fn would_release(&self, repository: &Path, worktree: &Path, name: Option<&str>) -> Vec<Released> {
        let mut released: Vec<_> = self
            .shared(repository, name)
            .into_iter()
            .filter_map(|(key, container)| {
                let state = container.state();
                let grace = state.alive.as_ref()?.grace;
                // The Worktrees whose directory is gone stop counting, the one asking included.
                let mut worktrees: BTreeSet<_> = state.worktrees.iter().filter(|path| path.exists()).cloned().collect();
                worktrees.remove(worktree).then(|| Released {
                    service: key.1.clone(),
                    others: worktrees.len(),
                    grace_ms: millis(grace),
                })
            })
            .collect();
        released.sort_by(|a, b| a.service.cmp(&b.service));
        released
    }

    /// The containers the Worktrees of the Repository `repository` share, of the Compose service `name` only when given.
    fn shared(&self, repository: &Path, name: Option<&str>) -> Vec<(ComposeKey, Arc<Container>)> {
        self.table()
            .iter()
            .filter(|((path, service, isolated), _)| {
                path == repository && isolated.is_none() && name.is_none_or(|name| name == service)
            })
            .map(|(key, container)| (key.clone(), Arc::clone(container)))
            .collect()
    }

    /// The Isolated containers of the Repository `repository` that `worktree` lets go of: its own, of the Compose
    /// service `name` only when given, and those of every Worktree whose directory no longer exists, removed without
    /// `procly down`. Blocking, it reads the disk.
    pub(crate) fn isolated_released(&self, repository: &Path, worktree: &Path, name: Option<&str>) -> Vec<ComposeKey> {
        let keys: Vec<_> = self
            .table()
            .keys()
            .filter(|(path, _, isolated)| path == repository && isolated.is_some())
            .cloned()
            .collect();
        keys.into_iter()
            .filter(|(_, service, isolated)| {
                let Some(isolated) = isolated else { return false };
                (isolated == worktree && name.is_none_or(|name| name == service)) || !isolated.exists()
            })
            .collect()
    }

    /// The keys among `keys` whose Isolated container runs, which [`Composes::stop_isolated`] would stop, without
    /// stopping any.
    pub(crate) fn would_stop_isolated(&self, keys: Vec<ComposeKey>) -> Vec<ComposeKey> {
        let table = self.table();
        let mut running: Vec<_> = keys
            .into_iter()
            .filter(|key| {
                table
                    .get(key)
                    .is_some_and(|container| container.state().alive.is_some())
            })
            .collect();
        running.sort();
        running
    }

    /// Stops the Isolated containers `keys` at once, and returns the keys of those that were running.
    pub(crate) async fn stop_isolated(&self, keys: Vec<ComposeKey>) -> Result<Vec<ComposeKey>, ComposeError> {
        let containers: Vec<_> = {
            let table = self.table();
            keys.into_iter()
                .filter_map(|key| Some((key.clone(), Arc::clone(table.get(&key)?))))
                .collect()
        };
        let mut stopped = Vec::new();
        let mut failure = None;
        for (key, result) in self.stop_containers(containers).await {
            match result {
                Ok(true) => {
                    eprintln!(
                        "stopped the Isolated container of service {} of {}, its Worktree no longer needs it",
                        key.1,
                        key.2.as_deref().unwrap_or(Path::new("")).display()
                    );
                    stopped.push(key);
                }
                Ok(false) => {}
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        stopped.sort();
        failure.map_or(Ok(stopped), Err)
    }

    /// The Isolated containers Procly started or adopted and that run, by the root of their Worktree.
    pub(crate) fn isolated(&self) -> Vec<(PathBuf, ContainerStatus)> {
        let mut isolated: Vec<_> = self
            .table()
            .iter()
            .filter_map(|((_, service, isolated), container)| {
                let worktree = isolated.clone()?;
                let state = container.state();
                let alive = state.alive.as_ref()?;
                Some((
                    worktree,
                    ContainerStatus {
                        service: service.clone(),
                        project: alive.docker.project.clone(),
                        compose: alive.docker.compose.clone(),
                        port: alive.port,
                    },
                ))
            })
            .collect();
        isolated.sort_by(|a, b| (&a.0, &a.1.service).cmp(&(&b.0, &b.1.service)));
        isolated
    }

    /// The Worktree root and the name of every container Procly started and that runs, which hold the Leases of the
    /// Main worktree, or of their own Worktree when they are Isolated.
    pub(crate) fn running(&self) -> BTreeSet<(PathBuf, String)> {
        self.table()
            .values()
            .filter_map(|container| {
                let state = container.state();
                let alive = state.alive.as_ref()?;
                Some((alive.docker.project_dir.clone(), alive.docker.service.clone()))
            })
            .collect()
    }

    /// The containers of the Worktree `worktree` counted as running, as [`Composes::running`] tells them, that Docker
    /// lists no more: they stopped on their own or from outside Procly. Blocking.
    pub(crate) fn stopped_outside(&self, worktree: &Path) -> BTreeSet<(PathBuf, String)> {
        // Copied first, since Docker takes a while to answer.
        let counted: Vec<Docker> = self
            .table()
            .values()
            .filter_map(|container| {
                let state = container.state();
                let docker = &state.alive.as_ref()?.docker;
                (docker.project_dir == worktree).then(|| docker.clone())
            })
            .collect();
        counted
            .into_iter()
            .filter(|docker| !docker.may_run())
            .map(|docker| (docker.project_dir, docker.service))
            .collect()
    }

    /// How far the container `key` holds its Leases in place for a request of the Worktree `asking` that does not start
    /// it. As [`Composes::up`] finds it: one that Docker lists no more is started on the Leases of a stopped Service,
    /// unless another Worktree needs it. Blocking, it may run `docker`.
    pub(crate) fn hold(&self, key: &ComposeKey, asking: &Path) -> Hold {
        let Some(container) = self.table().get(key).map(Arc::clone) else {
            return Hold::Needed;
        };
        let Some(docker) = container.state().alive.as_ref().map(|alive| alive.docker.clone()) else {
            return Hold::Needed;
        };
        let needed_by = container.existing_worktrees();
        if needed_by.iter().any(|worktree| worktree != asking) {
            Hold::Needed
        } else if !docker.may_run() {
            Hold::Stopped
        } else if needed_by.is_empty() {
            Hold::LetGo
        } else {
            Hold::Needed
        }
    }

    /// The Worktrees that need the container `key`, without those whose directory no longer exists, none during its
    /// Grace period. `None` when Procly does not count it as running. Blocking, it reads the disk.
    pub(crate) fn needed_by(&self, key: &ComposeKey) -> Option<BTreeSet<PathBuf>> {
        let container = Arc::clone(self.table().get(key)?);
        let counted = container.state().alive.is_some();
        counted.then(|| container.existing_worktrees())
    }

    /// The containers of the Repository `repository` counted as running, by the name of their Service.
    pub(crate) fn started(&self, repository: &Path) -> Vec<StartedContainer> {
        let mut started: Vec<_> = self
            .table()
            .iter()
            .filter(|((path, _, _), _)| path == repository)
            .filter_map(|((_, service, _), container)| {
                let docker = container.state().alive.as_ref()?.docker.clone();
                Some(StartedContainer {
                    service: service.clone(),
                    holder: docker.project_dir.clone(),
                    docker,
                })
            })
            .collect();
        started.sort_by(|a, b| a.service.cmp(&b.service));
        started
    }

    /// The containers of the Repository `repository` counted as running that some Worktree needs: the name of the
    /// Compose service, the Worktree whose Leases the container holds, and the Worktrees that need it.
    pub(crate) fn needed(&self, repository: &Path) -> Vec<(String, PathBuf, BTreeSet<PathBuf>)> {
        self.table()
            .iter()
            .filter(|((path, _, _), _)| path == repository)
            .filter_map(|((_, service, _), container)| {
                let state = container.state();
                let holder = state.alive.as_ref()?.docker.project_dir.clone();
                (!state.worktrees.is_empty()).then(|| (service.clone(), holder, state.worktrees.clone()))
            })
            .collect()
    }

    /// The key of the running container Procly started or adopted as the service `compose` of the project `project`,
    /// with the directory of its compose file and the Worktrees that need it, without those whose directory no longer
    /// exists.
    pub(crate) fn run_by(&self, project: &str, compose: &str) -> Option<(ComposeKey, PathBuf, Vec<PathBuf>)> {
        self.table().iter().find_map(|(key, container)| {
            let state = container.state();
            let docker = &state.alive.as_ref()?.docker;
            (docker.project == project && docker.compose == compose).then(|| {
                let needed_by = state.worktrees.iter().filter(|path| path.exists()).cloned().collect();
                (key.clone(), docker.project_dir.clone(), needed_by)
            })
        })
    }

    /// The host ports the running container `key` publishes, as Docker lists them now. `None` when Procly counts none as
    /// running or Docker cannot tell. Blocking.
    pub(crate) fn published_ports(&self, key: &ComposeKey) -> Option<Vec<u16>> {
        let docker = self.running_docker(key)?;
        let project = format!("label=com.docker.compose.project={}", docker.project);
        foreign::containers(&["--filter", &project], Some(&docker.env))?
            .into_iter()
            .find(|container| container.is_service(&docker.project, &docker.compose))
            .map(|container| container.ports)
    }

    /// The compose project and service of every container Procly started or adopted and that runs.
    pub(crate) fn owned(&self) -> BTreeSet<(String, String)> {
        self.table()
            .values()
            .filter_map(|container| {
                let state = container.state();
                let alive = state.alive.as_ref()?;
                Some((alive.docker.project.clone(), alive.docker.compose.clone()))
            })
            .collect()
    }

    /// Drops the Logical resource `orphan.name` from the container the Worktrees of the Repository `orphan.repository`
    /// share for the Compose service `orphan.service`, through the `drop` command of its Driver, read from the Main
    /// worktree. Each command of the Driver may run for `timeout`.
    ///
    /// The container must run: it is never started for a drop. A resource the `check` of the Driver no longer finds
    /// counts as dropped, and once dropped `forget` forgets it, unless it tells, by returning `false`, that the resource
    /// is no longer an Orphan. The container is held throughout, so that no stop overlaps the drop, and so that no `up`
    /// creates or reuses the resource between `still_orphan`, which tells whether it is still an Orphan, and `forget`.
    /// Both are blocking and run on a blocking thread.
    pub(crate) async fn drop_resource<E>(
        &self,
        orphan: ToDrop<'_>,
        timeout: Duration,
        still_orphan: impl FnOnce() -> Result<bool, E> + Send + 'static,
        forget: impl FnOnce() -> Result<bool, E> + Send + 'static,
    ) -> Result<Dropped, E>
    where
        E: From<DropError> + Send + 'static,
    {
        let ToDrop {
            repository,
            service,
            name,
            driver,
            retry,
        } = orphan;
        let not_running = || DropError::NotRunning {
            service: service.to_owned(),
            retry,
        };
        let key = (repository.to_owned(), service.to_owned(), None);
        let container = self.table().get(&key).cloned().ok_or_else(not_running)?;
        let _commands = container.commands.lock().await;
        // Worked out again under the lock: a Worktree added since `gc` collected its Orphans may use the resource now.
        if !in_blocking(still_orphan).await?? {
            return Ok(Dropped::Held);
        }
        self.drop_held(name, driver, timeout, &container, not_running).await?;
        // A Worktree added again at the same path may hold the resource again: it is handed its index outside the lock.
        if !in_blocking(forget).await?? {
            return Ok(Dropped::Held);
        }
        Ok(Dropped::Dropped)
    }

    /// Drops the Logical resource `name` from `container`, whose lock the caller holds.
    async fn drop_held(
        &self,
        name: &str,
        driver: &str,
        timeout: Duration,
        container: &Container,
        not_running: impl Fn() -> DropError,
    ) -> Result<(), DropError> {
        let alive = container.state().alive.clone().ok_or_else(&not_running)?;
        let docker = alive.docker;
        if !docker.is_running().await {
            return Err(not_running());
        }
        let driver = {
            let (driver, main) = (driver.to_owned(), docker.project_dir.clone());
            // Reading the Driver file is blocking.
            tokio::task::spawn_blocking(move || Driver::load(&driver, &main, driver::user_dir().as_deref()))
                .await
                .expect("loading a Driver never panics")?
        };
        let script = |command: &str| Driver::command(command, name, None);
        let drop = script(&driver.drop);
        let failed = |step, reason| DropError::Failed {
            driver: driver.name.clone(),
            step,
            reason,
            by_hand: format!(
                "docker compose --project-name {} exec -T {} sh -c '{drop}'",
                docker.project, docker.compose
            ),
        };
        // A check that fails because the container cannot answer yet would take the resource for gone.
        if let Some(ready) = &driver.ready {
            docker
                .succeeds(timeout, ready)
                .await
                .map_err(|reason| failed("reach", reason))?;
        }
        match docker.exec_within(timeout, &script(&driver.check)).await {
            Ok(output) if !output.status.success() => return Ok(()),
            Ok(_) => {}
            Err(error) => return Err(failed("check", error.to_string())),
        }
        docker
            .succeeds(timeout, &drop)
            .await
            .map_err(|reason| failed("drop", reason))
    }

    /// Stops every container Procly started for the Repository `repository`, without waiting for any Grace period,
    /// and returns the names of the Compose services whose container it stopped, with the Worktree of an Isolated
    /// one. A container that was not running is not named. The containers are stopped, never removed, so their
    /// volumes stay.
    pub(crate) async fn stop_repository(
        &self,
        repository: &Path,
    ) -> Result<Vec<(String, Option<PathBuf>)>, ComposeError> {
        let containers: Vec<_> = self
            .table()
            .iter()
            .filter(|((path, _, _), _)| path == repository)
            .map(|(key, container)| (key.clone(), Arc::clone(container)))
            .collect();
        let mut stopped = Vec::new();
        let mut failure = None;
        for ((_, service, isolated), result) in self.stop_containers(containers).await {
            match result {
                Ok(true) => stopped.push((service, isolated)),
                Ok(false) => {}
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        stopped.sort();
        failure.map_or(Ok(stopped), Err)
    }

    /// The Compose services of the Repository `repository` whose container runs and that an eject of the whole
    /// Repository stops although they are not only the Worktree `worktree`'s: the Isolated containers of other
    /// Worktrees, and the Shared or Logical containers that another Worktree needs or that none does. Each comes with
    /// the Worktree of an Isolated one, sorted, for the preview of that eject.
    pub(crate) fn running_outside(&self, repository: &Path, worktree: &Path) -> Vec<(String, Option<PathBuf>)> {
        running_outside(&self.table(), repository, worktree)
    }

    /// Stops what the Worktree `worktree` of the Repository `repository` holds in containers, for an eject of that
    /// Worktree alone, at once and without waiting for any Grace period. Its Isolated containers are stopped. A Shared
    /// or Logical container the Worktree is the last to need is stopped too, while one other Worktrees still need
    /// keeps running, with the Worktree no longer counted for it, and is named in `spared` with how many others need it.
    /// The containers are stopped, never removed, so their volumes stay.
    pub(crate) async fn stop_worktree(
        &self,
        repository: &Path,
        worktree: &Path,
    ) -> Result<WorktreeContainers, ComposeError> {
        let candidates: Vec<_> = self
            .table()
            .iter()
            .filter(|((path, _, isolated), _)| {
                path == repository && isolated.as_deref().is_none_or(|owner| owner == worktree)
            })
            .map(|(key, container)| (key.clone(), Arc::clone(container)))
            .collect();
        let mut stopping = Vec::new();
        let mut spared = Vec::new();
        for (key, container) in candidates {
            if key.2.is_some() {
                stopping.push((key, container));
                continue;
            }
            let others = {
                let mut state = container.state();
                if state.alive.is_none() {
                    continue;
                }
                forget_removed(&mut state.worktrees, &key.1);
                state.worktrees.remove(worktree);
                state.worktrees.len()
            };
            if others == 0 {
                stopping.push((key, container));
            } else {
                spared.push((key.1.clone(), others));
                self.ledger.recorded(&key, &container).await;
            }
        }
        let mut stopped = Vec::new();
        let mut failure = None;
        for ((_, service, isolated), result) in self.stop_containers(stopping).await {
            match result {
                Ok(true) => stopped.push((service, isolated)),
                Ok(false) => {}
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        stopped.sort();
        spared.sort();
        failure.map_or(Ok(WorktreeContainers { stopped, spared }), Err)
    }

    /// Stops the containers at once, all together, and tells for each one whether it was running.
    async fn stop_containers(
        &self,
        containers: Vec<(ComposeKey, Arc<Container>)>,
    ) -> Vec<(ComposeKey, Result<bool, ComposeError>)> {
        let mut stopping = JoinSet::new();
        for (key, container) in containers {
            let ledger = self.ledger.clone();
            stopping.spawn(async move {
                let _commands = container.commands.lock().await;
                let alive = {
                    let mut state = container.state();
                    state.worktrees.clear();
                    state.generation += 1;
                    state.deadline = None;
                    state.alive.take()
                };
                let Some(alive) = alive else {
                    return (key, Ok(false));
                };
                let stopped = alive.docker.stop().await;
                if stopped.is_ok() {
                    touch(&ledger.leases, &alive).await;
                } else {
                    // Still counted as running, so that asking again stops it.
                    container.state().alive = Some(alive);
                }
                ledger.recorded(&key, &container).await;
                (key, stopped.map(|()| true))
            });
        }
        let mut results = Vec::new();
        while let Some(result) = stopping.join_next().await {
            if let Ok(result) = result {
                results.push(result);
            }
        }
        results
    }

    fn container(&self, key: &ComposeKey) -> Arc<Container> {
        Arc::clone(self.table().entry(key.clone()).or_default())
    }

    fn table(&self) -> MutexGuard<'_, HashMap<ComposeKey, Arc<Container>>> {
        self.table
            .lock()
            .expect("the compose table mutex is never poisoned, no code panics while holding it")
    }
}

impl Container {
    /// The container of a record the previous Daemon left, which runs. Its Grace period starts now when its last
    /// Worktrees were removed while no Daemon ran.
    fn reattached(record: ContainerRecord, now: Duration) -> Self {
        let grace = Duration::from_millis(record.grace_ms);
        let worktrees: BTreeSet<PathBuf> = record.worktrees.into_iter().collect();
        let deadline = match record.deadline_ms {
            Some(deadline) => Some(Duration::from_millis(deadline)),
            None if worktrees.is_empty() => Some(now.saturating_add(grace)),
            None => None,
        };
        let docker = Docker {
            service: record.service,
            compose: record.compose,
            project_dir: record.project_dir,
            compose_file: record.compose_file,
            project: record.project,
            env: record.env.clone(),
            recorded_env: record.env,
        };
        Self {
            commands: tokio::sync::Mutex::default(),
            state: Mutex::new(State {
                alive: Some(Alive {
                    docker,
                    port: record.port,
                    grace,
                }),
                worktrees,
                generation: 0,
                deadline,
            }),
        }
    }

    /// Counts `worktree` among the Worktrees that need the container, which runs as `alive`, ending any Grace period.
    fn needed_by(&self, alive: Alive, worktree: PathBuf) {
        let mut state = self.state();
        state.alive = Some(alive);
        state.worktrees.insert(worktree);
        state.generation += 1;
        state.deadline = None;
    }

    /// What `judge` says of the container, which is counted as running as `alive` and really `runs` or not, for a start
    /// request of `worktree`. One Docker is sure stopped is no longer counted as running unless another Worktree still
    /// needs it, so that its Leases are those of a stopped Service.
    async fn judged<E, J>(self: &Arc<Self>, alive: &Alive, runs: bool, worktree: &Path, judge: J) -> Result<Verdict, E>
    where
        E: From<ComposeError> + Send + 'static,
        J: FnOnce(&Counted) -> Result<Verdict, E> + Send + 'static,
    {
        let (container, worktree, docker) = (Arc::clone(self), worktree.to_owned(), alive.docker.clone());
        // Whether the Worktrees exist is read from the disk, and Docker is asked again.
        tokio::task::spawn_blocking(move || {
            let counted = Counted {
                runs,
                needed_by: container.existing_worktrees(),
                docker,
            };
            let verdict = judge(&counted)?;
            let alone = counted.needed_by.iter().all(|path| *path == worktree);
            if !runs && alone && !counted.docker.may_run() {
                container.stopped();
            }
            Ok(verdict)
        })
        .await
        .map_err(ComposeError::Prepare)?
    }

    /// No longer counts the container as running, which ends any Grace period. The Worktrees that needed it stay
    /// counted, for the start that follows.
    fn stopped(&self) {
        let mut state = self.state();
        state.alive = None;
        state.deadline = None;
    }

    /// The Worktrees that need the container, without those whose directory no longer exists. Blocking.
    fn existing_worktrees(&self) -> BTreeSet<PathBuf> {
        let mut worktrees = self.state().worktrees.clone();
        worktrees.retain(|worktree| worktree.exists());
        worktrees
    }

    /// The record of the container of the Service `key`, `None` when it does not run.
    fn record(&self, key: &ComposeKey) -> Option<ContainerRecord> {
        let state = self.state();
        let alive = state.alive.as_ref()?;
        Some(ContainerRecord {
            repository: key.0.clone(),
            service: key.1.clone(),
            compose: alive.docker.compose.clone(),
            project: alive.docker.project.clone(),
            project_dir: alive.docker.project_dir.clone(),
            compose_file: alive.docker.compose_file.clone(),
            env: alive.docker.recorded_env.clone(),
            port: alive.port,
            grace_ms: millis(alive.grace),
            worktrees: state.worktrees.iter().cloned().collect(),
            deadline_ms: state.deadline.map(millis),
            isolated: key.2.clone(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("the container state mutex is never poisoned, no code panics while holding it")
    }
}

impl Ledger {
    /// Writes the record of the container of the Service `key` as it is now. Blocking.
    fn record(&self, key: &ComposeKey, container: &Container) {
        self.records.update(key.clone(), || container.record(key));
    }

    /// Records the Isolated container of the Service `key`, which `spec` starts under the project of `docker`, until
    /// `gc` removes it. A container that cannot be recorded is not started, `gc` would never find it.
    async fn isolated(&self, key: &ComposeKey, spec: &ComposeSpec, docker: &Docker) -> Result<(), ComposeError> {
        let (Some(isolated), Some(worktree)) = (&spec.isolated, &key.2) else {
            return Ok(());
        };
        let record = IsolatedRecord {
            repository: key.0.clone(),
            worktree: worktree.clone(),
            service: key.1.clone(),
            compose: docker.compose.clone(),
            project: docker.project.clone(),
            env: docker.recorded_env.clone(),
            pinned: isolated.pinned.clone(),
            volumes: Vec::new(),
            retention: isolated.retention,
            removed_ms: None,
            compose_file: docker.compose_file.clone(),
        };
        let records = Arc::clone(&self.isolated);
        tokio::task::spawn_blocking(move || records.record(record))
            .await
            .map_err(ComposeError::Prepare)?
            .map_err(|source| ComposeError::Record {
                service: spec.name.clone(),
                source,
            })
    }

    /// Writes the record of the container of the Service `key` as it is now, on a blocking thread.
    async fn recorded(&self, key: &ComposeKey, container: &Arc<Container>) {
        let (ledger, key, container) = (self.clone(), key.clone(), Arc::clone(container));
        let _ = tokio::task::spawn_blocking(move || ledger.record(&key, &container)).await;
    }
}

/// Compares the record of one container with what Docker runs, and keeps it, without the Worktrees whose directory
/// no longer exists, when it still runs with the labels of its compose service. Blocking.
fn judge(mut record: ContainerRecord) -> Option<ContainerRecord> {
    let label = format!(
        "the container of service {} (compose project {}, service {})",
        record.service, record.project, record.compose
    );
    let labels = [
        format!("label=com.docker.compose.project={}", record.project),
        format!("label=com.docker.compose.service={}", record.compose),
    ];
    match foreign::containers(&["--filter", &labels[0], "--filter", &labels[1]], Some(&record.env)) {
        Some(found)
            if found
                .iter()
                .any(|container| container.running && container.is_service(&record.project, &record.compose)) =>
        {
            eprintln!("{label} still runs after a restart of the Daemon, it is re-attached");
        }
        Some(_) => {
            eprintln!(
                "{label} no longer runs with the labels of its compose service after a restart of the Daemon, it is \
                 forgotten and left alone"
            );
            return None;
        }
        // Dropping the counts while the engine is down would stop the container too early once it is back.
        None => eprintln!("{label} could not be looked up, Docker did not answer, it is re-attached as recorded"),
    }
    let mut worktrees = record.worktrees.into_iter().collect();
    forget_removed(&mut worktrees, &record.service);
    record.worktrees = worktrees.into_iter().collect();
    Some(record)
}

/// Stops counting the Worktrees whose directory no longer exists, removed without `procly down`, and tells whether
/// there was one. Blocking.
fn forget_removed(worktrees: &mut BTreeSet<PathBuf>, service: &str) -> bool {
    let before = worktrees.len();
    worktrees.retain(|worktree| {
        let exists = worktree.exists();
        if !exists {
            eprintln!(
                "the Worktree {} no longer exists, it stops needing the container of service {service}",
                worktree.display()
            );
        }
        exists
    });
    worktrees.len() != before
}

/// What of the environment of `docker compose` the record of a container keeps: what reaches the engine, and the
/// variables Procly injected, named in `injected`. The rest is the caller's and may carry secrets.
fn recorded_env(env: &[(String, String)], injected: &[String]) -> Vec<(String, String)> {
    env.iter()
        .filter(|(name, _)| {
            matches!(name.as_str(), "PATH" | "HOME")
                || name.starts_with("DOCKER_")
                || name.starts_with("COMPOSE_")
                || injected.contains(name)
        })
        .cloned()
        .collect()
}

/// A duration in milliseconds, as the records and the answers carry it.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// What the Worktree needs in the container, built on a blocking thread.
async fn planned<E, R>(plan: R) -> Result<Option<ResourcePlan>, E>
where
    E: From<ComposeError> + Send + 'static,
    R: FnOnce() -> Result<Option<ResourcePlan>, E> + Send + 'static,
{
    tokio::task::spawn_blocking(plan).await.map_err(ComposeError::Plan)?
}

/// Stops the container of the Service `key` once the clock reaches `deadline`, unless a Worktree needed it again in
/// the meantime.
async fn stop_after(ledger: Ledger, key: ComposeKey, container: Arc<Container>, deadline: Duration, generation: u64) {
    let clock = &ledger.clock;
    clock.sleep(deadline.saturating_sub(clock.since_epoch())).await;
    let _commands = container.commands.lock().await;
    let alive = {
        let state = container.state();
        if state.generation != generation || !state.worktrees.is_empty() {
            return;
        }
        state.alive.clone()
    };
    let Some(alive) = alive else { return };
    match alive.docker.stop().await {
        Ok(()) => {
            {
                let mut state = container.state();
                state.alive = None;
                state.deadline = None;
            }
            ledger.recorded(&key, &container).await;
            touch(&ledger.leases, &alive).await;
            eprintln!(
                "stopped the container of service {}, no Worktree needs it",
                alive.docker.service
            );
        }
        // Still counted as running, so that the next `up` finds it and the next release schedules another stop.
        Err(error) => eprintln!("cannot stop the container of service {}: {error}", alive.docker.service),
    }
}

/// Dates the Leases of a container that just stopped as used now, so that they do not expire at once.
async fn touch(leases: &Arc<Leases>, alive: &Alive) {
    let (leases, worktree, service) = (
        Arc::clone(leases),
        alive.docker.project_dir.clone(),
        alive.docker.service.clone(),
    );
    let touched = tokio::task::spawn_blocking(move || leases.touch(&worktree, &service)).await;
    if let Ok(Err(error)) = touched {
        eprintln!("cannot date the Leases of a container that stopped: {error:#}");
    }
}

/// How [`start`] found the container of a Compose service.
#[derive(Debug)]
enum Begun {
    /// Procly started it.
    Started {
        /// The end of the wait when it was still not running, or not healthy by its own health check, after the
        /// health timeout.
        waited_out: Option<ServiceEnd>,
        /// How long the start waited for ports the Docker engine was still closing, which the health timeout does not
        /// cover.
        closing: Duration,
    },
    /// It already ran, started outside Procly, with the labels of the compose service and on its Leases.
    Adopted(ListedContainer),
}

/// Starts the container of the spec, or finds it running outside Procly for Adoption, and returns the commands that
/// drive it afterwards. Anything else holding its Leases or its container name is a conflict, and nothing is started.
/// The container `replaced`, which runs on other Leases, is stopped first, once the compose file is known to publish the
/// Leases of the spec, so that a compose file to fix stops nothing.
async fn start(
    spec: &ComposeSpec,
    key: &ComposeKey,
    ledger: &Ledger,
    replaced: Option<&Arc<Container>>,
) -> Result<(Docker, Begun), ComposeError> {
    let mut docker = Docker {
        service: spec.name.clone(),
        compose: spec.compose.clone(),
        project_dir: spec.project_dir.clone(),
        compose_file: spec.compose_file.clone(),
        project: String::new(),
        env: spec.env.clone(),
        recorded_env: recorded_env(&spec.env, &spec.injected),
    };
    docker.check_available().await?;
    let stack = docker.stack(spec.isolated.as_ref()).await?;
    let service = stack
        .services
        .get(&spec.compose)
        .ok_or_else(|| ComposeError::UnknownService {
            service: spec.name.clone(),
            compose: spec.compose.clone(),
            dir: docker.compose_dir(),
        })?;
    if spec.isolated.is_some()
        && let Some((what, key, value)) = stack.fixed_name(service)
    {
        return Err(ComposeError::FixedName {
            service: spec.name.clone(),
            compose: spec.compose.clone(),
            what,
            line: offending_line(
                spec.project_dir.clone(),
                spec.compose_file.clone(),
                spec.env.clone(),
                key,
                value,
            )
            .await,
        });
    }
    for published in &spec.published {
        if !service.publishes(published.port) {
            return Err(not_published(spec, published, service));
        }
    }
    if let Some(container) = replaced {
        let alive = container.state().alive.clone();
        if let Some(alive) = alive {
            alive.docker.stop().await?;
            container.stopped();
            ledger.recorded(key, container).await;
            eprintln!(
                "stopped the container of service {}, which no Worktree needs, to start it again on its new Leases",
                spec.name
            );
        }
    }
    let leased: Vec<u16> = spec.published.iter().map(|published| published.port).collect();
    let name = service
        .container_name
        .clone()
        .unwrap_or_else(|| format!("{}-{}-1", docker.project, spec.compose));
    let (occupants, closing) = docker.settled_occupants(&leased, &name).await;
    match occupants {
        Occupants::Service(found) => return Ok((docker, Begun::Adopted(found))),
        Occupants::Conflicts(conflicts) if !conflicts.is_empty() => {
            return Err(ComposeError::Conflict {
                service: spec.name.clone(),
                conflicts,
            });
        }
        Occupants::Conflicts(_) => {}
    }
    // Recorded before it is created, so that a container that never became healthy, which is stopped and kept, is
    // still found by `gc`.
    ledger.isolated(key, spec, &docker).await?;
    // `--wait` returns once the container runs, or is healthy when the compose file defines a health check. An
    // Isolated container starts alone: what it depends on would be started again in its project, on the same ports
    // as the containers of the Repository.
    let mut up = vec!["up", "--detach", "--wait"];
    if spec.isolated.is_some() {
        up.push("--no-deps");
    }
    up.push(&spec.compose);
    let waited_out = match tokio::time::timeout(spec.health_timeout, docker.up_retrying_on_its_name(&up, &name)).await {
        Ok(Ok(())) => None,
        Ok(Err(error)) => {
            // A container that started but never ran well would be left running with nobody counting it.
            let _ = docker.stop().await;
            return Err(error);
        }
        // `docker compose up --wait` took the whole health timeout.
        Err(_) => Some(health_timeout(spec.health_timeout, spec.health_timeout)),
    };
    Ok((docker, Begun::Started { waited_out, closing }))
}

/// Why the Lease `published` of `spec` is not a port its compose service `service` publishes: its declared port changed
/// and one of them did not follow, or else the compose file does not interpolate the Lease.
fn not_published(spec: &ComposeSpec, published: &PublishedLease, service: &StackService) -> ComposeError {
    if let Some(outdated) = &published.outdated
        && service.publishes(outdated.lease.declared)
    {
        return ComposeError::StillNeeded {
            outdated: vec![outdated.clone()],
            needed_by: spec.needed_by.clone(),
        };
    }
    if let Some(&before) = published
        .declared_before
        .iter()
        .rfind(|&&before| service.publishes(before))
    {
        return ComposeError::PublishedBefore {
            service: spec.name.clone(),
            compose: spec.compose.clone(),
            port_name: published.port_name.clone(),
            before,
            port: published.port,
            file: spec.project_dir.join(VERSIONED_FILE),
        };
    }
    ComposeError::NotPublished {
        service: spec.name.clone(),
        compose: spec.compose.clone(),
        port_name: published.port_name.clone(),
        port: published.port,
        upper: published.port_name.to_ascii_uppercase(),
        variables: spec.variables.join(", "),
    }
}

/// The compose files `docker compose` reads in a project directory when `COMPOSE_FILE` names none: the first of these,
/// and its override.
const COMPOSE_FILES: [(&str, &str); 4] = [
    ("compose.yaml", "compose.override.yaml"),
    ("compose.yml", "compose.override.yml"),
    ("docker-compose.yaml", "docker-compose.override.yaml"),
    ("docker-compose.yml", "docker-compose.override.yml"),
];

/// The line of the compose files of `project_dir` that sets `key` to `value`, as `<file>:<line>: <text>`, or the
/// setting alone when no line holds it as it is, such as one the compose file interpolates. The compose file is
/// `compose_file` when one is declared, which `--file` gives `docker compose` over `COMPOSE_FILE`.
async fn offending_line(
    project_dir: PathBuf,
    compose_file: Option<PathBuf>,
    env: Vec<(String, String)>,
    key: &'static str,
    value: String,
) -> String {
    let setting = format!("{key}: {value}");
    let found = tokio::task::spawn_blocking(move || {
        let named = compose_file.map(|file| vec![project_dir.join(file)]).or_else(|| {
            let (_, files) = env.iter().rev().find(|(name, _)| name == "COMPOSE_FILE")?;
            Some(
                std::env::split_paths(files)
                    .map(|file| project_dir.join(file))
                    .collect(),
            )
        });
        let files: Vec<PathBuf> = match named {
            Some(files) => files,
            None => COMPOSE_FILES
                .iter()
                .find(|(file, _)| project_dir.join(file).is_file())
                .map(|(file, over)| vec![project_dir.join(file), project_dir.join(over)])
                .unwrap_or_default(),
        };
        files.into_iter().find_map(|file| {
            let text = std::fs::read_to_string(&file).ok()?;
            text.lines().enumerate().find_map(|(index, line)| {
                let (found, rest) = line.trim().split_once(':')?;
                let rest = rest.trim().trim_matches(|c| c == '"' || c == '\'');
                (found == key && rest == value).then(|| format!("{}:{}: {}", file.display(), index + 1, line.trim()))
            })
        })
    })
    .await;
    found.ok().flatten().unwrap_or(setting)
}

/// What holds what the container of a Compose service needs.
#[derive(Debug)]
enum Occupants {
    /// The container of the service itself runs, started outside Procly, and publishes every Lease.
    Service(ListedContainer),
    /// What holds a Lease or the container name, empty when nothing does.
    Conflicts(Vec<Conflict>),
}

/// What one look at what holds what the container of a Compose service needs found.
#[derive(Debug)]
enum Look {
    /// Looking again would not change what it found.
    Settled(Occupants),
    /// Every conflict is a Lease whose port may be one being closed: only the Docker engine still listens on it, or
    /// `lsof` could not tell. Never empty.
    Closing(Vec<Conflict>),
}

/// What a look found, from the conflict on the container name in `conflicts`, empty when it is free, and what holds
/// each Lease that is held.
fn look(mut conflicts: Vec<Conflict>, holdings: impl IntoIterator<Item = (u16, Holding)>) -> Look {
    // A held container name is never a port being closed.
    let mut closing = conflicts.is_empty();
    for (port, holding) in holdings {
        closing &= holding.may_be_closing();
        let (occupant, stop) = holding.into_occupant(port);
        conflicts.push(Conflict {
            held: Held::Port { port },
            occupant,
            stop,
        });
    }
    if closing && !conflicts.is_empty() {
        Look::Closing(conflicts)
    } else {
        Look::Settled(Occupants::Conflicts(conflicts))
    }
}

/// Says in the Daemon log that the start of `service` waited for `ports`, and whether it `spent` the whole bound,
/// which leaves them held.
fn log_wait(service: &str, ports: &BTreeSet<u16>, waited: Duration, spent: bool) {
    let list: Vec<String> = ports.iter().map(u16::to_string).collect();
    let outcome = if spent { "it still answers" } else { "the wait is over" };
    eprintln!(
        "waited {:.1}s for port {} to close, at the start of service {service}, {outcome}",
        waited.as_secs_f64(),
        list.join(" and ")
    );
}

/// Runs the command Seed of a resource on the host, at the root of the Worktree, as a Job. It reads the resource in
/// `PROCLY_RESOURCE_URL`, `PROCLY_RESOURCE_NAME` and `PROCLY_RESOURCE`, the key of the resource.
async fn run_seed(plan: &ResourcePlan, wanted: &PlannedResource, run: &str, timeout: Duration) -> Result<(), String> {
    let mut env = plan.env.clone();
    env.extend([
        ("PROCLY_RESOURCE".to_owned(), wanted.key.clone()),
        ("PROCLY_RESOURCE_NAME".to_owned(), wanted.resource.name.clone()),
        ("PROCLY_RESOURCE_URL".to_owned(), wanted.resource.url.clone()),
    ]);
    let spec = JobSpec {
        fingerprint: Fingerprint {
            topology: Some(plan.topology.clone()),
            cwd: plan.topology.worktree.path.clone(),
            command: run.to_owned(),
        },
        env,
        timeout,
        log: None,
    };
    let jobs = Arc::clone(&plan.jobs);
    // Opening a terminal and forking are blocking system calls.
    let (id, _) = tokio::task::spawn_blocking(move || jobs.start(&spec))
        .await
        .map_err(|error| format!("cannot run the seed command: {error}"))?
        .map_err(|error| format!("cannot run the seed command: {error}"))?;
    let job = plan
        .jobs
        .get(&id)
        .ok_or_else(|| "the seed command vanished from the job table".to_owned())?;
    let reason = match job.ended().await {
        JobEnd::Exited { code: 0 } => return Ok(()),
        JobEnd::Exited { code } => format!("{run:?} exited with {code}"),
        JobEnd::Signaled { signal } => format!("{run:?} was killed by signal {signal}"),
        JobEnd::TimedOut { .. } => format!("{run:?} did not end within {}", duration::format(timeout)),
    };
    let output = tail(&job.output());
    Err(if output.is_empty() {
        reason
    } else {
        format!("{reason}: {output}")
    })
}

/// How a command that failed ended, with the end of what it printed.
fn failure(output: &Output) -> String {
    let mut printed = trimmed_output(&output.stderr);
    if printed.is_empty() {
        printed = trimmed_output(&output.stdout);
    }
    format!("{}: {}", output.status, tail(&printed))
}

/// The last [`OUTPUT_TAIL`] characters of `text`.
fn tail(text: &str) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(OUTPUT_TAIL);
    text.chars().skip(skip).collect()
}

/// The containers named `name`, running or not, in the environment `env`, at most one: empty when Docker lists none,
/// and `None` when Docker cannot tell. Blocking.
fn named(name: &str, env: &[(String, String)]) -> Option<Vec<ListedContainer>> {
    let by_name = format!("name=^{name}$");
    let listed = foreign::containers(&["--all", "--filter", &by_name], Some(env))?;
    Some(listed.into_iter().filter(|container| container.name == name).collect())
}

/// The conflict of a container that compose did not create for the service holding its container name `name`.
fn name_conflict(holder: &ListedContainer, name: &str) -> Conflict {
    Conflict {
        held: Held::ContainerName { name: name.to_owned() },
        occupant: holder.occupant(),
        stop: Some(format!("docker rm --force {name}")),
    }
}

/// Whether the stderr of a failed `docker compose up` says that the container name `name` is already in use, as the
/// Docker engine words it: `The container name "/<name>" is already in use`.
fn name_in_use(stderr: &str, name: &str) -> bool {
    stderr.contains(&format!("The container name \"/{name}\" is already in use"))
}

/// The end of a Compose service that did not become healthy within `timeout`, the health timeout it declares, its start
/// having taken `starting` of it. The steps before `docker compose up --wait` count in the start, while the command
/// itself is given the whole timeout, so a start that took longer than the timeout is told as having taken all of it.
fn health_timeout(timeout: Duration, starting: Duration) -> ServiceEnd {
    let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    ServiceEnd::HealthTimeout {
        timeout_ms: millis(timeout),
        starting_ms: Some(millis(starting.min(timeout))),
    }
}

/// Probes the health check of the Service until it passes, `true`, or `timeout` has passed, `false`.
async fn healthy_within(health: &HealthCheck, timeout: Duration) -> bool {
    let probing = async {
        while !health.passes().await {
            tokio::time::sleep(HEALTH_INTERVAL).await;
        }
    };
    tokio::time::timeout(timeout, probing).await.is_ok()
}

impl Docker {
    /// Fails with what to install when `docker compose` v2 cannot run, or with where docker looked for the plugin
    /// when it found none.
    async fn check_available(&self) -> Result<(), ComposeError> {
        let unavailable = |reason: String| ComposeError::Unavailable {
            service: self.service.clone(),
            reason,
        };
        let output = match self.output(&["version", "--short"]).await {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(unavailable("docker is not on the PATH".to_owned()));
            }
            Err(error) => return Err(unavailable(format!("cannot run docker: {error}"))),
        };
        if !output.status.success() {
            let reason = trimmed_output(&output.stderr);
            if lacks_compose_plugin(&reason) {
                return Err(ComposeError::NoPlugin {
                    service: self.service.clone(),
                    reason: no_compose_plugin_reason("the environment of this command", |name| self.variable(name)),
                });
            }
            return Err(unavailable(reason));
        }
        let version = trimmed_output(&output.stdout);
        match major(&version) {
            Some(major) if major < 2 => Err(unavailable(format!("found docker compose {version}"))),
            _ => Ok(()),
        }
    }

    /// The Lease of the Port name `port_name` the container started on, `None` when it had none.
    fn started_on(&self, port_name: &str) -> Option<u16> {
        self.variable(&format!("PORT_{}", port_name.to_ascii_uppercase()))?
            .parse()
            .ok()
    }

    /// The value of `name` in the environment `docker` runs in, where the last of 2 entries of a name wins.
    fn variable(&self, name: &str) -> Option<String> {
        self.env
            .iter()
            .rev()
            .find(|(variable, _)| variable == name)
            .map(|(_, value)| value.clone())
    }

    /// The directory of the compose file, which `docker compose` takes as the directory of the project.
    fn compose_dir(&self) -> PathBuf {
        match self.compose_file.as_deref().and_then(Path::parent) {
            Some(parent) => self.project_dir.join(parent),
            None => self.project_dir.clone(),
        }
    }

    /// Names the compose project and returns its stack. The project is named by the compose file of the project
    /// directory, unless the container is `isolated` outside the Main worktree: it is then named by the compose file
    /// of the Main worktree, the project name of the Repository, followed by the Worktree slug.
    async fn stack(&mut self, isolated: Option<&Isolated>) -> Result<Stack, ComposeError> {
        if let Some(Isolated {
            main, slug: Some(slug), ..
        }) = isolated
        {
            let repository = Self {
                project_dir: main.clone(),
                ..self.clone()
            };
            self.project = format!("{}-{slug}", repository.config().await?.name);
        }
        let stack = self.config().await?;
        self.project.clone_from(&stack.name);
        Ok(stack)
    }

    /// The effective stack of the compose file of the project directory, under the project name when it is known.
    async fn config(&self) -> Result<Stack, ComposeError> {
        let args = ["config", "--format", "json"];
        let output = if self.project.is_empty() {
            self.checked(&args).await?
        } else {
            let output = self
                .project_output(&args)
                .await
                .map_err(|error| ComposeError::Unavailable {
                    service: self.service.clone(),
                    reason: format!("cannot run docker: {error}"),
                })?;
            self.succeeded(&args, &output)?;
            output
        };
        serde_json::from_slice(&output.stdout).map_err(|source| ComposeError::Config {
            service: self.service.clone(),
            source,
        })
    }

    /// Whether the container runs, `false` when docker cannot tell. Asked by its project name alone, so that a compose
    /// file that cannot be read any more never hides a container that runs.
    async fn is_running(&self) -> bool {
        let services = ["ps", "--status", "running", "--services"];
        match self.by_project_name().project_output(&services).await {
            Ok(output) => {
                output.status.success()
                    && trimmed_output(&output.stdout)
                        .lines()
                        .any(|service| service == self.compose)
            }
            Err(_) => false,
        }
    }

    /// Whether Docker lists the container of the service, a paused or a restarting one included, or cannot tell.
    /// Blocking.
    fn may_run(&self) -> bool {
        let labels = [
            format!("label=com.docker.compose.project={}", self.project),
            format!("label=com.docker.compose.service={}", self.compose),
        ];
        foreign::containers(&["--filter", &labels[0], "--filter", &labels[1]], Some(&self.env)).is_none_or(|listed| {
            listed
                .iter()
                .any(|container| container.is_service(&self.project, &self.compose))
        })
    }

    /// What [`Docker::occupants`] finds, looked at again while every conflict is a Lease whose port may be one being
    /// closed, until [`CLOSING_BOUND`] has passed, with how long that wait lasted. Zero when the first look did not ask
    /// for one.
    async fn settled_occupants(&self, leased: &[u16], name: &str) -> (Occupants, Duration) {
        let mut since: Option<Instant> = None;
        let mut ports = BTreeSet::new();
        let (occupants, spent) = loop {
            let conflicts = match self.occupants(leased, name.to_owned()).await {
                Look::Settled(occupants) => break (occupants, false),
                Look::Closing(conflicts) => conflicts,
            };
            ports.extend(conflicts.iter().filter_map(|conflict| match conflict.held {
                Held::Port { port } => Some(port),
                _ => None,
            }));
            let since = *since.get_or_insert_with(Instant::now);
            let left = closing_bound().saturating_sub(since.elapsed());
            if left.is_zero() {
                break (Occupants::Conflicts(conflicts), true);
            }
            tokio::time::sleep(CLOSING_INTERVAL.min(left)).await;
        };
        let Some(since) = since else {
            return (occupants, Duration::ZERO);
        };
        let waited = since.elapsed();
        log_wait(&self.service, &ports, waited, spent);
        (occupants, waited)
    }

    /// The container holding the container name `name`, running or not, as [`named`] lists it.
    async fn name_holder(&self, name: &str) -> Option<Vec<ListedContainer>> {
        let (env, name) = (self.env.clone(), name.to_owned());
        tokio::task::spawn_blocking(move || named(&name, &env))
            .await
            .ok()
            .flatten()
    }

    /// Runs `docker compose up` with `up`, and runs it once more when it failed because the container name `name` of
    /// the service is in use by the service's own container: the engine may still be creating it for an `up` a health
    /// timeout cut short, which the lookup before `up` could not list yet. Until that container is listed, it looks
    /// again every [`CREATE_INTERVAL`], under the health timeout that bounds the whole `up`. A container that is not
    /// the service's own holding the name is a conflict, and `up` is not run again. When Docker cannot tell what holds
    /// the name, the error of `docker compose up` stands.
    async fn up_retrying_on_its_name(&self, up: &[&str], name: &str) -> Result<(), ComposeError> {
        let first = self.project_command(up).await;
        match &first {
            Err(ComposeError::Command { stderr, .. }) if name_in_use(stderr, name) => {}
            _ => return first,
        }
        loop {
            let Some(listed) = self.name_holder(name).await else {
                return first;
            };
            match listed.into_iter().next() {
                Some(holder) if holder.is_service(&self.project, &self.compose) => break,
                Some(holder) => {
                    return Err(ComposeError::Conflict {
                        service: self.service.clone(),
                        conflicts: vec![name_conflict(&holder, name)],
                    });
                }
                None => tokio::time::sleep(CREATE_INTERVAL).await,
            }
        }
        self.project_command(up).await
    }

    /// What holds the ports `leased` or the container name `name`, the container of the service included.
    ///
    /// The container of the service is the running one whose compose project and service labels are the expected ones
    /// exactly, `docker compose run` ones aside. On its Leases it is adopted, elsewhere it is a conflict: adopting it
    /// would move the Leases, and starting the service would recreate it.
    async fn occupants(&self, leased: &[u16], name: String) -> Look {
        let (project, compose, env, leased) = (
            self.project.clone(),
            self.compose.clone(),
            self.env.clone(),
            leased.to_owned(),
        );
        let found = tokio::task::spawn_blocking(move || {
            let labels = [
                format!("label=com.docker.compose.project={project}"),
                format!("label=com.docker.compose.service={compose}"),
            ];
            let of_service = foreign::containers(&["--filter", &labels[0], "--filter", &labels[1]], Some(&env))
                .unwrap_or_default()
                .into_iter()
                .find(|container| container.running && container.is_service(&project, &compose));
            if let Some(found) = of_service {
                if leased.iter().all(|port| found.ports.contains(port)) {
                    return Look::Settled(Occupants::Service(found));
                }
                return Look::Settled(Occupants::Conflicts(vec![Conflict {
                    held: Held::Service {
                        ports: found.ports.clone(),
                        leased,
                    },
                    occupant: found.occupant(),
                    stop: Some(format!("docker compose --project-name {project} stop {compose}")),
                }]));
            }
            let mut conflicts = Vec::new();
            if let Some(holder) = named(&name, &env)
                .unwrap_or_default()
                .into_iter()
                .find(|container| !container.is_service(&project, &compose))
            {
                conflicts.push(name_conflict(&holder, &name));
            }
            let holdings = leased
                .into_iter()
                .filter_map(|port| Some((port, foreign::holding(port, Some(&env))?)));
            look(conflicts, holdings)
        })
        .await;
        // A lookup that could not run finds nothing, and `docker compose up` reports what it runs into.
        found.unwrap_or_else(|_| Look::Settled(Occupants::Conflicts(Vec::new())))
    }

    /// The recent logs of the container.
    async fn logs(&self, lines: &str) -> String {
        let logs = ["logs", "--no-color", "--tail", lines, &self.compose];
        match self.project_output(&logs).await {
            Ok(output) => {
                let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                text.push_str(&String::from_utf8_lossy(&output.stderr));
                text
            }
            Err(_) => String::new(),
        }
    }

    /// Creates the Logical resources of the Worktree the container lacks, each one filled by its Seed.
    ///
    /// A resource that exists is left as it is, whatever it holds. One created here whose command Seed fails is
    /// dropped again, so that the next `up` seeds it afresh instead of finding it and keeping it empty.
    async fn create_resources(&self, plan: Option<&ResourcePlan>) -> Result<(), ComposeError> {
        let Some(plan) = plan else {
            return Ok(());
        };
        if let Some(ready) = &plan.driver.ready {
            self.wait_ready(plan, ready).await?;
        }
        for wanted in &plan.resources {
            let name = &wanted.resource.name;
            let template = wanted.seed.template();
            let script = |command: &str| Driver::command(command, name, template);
            // A check that cannot run says nothing about the resource: creating on its word could hit one that exists,
            // and a failed Seed would then drop it.
            match self.exec(plan, &script(&plan.driver.check)).await {
                Ok(output) if output.status.success() => continue,
                Ok(_) => {}
                Err(error) => {
                    return Err(ComposeError::Resource {
                        service: self.service.clone(),
                        driver: plan.driver.name.clone(),
                        step: "check",
                        name: name.clone(),
                        reason: error.to_string(),
                    });
                }
            }
            let creating = match (template, &plan.driver.copy) {
                (Some(_), Some(copy)) => copy,
                (Some(template), None) => {
                    return Err(ComposeError::NoCopy {
                        service: self.service.clone(),
                        driver: plan.driver.name.clone(),
                        name: name.clone(),
                        template: template.to_owned(),
                    });
                }
                (None, _) => &plan.driver.create,
            };
            self.driver_step(plan, "create", name, &script(creating)).await?;
            if let Seed::Command { run, timeout } = &wanted.seed
                && let Err(reason) = run_seed(plan, wanted, run, *timeout).await
            {
                let outcome = self.drop_created(plan, name, &script(&plan.driver.drop)).await;
                eprintln!(
                    "the seed of resource {name} of service {} failed ({reason}), {outcome}",
                    self.service
                );
                return Err(ComposeError::SeedFailed {
                    service: self.service.clone(),
                    name: name.clone(),
                    reason,
                    outcome,
                });
            }
            eprintln!("created resource {name} of service {}", self.service);
        }
        Ok(())
    }

    /// Drops a resource this very request created, and says what became of it.
    async fn drop_created(&self, plan: &ResourcePlan, name: &str, script: &str) -> String {
        match self.driver_step(plan, "drop", name, script).await {
            Ok(()) => format!(
                "the resource {name} was created by this request and has been dropped, so the next `procly up` seeds it again"
            ),
            Err(error) => format!(
                "the resource {name} was created by this request and could not be dropped ({error:#}), drop it with `docker compose exec {} sh -c '{script}'` before the next `procly up`",
                self.compose
            ),
        }
    }

    /// Polls the container until the Driver finds it ready to create resources, or `ready_timeout` has passed.
    async fn wait_ready(&self, plan: &ResourcePlan, ready: &str) -> Result<(), ComposeError> {
        let deadline = Instant::now() + plan.ready_timeout;
        loop {
            let reason = match self.exec(plan, ready).await {
                Ok(output) if output.status.success() => return Ok(()),
                Ok(output) => failure(&output),
                Err(error) => error.to_string(),
            };
            if Instant::now() >= deadline {
                return Err(ComposeError::NotReady {
                    service: self.service.clone(),
                    driver: plan.driver.name.clone(),
                    reason,
                });
            }
            tokio::time::sleep(READY_INTERVAL).await;
        }
    }

    /// Runs a command of the Driver in the container, failing with what it printed.
    async fn driver_step(
        &self,
        plan: &ResourcePlan,
        step: &'static str,
        name: &str,
        script: &str,
    ) -> Result<(), ComposeError> {
        let reason = match self.exec(plan, script).await {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => failure(&output),
            Err(error) => error.to_string(),
        };
        Err(ComposeError::Resource {
            service: self.service.clone(),
            driver: plan.driver.name.clone(),
            step,
            name: name.to_owned(),
            reason,
        })
    }

    /// Runs a shell script of the Driver of `plan` in the container of the service, which must run.
    async fn exec(&self, plan: &ResourcePlan, script: &str) -> std::io::Result<Output> {
        self.exec_within(plan.command_timeout, script).await
    }

    /// Runs a shell script in the container of the service, failing with what it printed.
    async fn succeeds(&self, timeout: Duration, script: &str) -> Result<(), String> {
        match self.exec_within(timeout, script).await {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => Err(failure(&output)),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Runs a shell script in the container of the service, which must run, for `timeout` at most.
    async fn exec_within(&self, timeout: Duration, script: &str) -> std::io::Result<Output> {
        let args = ["exec", "-T", &self.compose, "sh", "-c", script];
        match tokio::time::timeout(timeout, self.project_output(&args)).await {
            Ok(output) => output,
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("it did not end within {}", duration::format(timeout)),
            )),
        }
    }

    /// Stops the container, keeping it and its volumes.
    ///
    /// The declared compose file is given first, since `docker compose` runs the `pre_stop` hooks of the service only
    /// when it reads them there. A file it cannot read any more, or that no longer defines the service, would keep the
    /// container running for ever: it is then stopped by its project name alone, without its hooks. Any other failure,
    /// such as the one of a hook, stands.
    async fn stop(&self) -> Result<(), ComposeError> {
        let stop = ["stop", self.compose.as_str()];
        let stopped = self.project_command(&stop).await;
        let Err(error @ ComposeError::Command { .. }) = &stopped else {
            return stopped;
        };
        if self.compose_file.is_none() || self.is_defined().await {
            return stopped;
        }
        if self.by_project_name().project_command(&stop).await.is_err() {
            return stopped;
        }
        eprintln!(
            "stopped the container of service {} by its project name alone, any pre_stop hook of the service did not \
             run: {}",
            self.service,
            printable::line(&error.to_string())
        );
        Ok(())
    }

    /// Whether `docker compose` finds the service in the compose file. Asked with `ps`, which reads the file as `stop`
    /// does, where `config` also refuses one `stop` accepts, such as one whose `env_file` is missing.
    async fn is_defined(&self) -> bool {
        self.project_output(&["ps", "--quiet", &self.compose])
            .await
            .is_ok_and(|output| output.status.success())
    }

    /// The same commands without the declared compose file, for those that find the container by its project name
    /// alone: `docker compose` then reads no file, whatever became of it since the container started.
    fn by_project_name(&self) -> Self {
        Self {
            compose_file: None,
            ..self.clone()
        }
    }

    async fn project_command(&self, args: &[&str]) -> Result<(), ComposeError> {
        let output = self
            .project_output(args)
            .await
            .map_err(|error| ComposeError::Unavailable {
                service: self.service.clone(),
                reason: format!("cannot run docker: {error}"),
            })?;
        self.succeeded(args, &output)
    }

    async fn checked(&self, args: &[&str]) -> Result<Output, ComposeError> {
        let output = self.output(args).await.map_err(|error| ComposeError::Unavailable {
            service: self.service.clone(),
            reason: format!("cannot run docker: {error}"),
        })?;
        self.succeeded(args, &output)?;
        Ok(output)
    }

    fn succeeded(&self, args: &[&str], output: &Output) -> Result<(), ComposeError> {
        if output.status.success() {
            return Ok(());
        }
        Err(ComposeError::Command {
            service: self.service.clone(),
            args: args.join(" "),
            stderr: trimmed_output(&output.stderr),
        })
    }

    /// Runs a command on the project once its name is known.
    async fn project_output(&self, args: &[&str]) -> std::io::Result<Output> {
        let mut command = vec!["--project-name", self.project.as_str()];
        command.extend_from_slice(args);
        self.output(&command).await
    }

    /// Runs `docker compose` with the arguments in the project directory, on the declared compose file when there is
    /// one, in the environment the compose file interpolates. The program is looked up on the `PATH` of that
    /// environment, which is the caller's.
    ///
    /// Once the project name is known, the `COMPOSE_PROJECT_NAME` of that environment is left out: when it cannot read
    /// the file, `docker compose` acts on the project this variable names rather than on the one of `--project-name`,
    /// which may be the container of another Worktree. The file still interpolates the variable, as the project name.
    async fn output(&self, args: &[&str]) -> std::io::Result<Output> {
        // The Isolated container of a Worktree removed without `procly down` is still found by its project name, with
        // no compose file to read.
        let project_dir = self.project_dir.clone();
        let (dir, file) = if tokio::task::spawn_blocking(move || project_dir.exists())
            .await
            .unwrap_or(false)
        {
            (self.project_dir.as_path(), self.compose_file.as_deref())
        } else {
            (Path::new("/"), None)
        };
        let file = file.map(|file| [OsStr::new("--file"), file.as_os_str()]);
        let project_name = |name: &str| name == "COMPOSE_PROJECT_NAME" && !self.project.is_empty();
        Command::from(spawn::command("docker"))
            .arg("compose")
            .args(file.iter().flatten())
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(
                self.env
                    .iter()
                    .filter(|(name, _)| !project_name(name))
                    .map(|(name, value)| (name, value)),
            )
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
    }
}

/// The part of `docker compose config --format json` Procly reads.
#[derive(Debug, Deserialize)]
struct Stack {
    name: String,
    #[serde(default)]
    services: BTreeMap<String, StackService>,
    #[serde(default)]
    networks: BTreeMap<String, StackNetwork>,
}

#[derive(Debug, Deserialize)]
struct StackService {
    #[serde(default)]
    ports: Vec<StackPort>,
    /// The name the compose file gives the container, which is `<project>-<service>-1` when it gives none.
    container_name: Option<String>,
    /// The networks the service joins by their key in the stack, `default` when it names none.
    networks: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct StackNetwork {
    /// The name of the network in the engine, which is `<project>_<key>` when the compose file gives none.
    name: Option<String>,
}

impl Stack {
    /// What the compose service `compose` has a fixed name for, which 2 projects cannot both use: its container, or
    /// a network it joins. Told as what it is, the key that fixes it and the name.
    fn fixed_name(&self, service: &StackService) -> Option<(String, &'static str, String)> {
        if let Some(name) = &service.container_name {
            return Some(("the name of its container".to_owned(), "container_name", name.clone()));
        }
        let default = BTreeMap::from([("default".to_owned(), serde_json::Value::Null)]);
        let joined = service.networks.as_ref().unwrap_or(&default);
        joined.keys().find_map(|key| {
            let name = self.networks.get(key)?.name.as_ref()?;
            (*name != format!("{}_{key}", self.name))
                .then(|| (format!("the name of its network {key}"), "name", name.clone()))
        })
    }
}

#[derive(Debug, Deserialize)]
struct StackPort {
    /// A port, or a range such as `8000-8010`, as text or as a number depending on the compose version.
    published: Option<HostPort>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum HostPort {
    Number(u64),
    Text(String),
}

impl StackService {
    /// Whether one of the ports of the service is published on `port` of the host.
    fn publishes(&self, port: u16) -> bool {
        self.ports
            .iter()
            .filter_map(|mapping| mapping.published.as_ref())
            .any(|published| {
                let text = match published {
                    HostPort::Number(number) => number.to_string(),
                    HostPort::Text(text) => text.clone(),
                };
                match text.split_once('-') {
                    Some((first, last)) => matches!(
                        (first.parse::<u16>(), last.parse::<u16>()),
                        (Ok(first), Ok(last)) if (first..=last).contains(&port)
                    ),
                    None => text.parse() == Ok(port),
                }
            })
    }
}

/// The major version in `2.29.1` or `v2.29.1`.
pub(crate) fn major(version: &str) -> Option<u32> {
    version.trim_start_matches('v').split('.').next()?.parse().ok()
}

/// Whether `stderr` is how a docker that has no `compose` plugin refuses the probe of its version: on its flag, or on
/// the command itself. Only how its first line that says something starts is read, since docker can print its usage
/// after it.
pub(crate) fn lacks_compose_plugin(stderr: &str) -> bool {
    let reason = stderr.trim_start();
    reason.starts_with("unknown flag") || reason.starts_with("docker: unknown command")
}

/// What to say of a docker that found no `compose` plugin in `environment`, whose variables `variable` reads. Its
/// configuration, read from `DOCKER_CONFIG` or else from under `HOME`, can declare where plugins are, so another
/// value of either can hide one that is installed, and installing Docker again would not help.
pub(crate) fn no_compose_plugin_reason(environment: &str, variable: impl Fn(&str) -> Option<String>) -> String {
    let in_effect = |name| variable(name).unwrap_or_else(|| "unset".to_owned());
    format!(
        "docker found no compose plugin in {environment}, with HOME={} and DOCKER_CONFIG={}, the plugin is usually \
         declared in $HOME/.docker/config.json (cliPluginsExtraDirs)",
        in_effect("HOME"),
        in_effect("DOCKER_CONFIG")
    )
}

/// The output of a command as trimmed text, an invalid UTF-8 sequence read as a replacement character.
/// `text` as one word of a shell command, single quoted unless it holds only characters a shell reads as they are.
pub(super) fn shell_word(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_./-:@%+=,".contains(character))
    {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// See [`Composes::running_outside`].
fn running_outside(
    table: &HashMap<ComposeKey, Arc<Container>>,
    repository: &Path,
    worktree: &Path,
) -> Vec<(String, Option<PathBuf>)> {
    let mut running: Vec<_> = table
        .iter()
        .filter(|((path, _, isolated), container)| {
            let state = container.state();
            path == repository
                && state.alive.is_some()
                && match isolated {
                    Some(owner) => owner != worktree,
                    None => state.worktrees.is_empty() || state.worktrees.iter().any(|needing| needing != worktree),
                }
        })
        .map(|((_, service, isolated), _)| (service.clone(), isolated.clone()))
        .collect();
    running.sort();
    running
}

fn trimmed_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_conflict_on_the_container_name_of_the_service_is_its_name_in_use() {
        let stderr = "Container pcl-9288-40-db-1 Creating \nContainer pcl-9288-40-db-1 Error response from daemon: \
                      Conflict. The container name \"/pcl-9288-40-db-1\" is already in use by container \
                      \"663947f8e2ef\". You have to remove (or rename) that container to be able to reuse that name.";

        assert!(name_in_use(stderr, "pcl-9288-40-db-1"));
        assert!(!name_in_use(stderr, "pcl-9288-40-cache-1"));
        assert!(!name_in_use(stderr, "db-1"));
        assert!(!name_in_use(
            "Error response from daemon: No such image: alpine:nope",
            "pcl-9288-40-db-1"
        ));
    }

    #[test]
    fn a_health_timeout_keeps_the_timeout_declared_and_tells_what_the_start_took() {
        assert_eq!(
            health_timeout(Duration::from_secs(8), Duration::from_millis(3856)),
            ServiceEnd::HealthTimeout {
                timeout_ms: 8000,
                starting_ms: Some(3856),
            }
        );
        assert_eq!(
            health_timeout(Duration::from_secs(8), Duration::from_millis(8500)),
            ServiceEnd::HealthTimeout {
                timeout_ms: 8000,
                starting_ms: Some(8000),
            }
        );
    }

    #[test]
    fn a_container_that_does_not_run_names_the_drop_to_run_again() {
        let not_running = |retry| {
            DropError::NotRunning {
                service: "db".to_owned(),
                retry,
            }
            .to_string()
        };

        assert!(not_running("procly gc --repository --apply").ends_with(
            "start it with `procly up db` in the Main worktree and run `procly gc --repository --apply` again"
        ),);
        assert!(
            not_running("procly gc --apply")
                .ends_with("start it with `procly up db` in the Main worktree and run `procly gc --apply` again"),
        );
    }

    /// Whether the look at one Lease held as `holding` asks for another one.
    fn looks_again(conflicts: Vec<Conflict>, holding: Holding) -> bool {
        matches!(look(conflicts, [(24000, holding)]), Look::Closing(_))
    }

    #[test]
    fn a_look_is_taken_again_only_while_every_conflict_is_a_port_that_may_be_closing() {
        assert!(looks_again(Vec::new(), Holding::EngineOnly));
        assert!(looks_again(Vec::new(), Holding::Unread));
        assert!(!looks_again(Vec::new(), Holding::Unseen));
        let named = Holding::Named {
            occupant: crate::protocol::Occupant::Process {
                pid: 10,
                command: "node".to_owned(),
            },
            stop: "kill 10".to_owned(),
        };
        let held = look(Vec::new(), [(24000, Holding::Unread), (24001, named)]);
        assert!(matches!(held, Look::Settled(Occupants::Conflicts(conflicts)) if conflicts.len() == 2));

        let name = Conflict {
            held: Held::ContainerName {
                name: "app-db-1".to_owned(),
            },
            occupant: crate::protocol::Occupant::Container {
                name: "app-db-1".to_owned(),
                project: None,
                service: None,
            },
            stop: None,
        };
        assert!(!looks_again(vec![name], Holding::EngineOnly));

        let free = look(Vec::new(), []);
        assert!(matches!(free, Look::Settled(Occupants::Conflicts(conflicts)) if conflicts.is_empty()));
    }

    #[test]
    fn a_missing_compose_plugin_is_read_from_the_first_line_that_says_something() {
        assert!(lacks_compose_plugin("\n  \n  unknown flag: --short\nUsage:  docker"));
        assert!(!lacks_compose_plugin("Usage:  docker\nunknown flag: --short"));
    }

    fn record(service: &str, worktrees: &[&str], isolated: Option<&str>) -> ContainerRecord {
        ContainerRecord {
            repository: PathBuf::from("/p/work/acme/.git"),
            service: service.to_owned(),
            compose: service.to_owned(),
            project: "acme".to_owned(),
            project_dir: PathBuf::from("/p/work/acme"),
            env: Vec::new(),
            port: None,
            grace_ms: 1000,
            worktrees: worktrees.iter().map(PathBuf::from).collect(),
            deadline_ms: None,
            isolated: isolated.map(PathBuf::from),
            compose_file: None,
        }
    }

    fn table(records: Vec<ContainerRecord>) -> HashMap<ComposeKey, Arc<Container>> {
        records
            .into_iter()
            .map(|record| {
                let key = record.key();
                (key, Arc::new(Container::reattached(record, Duration::ZERO)))
            })
            .collect()
    }

    #[test]
    fn the_containers_an_eject_of_the_repository_stops_for_other_worktrees_are_told_from_the_records() {
        let table = table(vec![
            // Shared, and another Worktree needs it.
            record("db", &["/p/work/acme", "/p/work/acme-login"], None),
            // Shared, and only the current Worktree needs it: nothing of another Worktree.
            record("queue", &["/p/work/acme-login"], None),
            // Shared, and in its Grace period, so that no Worktree needs it.
            record("mail", &[], None),
            // Isolated for the current Worktree, and for another one.
            record("cache", &["/p/work/acme-login"], Some("/p/work/acme-login")),
            record("cache", &["/p/work/acme"], Some("/p/work/acme")),
        ]);

        let listed = running_outside(&table, Path::new("/p/work/acme/.git"), Path::new("/p/work/acme-login"));

        assert_eq!(
            listed,
            [
                ("cache".to_owned(), Some(PathBuf::from("/p/work/acme"))),
                ("db".to_owned(), None),
                ("mail".to_owned(), None),
            ]
        );
        assert_eq!(
            running_outside(&table, Path::new("/p/work/other/.git"), Path::new("/p/work/acme-login")),
            []
        );
    }

    #[test]
    fn a_word_of_the_follow_command_is_quoted_only_when_a_shell_would_misread_it() {
        assert_eq!(shell_word("/src/app-feature"), "/src/app-feature");
        assert_eq!(shell_word("/src/my app"), "'/src/my app'");
        assert_eq!(shell_word("it's"), r"'it'\''s'");
        assert_eq!(shell_word(""), "''");
    }

    fn service(ports: &str) -> StackService {
        serde_json::from_str(&format!("{{\"ports\": {ports}}}")).unwrap()
    }

    #[test]
    fn a_service_publishes_the_port_a_mapping_publishes() {
        let service = service(r#"[{"target": 80, "published": "24000"}, {"target": 81, "published": 24001}]"#);
        assert!(service.publishes(24000));
        assert!(service.publishes(24001));
        assert!(!service.publishes(80));
    }

    #[test]
    fn a_service_publishes_every_port_of_a_published_range() {
        let service = service(r#"[{"target": 80, "published": "8000-8010"}]"#);
        assert!(service.publishes(8000));
        assert!(service.publishes(8010));
        assert!(!service.publishes(8011));
    }

    fn fixed(stack: &str) -> Option<(String, &'static str, String)> {
        let stack: Stack = serde_json::from_str(stack).unwrap();
        stack.fixed_name(&stack.services["db"])
    }

    #[test]
    fn a_stack_whose_names_compose_gives_after_the_project_fixes_none() {
        assert_eq!(
            fixed(r#"{"name": "app", "services": {"db": {}}, "networks": {"default": {"name": "app_default"}}}"#),
            None
        );
        let back = r#"{"name": "app", "services": {"db": {"networks": {"back": null}}},
            "networks": {"default": {"name": "pinned"}, "back": {"name": "app_back"}}}"#;
        // A network the service does not join is none of its business.
        assert_eq!(fixed(back), None);
        // A service on the network of the host joins none of the stack.
        assert_eq!(
            fixed(r#"{"name": "app", "services": {"db": {"network_mode": "host"}}}"#),
            None
        );
    }

    #[test]
    fn a_container_name_or_the_name_of_a_joined_network_is_fixed() {
        assert_eq!(
            fixed(r#"{"name": "app", "services": {"db": {"container_name": "pg"}}}"#),
            Some((
                "the name of its container".to_owned(),
                "container_name",
                "pg".to_owned()
            ))
        );
        assert_eq!(
            fixed(r#"{"name": "app", "services": {"db": {}}, "networks": {"default": {"name": "shared"}}}"#),
            Some((
                "the name of its network default".to_owned(),
                "name",
                "shared".to_owned()
            ))
        );
    }

    #[tokio::test]
    async fn the_offending_line_is_found_in_the_compose_file_or_told_as_a_setting() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("compose.yaml"),
            "services:\n  db:\n    container_name: \"pg\"\n  cache:\n    container_name: ${NAME:-redis}\n",
        )
        .unwrap();
        let line = |value: &str| {
            offending_line(
                dir.path().to_owned(),
                None,
                Vec::new(),
                "container_name",
                value.to_owned(),
            )
        };

        assert_eq!(
            line("pg").await,
            format!(
                "{}:3: container_name: \"pg\"",
                dir.path().join("compose.yaml").display()
            )
        );
        // Interpolated, so no line of the file holds the name the stack gives.
        assert_eq!(line("redis").await, "container_name: redis");
    }

    #[test]
    fn a_mapping_without_a_host_port_publishes_nothing() {
        assert!(!service(r#"[{"target": 80}]"#).publishes(80));
        assert!(!service("[]").publishes(80));
    }

    #[test]
    fn the_record_keeps_what_reaches_the_engine_and_the_injected_variables_only() {
        let env: Vec<(String, String)> = [
            ("PATH", "/usr/bin"),
            ("HOME", "/home/dev"),
            ("DOCKER_HOST", "unix:///run/docker.sock"),
            ("COMPOSE_PROFILES", "dev"),
            ("API_TOKEN", "secret"),
            ("PORT_DB", "5432"),
            ("PORT_DB", "24000"),
            ("DATABASE_URL", "postgres://localhost:24000/app"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
        let injected = ["PORT_DB".to_owned(), "DATABASE_URL".to_owned()];

        let kept: Vec<_> = recorded_env(&env, &injected)
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();

        // The caller's own `PORT_DB` comes first and the injected one wins, as when `docker compose` ran.
        assert_eq!(
            kept,
            [
                "PATH=/usr/bin",
                "HOME=/home/dev",
                "DOCKER_HOST=unix:///run/docker.sock",
                "COMPOSE_PROFILES=dev",
                "PORT_DB=5432",
                "PORT_DB=24000",
                "DATABASE_URL=postgres://localhost:24000/app",
            ]
        );
    }

    #[test]
    fn the_major_version_of_compose_is_read_with_or_without_a_v() {
        assert_eq!(major("2.29.1"), Some(2));
        assert_eq!(major("v5.6.0"), Some(5));
        assert_eq!(major("1.29.2"), Some(1));
        assert_eq!(major("unknown"), None);
    }
}
