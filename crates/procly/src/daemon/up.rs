//! `up`: the Services a request brings up, in the order their needs give, and what each one is started with.
//!
//! The configuration of the Worktree is read once per request into a [`Scope`], so that every step of one `up` sees
//! the same declarations.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::compose::{
    ComposeError, ComposeKey, ComposeSpec, Counted, Isolated, PlannedResource, PublishedLease, ResourcePlan, Verdict,
};
use super::doctor::held_by;
use super::ended::ServiceRun;
use super::environment::{self, DeclaredService, Leasing, MainDeclaration};
use super::health::HealthCheck;
use super::held::Admission;
use super::lease::{Scope as LeaseScope, WaitBudget};
use super::mismatch::Expectation;
use super::portless::{self, Wanted};
use super::runner::Runner;
use super::service::{Proof, Relation, Service, ServiceError, ServiceSpec, Start};
use super::{Registry, blocking, expected, foreign, message, read_config, requester, starting, topology_of};
use crate::config::{Config, IsolationMode, ServiceConfig, ServiceKind};
use crate::driver::{self, Driver};
use crate::protocol::{CoveredService, ErrorKind, Occupant, Response, ServiceEnd, StaleLease, StartOutcome, UpService};
use crate::topology::{self, Topology};
use crate::{guard, ports, status};

/// What `failed` says when a blocking step of `up` could not run to its end.
const START_FAILED: &str = "the service could not be started";

/// What `alias` says when its blocking step could not run to its end.
const ALIAS_FAILED: &str = "the Portless alias could not be made";

/// The Port names that are the scheme of the protocol their port speaks, such as the `smtp` and `http` ports `procly
/// init` gives a Mailpit.
const SCHEMES: [&str; 5] = ["amqp", "http", "https", "redis", "smtp"];

/// The Worktree a request is about and its configuration, read once for the whole request, and what the request may
/// still wait for the ports its Leases prefer. Every clone of it is the same request, and shares that.
#[derive(Debug, Clone)]
pub(super) struct Scope {
    topology: Topology,
    config: Arc<Config>,
    budget: Arc<WaitBudget>,
}

impl Scope {
    /// The Worktree holding `cwd` and its configuration. Blocking, it runs git and reads the configuration.
    pub(super) fn of(cwd: &Path) -> anyhow::Result<Self> {
        let topology = topology_of(cwd)?;
        let config = Arc::new(read_config(&topology.worktree.path)?);
        Ok(Self::new(topology, config))
    }

    /// The Worktree of `topology` for a request that has not waited for any port yet.
    fn new(topology: Topology, config: Arc<Config>) -> Self {
        Self {
            topology,
            config,
            budget: Arc::default(),
        }
    }

    pub(super) fn config(&self) -> &Config {
        &self.config
    }

    pub(super) fn worktree(&self) -> &Path {
        &self.topology.worktree.path
    }

    /// The declaration of the Service `name`, which must be declared.
    pub(super) fn declared(&self, name: &str) -> anyhow::Result<&ServiceConfig> {
        super::declared(&self.config, self.worktree(), name)
    }

    /// The Service `name`, as its environment is worked out from.
    fn service<'a>(&'a self, registry: &'a Registry, name: &'a str) -> anyhow::Result<DeclaredService<'a>> {
        Ok(DeclaredService {
            registry,
            topology: &self.topology,
            config: &self.config,
            name,
            declared: self.declared(name)?,
            budget: &self.budget,
        })
    }

    /// Checks that starting the Services of `order` in turn, once `stopping` is stopped, would not be refused, for a
    /// declared port or for a Group that does not run while a Service it covers runs on its own, and returns the first
    /// refusal of `order`. A Group of `stopping` counts as not running. The Services it covers that run on their own
    /// are listed there for their ports only: stopping the Group does not stop them. Nothing is granted nor stored.
    /// Blocking.
    pub(super) fn rehearse_start(
        &self,
        registry: &Registry,
        order: &[String],
        stopping: &[String],
    ) -> anyhow::Result<()> {
        let worktree = self.worktree();
        environment::rehearse_start(
            registry,
            &self.topology,
            &self.config,
            order,
            stopping,
            &self.budget,
            |name, declared| {
                if let Some(covers) = &declared.covers
                    && (stopping.iter().any(|stopped| stopped == name) || !registry.services.runs(worktree, name))
                {
                    registry.services.refuse_covered_running(worktree, name, covers)?;
                }
                Ok(())
            },
        )
    }

    /// Whether the Compose service `name`, which must be declared, runs one container per Worktree.
    fn is_isolated(&self, name: &str) -> bool {
        self.config
            .services
            .get(name)
            .is_some_and(|declared| self.config.isolation(declared) == IsolationMode::Isolated)
    }

    /// The container of the Compose service `name`: the one of the Worktree when it is Isolated, else the one every
    /// Worktree of the Repository shares.
    pub(super) fn compose_key(&self, name: &str) -> ComposeKey {
        let owner = self.is_isolated(name).then(|| self.worktree().to_owned());
        (self.topology.git_common_dir.clone(), name.to_owned(), owner)
    }

    /// The declaration the Leases of the Compose service `name` follow, see [`MainDeclaration::read`]. Blocking,
    /// finding the Main worktree runs git.
    fn main_declaration(&self, name: &str) -> anyhow::Result<Option<MainDeclaration>> {
        let main = self.topology.main()?.worktree.path;
        Ok(MainDeclaration::read(&self.topology, &main, &self.config, name))
    }

    /// See [`environment::undeclared_warning`]. Blocking.
    fn undeclared_warning(&self, registry: &Registry, name: &str) -> anyhow::Result<Option<String>> {
        Ok(environment::undeclared_warning(
            registry,
            &self.topology,
            &self.config,
            name,
        )?)
    }

    /// Fails when starting a Compose service of `order` would, as its declared port changed while another Worktree
    /// needs its container. Blocking.
    pub(super) fn refuse_still_needed(&self, registry: &Registry, order: &[String]) -> anyhow::Result<()> {
        for name in order {
            if self.declared(name)?.compose.is_none() {
                continue;
            }
            if let Some(needed_by) = registry.composes.needed_by(&self.compose_key(name)) {
                self.outdated_unless_needed(registry, name, &needed_by)?;
            }
        }
        Ok(())
    }

    /// The Leases of the Compose service `name` that did not follow a declared port that changed. An error when there
    /// are some and another Worktree than this one is among `needed_by`, those that need the container, unless this one
    /// declares other ports than the Main worktree: it did not ask for the change, so it shares the container as it is.
    /// Blocking.
    fn outdated_unless_needed(
        &self,
        registry: &Registry,
        name: &str,
        needed_by: &BTreeSet<PathBuf>,
    ) -> anyhow::Result<Vec<StaleLease>> {
        let Some(declaration) = self.main_declaration(name)? else {
            return Ok(Vec::new());
        };
        let outdated = declaration.outdated(registry, &self.topology.git_common_dir, name)?;
        if declaration.disagreement.is_none()
            && !outdated.is_empty()
            && needed_by.iter().any(|path| path != self.worktree())
        {
            return Err(ComposeError::StillNeeded {
                outdated,
                needed_by: needed_by.iter().cloned().collect(),
            }
            .into());
        }
        Ok(outdated.into_iter().map(|outdated| outdated.lease).collect())
    }

    /// Where the container of the Compose service `name` reads its compose file from, and where an Isolated one takes
    /// its project name from. Blocking, finding the Main worktree runs git.
    pub(super) fn project(&self, name: &str) -> anyhow::Result<(PathBuf, Option<Isolated>)> {
        let main = self.topology.main()?.worktree.path;
        if !self.is_isolated(name) {
            return Ok((main, None));
        }
        let worktree = &self.topology.worktree;
        let slug = (!worktree.main).then(|| worktree.slug.clone());
        let pinned = environment::pinned_branch(&self.topology, &self.config)?.map(str::to_owned);
        let retention = self
            .config
            .services
            .get(name)
            .and_then(|declared| declared.retention)
            .unwrap_or_default();
        Ok((
            worktree.path.clone(),
            Some(Isolated {
                main,
                slug,
                pinned,
                retention,
            }),
        ))
    }

    /// The Services to bring up for `name`, needs first, or for every Service no Group covers without `name`.
    pub(super) fn start_order(&self, name: Option<&str>) -> anyhow::Result<Vec<String>> {
        match name {
            Some(name) => {
                self.declared(name)?;
                Ok(self.config.start_order(name)?)
            }
            None => Ok(self.config.start_order_all()?),
        }
    }
}

