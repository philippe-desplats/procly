//! The status report: Repositories and their Worktrees, with the Services and the Jobs started in each.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{Registry, environment, expected, foreign, foreign_cache};
use crate::config::{Config, IsolationMode};
use crate::protocol::{
    ContainerStatus, CoveredService, EndedByDaemonStop, JobStatus, LeaseHeld, MovedLease, RepositoryStatus,
    ServiceState, ServiceStatus, StaleLease, StatusReport, WorktreeStatus,
};
use crate::topology::{self, Topology, Worktree};

/// The Worktree holding `cwd`, or with `all` every Worktree of every Repository the Daemon ran a Service or a Job
/// in, or whose Services and Jobs a Daemon stop ended, plus the Repository holding `cwd`. Outside any Repository,
/// the Jobs started in `cwd` stand in for the Worktree. Each Worktree also lists its Foreign processes, which every
/// process group and container Procly runs is not, without the ones its configuration expects, see
/// [`expected::is_expected`]. A Service is `restartable` when an environment is `held` for it. Each Worktree git lists
/// also gets a `stopped` row for each Service its `procly.toml` declares that has no row, see [`list_stopped`], and a
/// Worktree git no longer lists gets none, without its configuration being read.
pub(super) fn report(registry: &Registry, cwd: &Path, all: bool) -> anyhow::Result<StatusReport> {
    let Registry {
        jobs,
        services,
        composes,
        held,
        ..
    } = registry;
    let cwd = topology::canonicalize(cwd)?;
    let here = topology::resolve(&cwd)?;
    // Without `all`, the one Worktree reported, the asker's own, which no other Repository waits for.
    let mut alone = here.as_ref().filter(|_| !all).map(here_placed);
    // Every `git` call from here on holds up what is told of other Repositories, down to where their Services are
    // reached and whether a process on a Lease is expected there.
    let _others_waiting = topology::others_waiting();
    let owned = owned(registry);
    let statuses = jobs.statuses();
    let mut services = services.statuses();
    for (topology, status) in &mut services {
        status.restartable = held.holds(&topology.worktree.path, &status.service);
        status.stale_leases = stale_leases(registry, topology, status);
        status.urls = urls(registry, topology, status);
        status.covers = covers(registry, topology, status);
    }
    let containers = composes.isolated();
    let ended = registry.ended.reports();
    let known = known(&services, &statuses, &ended);

    let sighting = registry.foreign.sighting(|| foreign_cache::sight(registry));
    let mut git_common_dirs: Vec<PathBuf> = here.iter().map(|here| here.git_common_dir.clone()).collect();
    if all {
        git_common_dirs.extend(known.iter().map(|topology| topology.git_common_dir.clone()));
        git_common_dirs.extend(held_leases_only(registry, &sighting, &owned, &git_common_dirs));
    }
    git_common_dirs.sort();
    git_common_dirs.dedup();

    let mut repositories: Vec<RepositoryStatus> = git_common_dirs
        .iter()
        .map(|git_common_dir| {
            let stale_containers = stale_containers(registry, git_common_dir);
            // Without `all`, the only Repository is the one of `alone`.
            let worktrees = match alone.take() {
                Some(placed) => vec![placed],
                None => worktrees(git_common_dir, &known),
            };
            RepositoryStatus {
                git_common_dir: git_common_dir.clone(),
                // Left empty when the Leases cannot be read, which the other checks report.
                pinned_leases: registry.leases.pinned(git_common_dir).unwrap_or_default(),
                worktrees: worktrees
                    .into_iter()
                    .map(|placed| WorktreeStatus {
                        services: services_of(&services, &placed.worktree.path),
                        jobs: jobs_where(&statuses, |topology| {
                            topology.is_some_and(|topology| topology.worktree.path == placed.worktree.path)
                        }),
                        containers: containers_of(&containers, &placed.worktree.path),
                        stale_leases: stale_leases_of(&stale_containers, &placed.worktree.path),
                        moved_leases: moved_leases(registry, git_common_dir, &placed.worktree.path),
                        leases: leases_of(registry, git_common_dir, &placed),
                        ended_by_daemon_stop: ended
                            .iter()
                            .find(|(topology, _)| topology.worktree.path == placed.worktree.path)
                            .map(|(_, ended)| ended.clone()),
                        worktree: placed.worktree,
                        branch: placed.branch,
                        listed: placed.listed,
                        git_unreadable: placed.git_unreadable,
                        foreign: Vec::new(),
                    })
                    .collect(),
            }
        })
        .collect();
    for status in repositories
        .iter_mut()
        .flat_map(|repository| repository.worktrees.iter_mut())
        .filter(|status| status.listed)
    {
        list_declared(registry, status);
    }
    let reported: Vec<PathBuf> = repositories
        .iter()
        .flat_map(|repository| repository.worktrees.iter().map(|status| status.worktree.path.clone()))
        .collect();
    let mut found = sighting
        .in_worktrees(&reported, &owned, |listener, directory| {
            expected::is_expected(registry, listener, directory)
        })
        .into_iter();
    for status in repositories
        .iter_mut()
        .flat_map(|repository| repository.worktrees.iter_mut())
    {
        status.foreign = found.next().unwrap_or_default();
    }
    let unlisted_leases = if all {
        unlisted_leases(registry, &repositories)
    } else {
        Vec::new()
    };
    Ok(StatusReport {
        repositories,
        jobs_outside_repositories: jobs_outside(&statuses, all, here.is_none(), &cwd),
        unlisted_leases,
    })
}

