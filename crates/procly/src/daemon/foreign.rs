//! Foreign processes: what runs in a Worktree, or holds what a Service needs, without Procly having started it.
//!
//! Procly only names them, with the command that stops them. It never signals or stops one itself.

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::listeners;
use super::process_group;
use crate::protocol::{ForeignProcess, Occupant};
use crate::spawn;
use crate::topology;

/// How long a probe waits for a connection to a port.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
/// The label compose gives the containers of a project with the directory of that project.
const WORKING_DIR_LABEL: &str = "com.docker.compose.project.working_dir";
/// What `docker ps` prints for each container, one field per tab.
const PS_FORMAT: &str = "{{.Names}}\t{{.Label \"com.docker.compose.project\"}}\t{{.Label \"com.docker.compose.service\"}}\t\
                         {{.Label \"com.docker.compose.oneoff\"}}\t{{.Label \"com.docker.compose.project.working_dir\"}}\t\
                         {{.State}}\t{{.Ports}}";
/// The processes of the Docker engine that forward published ports, which Procly never tells anyone to kill: the
/// container publishing the port is what to stop.
/// Docker Desktop, the engine on Linux, `OrbStack`, Colima and Lima, and Podman, by the start of their command names.
/// `ssh` is among them because Lima forwards ports through it.
const ENGINE_COMMANDS: [&str; 12] = [
    "com.docker",
    "vpnkit",
    "docker-proxy",
    "dockerd",
    "containerd",
    "OrbStack",
    "limactl",
    "colima",
    "ssh",
    "gvproxy",
    "podman",
    "qemu",
];

/// A container as `docker ps` lists it, with its compose labels when compose created it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Container {
    pub(super) name: String,
    pub(super) project: Option<String>,
    pub(super) service: Option<String>,
    /// Created by `docker compose run`, which is never the container of the service itself.
    pub(super) oneoff: bool,
    pub(super) working_dir: Option<PathBuf>,
    pub(super) running: bool,
    /// The ports it publishes on the host, sorted, each once.
    pub(super) ports: Vec<u16>,
}

impl Container {
    /// Whether compose created it as the container of the service `service` of the project `project`.
    pub(super) fn is_service(&self, project: &str, service: &str) -> bool {
        !self.oneoff && self.project.as_deref() == Some(project) && self.service.as_deref() == Some(service)
    }

    /// The container as the occupant of what a Service needs.
    pub(super) fn occupant(&self) -> Occupant {
        Occupant::Container {
            name: self.name.clone(),
            project: self.project.clone(),
            service: self.service.clone(),
        }
    }
}

/// The containers `docker ps` lists with the filters `args`, running `docker` in `env` when given and in the
/// environment of the Daemon otherwise. `None` when Docker cannot tell, as when it is not installed or not running.
/// Blocking.
pub(super) fn containers(args: &[&str], env: Option<&[(String, String)]>) -> Option<Vec<Container>> {
    listed(args, env).ok()
}

/// Why `docker ps` listed no containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unlisted {
    /// It ran past the time limit of a lookup, as it does when the engine is slow.
    TimedOut,
    /// It could not run or failed, as when Docker is not installed or not running.
    Failed,
}

/// [`containers`], telling why Docker could not tell. Blocking.
fn listed(args: &[&str], env: Option<&[(String, String)]>) -> Result<Vec<Container>, Unlisted> {
    let mut command = spawn::command("docker");
    command
        .arg("ps")
        .args(args)
        .args(["--no-trunc", "--format", PS_FORMAT])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if let Some(env) = env {
        command.env_clear().envs(env.iter().map(|(name, value)| (name, value)));
    }
    let output = match listeners::bounded_output(&mut command) {
        Ok(Some(output)) if output.status.success() => output,
        Ok(None) => return Err(Unlisted::TimedOut),
        _ => return Err(Unlisted::Failed),
    };
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_container)
        .collect())
}