/// Who asked [`reach`] for its Services, and the release gate it runs under.
#[derive(Debug, Clone, Copy)]
pub(super) struct Caller<'a> {
    /// The pid of the requesting command, when the kernel tells it: neither it nor any of its ancestors is ever warned
    /// of as a Foreign process, since it would be told to stop itself or the agent that ran it.
    pub(super) pid: Option<i32>,
    /// The admission of a Restart, under which each start and each read of the Leases happens.
    pub(super) admission: Option<&'a Admission>,
}

/// Brings up the Services `name` needs, each one healthy before the next starts, then `name`, and answers with
/// where to reach it. Without `name`, brings up every Service no Group covers. Starts nothing when a start of that
/// order would be refused for a declared port of a Process service or a Group, or for a Group over a Service it covers
/// that runs on its own. Stops at the first Service that does not become healthy. `env` is held as the environment of
/// the last `up` of every Service of the order, a refused `up` included. `peer` is the pid of the requesting command,
/// when the kernel tells it.
pub(super) async fn up(
    registry: &Arc<Registry>,
    name: Option<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    gitignore: bool,
    peer: Option<i32>,
) -> Response {
    let planned = {
        let name = name.clone();
        // Resolving the Topology runs git, and reading the configuration is blocking.
        blocking(START_FAILED, move || {
            let scope = Scope::of(&cwd)?;
            let order = scope.start_order(name.as_deref())?;
            Ok((scope, order))
        })
        .await
    };
    let (scope, order) = match planned {
        Ok(planned) => planned,
        Err(message) => return Response::Error { message, kind: None },
    };
    // Before any start, so that a Service that does not become healthy can be restarted once its cause is fixed.
    for current in &order {
        registry.held.hold(scope.worktree(), current, &env);
    }
    let rehearsed = {
        let (registry, scope, order) = (Arc::clone(registry), scope.clone(), order.clone());
        // Reading the Leases and probing their ports is blocking.
        blocking(START_FAILED, move || {
            // A Compose service is judged when its container starts, a running one keeps its ports.
            let judged: Vec<String> = order
                .into_iter()
                .filter(|current| scope.declared(current).is_ok_and(|declared| declared.compose.is_none()))
                .collect();
            Ok(scope.rehearse_start(&registry, &judged, &[]).map_err(refused))
        })
        .await
    };
    if let Err(response) = rehearsed
        .map_err(|message| Box::new(Response::Error { message, kind: None }))
        .and_then(|rehearsed| rehearsed)
    {
        return *response;
    }
    let caller = Caller {
        pid: peer,
        admission: None,
    };
    reach(registry, &scope, name, &order, &env, gitignore, caller).await
}

/// Brings up the Services of `order`, the start order of `name`, each one healthy before the next starts, in `env`,
/// and answers as [`up`] does. With the admission of a Restart in `caller`, each start and each read of the Leases
/// happens under the release gate of the Worktree, and none once a Worktree release has begun.
pub(super) async fn reach(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: Option<String>,
    order: &[String],
    env: &[(String, String)],
    gitignore: bool,
    caller: Caller<'_>,
) -> Response {
    let admission = caller.admission;
    let mut reached = Vec::new();
    // One warning is enough for a Portless that does not answer, the next call would fail the same way.
    let mut portless_warned = false;
    for current in order {
        let (supervised, mut warnings, (outcome, via, port, health, doubt)) =
            match start(registry, scope, current, env, gitignore, admission).await {
                Ok(mut running) => (running.supervised(), running.take_warnings(), running.wait().await),
                Err(response) => {
                    return match *response {
                        Response::Conflict { service, conflicts, .. } => Response::Conflict {
                            service,
                            conflicts,
                            needed_by: name.as_ref().filter(|target| *target != current).cloned(),
                        },
                        other => other,
                    };
                }
            };
        if let Err((end, output)) = health {
            warnings.extend(holder_warnings(registry, scope, supervised.as_deref(), env).await);
            return Response::Unhealthy {
                service: current.clone(),
                outcome,
                end,
                output,
                needed_by: name.as_ref().filter(|target| *target != current).cloned(),
                warnings,
            };
        }
        // Reading a Lease grants it when it is gone, which a Restart must not do once its Worktree was released.
        let admitted = match admission {
            Some(admission) => match admission.admit().await {
                Some(guard) => Some(guard),
                None => return super::restart::refused(admission, current),
            },
            None => None,
        };
        let found_running = (outcome == StartOutcome::Reused).then(|| match &supervised {
            Some(service) => FoundRunning::Process(service.lease_ports().to_vec()),
            None => FoundRunning::Container(scope.compose_key(current)),
        });
        let (leased, covered) = match read_reach(registry, scope, current, found_running, port).await {
            Ok(reach) => reach,
            Err(message) => return Response::Error { message, kind: None },
        };
        if scope.config.settings.portless && !portless_warned {
            let failed = alias(registry, scope, current, &leased).await;
            portless_warned = failed.is_some();
            warnings.extend(failed);
        }
        warnings.extend(doubt.map(|doubt| doubt_warning(current, doubt)));
        drop(admitted);
        // Once the release gate is let go: listing the processes takes as long as `lsof` does, which a Worktree release
        // must never wait on.
        if outcome == StartOutcome::Started {
            warnings.extend(foreign_warnings(registry, scope, current, caller.pid).await);
        }
        // What listens on the port may not be the Service when the Daemon doubts it, so it is not greeted in its name.
        if let Some(supervised) = supervised.filter(|_| doubt.is_none()) {
            let own = std::iter::once((current.as_str(), &leased));
            let covered = covered.iter().map(|(name, leased)| (name.as_str(), leased));
            warnings.extend(tls_warnings(&supervised, scope, own.chain(covered)).await);
        }
        let covers = reached_through(current, outcome, covered);
        reached.push(UpService {
            warnings,
            covers,
            ..leased.into_up(current.clone(), outcome, via)
        });
    }
    // The Service that was asked for comes last, after everything it needs.
    match (name, reached.pop()) {
        (Some(_), Some(target)) => Response::Up {
            service: target.service,
            outcome: target.outcome,
            via: target.via,
            port: target.port,
            url: target.url,
            ports: target.ports,
            needs: reached,
            urls: target.urls,
            warnings: target.warnings,
            covers: target.covers,
        },
        (None, Some(last)) => {
            reached.push(last);
            Response::UpAll { services: reached }
        }
        (name, None) => Response::Error {
            message: format!("no service {} to start", name.unwrap_or_default()),
            kind: None,
        },
    }
}

/// Where a Service found running takes the ports it runs on from.
enum FoundRunning {
    /// The Leases the Service, or the Group covering it, was started on.
    Process(Vec<u16>),
    /// What its container publishes, which Docker tells.
    Container(ComposeKey),
}

/// The reach of the Service `name`, and of each Service it covers when it is a Group, for the answer of `up`. A Service
/// found running is reached on the ports it runs on, whatever the Leases its Worktree reads now. `probed` is the port
/// its health check probes.
async fn read_reach(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    found_running: Option<FoundRunning>,
    probed: Option<u16>,
) -> Result<(Leased, Vec<(String, Leased)>), String> {
    let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
    // Reading the Leases and the Driver, and asking Docker, is blocking.
    let (leased, covered) = blocking(START_FAILED, move || {
        let started_on = match found_running {
            Some(FoundRunning::Process(ports)) => Some(ports),
            Some(FoundRunning::Container(key)) => registry.composes.published_ports(&key),
            None => None,
        };
        let read = |name: &str| {
            let leased = match &started_on {
                Some(ports) => leases_started_on(&registry, &scope, name, ports),
                None => service_leases(&registry, &scope, name),
            }?;
            Ok(leased.without_foreign_urls(scope.declared(name)?))
        };
        let leased = read(&name)?;
        Ok((leased, covered_reaches(&name, scope.declared(&name)?, read)?))
    })
    .await?;
    // The Lease probed is the one of the running Service, not the one its declaration read now would probe. For a
    // covered Service that Lease was worked out from the declaration, so it gives way when the Service was not started
    // on it.
    let health_port = match probed {
        Some(probed) if leased.ports.values().all(|&lease| lease != probed) => leased.health_port,
        probed => probed,
    };
    Ok((Leased { health_port, ..leased }, covered))
}