/// Every Worktree the Daemon ran something in, or whose Services and Jobs the last one ended.
fn known(
    services: &[(Topology, ServiceStatus)],
    jobs: &[(Option<Topology>, JobStatus)],
    ended: &[(Topology, EndedByDaemonStop)],
) -> Vec<Topology> {
    services
        .iter()
        .map(|(topology, _)| topology)
        .chain(jobs.iter().filter_map(|(topology, _)| topology.as_ref()))
        .chain(ended.iter().map(|(topology, _)| topology))
        .cloned()
        .collect()
}

/// The Leases none of `repositories` carries, under a Worktree or as a Pinned branch Lease, in the order of the
/// document. A port is held by one Lease at most, so it tells them apart. Empty when the Leases cannot be read, which
/// the other checks report.
fn unlisted_leases(registry: &Registry, repositories: &[RepositoryStatus]) -> Vec<LeaseHeld> {
    let carried: BTreeSet<u16> = repositories
        .iter()
        .flat_map(|repository| {
            repository
                .worktrees
                .iter()
                .flat_map(|status| status.leases.iter().flatten())
                .chain(&repository.pinned_leases)
        })
        .map(|lease| lease.port)
        .collect();
    registry
        .leases
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, port)| !carried.contains(port))
        .map(|(lease, port)| LeaseHeld {
            service: lease.service,
            port_name: lease.port_name,
            port,
        })
        .collect()
}

/// The Repositories, outside the `listed` ones, of the Leases whose port a process Procly did not start holds,
/// wherever that process runs, as [`foreign::Sighting::held`] tells. A Repository that only holds Leases is listed for
/// that long, so that the process Doctor names can be shown. A removed Repository has no Worktree to list. Empty when
/// the Leases cannot be read, which the other checks report.
fn held_leases_only(
    registry: &Registry,
    sighting: &foreign::Sighting,
    owned: &foreign::Owned,
    listed: &[PathBuf],
) -> Vec<PathBuf> {
    let candidates: Vec<(PathBuf, u16)> = registry
        .leases
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|(lease, _)| !listed.contains(&lease.repository) && lease.repository.exists())
        .map(|(lease, port)| (lease.repository, port))
        .collect();
    let leased = candidates.iter().map(|(_, port)| *port).collect();
    let held = sighting.held(&leased, owned, |listener, directory| {
        expected::is_expected(registry, listener, directory)
    });
    candidates
        .into_iter()
        .filter(|(_, port)| held.contains(port))
        .map(|(repository, _)| repository)
        .collect()
}

/// The Jobs started outside any Repository that the status reports: every one with `all`, the ones started in `cwd`
/// when it is itself `outside` any Repository, none otherwise.
fn jobs_outside(statuses: &[(Option<Topology>, JobStatus)], all: bool, outside: bool, cwd: &Path) -> Vec<JobStatus> {
    if !all && !outside {
        return Vec::new();
    }
    let mut jobs = jobs_where(statuses, |topology| topology.is_none());
    if !all {
        jobs.retain(|job| job.cwd == cwd);
    }
    jobs
}

/// Adds to `status` the Services its `procly.toml` declares that have no row, as [`list_stopped`] does. A
/// configuration that cannot be read adds none, and the reason goes to the log of the Daemon once, until it reads
/// again or the reason changes, since the app asks for the status every few seconds. Blocking: it reads the
/// configuration.
fn list_declared(registry: &Registry, status: &mut WorktreeStatus) {
    let root = status.worktree.path.clone();
    let unread = match super::read_config(&root) {
        Ok(config) => {
            list_stopped(status, &config);
            None
        }
        Err(error) => Some(format!("{error:#}")),
    };
    let mut logged = registry
        .unread_configs
        .lock()
        .expect("no thread panics while it holds the unread configurations");
    match unread {
        Some(reason) if logged.get(&root) != Some(&reason) => {
            eprintln!(
                "cannot list the declared Services of {} that never ran: {reason}",
                root.display()
            );
            logged.insert(root, reason);
        }
        Some(_) => {}
        None => {
            logged.remove(&root);
        }
    }
}