/// What holds a port that answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Holding {
    /// A container or a process Procly names, with the command that stops it.
    Named { occupant: Occupant, stop: String },
    /// Only processes of the Docker engine listen, as they do for a while on a published port whose container has
    /// stopped.
    EngineOnly,
    /// Only processes of the Docker engine listen, and `docker ps` ran past its time limit when asked what publishes
    /// the port: a container very likely does, which Docker did not name in time.
    Unnamed,
    /// Something answers and `lsof` sees no listener, such as a process of another user.
    Unseen,
    /// Something answers and `lsof` could not tell what listens: it could not run, or ran past its time limit.
    Unread,
}

impl Holding {
    /// Whether the port may be one being closed, so that looking again can find it free: only the Docker engine
    /// listens on it, or `lsof` could not tell.
    pub(super) fn may_be_closing(&self) -> bool {
        matches!(self, Self::EngineOnly | Self::Unnamed | Self::Unread)
    }

    /// The occupant of `port` with the command that stops it, as Procly reports it.
    pub(super) fn into_occupant(self, port: u16) -> (Occupant, Option<String>) {
        match self {
            Self::Named { occupant, stop } => (occupant, Some(stop)),
            Self::Unnamed => (
                Occupant::Unknown {
                    find: format!("docker ps --filter publish={port}"),
                    container: true,
                },
                None,
            ),
            Self::EngineOnly | Self::Unseen | Self::Unread => (
                Occupant::Unknown {
                    find: format!("lsof -nP -iTCP:{port} -sTCP:LISTEN"),
                    container: false,
                },
                None,
            ),
        }
    }
}

/// What holds `port`, with the command that stops it, `None` when nothing holds it. Blocking.
///
/// Docker runs in `env` when given, as for [`containers`].
pub(super) fn occupant(port: u16, env: Option<&[(String, String)]>) -> Option<(Occupant, Option<String>)> {
    Some(holding(port, env)?.into_occupant(port))
}

/// [`occupant`] of `port` without opening a connection to a process `lsof` names, so that it receives nothing from
/// Procly. A port no container publishes and no listener names is looked at as [`occupant`] does. Blocking.
pub(super) fn listening_occupant(port: u16, env: Option<&[(String, String)]>) -> Option<(Occupant, Option<String>)> {
    let filter = format!("publish={port}");
    let published = containers(&["--filter", &filter], env).is_some_and(|found| !found.is_empty());
    if !published
        && let Some(listeners) = listeners::listeners(Some(port))
        && let Some(holding @ Holding::Named { .. }) = of_listeners(Some(listeners), || false)
    {
        return Some(holding.into_occupant(port));
    }
    occupant(port, env)
}

/// What holds `port`, `None` when nothing answers on it, or when it stopped answering while `lsof` saw no listener or
/// could not tell. Blocking.
///
/// A container publishing the port is named before any process, since the process `lsof` finds for it is the
/// Docker engine, which must keep running.
/// Docker runs in `env` when given, as for [`containers`].
pub(super) fn holding(port: u16, env: Option<&[(String, String)]>) -> Option<Holding> {
    holding_besides(port, env, |_| false)
}

/// [`occupant`] of `port` besides the processes `expected` there, by pid, asked after the port was read: `None` too
/// when only they listen on it. Docker runs in the environment of the Daemon. Blocking.
pub(super) fn unexpected_occupant(port: u16, expected: impl FnMut(i32) -> bool) -> Option<(Occupant, Option<String>)> {
    Some(holding_besides(port, None, expected)?.into_occupant(port))
}

/// [`holding`], besides the processes `expected` on `port`.
fn holding_besides(
    port: u16,
    env: Option<&[(String, String)]>,
    mut expected: impl FnMut(i32) -> bool,
) -> Option<Holding> {
    if !answers(port) {
        return None;
    }
    let filter = format!("publish={port}");
    let publishing = listed(&["--filter", &filter], env);
    if let Ok(found) = &publishing
        && let Some(container) = found.first()
    {
        return Some(Holding::Named {
            stop: format!("docker stop {}", container.name),
            occupant: container.occupant(),
        });
    }
    let mut listeners = listeners::listeners(Some(port));
    if let Some(listeners) = &mut listeners {
        let found = listeners.len();
        listeners.retain(|listener| !expected(listener.pid));
        if listeners.is_empty() && found > 0 {
            return None;
        }
    }
    let holding = of_listeners(listeners, || answers(port))?;
    Some(with_docker_ps(holding, publishing.err()))
}

