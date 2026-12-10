//! The status report: Repositories and their Worktrees, with the Services and the Jobs started in each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{Registry, environment, foreign, foreign_cache};
use crate::protocol::{
    CoveredService, JobStatus, RepositoryStatus, ServiceState, ServiceStatus, StaleLease, StatusReport, WorktreeStatus,
};
use crate::topology::{self, Topology, Worktree};

/// The Worktree holding `cwd`, or with `all` every Worktree of every Repository the Daemon ran a Service or a Job
/// in, plus the Repository holding `cwd`. Outside any Repository, the Jobs started in `cwd` stand in for the
/// Worktree. Each Worktree also lists its Foreign processes, which every process group and container Procly runs
/// is not. A Service is `restartable` when an environment is `held` for it.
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
    // Every Worktree the Daemon ran something in.
    let known: Vec<&Topology> = services
        .iter()
        .map(|(topology, _)| topology)
        .chain(statuses.iter().filter_map(|(topology, _)| topology.as_ref()))
        .collect();

    let mut git_common_dirs: Vec<&PathBuf> = here.iter().map(|here| &here.git_common_dir).collect();
    if all {
        git_common_dirs.extend(known.iter().map(|topology| &topology.git_common_dir));
    }
    git_common_dirs.sort();
    git_common_dirs.dedup();

    let mut repositories: Vec<RepositoryStatus> = git_common_dirs
        .into_iter()
        .map(|git_common_dir| {
            let worktrees = match (&here, all) {
                // One more git call, as the listing of every Worktree of the Repository is not made.
                (Some(here), false) => vec![Placed {
                    branch: topology::branch(&here.worktree.path).unwrap_or_default(),
                    worktree: here.worktree.clone(),
                    listed: true,
                }],
                _ => worktrees(git_common_dir, &known),
            };
            RepositoryStatus {
                git_common_dir: git_common_dir.clone(),
                worktrees: worktrees
                    .into_iter()
                    .map(|placed| WorktreeStatus {
                        services: services_of(&services, &placed.worktree.path),
                        jobs: jobs_where(&statuses, |topology| {
                            topology.is_some_and(|topology| topology.worktree.path == placed.worktree.path)
                        }),
                        containers: containers
                            .iter()
                            .filter(|(root, _)| *root == placed.worktree.path)
                            .map(|(_, container)| container.clone())
                            .collect(),
                        worktree: placed.worktree,
                        branch: placed.branch,
                        listed: placed.listed,
                        foreign: Vec::new(),
                    })
                    .collect(),
            }
        })
        .collect();
    let reported: Vec<PathBuf> = repositories
        .iter()
        .flat_map(|repository| repository.worktrees.iter().map(|status| status.worktree.path.clone()))
        .collect();
    let sighting = registry.foreign.sighting(|| foreign_cache::sight(registry));
    let mut found = sighting.in_worktrees(&reported, &owned).into_iter();
    for status in repositories
        .iter_mut()
        .flat_map(|repository| repository.worktrees.iter_mut())
    {
        status.foreign = found.next().unwrap_or_default();
    }
    let jobs_outside_repositories = if all {
        jobs_where(&statuses, |topology| topology.is_none())
    } else if here.is_none() {
        let mut jobs = jobs_where(&statuses, |topology| topology.is_none());
        jobs.retain(|job| job.cwd == cwd);
        jobs
    } else {
        Vec::new()
    };
    Ok(StatusReport {
        repositories,
        jobs_outside_repositories,
    })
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

/// A Worktree of a Repository, with the branch checked out in it and whether git lists it.
struct Placed {
    worktree: Worktree,
    branch: Option<String>,
    listed: bool,
}

/// The Worktrees git lists for a Repository, followed by the ones its Services and Jobs ran in that git no longer
/// lists.
fn worktrees(git_common_dir: &Path, known: &[&Topology]) -> Vec<Placed> {
    // A Repository deleted since its Jobs ran is still reported, through the Worktrees they recorded.
    let mut worktrees: Vec<Placed> = topology::worktrees_on_branches(git_common_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|(worktree, branch)| Placed {
            worktree,
            branch,
            listed: true,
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
                listed: false,
            });
        }
    }
    worktrees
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