/// What holds a port of a Lease of `supervised`, a Service that did not become healthy, as `up` warns of it. Its tree
/// is gone, so what answers there is something else. Nothing for a Compose service, whose ports are checked before its
/// container starts.
async fn holder_warnings(
    registry: &Arc<Registry>,
    scope: &Scope,
    supervised: Option<&Service>,
    env: &[(String, String)],
) -> Vec<String> {
    let Some(supervised) = supervised else {
        return Vec::new();
    };
    let (registry, scope) = (Arc::clone(registry), scope.clone());
    let (ports, env) = (supervised.lease_ports().to_vec(), env.to_owned());
    // Asking Docker and `lsof` what holds a port is blocking.
    blocking(START_FAILED, move || Ok(held_ports(&registry, &scope, &ports, &env)))
        .await
        .unwrap_or_default()
}

/// Each Service of `covered` the Group `group` covers, reached through the Group with its `outcome`, as `up` of that
/// Service would answer. The warnings of `up` are all on the Group, which is what was started.
fn reached_through(group: &str, outcome: StartOutcome, covered: Vec<(String, Leased)>) -> Vec<UpService> {
    covered
        .into_iter()
        .map(|(service, leased)| leased.into_up(service, outcome, Some(group.to_owned())))
        .collect()
}

/// How a Service that was started or found running turned out to be: its outcome, the Group running it, the Lease its
/// health check probes, its health and the port the Daemon could not judge.
type Waited = (
    StartOutcome,
    Option<String>,
    Option<u16>,
    Result<(), (ServiceEnd, String)>,
    Option<u16>,
);

impl Running {
    /// The Service whose processes listen on the Leases, the Group for a covered one. `None` for a Compose service.
    fn supervised(&self) -> Option<Arc<Service>> {
        match self {
            Self::Process { service, .. } => Some(Arc::clone(service)),
            Self::Covered { group, .. } => Some(Arc::clone(group)),
            Self::Compose { .. } => None,
        }
    }

    /// What `up` says of the container of a Compose service it found, taken out of it.
    fn take_warnings(&mut self) -> Vec<String> {
        match self {
            Self::Compose { warnings, .. } => std::mem::take(warnings),
            Self::Process { .. } | Self::Covered { .. } => Vec::new(),
        }
    }

    /// Waits for the health of the Service.
    async fn wait(self) -> Waited {
        match self {
            Self::Process {
                service,
                outcome,
                doubt,
            } => {
                let health = service.healthy().await.map_err(|end| (end, service.output()));
                (outcome, None, service.port(), health, doubt)
            }
            Self::Covered {
                group,
                name,
                port,
                doubt,
            } => {
                let health = group.healthy().await.map_err(|end| (end, group.output()));
                (StartOutcome::Reused, Some(name), port, health, doubt)
            }
            Self::Compose {
                outcome, port, health, ..
            } => (outcome, None, port, health, None),
        }
    }
}

/// What holds each of the `ports` of the Leases of the Service `name`, one line each, with the command that stops or
/// finds it. A Lease declared `foreign` is left out, a process Procly does not start is expected there. Docker runs in
/// `env`, the environment of the `up`. Blocking.
fn held_ports(registry: &Registry, scope: &Scope, ports: &[u16], env: &[(String, String)]) -> Vec<String> {
    ports
        .iter()
        .filter(|&&port| !is_foreign_lease(registry, scope, port))
        .filter_map(|&port| {
            let (occupant, stop) = foreign::listening_occupant(port, Some(env))?;
            let runner = Runner::of(registry, &occupant);
            let held = format!(
                "port {port} of its Lease is held by {}",
                held_by(&occupant, runner.as_ref())
            );
            Some(match (runner.as_ref().and_then(Runner::stop).or(stop), occupant) {
                (Some(stop), _) => format!("{held}, stop it with `{stop}`"),
                (None, Occupant::Unknown { find, .. }) => format!("{held}, find it with `{find}`"),
                (None, _) => held,
            })
        })
        .collect()
}

/// Whether `port` is the Lease of a Port name declared `foreign` in the configuration of `scope`.
fn is_foreign_lease(registry: &Registry, scope: &Scope, port: u16) -> bool {
    let Ok(Some(key)) = registry.leases.bound_to(&scope.topology.git_common_dir, port) else {
        return false;
    };
    scope
        .config
        .services
        .get(&key.service)
        .and_then(|declared| declared.ports.get(&key.port_name))
        .is_some_and(|declared| declared.foreign)
}

/// What `up` says of a Service found running that the Daemon kept without being able to list the processes to tell
/// that its tree is what listens on `port`.
fn doubt_warning(service: &str, port: u16) -> String {
    format!(
        "the Daemon cannot list the processes, so it cannot tell that {service} is what listens on port {port}: it kept \
         the service as it was after a restart of the Daemon, and the process that answers may be another"
    )
}

/// What `up` says of each port `supervised` listens on that answers TLS while `up` gives it an `http://` URL, which then
/// fails. `reached` holds the Service reached and each one it covers when it is a Group, with their Leases.
async fn tls_warnings(
    supervised: &Service,
    scope: &Scope,
    reached: impl Iterator<Item = (&str, &Leased)>,
) -> Vec<String> {
    let http: Vec<(&str, &str, u16)> = reached
        .filter_map(|(name, leased)| Some((name, leased, scope.declared(name).ok()?)))
        .flat_map(|(name, leased, declared)| {
            http_ports(declared, leased).map(move |(port_name, port)| (name, port_name, port))
        })
        .collect();
    if http.is_empty() {
        return Vec::new();
    }
    let tls = supervised
        .tls_ports(http.iter().map(|&(_, _, port)| port).collect())
        .await;
    http.into_iter()
        .filter(|(_, _, port)| tls.contains(port))
        .map(|(name, port_name, port)| {
            format!(
                "port {port_name} of {name} ({port}) answers HTTPS, so its http:// URL fails: rename the port to https \
                 in procly.toml"
            )
        })
        .collect()
}

/// The Leases of a Service declared as `declared` with an `http://` URL, by Port name, without the one an HTTP health
/// check probes, which the Service answers in plain HTTP, nor a `foreign` one, for a process Procly does not start.
fn http_ports<'a>(declared: &'a ServiceConfig, leased: &'a Leased) -> impl Iterator<Item = (&'a str, u16)> + use<'a> {
    let checked = declared.health.http().and(leased.health_port);
    leased.ports.iter().filter_map(move |(port_name, &port)| {
        let http = leased.urls.get(port_name).is_some_and(|url| url.starts_with("http://"));
        let foreign = declared.ports.get(port_name).is_some_and(|declared| declared.foreign);
        (http && !foreign && checked != Some(port)).then_some((port_name.as_str(), port))
    })
}

/// What `up` says of each Foreign process listening from the directory of the Process service `name` it started, which
/// the Service may fail against, as a second dev server of the same package does. Nothing for a Compose service or a
/// Group, nothing of a process expected on the ports it listens on, see [`expected::is_expected`], nothing of the
/// requesting command `requested_by` nor of any of its ancestors, and nothing when the system cannot be read: the
/// warning never fails `up`.
async fn foreign_warnings(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    requested_by: Option<i32>,
) -> Vec<String> {
    let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
    // Listing the processes runs `lsof` and `ps`.
    blocking(START_FAILED, move || {
        Ok(foreign_listening(&registry, &scope, &name, requested_by))
    })
    .await
    .unwrap_or_default()
}

/// As [`foreign_warnings`]. Blocking.
fn foreign_listening(registry: &Registry, scope: &Scope, name: &str, requested_by: Option<i32>) -> Vec<String> {
    let Ok(declared) = scope.declared(name) else {
        return Vec::new();
    };
    let Ok(ServiceKind::Process { run }) = declared.kind(name) else {
        return Vec::new();
    };
    let Some(directory) = guard::service_directory(run, scope.worktree()) else {
        return Vec::new();
    };
    let directory = scope.worktree().join(directory);
    let directory = topology::canonicalize(&directory).unwrap_or(directory);
    let listening = foreign::listening_from(&directory, &super::status::owned(registry));
    if listening.is_empty() {
        return Vec::new();
    }
    let lineage = requested_by.map(requester::lineage).unwrap_or_default();
    listening
        .iter()
        .filter(|listener| !lineage.contains(&listener.pid) && !expected::is_expected(registry, listener, &directory))
        .map(|listener| {
            format!(
                "foreign process {pid} {command} {ports} listens from the directory {name} runs in, started outside \
                 Procly: {name} may fail against it, stop it with `kill {pid}` or see `procly status`",
                pid = listener.pid,
                command = listener.command,
                ports = status::ports_text(&listener.ports),
            )
        })
        .collect()
}