/// `holding` once `docker ps` was asked what publishes the port and could not tell when `unlisted`: a port only the
/// Docker engine listens on is held by a container Docker did not name in time when `docker ps` ran past its time
/// limit. A `docker ps` that failed names nothing: Docker may not run at all.
fn with_docker_ps(holding: Holding, unlisted: Option<Unlisted>) -> Holding {
    match (holding, unlisted) {
        (Holding::EngineOnly, Some(Unlisted::TimedOut)) => Holding::Unnamed,
        (holding, _) => holding,
    }
}

/// What holds a port that answered, from the `listeners` `lsof` found on it, `None` when `lsof` could not tell. With
/// none found or none told, `still_answers` tells a port that closed since from one that is still held.
fn of_listeners(listeners: Option<Vec<listeners::Listener>>, still_answers: impl FnOnce() -> bool) -> Option<Holding> {
    let Some(listeners) = listeners else {
        return still_answers().then_some(Holding::Unread);
    };
    if listeners.is_empty() {
        return still_answers().then_some(Holding::Unseen);
    }
    Some(
        match listeners.into_iter().find(|listener| !is_engine(&listener.command)) {
            Some(process) => Holding::Named {
                stop: format!("kill {}", process.pid),
                occupant: Occupant::Process {
                    pid: process.pid,
                    command: process.command,
                },
            },
            None => Holding::EngineOnly,
        },
    )
}

/// Whether a running container of the compose service `service` whose project lives in `main`, the directory of its
/// compose file in the Main worktree or in the Worktree of an Isolated container, publishes `port`,
/// so that its Lease is the port that container already holds and Adoption finds it there. Blocking.
pub(super) fn published_by_service(port: u16, main: &Path, service: &str) -> bool {
    let filter = format!("publish={port}");
    containers(&["--filter", &filter], None)
        .unwrap_or_default()
        .iter()
        .any(|container| {
            !container.oneoff
                && container.service.as_deref() == Some(service)
                && container.working_dir.as_deref().map(canonical).as_deref() == Some(main)
        })
}

/// What Procly runs, which is never a Foreign process: the process groups of its Services and Jobs, and the compose
/// project and service of each container it started or adopted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Owned {
    pub(super) groups: BTreeSet<i32>,
    pub(super) containers: BTreeSet<(String, String)>,
}

impl Owned {
    fn contains_group(&self, group: i32) -> bool {
        self.groups.contains(&group)
    }

    fn contains_container(&self, project: &str, service: &str) -> bool {
        self.containers
            .iter()
            .any(|(owned_project, owned_service)| owned_project == project && owned_service == service)
    }
}

/// What one look at the system found that may be Foreign processes: the processes listening on TCP outside the
/// Daemon, with their working directories, and the running containers of compose projects, with their directories.
/// It also keeps what Procly ran while it looked, which stays Procly's for as long as the Sighting is read: a Service
/// stopped since is no Foreign process, even though the Sighting still lists its listener.
#[derive(Debug, Clone, Default)]
pub(super) struct Sighting {
    /// Each listener with its working directory, its symbolic links resolved.
    listeners: Vec<(listeners::Listener, PathBuf)>,
    /// Each container with its project, its service and its working directory, its symbolic links resolved.
    containers: Vec<(Container, PathBuf)>,
    owned: Owned,
}

/// Looks at the system for what may be Foreign processes, with `lsof` and `docker ps`. `owned` tells what Procly runs,
/// read before and after the look so that a Service that starts or ends while it runs is never taken for a Foreign
/// process. Blocking.
pub(super) fn sight(owned: impl Fn() -> Owned) -> Sighting {
    let mut owned_before = owned();
    let listeners = listening();
    let label = format!("label={WORKING_DIR_LABEL}");
    let containers = containers(&["--filter", &label], None)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|container| {
            container.project.as_ref()?;
            container.service.as_ref()?;
            let directory = canonical(container.working_dir.as_deref()?);
            Some((container, directory))
        })
        .collect();
    let owned_after = owned();
    owned_before.groups.extend(owned_after.groups);
    owned_before.containers.extend(owned_after.containers);
    Sighting {
        listeners,
        containers,
        owned: owned_before,
    }
}