/// Lists in `status` each Service `config` declares that has no row, as `stopped`, after the rows of the Services that
/// ran and by name. Left out: a Service a Group covers while the row of the Group is not ended, a Shared or Logical
/// Compose service, whose container serves every Worktree, and an Isolated one whose container runs.
fn list_stopped(status: &mut WorktreeStatus, config: &Config) {
    let covered: BTreeSet<&String> = status
        .services
        .iter()
        .filter(|row| !matches!(row.state, ServiceState::Ended { .. }))
        .filter_map(|row| config.services.get(&row.service)?.covers.as_ref())
        .flatten()
        .collect();
    let stopped: Vec<ServiceStatus> = config
        .services
        .iter()
        .filter(|(name, declared)| {
            let has_row = status.services.iter().any(|row| row.service == **name);
            let listed = declared.compose.is_none()
                || (config.isolation(declared) == IsolationMode::Isolated
                    && !status.containers.iter().any(|container| container.service == **name));
            listed && !has_row && !covered.contains(name)
        })
        .map(|(name, _)| ServiceStatus {
            service: name.clone(),
            port: None,
            reattached: false,
            started_at: 0,
            restartable: false,
            stale_leases: Vec::new(),
            urls: BTreeMap::new(),
            covers: Vec::new(),
            state: ServiceState::NeverStarted,
        })
        .collect();
    status.services.extend(stopped);
}

/// What the Services, the Jobs and the containers of `registry` run now, which is never a Foreign process.
pub(super) fn owned(registry: &Registry) -> foreign::Owned {
    foreign::Owned {
        groups: registry
            .services
            .process_groups()
            .into_iter()
            .chain(registry.jobs.process_groups())
            .collect(),
        containers: registry.composes.owned(),
    }
}

/// A Worktree of a Repository, with the branch checked out in it, whether git lists it, and why git told neither when
/// it did not answer.
struct Placed {
    worktree: Worktree,
    branch: Option<String>,
    listed: bool,
    git_unreadable: Option<String>,
}

/// The Worktree `here`, the only one reported without `all`, with one more `git` call to read its branch, as the
/// listing of every Worktree of the Repository is not made.
fn here_placed(here: &Topology) -> Placed {
    let (branch, git_unreadable) = match topology::branch(&here.worktree.path) {
        Ok(branch) => (branch, None),
        Err(error) => (None, error.unanswered()),
    };
    Placed {
        worktree: here.worktree.clone(),
        branch,
        listed: true,
        git_unreadable,
    }
}

/// The Worktrees git lists for a Repository, followed by the ones its Services and Jobs ran in that git no longer
/// lists. When git does not answer, only the latter are known, and none of them is told as removed.
fn worktrees(git_common_dir: &Path, known: &[Topology]) -> Vec<Placed> {
    // A Repository deleted since its Jobs ran is still reported, through the Worktrees they recorded.
    let (listed, unanswered) = match topology::worktrees_on_branches(git_common_dir) {
        Ok(listed) => (listed, None),
        Err(error) => (Vec::new(), error.unanswered()),
    };
    let mut worktrees: Vec<Placed> = listed
        .into_iter()
        .map(|(worktree, branch)| Placed {
            worktree,
            branch,
            listed: true,
            git_unreadable: None,
        })
        .collect();
    for topology in known {
        if topology.git_common_dir == git_common_dir
            && !worktrees
                .iter()
                .any(|placed| placed.worktree.path == topology.worktree.path)
        {
            worktrees.push(Placed {
                worktree: topology.worktree.clone(),
                branch: None,
                listed: unanswered.is_some(),
                git_unreadable: unanswered.clone(),
            });
        }
    }
    worktrees
}

/// The Leases the Worktree `placed` of the Repository `git_common_dir` holds, those of a Pinned branch only outside the
/// Main worktree, which never takes them (ADR 0006). `None` when the Leases cannot be read, which the other checks
/// report. Blocking: it reads the document on the first request.
fn leases_of(registry: &Registry, git_common_dir: &Path, placed: &Placed) -> Option<Vec<LeaseHeld>> {
    let branch = placed.branch.as_deref().filter(|_| !placed.worktree.main);
    registry
        .leases
        .held_by(git_common_dir, &placed.worktree.path, branch)
        .ok()
}