/// The answer of `env`: the variables Procly injects into the Service `name` of the Worktree holding `cwd`, and what is
/// worth knowing of its Leases. Blocking.
pub(super) fn service_environment(registry: &Registry, name: &str, cwd: &Path) -> anyhow::Result<Response> {
    let scope = Scope::of(cwd)?;
    let service = scope.service(registry, name)?;
    let mut variables = match service.declared.kind(name)? {
        ServiceKind::Group { covers, .. } => {
            environment::check(name, service.declared)?;
            environment::injected_group(&service, covers, Leasing::AsGranted)?.variables
        }
        ServiceKind::Process { .. } | ServiceKind::Compose { .. } => {
            environment::injected(&service, Leasing::AsGranted)?.variables
        }
    };
    variables.sort();
    let warnings = scope.undeclared_warning(registry, name)?.into_iter().collect();
    Ok(Response::Env { variables, warnings })
}

/// A Service that was started or found running.
enum Running {
    /// A Process service, whose health is still to be waited for.
    Process {
        service: Arc<Service>,
        outcome: StartOutcome,
        /// The port the Daemon could not tell what listens on, for a Service found running that it could not judge.
        doubt: Option<u16>,
    },
    /// A Service covered by a Group that runs, whose health is the Group's, still to be waited for.
    Covered {
        group: Arc<Service>,
        /// The name of the Group.
        name: String,
        /// The Lease its health check probes.
        port: Option<u16>,
        /// As for [`Running::Process`], for the Group.
        doubt: Option<u16>,
    },
    /// A Compose service, already waited for: `health` tells whether its container answered in time, and if not,
    /// how it ended and its recent logs.
    Compose {
        outcome: StartOutcome,
        port: Option<u16>,
        health: Result<(), (ServiceEnd, String)>,
        /// What `up` says of a container it found counted as running.
        warnings: Vec<String>,
    },
}

/// Starts the Service `name`, or finds it running. A Service being stopped still holds its port, so this waits
/// for its tree to be gone and asks again.
async fn start(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    env: &[(String, String)],
    gitignore: bool,
    admission: Option<&Admission>,
) -> Result<Running, Box<Response>> {
    loop {
        // Held until the start is decided and made, the container of a Compose service included, so that a release
        // finds in place what was started, and a start after the release begins is refused.
        let admitted = match admission {
            Some(admission) => match admission.admit().await {
                Some(guard) => Some(guard),
                None => return Err(Box::new(super::restart::refused(admission, name))),
            },
            None => None,
        };
        let started = {
            let (registry, scope, name, env) = (Arc::clone(registry), scope.clone(), name.to_owned(), env.to_owned());
            // Writing the generated files, granting the Leases and forking are blocking.
            blocking(START_FAILED, move || {
                Ok(start_service(&registry, &scope, &name, env, gitignore).map_err(refused))
            })
            .await
        };
        let started = started
            .map_err(|message| Box::new(Response::Error { message, kind: None }))
            .and_then(|started| started)?;
        match started {
            Started::Process(Start::Ready { service, outcome, .. }) => {
                // A Service found running that the Daemon kept without being able to list the processes is judged now
                // if they can be listed, rather than answered for.
                match service.prove().await {
                    Proof::Done => {
                        return Ok(Running::Process {
                            service,
                            outcome,
                            doubt: None,
                        });
                    }
                    Proof::Unreadable(port) => {
                        return Ok(Running::Process {
                            service,
                            outcome,
                            doubt: Some(port),
                        });
                    }
                    Proof::Gone => {
                        drop(admitted);
                        service.ended().await;
                    }
                }
            }
            Started::Covered { group, name, port } => match group.prove().await {
                Proof::Done => {
                    return Ok(Running::Covered {
                        group,
                        name,
                        port,
                        doubt: None,
                    });
                }
                Proof::Unreadable(doubt) => {
                    return Ok(Running::Covered {
                        group,
                        name,
                        port,
                        doubt: Some(doubt),
                    });
                }
                Proof::Gone => {
                    drop(admitted);
                    group.ended().await;
                }
            },
            Started::Process(Start::Stopping(service)) => {
                drop(admitted);
                service.ended().await;
            }
            Started::Compose { grace, disagreement } => {
                let mut running = up_compose(registry, scope, name, grace, env.to_owned()).await?;
                let undeclared = {
                    let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
                    // Read once the Leases are granted, since the start may have been the first to need them.
                    blocking("the Leases could not be read", move || {
                        scope.undeclared_warning(&registry, &name)
                    })
                    .await
                    .map_err(|message| Box::new(Response::Error { message, kind: None }))?
                };
                if let Running::Compose { warnings, .. } = &mut running {
                    warnings.splice(0..0, disagreement.into_iter().chain(undeclared));
                }
                return Ok(running);
            }
        }
    }
}

/// The answer to a start request that failed with `error`: a Conflict when it is a Group asked to start over a Service
/// it covers that runs on its own, which the caller frees, and a failure of Procly otherwise.
pub(super) fn refused(error: anyhow::Error) -> Box<Response> {
    let kind = match error.downcast_ref::<ServiceError>() {
        Some(ServiceError::CoveredRunning { .. }) => Some(ErrorKind::Conflict),
        Some(ServiceError::Spawn { .. } | ServiceError::Output { .. } | ServiceError::NoPid { .. }) | None => None,
    };
    Box::new(Response::Error {
        message: message(error),
        kind,
    })
}

/// What a start request found out about the Service it asked for.
enum Started {
    Process(Start),
    /// A Service covered by a Group that runs, which nothing was started for.
    Covered {
        group: Arc<Service>,
        /// The name of the Group.
        name: String,
        /// The Lease its health check probes, since the Group has none of its own.
        port: Option<u16>,
    },
    /// A Compose service, whose container is started by [`up_compose`].
    Compose {
        grace: Duration,
        /// What `up` says when this Worktree declares other ports for it than the Main worktree.
        disagreement: Option<String>,
    },
}

fn start_service(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    env: Vec<(String, String)>,
    gitignore: bool,
) -> anyhow::Result<Started> {
    let worktree = scope.worktree().to_owned();
    let declared = scope.declared(name)?;
    // Also on a Reuse, so that `--gitignore` is honored whenever it is asked. A Service whose ports do not check out
    // fails here, before any file is written or Lease granted.
    environment::check(name, declared)?;
    // All or nothing, before the Env file is rendered, which moves the Leases its Derived variables read: a start
    // refused for a declared port, of the Service or of any Service its Group covers, moves and yields no Lease.
    // Its ports only: `Services::start` judges a Group over the Services it covers, under the start mutex.
    if declared.compose.is_none() {
        let only = [name.to_owned()];
        environment::rehearse_start(
            registry,
            &scope.topology,
            &scope.config,
            &only,
            &[],
            &scope.budget,
            |_, _| Ok(()),
        )?;
    }
    environment::mirror(registry, &scope.topology, &scope.config, gitignore, &scope.budget)?;
    // The Services the Service covers when it is a Group, or the Group covering it.
    let relation = match declared.kind(name)? {
        ServiceKind::Compose { .. } => {
            return Ok(Started::Compose {
                grace: scope.config.grace_period(declared),
                disagreement: scope
                    .main_declaration(name)?
                    .and_then(|declaration| declaration.disagreement),
            });
        }
        ServiceKind::Group { covers, .. } => Relation::Group { covers },
        ServiceKind::Process { .. } => match scope.config.group_of(name) {
            Some(by) => Relation::Covered { by },
            None => Relation::Alone,
        },
    };
    // Dated again once it ends, so that a Service which ran longer than the expiry keeps its Leases. A Group holds
    // the Leases of the Services it covers.
    let touched = match relation {
        Relation::Group { covers } => covers.to_vec(),
        Relation::Covered { .. } | Relation::Alone => vec![name.to_owned()],
    };
    // Counted as running for its Leases from before their grant, which `service_spec` makes and which still counts it
    // as stopped, until the start is recorded or has failed, when the hold is dropped.
    let mut hold = None;
    let start = registry.services.start::<anyhow::Error>(&worktree, name, relation, || {
        hold = Some(registry.being_started.hold(&worktree, &touched));
        let spec = service_spec(registry, scope, name, env)?;
        starting::gate(name);
        Ok(spec)
    });
    drop(hold);
    let start = start?;
    match start {
        Start::Ready {
            service,
            outcome: StartOutcome::Reused,
            via: Some(group),
        } => {
            // The Group has no Lease of its own, the covered Service has one the caller wants to hear of.
            let port = environment::injected(&scope.service(registry, name)?, Leasing::AsGranted)?.health_port;
            return Ok(Started::Covered {
                group: service,
                name: group,
                port,
            });
        }
        Start::Ready {
            ref service,
            outcome: StartOutcome::Started,
            ..
        } => {
            let started = ServiceRun {
                name: name.to_owned(),
                covers: match relation {
                    Relation::Group { covers } => covers.to_vec(),
                    Relation::Covered { .. } | Relation::Alone => Vec::new(),
                },
            };
            let runs = |other: &str| registry.services.runs(&worktree, other);
            registry.ended.started(&worktree, &started, runs);
            let (registry, service) = (Arc::clone(registry), Arc::clone(service));
            tokio::spawn(async move {
                service.ended().await;
                let touched = tokio::task::spawn_blocking(move || {
                    touched
                        .iter()
                        .try_for_each(|name| registry.leases.touch(&worktree, name))
                })
                .await;
                if let Ok(Err(error)) = touched {
                    eprintln!("cannot date the Leases of a service that ended: {error:#}");
                }
            });
        }
        Start::Ready { .. } | Start::Stopping(_) => {}
    }
    Ok(Started::Process(start))
}