/// Every process listening on TCP outside the Daemon, with its working directory, its symbolic links resolved, read
/// from the system now with `lsof`. Empty when `lsof` cannot run. Blocking.
pub(super) fn listening() -> Vec<(listeners::Listener, PathBuf)> {
    let daemon = i32::try_from(std::process::id()).unwrap_or_default();
    let daemon_group = process_group::own_group().as_raw();
    let listening: Vec<_> = listeners::listeners(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|listener| listener.pid != daemon && listener.pgid != daemon_group)
        .collect();
    let pids: Vec<i32> = listening.iter().map(|listener| listener.pid).collect();
    let directories = listeners::working_directories(&pids);
    listening
        .into_iter()
        .filter_map(|listener| {
            let directory = canonical(directories.get(&listener.pid)?);
            Some((listener, directory))
        })
        .collect()
}

impl Sighting {
    /// The ports among `leased` that a process listening on TCP or a running container of a compose project holds,
    /// wherever it runs, when Procly did not start it. What Procly runs now, in `owned`, or ran when the Sighting was
    /// made is Procly's, and a process `expected` in its working directory is left out. `expected` is asked only about
    /// a process that holds a port of `leased`.
    pub(super) fn held(
        &self,
        leased: &BTreeSet<u16>,
        owned: &Owned,
        expected: impl Fn(&listeners::Listener, &Path) -> bool,
    ) -> BTreeSet<u16> {
        let mut held = BTreeSet::new();
        for (listener, directory) in &self.listeners {
            if owned.contains_group(listener.pgid) || self.owned.contains_group(listener.pgid) {
                continue;
            }
            let on_leases: Vec<u16> = listener
                .ports
                .iter()
                .copied()
                .filter(|port| leased.contains(port))
                .collect();
            if !on_leases.is_empty() && !expected(listener, directory) {
                held.extend(on_leases);
            }
        }
        for (container, _) in &self.containers {
            let (Some(project), Some(service)) = (&container.project, &container.service) else {
                continue;
            };
            if owned.contains_container(project, service) || self.owned.contains_container(project, service) {
                continue;
            }
            held.extend(container.ports.iter().filter(|port| leased.contains(port)));
        }
        held
    }

    /// The Foreign processes of each of `worktrees`, in their order: the processes listening on TCP whose working
    /// directory is in the Worktree, and the running containers of compose projects whose directory is. What Procly
    /// runs now, in `owned`, or ran when the Sighting was made is Procly's, and a process `expected` in its working
    /// directory is left out.
    pub(super) fn in_worktrees(
        &self,
        worktrees: &[PathBuf],
        owned: &Owned,
        expected: impl Fn(&listeners::Listener, &Path) -> bool,
    ) -> Vec<Vec<ForeignProcess>> {
        let mut foreign = vec![Vec::new(); worktrees.len()];
        for (listener, directory) in &self.listeners {
            if owned.contains_group(listener.pgid) || self.owned.contains_group(listener.pgid) {
                continue;
            }
            if let Some(index) = deepest(worktrees, directory)
                && !expected(listener, directory)
            {
                foreign[index].push(ForeignProcess::Process {
                    pid: listener.pid,
                    command: listener.command.clone(),
                    ports: listener.ports.clone(),
                });
            }
        }
        for (container, directory) in &self.containers {
            let (Some(project), Some(service)) = (&container.project, &container.service) else {
                continue;
            };
            if owned.contains_container(project, service) || self.owned.contains_container(project, service) {
                continue;
            }
            if let Some(index) = deepest(worktrees, directory) {
                foreign[index].push(ForeignProcess::Container {
                    name: container.name.clone(),
                    project: project.clone(),
                    service: service.clone(),
                    ports: container.ports.clone(),
                });
            }
        }
        foreign
    }
}

/// The Foreign processes listening on TCP whose working directory is `directory`, read from the system now, with
/// `lsof`, rather than from a [`Sighting`]. `directory` has its symbolic links resolved. What Procly runs, in `owned`,
/// and the Daemon itself are never Foreign processes. Empty when `lsof` cannot run. Blocking.
pub(super) fn listening_from(directory: &Path, owned: &Owned) -> Vec<listeners::Listener> {
    listening()
        .into_iter()
        .filter(|(listener, working)| working == directory && !owned.contains_group(listener.pgid))
        .map(|(listener, _)| listener)
        .collect()
}