/// The Leases of the Service `status` of the Main worktree of `topology`, or of the Services it covers when it is a
/// Group, that differ from their declared port while it runs. Empty for an ended Service, outside the Main worktree,
/// and when the configuration or the Leases cannot be read, which the other checks report. Blocking: it reads the
/// configuration.
pub(super) fn stale_leases(registry: &Registry, topology: &Topology, status: &ServiceStatus) -> Vec<StaleLease> {
    if !topology.worktree.main || matches!(status.state, ServiceState::Ended { .. }) {
        return Vec::new();
    }
    let Ok(config) = super::read_config(&topology.worktree.path) else {
        return Vec::new();
    };
    let services = config
        .services
        .get(&status.service)
        .and_then(|declared| declared.covers.clone())
        .unwrap_or_else(|| vec![status.service.clone()]);
    registry
        .leases
        .stale(topology, &services, &environment::declarations(&config))
        .unwrap_or_default()
}

/// The Isolated containers of the Worktree `worktree` among `containers`.
fn containers_of(containers: &[(PathBuf, ContainerStatus)], worktree: &Path) -> Vec<ContainerStatus> {
    containers
        .iter()
        .filter(|(root, _)| root == worktree)
        .map(|(_, container)| container.clone())
        .collect()
}

/// The Leases of `stale`, as [`stale_containers`] tells them, of the containers the Worktree `worktree` needs.
fn stale_leases_of(stale: &[StaleContainer], worktree: &Path) -> Vec<StaleLease> {
    stale
        .iter()
        .filter(|(needed_by, _)| needed_by.contains(worktree))
        .flat_map(|(_, stale)| stale.iter().cloned())
        .collect()
}

/// The Leases bound to the Worktree `worktree` of the Repository `git_common_dir` that the container of their Service
/// was not started on, by the name of the Service. Empty when the Leases cannot be read. Blocking: it reads the document
/// on the first request.
fn moved_leases(registry: &Registry, git_common_dir: &Path, worktree: &Path) -> Vec<MovedLease> {
    let mut started = registry.composes.started(git_common_dir);
    started.retain(|container| container.holder == worktree);
    if started.is_empty() {
        return Vec::new();
    }
    let leases = registry
        .leases
        .held_by(git_common_dir, worktree, None)
        .unwrap_or_default();
    started
        .iter()
        .flat_map(|container| leases.iter().map(move |lease| (container, lease)))
        .filter(|(container, lease)| lease.service == container.service)
        .filter_map(|(container, lease)| {
            let started_on = container.started_on(&lease.port_name)?;
            (started_on != lease.port).then(|| MovedLease {
                service: lease.service.clone(),
                port_name: lease.port_name.clone(),
                port: lease.port,
                started_on,
            })
        })
        .collect()
}

/// The Worktrees that need a container, and its Leases that did not follow their declared port.
type StaleContainer = (BTreeSet<PathBuf>, Vec<StaleLease>);

/// For each container of the Repository `git_common_dir` some Worktree needs, these Worktrees and its Leases whose
/// declared port changed since in the Worktree that holds them, the Main worktree for a Shared or Logical one, by the
/// name of the Service. A container without any, or whose configuration or Leases cannot be read, is left out. Blocking:
/// it reads the configuration.
fn stale_containers(registry: &Registry, git_common_dir: &Path) -> Vec<StaleContainer> {
    let mut needed = registry.composes.needed(git_common_dir);
    needed.sort();
    needed
        .into_iter()
        .filter_map(|(service, holder, needed_by)| {
            let config = super::read_config(&holder).ok()?;
            let ports = &config.services.get(&service)?.ports;
            let outdated = registry
                .leases
                .outdated(git_common_dir, &holder, &service, ports)
                .ok()?;
            let stale: Vec<StaleLease> = outdated.into_iter().map(|outdated| outdated.lease).collect();
            (!stale.is_empty()).then_some((needed_by, stale))
        })
        .collect()
}

/// Where to reach the Leases of the running Service `status` of the Worktree of `topology`, as `up` gives them. Empty
/// for an ended Service, and when the configuration or the Leases cannot be read, which the other checks report.
/// Blocking: it reads the configuration.
fn urls(registry: &Registry, topology: &Topology, status: &ServiceStatus) -> BTreeMap<String, String> {
    if matches!(status.state, ServiceState::Ended { .. }) {
        return BTreeMap::new();
    }
    super::up::reached_urls(registry, topology, &status.service).unwrap_or_default()
}