/// What the Process service or the Group `name` runs: its command, its environment on top of the one of the caller,
/// and how it is checked. Run under the start mutex, so that 2 Worktrees starting at once never get the same port.
fn service_spec(
    registry: &Registry,
    scope: &Scope,
    name: &str,
    env: Vec<(String, String)>,
) -> anyhow::Result<ServiceSpec> {
    let service = scope.service(registry, name)?;
    let declared = service.declared;
    let (command, variables, health, lease_ports, covers, port_plans) = match declared.kind(name)? {
        ServiceKind::Process { run } => {
            let injected = environment::injected(&service, Leasing::Starting)?;
            let health = HealthCheck::declared(injected.health_port, &declared.health);
            let lease_ports = injected.leases.values().copied().collect();
            let port_plans = injected.plan(name, declared).into_iter().collect();
            (
                ports::render(run, &injected.leases),
                injected.variables,
                health,
                lease_ports,
                Vec::new(),
                port_plans,
            )
        }
        ServiceKind::Group { run, covers } => {
            let injected = environment::injected_group(&service, covers, Leasing::Starting)?;
            // Healthy once every Service it covers is.
            let health = HealthCheck {
                port: None,
                http: None,
                covered: injected.checks,
            };
            (
                run.to_owned(),
                injected.variables,
                health,
                injected.lease_ports,
                covers.to_vec(),
                injected.plans,
            )
        }
        ServiceKind::Compose { .. } => {
            unreachable!("a Compose service is brought up by up_compose, start_service never asks for its spec")
        }
    };
    // After the environment of the caller, so that a `PORT` of its own never wins over the Lease.
    let mut env = env;
    env.extend(variables);
    let worktree = scope.worktree().to_owned();
    // A tree may listen on any Lease of its Worktree, the Lease of another Service may be a port this one declares.
    let mut worktree_leases: Vec<u16> = registry
        .leases
        .bound_to_worktrees()?
        .into_iter()
        .filter(|lease| lease.repository == scope.topology.git_common_dir && lease.worktree == worktree)
        .map(|lease| lease.port)
        .collect();
    worktree_leases.extend(&lease_ports);
    let ports = Expectation {
        plans: port_plans,
        worktree_leases,
    };
    Ok(ServiceSpec {
        command,
        cwd: worktree.clone(),
        env,
        health,
        lease_ports,
        ports,
        covers,
        health_timeout: scope.config.health_timeout(declared),
        name: name.to_owned(),
        worktree,
        topology: scope.topology.clone(),
        restart: scope.config.restart_policy(declared),
        idle: scope.config.idle_timeout(declared),
        stop_signal: declared.stop_signal.unwrap_or_default(),
    })
}

/// Starts the container of the Compose service `name`, or finds it running for another Worktree, and waits until it
/// is healthy.
async fn up_compose(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    grace: Duration,
    env: Vec<(String, String)>,
) -> Result<Running, Box<Response>> {
    let worktree = scope.worktree().to_owned();
    let isolated = scope.is_isolated(name);
    // An Isolated container belongs to its Worktree alone, nobody is left to wait for once it lets go.
    let grace = if isolated { Duration::ZERO } else { grace };
    let key = scope.compose_key(name);
    // Counted as running for its Leases from before their grant, which `prepare_compose` makes and which still counts
    // it as stopped, until `composes.up` returns, once the container is recorded or its start has failed, so that
    // `plan_resources` keeps the Leases it runs on.
    let hold = Arc::new(Mutex::new(None));
    let take_hold = {
        let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
        let hold = Arc::clone(&hold);
        move || -> anyhow::Result<()> {
            // The Worktree whose Leases the container holds, as they are granted: the Main worktree for a shared one.
            let holder = if isolated {
                scope.worktree().to_owned()
            } else {
                scope.topology.main()?.worktree.path
            };
            let taken = registry.being_started.hold(&holder, std::slice::from_ref(&name));
            *hold
                .lock()
                .expect("the hold of a start is never poisoned, no code panics while holding it") = Some(taken);
            Ok(())
        }
    };
    let judge = {
        let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
        let take_hold = take_hold.clone();
        move |counted: &Counted| {
            take_hold()?;
            judge_counted(&registry, &scope, &name, counted)
        }
    };
    let prepare = {
        let (registry, scope, name, env) = (Arc::clone(registry), scope.clone(), name.to_owned(), env.clone());
        move || {
            take_hold()?;
            let spec = prepare_compose(&registry, &scope, &name, env)?;
            starting::gate(&name);
            Ok(spec)
        }
    };
    let plan = {
        let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
        move || plan_resources(&registry, &scope, &name, env)
    };
    let retention = isolated.then(|| {
        let declared = scope.config.services.get(name);
        (
            (key.0.clone(), key.1.clone(), worktree.clone()),
            declared.and_then(|declared| declared.retention).unwrap_or_default(),
        )
    });
    let brought = registry
        .composes
        .up::<anyhow::Error, _, _, _>(key, worktree, grace, judge, prepare, plan)
        .await;
    drop(hold);
    match brought {
        Ok(brought) => {
            // A container that already ran was recorded with the policy of its last start, the one declared now applies.
            if let Some((key, retention)) = retention
                && brought.outcome == StartOutcome::Reused
            {
                let registry = Arc::clone(registry);
                let retained = tokio::task::spawn_blocking(move || registry.isolated.retain(&key, retention)).await;
                if let Ok(Err(error)) = retained {
                    eprintln!("cannot record the retention policy of service {name}: {error:#}");
                }
            }
            Ok(Running::Compose {
                outcome: brought.outcome,
                port: brought.port,
                health: brought.health,
                warnings: brought.warnings,
            })
        }
        Err(error) => match error.downcast::<ComposeError>() {
            Ok(ComposeError::Conflict { service, conflicts }) => Err(Box::new(Response::Conflict {
                service,
                conflicts,
                needed_by: None,
            })),
            Ok(error) => Err(Box::new(Response::Error {
                message: message(error),
                kind: None,
            })),
            Err(error) => Err(Box::new(Response::Error {
                message: message(error),
                kind: None,
            })),
        },
    }
}

/// Whether the container of the Compose service `name`, found `counted` as running, stays on its Leases, and what `up`
/// says of it. While no Worktree needs it, its Leases are granted as for a start, and it is replaced when it did not
/// start on them. A Worktree that needs it keeps it where it is: another one refuses an `up` onto a declared port that
/// changed, or shares it as it is, see [`Scope::outdated_unless_needed`], and the one asking is told what moves it. One
/// that stopped while only this Worktree needs it starts again on Leases that moved, so nothing is left to tell.
/// Blocking.
fn judge_counted(registry: &Registry, scope: &Scope, name: &str, counted: &Counted) -> anyhow::Result<Verdict> {
    let outdated = scope.outdated_unless_needed(registry, name, &counted.needed_by)?;
    let others = counted.needed_by.iter().any(|path| path != scope.worktree());
    if !counted.runs && !others {
        return Ok(Verdict::Keep(Vec::new()));
    }
    if !counted.needed_by.is_empty() {
        return Ok(Verdict::Keep(
            outdated.iter().map(status::stale_container_lease).collect(),
        ));
    }
    let service = scope.service(registry, name)?;
    let moved: Vec<String> = environment::leases(&service, Leasing::Starting)?
        .into_iter()
        .filter_map(|(port_name, port)| {
            let from = counted.started_on(&port_name).filter(|&from| from != port)?;
            Some(format!(
                "Lease {name}.{port_name} moved from port {from} to port {port}, so the container of {name}, which no \
                 Worktree needed, was stopped and started again on it"
            ))
        })
        .collect();
    Ok(if moved.is_empty() {
        Verdict::Keep(moved)
    } else {
        Verdict::Replace(moved)
    })
}