/// Whether something accepts connections on `port` of the loopback, IPv4 or IPv6. Unlike a bind, a connection
/// left in `TIME_WAIT` by a process that has ended does not count.
pub(super) fn answers(port: u16) -> bool {
    answers_within(port, 2 * CONNECT_TIMEOUT)
}

/// [`answers`], told within `bound` at most. On macOS a socket bound to the port that does not listen leaves the
/// connection without an answer, rather than refusing it, so telling takes [`CONNECT_TIMEOUT`] there.
pub(super) fn answers_within(port: u16, bound: Duration) -> bool {
    let until = Instant::now() + bound;
    [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ]
    .iter()
    .any(|address| {
        let left = until.saturating_duration_since(Instant::now()).min(CONNECT_TIMEOUT);
        // A connection cannot be given no time at all.
        !left.is_zero() && TcpStream::connect_timeout(address, left).is_ok()
    })
}

/// Whether the command name is one of the Docker engine, which forwards the ports containers publish.
fn is_engine(command: &str) -> bool {
    ENGINE_COMMANDS.iter().any(|engine| command.starts_with(engine))
}

/// The index of the Worktree of `worktrees` holding `path`, the deepest one when Worktrees nest.
pub(super) fn deepest(worktrees: &[PathBuf], path: &Path) -> Option<usize> {
    worktrees
        .iter()
        .enumerate()
        .filter(|(_, worktree)| path.starts_with(worktree))
        .max_by_key(|(_, worktree)| worktree.components().count())
        .map(|(index, _)| index)
}

/// `path` with its symbolic links resolved, as Worktree roots are, or as it is when it cannot be resolved.
fn canonical(path: &Path) -> PathBuf {
    topology::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// One line of `docker ps` in [`PS_FORMAT`].
fn parse_container(line: &str) -> Option<Container> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [name, project, service, oneoff, working_dir, state, ports] = fields[..] else {
        return None;
    };
    let label = |value: &str| (!value.is_empty()).then(|| value.to_owned());
    Some(Container {
        name: name.to_owned(),
        project: label(project),
        service: label(service),
        oneoff: oneoff.eq_ignore_ascii_case("true"),
        working_dir: label(working_dir).map(PathBuf::from),
        running: state == "running",
        ports: published_ports(ports),
    })
}