/// Each Service the running Group `status` of the Worktree of `topology` covers, with its Leases and where to reach
/// them. Empty for an ended Group, any other Service, and when the configuration or the Leases cannot be read, which
/// the other checks report. Blocking: it reads the configuration.
fn covers(registry: &Registry, topology: &Topology, status: &ServiceStatus) -> Vec<CoveredService> {
    if matches!(status.state, ServiceState::Ended { .. }) {
        return Vec::new();
    }
    super::up::reached_covers(registry, topology, &status.service).unwrap_or_default()
}

fn services_of(services: &[(Topology, ServiceStatus)], worktree: &Path) -> Vec<ServiceStatus> {
    services
        .iter()
        .filter(|(topology, _)| topology.worktree.path == worktree)
        .map(|(_, service)| service.clone())
        .collect()
}

fn jobs_where(
    statuses: &[(Option<Topology>, JobStatus)],
    belongs: impl Fn(Option<&Topology>) -> bool,
) -> Vec<JobStatus> {
    statuses
        .iter()
        .filter(|(topology, _)| belongs(topology.as_ref()))
        .map(|(_, job)| job.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ContainerStatus, ServiceEnd};

    /// A Worktree with a row for each of `rows` and an Isolated container for each of `containers`.
    fn worktree_running(rows: &[(&str, ServiceState)], containers: &[&str]) -> WorktreeStatus {
        WorktreeStatus {
            worktree: Worktree {
                path: PathBuf::from("/src/app"),
                slug: "app".to_owned(),
                main: true,
            },
            branch: None,
            listed: true,
            git_unreadable: None,
            services: rows
                .iter()
                .map(|(service, state)| ServiceStatus {
                    service: (*service).to_owned(),
                    port: None,
                    reattached: false,
                    started_at: 0,
                    restartable: false,
                    stale_leases: Vec::new(),
                    urls: BTreeMap::new(),
                    covers: Vec::new(),
                    state: state.clone(),
                })
                .collect(),
            jobs: vec![],
            foreign: vec![],
            containers: containers
                .iter()
                .map(|service| ContainerStatus {
                    service: (*service).to_owned(),
                    project: "app".to_owned(),
                    compose: (*service).to_owned(),
                    port: None,
                })
                .collect(),
            stale_leases: Vec::new(),
            moved_leases: Vec::new(),
            leases: None,
            ended_by_daemon_stop: None,
        }
    }

    #[test]
    fn only_the_declared_services_that_could_show_a_row_and_do_not_are_listed_as_stopped() {
        let config: Config = toml::from_str(
            r#"
            [services]
            api = { run = "true" }
            worker = { run = "true" }
            dev = { run = "true", covers = ["web"] }
            web = { run = "true" }
            old = { run = "true", covers = ["docs"] }
            docs = { run = "true" }
            never = { run = "true", covers = ["seed"] }
            seed = { run = "true" }
            mail = { compose = "mail" }
            db = { compose = "db", driver = "postgres" }
            cache = { compose = "cache", isolation = "isolated" }
            queue = { compose = "queue", isolation = "isolated" }
            "#,
        )
        .expect("a configuration");
        let ended = ServiceState::Ended {
            end: ServiceEnd::Stopped,
        };
        let mut status = worktree_running(
            &[
                ("dev", ServiceState::Healthy),
                ("old", ended.clone()),
                ("worker", ended),
            ],
            &["cache"],
        );

        list_stopped(&mut status, &config);

        let added: Vec<&ServiceStatus> = status.services[3..].iter().collect();
        let names: Vec<&str> = added.iter().map(|row| row.service.as_str()).collect();
        assert_eq!(names, ["api", "docs", "never", "queue", "seed"]);
        for row in added {
            let expected = worktree_running(&[(&row.service, ServiceState::NeverStarted)], &[]);
            assert_eq!(
                serde_json::to_value(row).expect("a row serializes"),
                serde_json::to_value(&expected.services[0]).expect("a row serializes"),
            );
        }
    }

    #[test]
    fn a_group_that_is_starting_or_restarting_still_hides_the_services_it_covers() {
        let config: Config =
            toml::from_str("[services]\ndev = { run = \"true\", covers = [\"web\"] }\nweb = { run = \"true\" }\n")
                .expect("a configuration");

        for state in [ServiceState::Starting, ServiceState::Restarting] {
            let mut status = worktree_running(&[("dev", state.clone())], &[]);
            list_stopped(&mut status, &config);
            assert_eq!(status.services.len(), 1, "{state:?}");
        }
    }
}