/// What it takes to start the container of the Compose service `name`. Run only when the container does not run, or runs
/// on other Leases with no Worktree needing it, so that the Leases of the Main worktree are granted anew then and never
/// under a container that is needed.
fn prepare_compose(
    registry: &Registry,
    scope: &Scope,
    name: &str,
    env: Vec<(String, String)>,
) -> anyhow::Result<ComposeSpec> {
    let service = scope.service(registry, name)?;
    let declared = service.declared;
    let compose = match declared.kind(name)? {
        ServiceKind::Compose { service } => service,
        ServiceKind::Process { .. } | ServiceKind::Group { .. } => {
            unreachable!("only a Compose service is brought up by up_compose")
        }
    };
    // Granted under the lock of the container, so that 2 Worktrees starting at once never get different ports.
    let injected = environment::injected(&service, Leasing::Starting)?;
    // What tells a compose file that did not follow a declared port that changed, or a Lease that did not.
    let repository = &scope.topology.git_common_dir;
    let (outdated, declared_before) = match scope.main_declaration(name)? {
        Some(declaration) => (
            declaration.outdated(registry, repository, name)?,
            registry.leases.declared_before(repository, &declaration.main, name)?,
        ),
        None => (Vec::new(), BTreeMap::new()),
    };
    let published = injected
        .leases
        .iter()
        .map(|(port_name, &port)| PublishedLease {
            port_name: port_name.clone(),
            port,
            declared_before: declared_before.get(port_name).cloned().unwrap_or_default(),
            outdated: outdated
                .iter()
                .find(|outdated| outdated.lease.port_name == *port_name)
                .cloned(),
        })
        .collect();
    // What the compose file may interpolate a Lease from: `PORT_<NAME>`, and the Derived variables of the Service.
    let variables = injected
        .leases
        .keys()
        .map(|port_name| format!("PORT_{}", port_name.to_ascii_uppercase()))
        .chain(declared.env.keys().cloned())
        .collect();
    let injected_names = injected.variables.iter().map(|(name, _)| name.clone()).collect();
    let mut env = env;
    env.extend(injected.variables);
    let (project_dir, isolated) = scope.project(name)?;
    let needed_by = registry
        .composes
        .needed_by(&scope.compose_key(name))
        .unwrap_or_default();
    Ok(ComposeSpec {
        name: name.to_owned(),
        needed_by: needed_by.into_iter().collect(),
        compose: compose.to_owned(),
        project_dir,
        compose_file: scope.config.settings.compose_file.clone(),
        isolated,
        env,
        published,
        variables,
        injected: injected_names,
        health: HealthCheck::declared(injected.health_port, &declared.health),
        health_timeout: scope.config.health_timeout(declared),
    })
}

/// The Logical resources the Worktree needs in the container of the Compose service `name`, `None` when the service
/// has no Driver. Worked out on every `up`, a Reuse included, since each Worktree has resources of its own.
fn plan_resources(
    registry: &Arc<Registry>,
    scope: &Scope,
    name: &str,
    env: Vec<(String, String)>,
) -> anyhow::Result<Option<ResourcePlan>> {
    let service = scope.service(registry, name)?;
    let declared = service.declared;
    if declared.driver.is_none() {
        return Ok(None);
    }
    // The Leases are the ones the container runs on, granted already, so they stay as they are.
    let injected = environment::injected(&service, Leasing::AsGranted)?;
    let Some((driver, resources)) = environment::logical_resources(&service, &injected.leases)? else {
        return Ok(None);
    };
    let wanted = resources
        .into_iter()
        .map(|(key, resource)| PlannedResource {
            seed: declared.resources[&key].seed.clone(),
            key,
            resource,
        })
        .collect();
    let mut env = env;
    env.extend(injected.variables);
    Ok(Some(ResourcePlan {
        driver,
        topology: scope.topology.clone(),
        resources: wanted,
        env,
        jobs: Arc::clone(&registry.jobs),
        ready_timeout: scope.config.health_timeout(declared),
        command_timeout: scope.config.settings.driver_timeout,
    }))
}

/// Aliases the Leases of the Service `name`, see [`alias_leases`], and returns the warning when that failed.
async fn alias(registry: &Arc<Registry>, scope: &Scope, name: &str, leased: &Leased) -> Option<String> {
    let (registry, scope, name) = (Arc::clone(registry), scope.clone(), name.to_owned());
    let leased = leased.clone();
    // Asking git, running `portless` and writing the aliases are blocking.
    blocking(ALIAS_FAILED, move || alias_leases(&registry, &scope, &name, &leased))
        .await
        .unwrap_or_else(Some)
}

/// Aliases each Lease of the Service `name` that is an `http://` URL to a Portless name, and returns the warning when
/// an alias could not be made. A Service with several of them names each after its Port name. Outside the Main
/// worktree the branch comes first, for the Lease of a Pinned branch the Pinned branch. Blocking.
fn alias_leases(registry: &Registry, scope: &Scope, name: &str, leased: &Leased) -> anyhow::Result<Option<String>> {
    let http: Vec<(&String, u16)> = leased
        .urls
        .iter()
        .filter(|(_, url)| url.starts_with("http://"))
        .filter_map(|(port_name, _)| Some((port_name, *leased.ports.get(port_name)?)))
        .collect();
    if http.is_empty() {
        return Ok(None);
    }
    let repository = &scope.topology.git_common_dir;
    let main = scope.topology.main()?.worktree.path;
    let mut wanted = Vec::new();
    for &(port_name, port) in &http {
        // The Lease the port is bound to, which is the Main worktree's for the container of a Shared Compose service.
        let Some(key) = registry.leases.bound_to(repository, port)? else {
            continue;
        };
        let (branch, slug) = match &key.scope {
            LeaseScope::Worktree(path) if *path != main => (
                crate::topology::branch(path).ok().flatten(),
                crate::topology::slug_of(path),
            ),
            LeaseScope::Worktree(_) | LeaseScope::Branch(_) => (None, String::new()),
        };
        let prefix = portless::prefix(&key.scope, &main, branch.as_deref(), &slug);
        wanted.push(Wanted {
            name: portless::name(prefix.as_deref(), name, (http.len() > 1).then_some(port_name.as_str())),
            key,
            port,
        });
    }
    Ok(registry.portless.alias(&registry.leases, &wanted))
}

/// The reach of a Service: its Leases and where to reach them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Leased {
    /// The Lease its health check probes, if it has a Port name.
    health_port: Option<u16>,
    /// Every Lease, by Port name, as `env` exports them.
    ports: BTreeMap<String, u16>,
    /// The URLs of the Leases whose scheme is known, by Port name.
    urls: BTreeMap<String, String>,
}

impl Leased {
    /// The reach of the Service `name`, declared as `declared` in the Worktree of `topology`, from its Leases `ports`
    /// and the one its health check probes: the URLs are the ones of the Leases whose scheme is known. Blocking: it
    /// reads the Driver, and the compose file of a Compose service.
    fn of(
        name: &str,
        declared: &ServiceConfig,
        topology: &Topology,
        health_port: Option<u16>,
        ports: BTreeMap<String, u16>,
    ) -> anyhow::Result<Self> {
        let driver = scheme_driver(
            name,
            declared,
            &topology.worktree.path,
            driver::user_dir().as_deref(),
            || Ok(topology.main()?.worktree.path),
        )?;
        let urls = lease_urls(name, declared, driver.as_ref(), &ports)?;
        Ok(Self {
            health_port,
            ports,
            urls,
        })
    }

    /// What `up` answers for the Service `service` reached so, without a warning nor a covered Service.
    fn into_up(self, service: String, outcome: StartOutcome, via: Option<String>) -> UpService {
        UpService {
            service,
            outcome,
            via,
            url: self.probed_url(),
            port: self.health_port,
            ports: self.ports,
            urls: self.urls,
            warnings: Vec::new(),
            covers: Vec::new(),
        }
    }

    /// The Service `service` a running Group covers, reached so, as the status of the Group lists it.
    fn into_covered(self, service: String) -> CoveredService {
        CoveredService {
            service,
            port: self.health_port,
            ports: self.ports,
            urls: self.urls,
        }
    }

    /// The reach without the URL of a Lease declared `foreign`, which the Service does not listen on.
    fn without_foreign_urls(mut self, declared: &ServiceConfig) -> Self {
        self.urls
            .retain(|port_name, _| !declared.ports.get(port_name).is_some_and(|port| port.foreign));
        self
    }

    /// The URL of the Lease the health check probes, if its scheme is known.
    fn probed_url(&self) -> Option<String> {
        self.health_port
            .and_then(|port| self.ports.iter().find(|&(_, &lease)| lease == port))
            .and_then(|(port_name, _)| self.urls.get(port_name).cloned())
    }
}