/// The host ports of the `Ports` column of `docker ps`, such as `0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp` or
/// `0.0.0.0:8000-8001->80-81/tcp`. A port the container exposes without publishing it, such as `80/tcp`, is left out.
fn published_ports(text: &str) -> Vec<u16> {
    let mut ports: Vec<u16> = text
        .split(", ")
        .filter_map(|mapping| mapping.split_once("->"))
        .filter_map(|(host, _)| host.rsplit(':').next())
        .flat_map(|published| match published.split_once('-') {
            Some((first, last)) => match (first.parse::<u16>(), last.parse::<u16>()) {
                (Ok(first), Ok(last)) => (first..=last).collect(),
                _ => Vec::new(),
            },
            None => published.parse().into_iter().collect(),
        })
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_ports_a_container_publishes_are_read_once_each() {
        assert_eq!(published_ports("0.0.0.0:5432->5432/tcp, [::]:5432->5432/tcp"), [5432]);
        assert_eq!(published_ports("0.0.0.0:8000-8002->80-82/tcp"), [8000, 8001, 8002]);
        assert_eq!(published_ports("80/tcp"), Vec::<u16>::new());
        assert_eq!(published_ports(""), Vec::<u16>::new());
    }

    #[test]
    fn a_container_line_carries_its_compose_labels_when_it_has_them() {
        let line = "app-db-1\tapp\tdb\tFalse\t/src/app\trunning\t0.0.0.0:24000->80/tcp";
        let container = parse_container(line).unwrap();
        assert!(container.is_service("app", "db"));
        assert!(!container.is_service("app", "web"));
        assert_eq!(container.ports, [24000]);
        assert_eq!(container.working_dir, Some(PathBuf::from("/src/app")));

        let plain = parse_container("occupant\t\t\t\t\texited\t").unwrap();
        assert_eq!(plain.project, None);
        assert!(!plain.running);
        assert!(!plain.is_service("app", "db"));
    }

    #[test]
    fn a_one_off_container_of_compose_run_is_not_the_container_of_its_service() {
        let line = "app-db-run-1\tapp\tdb\tTrue\t/src/app\trunning\t";
        assert!(!parse_container(line).unwrap().is_service("app", "db"));
    }

    fn listener(pid: i32, port: u16) -> listeners::Listener {
        listeners::Listener {
            pid,
            pgid: pid,
            command: "node".to_owned(),
            ports: vec![port],
        }
    }

    fn compose_container(project: &str, service: &str) -> Container {
        parse_container(&format!(
            "{project}-{service}-1\t{project}\t{service}\tFalse\t/src/app\trunning\t"
        ))
        .unwrap()
    }

    #[test]
    fn what_procly_runs_now_or_ran_when_the_sighting_was_made_is_no_foreign_process() {
        let worktrees = [PathBuf::from("/src/app"), PathBuf::from("/src/other")];
        let sighting = Sighting {
            listeners: vec![
                (listener(10, 3000), PathBuf::from("/src/app/web")),
                (listener(20, 3001), PathBuf::from("/src/app")),
                (listener(30, 3002), PathBuf::from("/src/app")),
                (listener(40, 3003), PathBuf::from("/src/other")),
                (listener(50, 3004), PathBuf::from("/elsewhere")),
            ],
            containers: vec![
                (compose_container("app", "db"), PathBuf::from("/src/app")),
                (compose_container("app", "cache"), PathBuf::from("/src/app")),
                (compose_container("app", "queue"), PathBuf::from("/src/app")),
            ],
            owned: Owned {
                // A Service stopped since the Sighting was made.
                groups: BTreeSet::from([20]),
                containers: BTreeSet::from([("app".to_owned(), "cache".to_owned())]),
            },
        };
        // A Service started since.
        let now = Owned {
            groups: BTreeSet::from([30]),
            containers: BTreeSet::from([("app".to_owned(), "queue".to_owned())]),
        };

        let found = sighting.in_worktrees(&worktrees, &now, |_, _| false);

        assert_eq!(
            found,
            [
                vec![
                    ForeignProcess::Process {
                        pid: 10,
                        command: "node".to_owned(),
                        ports: vec![3000],
                    },
                    ForeignProcess::Container {
                        name: "app-db-1".to_owned(),
                        project: "app".to_owned(),
                        service: "db".to_owned(),
                        ports: Vec::new(),
                    },
                ],
                vec![ForeignProcess::Process {
                    pid: 40,
                    command: "node".to_owned(),
                    ports: vec![3003],
                }],
            ]
        );
    }

    #[test]
    fn a_leased_port_is_held_only_by_what_procly_did_not_start_and_no_configuration_expects() {
        let publishing = |service: &str, port: u16| {
            let mut container = compose_container("app", service);
            container.ports = vec![port];
            (container, PathBuf::from("/src/app"))
        };
        let sighting = Sighting {
            listeners: vec![
                (listener(10, 3000), PathBuf::from("/anywhere")),
                (listener(20, 3001), PathBuf::from("/src/app")),
                (listener(30, 3002), PathBuf::from("/src/app")),
                (listener(40, 3003), PathBuf::from("/src/runner")),
                (listener(50, 3004), PathBuf::from("/src/app")),
            ],
            containers: vec![
                publishing("db", 4000),
                publishing("cache", 4001),
                publishing("queue", 4002),
                publishing("mail", 4003),
            ],
            owned: Owned {
                groups: BTreeSet::from([20]),
                containers: BTreeSet::from([("app".to_owned(), "cache".to_owned())]),
            },
        };
        let now = Owned {
            groups: BTreeSet::from([30]),
            containers: BTreeSet::from([("app".to_owned(), "queue".to_owned())]),
        };
        let leased = BTreeSet::from([3000, 3001, 3002, 3003, 4000, 4001, 4002]);

        let held = sighting.held(&leased, &now, |_, directory| directory == Path::new("/src/runner"));

        assert_eq!(held, BTreeSet::from([3000, 4000]));
    }

    fn named(command: &str) -> listeners::Listener {
        listeners::Listener {
            command: command.to_owned(),
            ..listener(10, 3000)
        }
    }

    #[test]
    fn a_port_with_no_listener_that_still_answers_is_held_by_something_unseen_and_is_not_closing() {
        let holding = of_listeners(Some(Vec::new()), || true);
        assert_eq!(holding, Some(Holding::Unseen));
        assert!(!holding.unwrap().may_be_closing());
    }

    #[test]
    fn a_port_with_no_listener_that_no_longer_answers_is_held_by_nothing() {
        assert_eq!(of_listeners(Some(Vec::new()), || false), None);
    }

    #[test]
    fn a_port_lsof_could_not_read_that_still_answers_may_be_closing() {
        let holding = of_listeners(None, || true);
        assert_eq!(holding, Some(Holding::Unread));
        assert!(holding.unwrap().may_be_closing());
    }

    #[test]
    fn a_port_lsof_could_not_read_that_no_longer_answers_is_held_by_nothing() {
        assert_eq!(of_listeners(None, || false), None);
    }

    #[test]
    fn a_port_only_processes_of_the_engine_listen_on_is_told_apart_and_may_be_closing() {
        let listeners = vec![named("ssh"), named("com.docker.backend")];
        let holding = of_listeners(Some(listeners), || true);
        assert_eq!(holding, Some(Holding::EngineOnly));
        assert!(holding.unwrap().may_be_closing());
    }

    #[test]
    fn a_port_only_the_engine_listens_on_while_docker_ps_ran_past_its_time_is_held_by_a_container_docker_did_not_name()
    {
        let holding = with_docker_ps(Holding::EngineOnly, Some(Unlisted::TimedOut));

        assert_eq!(holding, Holding::Unnamed);
        assert!(holding.may_be_closing());
        assert_eq!(
            holding.into_occupant(5432),
            (
                Occupant::Unknown {
                    find: "docker ps --filter publish=5432".to_owned(),
                    container: true,
                },
                None
            )
        );
    }

    #[test]
    fn a_port_only_the_engine_listens_on_is_named_by_lsof_when_docker_ps_failed_or_listed_nothing() {
        for unlisted in [Some(Unlisted::Failed), None] {
            let holding = with_docker_ps(Holding::EngineOnly, unlisted);

            assert_eq!(holding, Holding::EngineOnly);
            assert_eq!(
                holding.into_occupant(5432).0,
                Occupant::Unknown {
                    find: "lsof -nP -iTCP:5432 -sTCP:LISTEN".to_owned(),
                    container: false,
                }
            );
        }
    }

    #[test]
    fn a_process_that_is_not_of_the_engine_is_named_among_those_that_are_whatever_docker_ps_did() {
        let holding = Holding::Named {
            occupant: Occupant::Process {
                pid: 10,
                command: "node".to_owned(),
            },
            stop: "kill 10".to_owned(),
        };

        assert_eq!(with_docker_ps(holding.clone(), Some(Unlisted::TimedOut)), holding);
    }

    #[test]
    fn a_process_that_is_not_of_the_engine_is_named_among_those_that_are() {
        assert_eq!(
            of_listeners(Some(vec![named("ssh"), named("node")]), || true),
            Some(Holding::Named {
                occupant: Occupant::Process {
                    pid: 10,
                    command: "node".to_owned(),
                },
                stop: "kill 10".to_owned(),
            })
        );
    }

    #[test]
    fn a_path_belongs_to_the_deepest_worktree_holding_it() {
        let worktrees = [PathBuf::from("/src/app"), PathBuf::from("/src/app/.worktrees/feature")];
        assert_eq!(deepest(&worktrees, Path::new("/src/app/web")), Some(0));
        assert_eq!(
            deepest(&worktrees, Path::new("/src/app/.worktrees/feature/web")),
            Some(1)
        );
        assert_eq!(deepest(&worktrees, Path::new("/src/other")), None);
    }
}