/// The Services the Service `name`, declared as `declared`, covers when it is a Group, `None` for any other Service.
fn group_covers<'a>(name: &str, declared: &'a ServiceConfig) -> anyhow::Result<Option<&'a [String]>> {
    Ok(match declared.kind(name)? {
        ServiceKind::Group { covers, .. } => Some(covers),
        ServiceKind::Process { .. } | ServiceKind::Compose { .. } => None,
    })
}

/// The reach of the Service `name`, declared as `declared`, from its own Leases, which `read` reads. A Group has none
/// of its own, the Services it covers have, so `read` is not called for one.
fn own_reach(
    name: &str,
    declared: &ServiceConfig,
    read: impl FnOnce() -> anyhow::Result<Leased>,
) -> anyhow::Result<Leased> {
    match group_covers(name, declared)? {
        Some(_) => Ok(Leased::default()),
        None => read(),
    }
}

/// Each Service the Service `name`, declared as `declared`, covers, in the order it covers them, with the reach `reach`
/// finds for it. Empty for a Service that is not a Group.
fn covered_reaches(
    name: &str,
    declared: &ServiceConfig,
    reach: impl Fn(&str) -> anyhow::Result<Leased>,
) -> anyhow::Result<Vec<(String, Leased)>> {
    group_covers(name, declared)?
        .unwrap_or_default()
        .iter()
        .map(|covered| Ok((covered.clone(), reach(covered)?)))
        .collect()
}

/// The reach of the Service `name`, granting the Leases it does not hold yet, for the answer of `up`. A Group has no
/// Leases of its own.
fn service_leases(registry: &Registry, scope: &Scope, name: &str) -> anyhow::Result<Leased> {
    let service = scope.service(registry, name)?;
    own_reach(name, service.declared, || {
        let injected = environment::injected(&service, Leasing::AsGranted)?;
        Leased::of(
            name,
            service.declared,
            &scope.topology,
            injected.health_port,
            injected.leases,
        )
    })
}

/// The reach of the Service `name` while it runs on `started_on`, the ports of the Leases it was started on. The Leases
/// its Worktree reads now may be others, as once it was switched to a Pinned branch, or more, as for a Port name
/// declared since, and the Service listens on none of them. A Group has no Leases of its own.
fn leases_started_on(registry: &Registry, scope: &Scope, name: &str, started_on: &[u16]) -> anyhow::Result<Leased> {
    let declared = scope.declared(name)?;
    own_reach(name, declared, || {
        let mut ports = BTreeMap::new();
        for &port in started_on {
            if let Some(key) = registry.leases.bound_to(&scope.topology.git_common_dir, port)?
                && key.service == name
            {
                ports.insert(key.port_name, port);
            }
        }
        let health_port = declared
            .health_port_name(name)?
            .and_then(|port_name| ports.get(port_name).copied());
        Leased::of(name, declared, &scope.topology, health_port, ports)
    })
}

/// Where to reach each Lease the Service `name` of the Worktree of `topology` holds now, by Port name, by the rule of
/// [`Leased::of`], for the status report. Nothing is granted, so a Port name without a Lease has no URL, and a
/// Group has none of its own. Blocking: it reads the configuration, and the compose file of a Compose service.
pub(super) fn reached_urls(
    registry: &Registry,
    topology: &Topology,
    name: &str,
) -> anyhow::Result<BTreeMap<String, String>> {
    let config = read_config(&topology.worktree.path)?;
    let Some(declared) = config.services.get(name) else {
        return Ok(BTreeMap::new());
    };
    Ok(granted_reach(registry, topology, &config, name, declared)?.urls)
}

/// Each Service the Group `name` of the Worktree of `topology` covers, in the order it covers them, with the Leases it
/// holds now and where to reach them by the rule of [`reached_urls`], for the status report. Empty for any other
/// Service. Blocking: it reads the configuration.
pub(super) fn reached_covers(
    registry: &Registry,
    topology: &Topology,
    name: &str,
) -> anyhow::Result<Vec<CoveredService>> {
    let config = read_config(&topology.worktree.path)?;
    let Some(declared) = config.services.get(name) else {
        return Ok(Vec::new());
    };
    let covered = covered_reaches(name, declared, |covered| {
        let declared = super::declared(&config, &topology.worktree.path, covered)?;
        granted_reach(registry, topology, &config, covered, declared)
    })?;
    Ok(covered
        .into_iter()
        .map(|(service, leased)| leased.into_covered(service))
        .collect())
}

/// The reach of the Service `name`, declared as `declared`, from the Leases it holds now in the Worktree of `topology`.
/// Nothing is granted. A Group has no Leases of its own. Blocking.
fn granted_reach(
    registry: &Registry,
    topology: &Topology,
    config: &Config,
    name: &str,
    declared: &ServiceConfig,
) -> anyhow::Result<Leased> {
    own_reach(name, declared, || {
        let ports = environment::granted(registry, topology, config, name)?;
        let health_port = declared
            .health_port_name(name)?
            .and_then(|port_name| ports.get(port_name).copied());
        Leased::of(name, declared, topology, health_port, ports)
    })
}

/// The Driver whose URL gives the scheme of the Leases of the Service `name`: the one it declares, else, for a
/// Compose service, the one that ships with Procly for the image the compose file of the Main worktree `main` gives
/// it, so that a Postgres is reached as one whether or not `procly init` gave it a Driver. A Driver found from the
/// image and failing to load leaves the Leases without a scheme rather than failing `up`.
fn scheme_driver(
    name: &str,
    declared: &ServiceConfig,
    worktree: &Path,
    user_dir: Option<&Path>,
    main: impl FnOnce() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<Option<Driver>> {
    if let Some(driver) = declared.driver.as_deref() {
        return Ok(Some(Driver::load(driver, worktree, user_dir)?));
    }
    let ServiceKind::Compose { service } = declared.kind(name)? else {
        return Ok(None);
    };
    Ok(crate::proposal::bundled_driver(&main()?, service)
        .and_then(|driver| Driver::load(driver, worktree, user_dir).ok()))
}

/// Where to reach each of the `leases` of the Service `name`, by Port name, for the Leases whose scheme is known.
///
/// The scheme is the one of the URL of its `driver` for the Lease that URL reaches, else the Port name itself when it
/// is one of [`SCHEMES`], else `http` for the Lease the health check of a Process service probes or the Lease of an
/// HTTP health check. Any other Lease has no URL, rather than an `http` URL for a port that may not speak HTTP.
fn lease_urls(
    name: &str,
    declared: &ServiceConfig,
    driver: Option<&Driver>,
    leases: &BTreeMap<String, u16>,
) -> anyhow::Result<BTreeMap<String, String>> {
    let health_port_name = declared.health_port_name(name)?;
    let health_is_http = match declared.kind(name)? {
        ServiceKind::Process { .. } => true,
        ServiceKind::Compose { .. } | ServiceKind::Group { .. } => declared.health.http().is_some(),
    };
    Ok(leases
        .iter()
        .filter_map(|(port_name, port)| {
            let health = health_port_name == Some(port_name.as_str());
            let scheme = driver
                .and_then(|driver| driver.scheme_of(port_name, health))
                .or_else(|| SCHEMES.iter().copied().find(|scheme| scheme == port_name))
                .or((health && health_is_http).then_some("http"))?;
            Some((port_name.clone(), format!("{scheme}://localhost:{port}")))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::Worktree;

    fn declared(text: &str) -> ServiceConfig {
        toml::from_str(text).unwrap()
    }

    fn leases(leases: &[(&str, u16)]) -> BTreeMap<String, u16> {
        leases
            .iter()
            .map(|&(port_name, port)| (port_name.to_owned(), port))
            .collect()
    }

    fn urls(urls: &[(&str, &str)]) -> BTreeMap<String, String> {
        urls.iter()
            .map(|&(port_name, url)| (port_name.to_owned(), url.to_owned()))
            .collect()
    }

    /// The reach of a Mailpit whose health check probes its SMTP Lease.
    fn mailpit_reach() -> Leased {
        Leased {
            health_port: Some(24001),
            ports: leases(&[("http", 24000), ("smtp", 24001)]),
            urls: urls(&[("http", "http://localhost:24000"), ("smtp", "smtp://localhost:24001")]),
        }
    }

    #[test]
    fn every_clone_of_a_scope_shares_what_its_request_may_wait_and_2_scopes_never_do() {
        let request = || {
            let topology = Topology {
                git_common_dir: PathBuf::from("/src/app/.git"),
                worktree: Worktree {
                    path: PathBuf::from("/src/app"),
                    slug: "app".to_owned(),
                    main: true,
                },
            };
            Scope::new(topology, Arc::new(toml::from_str("").unwrap()))
        };
        let scope = request();

        assert!(Arc::ptr_eq(&scope.budget, &scope.clone().budget));
        assert!(!Arc::ptr_eq(&scope.budget, &request().budget));
    }

    #[test]
    fn the_probed_url_is_the_one_of_the_lease_the_health_check_probes() {
        assert_eq!(mailpit_reach().probed_url().as_deref(), Some("smtp://localhost:24001"));

        let unprobed = Leased {
            health_port: None,
            ..mailpit_reach()
        };
        assert_eq!(unprobed.probed_url(), None);

        let without_scheme = Leased {
            urls: urls(&[("http", "http://localhost:24000")]),
            ..mailpit_reach()
        };
        assert_eq!(without_scheme.probed_url(), None);
    }

    #[test]
    fn the_answer_of_up_for_a_service_carries_its_reach() {
        let up = mailpit_reach().into_up("mailpit".to_owned(), StartOutcome::Reused, Some("dev".to_owned()));

        assert_eq!(up.service, "mailpit");
        assert_eq!(up.outcome, StartOutcome::Reused);
        assert_eq!(up.via.as_deref(), Some("dev"));
        assert_eq!(up.port, Some(24001));
        assert_eq!(up.url.as_deref(), Some("smtp://localhost:24001"));
        assert_eq!(up.ports, leases(&[("http", 24000), ("smtp", 24001)]));
        assert_eq!(
            up.urls,
            urls(&[("http", "http://localhost:24000"), ("smtp", "smtp://localhost:24001")])
        );
        assert_eq!(up.warnings, Vec::<String>::new());
        assert!(up.covers.is_empty());
    }

    #[test]
    fn the_status_of_a_covered_service_carries_its_reach() {
        assert_eq!(
            mailpit_reach().into_covered("mailpit".to_owned()),
            CoveredService {
                service: "mailpit".to_owned(),
                port: Some(24001),
                ports: leases(&[("http", 24000), ("smtp", 24001)]),
                urls: urls(&[("http", "http://localhost:24000"), ("smtp", "smtp://localhost:24001")]),
            }
        );
    }

    #[test]
    fn the_walk_over_a_group_reaches_each_service_it_covers_in_the_order_it_covers_them() {
        let group = declared("run = 'x'\ncovers = ['web', 'api']\n");

        let reached = covered_reaches("dev", &group, |covered| {
            Ok(Leased {
                health_port: Some(if covered == "web" { 24000 } else { 24001 }),
                ..Leased::default()
            })
        })
        .unwrap();

        let reached: Vec<(&str, Option<u16>)> = reached
            .iter()
            .map(|(service, leased)| (service.as_str(), leased.health_port))
            .collect();
        assert_eq!(reached, [("web", Some(24000)), ("api", Some(24001))]);
    }

    #[test]
    fn the_walk_over_a_service_that_is_not_a_group_reaches_nothing() {
        for text in ["run = 'x'\n", "compose = 'db'\n"] {
            let reached = covered_reaches("web", &declared(text), |covered| -> anyhow::Result<Leased> {
                panic!("{covered} is not covered")
            })
            .unwrap();
            assert!(reached.is_empty(), "{text}");
        }
    }

    #[test]
    fn a_group_has_no_leases_of_its_own_to_read() {
        let group = declared("run = 'x'\ncovers = ['web']\n");

        let reach = own_reach("dev", &group, || panic!("the Leases of a Group are not read")).unwrap();

        assert_eq!(reach, Leased::default());
    }

    #[test]
    fn a_service_that_is_not_a_group_is_reached_by_the_leases_read_for_it() {
        for text in ["run = 'x'\n", "compose = 'db'\n"] {
            let reach = own_reach("mailpit", &declared(text), || Ok(mailpit_reach())).unwrap();
            assert_eq!(reach, mailpit_reach(), "{text}");
        }
    }

    #[test]
    fn a_mailpit_gets_an_http_url_for_its_web_port_and_an_smtp_url_for_its_smtp_port() {
        let mailpit =
            declared("compose = 'mailpit'\nhealth = { port = 'smtp' }\nports = { http = 8025, smtp = 1025 }\n");
        assert_eq!(
            lease_urls("mailpit", &mailpit, None, &leases(&[("http", 24000), ("smtp", 24001)])).unwrap(),
            urls(&[("http", "http://localhost:24000"), ("smtp", "smtp://localhost:24001")])
        );
    }

    #[test]
    fn the_health_port_of_a_process_service_is_reached_over_http_and_its_other_ports_by_their_name() {
        let web = declared("run = 'x'\nports = { web = 3000 }\n");
        assert_eq!(
            lease_urls("web", &web, None, &leases(&[("web", 24000)])).unwrap(),
            urls(&[("web", "http://localhost:24000")])
        );
        let multi = declared("run = 'x'\nports = { http = 3000, admin = 3001 }\nhealth = { port = 'http' }\n");
        assert_eq!(
            lease_urls("multi", &multi, None, &leases(&[("http", 24000), ("admin", 24001)])).unwrap(),
            urls(&[("http", "http://localhost:24000")])
        );
    }

    #[test]
    fn a_port_name_that_is_a_scheme_wins_over_the_http_of_a_health_port() {
        let secure = declared("run = 'x'\nports = { https = 8443 }\n");
        assert_eq!(
            lease_urls("secure", &secure, None, &leases(&[("https", 24000)])).unwrap(),
            urls(&[("https", "https://localhost:24000")])
        );
    }

    #[test]
    fn a_compose_port_is_reached_over_http_only_when_its_health_check_is_http() {
        let db = declared("compose = 'db'\nports = { db = 5432 }\n");
        assert_eq!(
            lease_urls("db", &db, None, &leases(&[("db", 24000)])).unwrap(),
            urls(&[])
        );
        let console = declared("compose = 'minio'\nports = { console = 9001 }\nhealth = { path = '/' }\n");
        assert_eq!(
            lease_urls("minio", &console, None, &leases(&[("console", 24000)])).unwrap(),
            urls(&[("console", "http://localhost:24000")])
        );
    }

    #[test]
    fn a_compose_service_with_a_driver_is_reached_with_the_scheme_of_the_driver() {
        let dir = tempfile::tempdir().unwrap();
        let postgres = Driver::load("postgres", dir.path(), None).unwrap();
        let db =
            declared("compose = 'db'\ndriver = 'postgres'\nports = { db = 5432 }\nresources.dev = { name = 'shop' }\n");
        assert_eq!(
            lease_urls("db", &db, Some(&postgres), &leases(&[("db", 24000)])).unwrap(),
            urls(&[("db", "postgresql://localhost:24000")])
        );
    }

    #[test]
    fn a_compose_postgres_as_procly_init_proposes_it_is_reached_with_the_scheme_of_the_bundled_driver() {
        // The bundled credentials get a Driver from `procly init`, other ones none.
        for (credentials, password, bundled) in [("bundled", "postgres", true), ("custom", "secret", false)] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("compose.yaml"),
                format!(
                    "services:\n  db:\n    image: postgres:17\n    environment:\n      POSTGRES_PASSWORD: {password}\n    \
                     ports:\n      - \"5432:5432\"\n"
                ),
            )
            .unwrap();
            let config: Config =
                toml::from_str(&crate::proposal::propose(dir.path(), dir.path(), "acme").unwrap().toml).unwrap();
            let db = &config.services["db"];
            assert_eq!(db.driver.is_some(), bundled, "{credentials} credentials");

            let driver = scheme_driver("db", db, dir.path(), None, || Ok(dir.path().to_owned())).unwrap();

            assert_eq!(
                lease_urls("db", db, driver.as_ref(), &leases(&[("db", 24000)])).unwrap(),
                urls(&[("db", "postgresql://localhost:24000")]),
                "{credentials} credentials"
            );
        }
    }

    #[test]
    fn a_compose_service_of_an_image_without_a_bundled_driver_has_no_scheme_driver() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("compose.yaml"),
            "services:\n  db:\n    image: mysql:8\n    ports:\n      - \"3306:3306\"\n",
        )
        .unwrap();
        let db = declared("compose = 'db'\nports = { db = 3306 }\n");

        let driver = scheme_driver("db", &db, dir.path(), None, || Ok(dir.path().to_owned())).unwrap();

        assert!(driver.is_none());
        assert_eq!(
            lease_urls("db", &db, driver.as_ref(), &leases(&[("db", 24000)])).unwrap(),
            urls(&[])
        );
    }
}
