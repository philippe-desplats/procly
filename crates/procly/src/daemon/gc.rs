//! `procly gc`: lists the Orphans of every Repository, what removed Worktrees left behind, and deletes them only when
//! asked to (ADR 0004).
//!
//! An Orphan is something whose Worktree `git worktree list` no longer lists, prunable entries included, and that no
//! Pinned branch holds. Nothing of a Repository whose Worktrees git cannot list is one, nor anything of a Worktree
//! where a Service still runs or a setup command still runs.
//!
//! A Logical resource is dropped in its container through the `drop` command of its Driver, and only then forgotten
//! and its index freed, so that an index is never granted again while it still holds the data of a removed Worktree.
//! Whether it is still an Orphan is worked out again with its container held, since a Worktree added while `gc` runs
//! may use it by then.
//!
//! An Isolated container is an Orphan only when Procly recorded it, and Docker lists it under the compose project
//! and service of its record with the removed Worktree as its working directory, stopped, and no record of a Worktree
//! that is not an Orphan has its compose project. Its volumes are the named volumes of that project it mounts, never a
//! volume the compose file gives a name of its own. While Docker does not tell which volumes it has, it is not removed.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use super::compose::{DropError, Dropped, ToDrop};
use super::isolated_record::IsolatedRecord;
use super::lease::WorktreeLease;
use super::resource::{LogicalResource, ResourceKey};
use super::store::StoreError;
use super::worktree_dir::{self, WorktreeDir};
use super::{Registry, blocking, foreign, listeners, read_config, requester};
use crate::config::{Config, Settings};
use crate::protocol::{GcReport, Orphan, OrphanId, OrphanKind, Request, Response, SkippedRepository};
use crate::spawn;
use crate::topology::{self, TopologyError};

/// What `gc` says when the Orphans could not be collected.
const COLLECT_FAILED: &str = "the orphans could not be collected";

/// Why an Orphan a client listed in `only` is not deleted: it is not one by the time `gc` runs.
const NO_LONGER_AN_ORPHAN: &str = "no longer an Orphan";

/// Answers a `Gc` request, see [`run`].
pub(super) async fn answer(registry: &Arc<Registry>, request: Request, peer: Option<i32>) -> Response {
    let Request::Gc {
        cwd,
        apply,
        repository,
        only,
    } = request
    else {
        unreachable!("only Gc requests are handed to the gc module, not {request:?}");
    };
    run(registry, cwd, apply, repository, only, peer).await
}

/// Lists the Orphans, and deletes them when `apply`, logging who asked for every deletion. With `repository`, it is
/// limited to the Orphans of the Repository holding `cwd`, and fails when none holds it. With `only`, it is limited to
/// the Orphans it lists, and reports each one that is no longer an Orphan as not deleted.
async fn run(
    registry: &Arc<Registry>,
    cwd: PathBuf,
    apply: bool,
    repository: bool,
    only: Option<Vec<OrphanId>>,
    peer: Option<i32>,
) -> Response {
    let collected = {
        let registry = Arc::clone(registry);
        // Listing the Worktrees runs git, naming the requester runs ps, and the rest reads the disk.
        blocking(COLLECT_FAILED, move || {
            let scope = if repository { Some(repository_of(&cwd)?) } else { None };
            collect(&registry, &cwd, apply, scope.as_deref(), peer)
        })
        .await
    };
    let mut collected = match collected {
        Ok(collected) => collected,
        Err(message) => return Response::Error { message, kind: None },
    };
    let limited = only.is_some();
    // Reported with the others, after them, though none of them is deleted.
    let gone = match &only {
        Some(only) => narrow(&mut collected.report.orphans, only),
        None => Vec::new(),
    };
    if let Some(who) = collected
        .requester
        .as_ref()
        .filter(|_| !collected.report.orphans.is_empty())
    {
        eprintln!(
            "gc --apply of {} orphans requested by {who}",
            collected.report.orphans.len()
        );
        let mut orphans = Vec::new();
        for mut orphan in std::mem::take(&mut collected.report.orphans) {
            let timeout = collected
                .driver_timeouts
                .get(&orphan.id.repository)
                .copied()
                .unwrap_or_else(|| Settings::default().driver_timeout);
            match delete(registry, &collected.found, &orphan, timeout, repository).await {
                Ok((Dropped::Dropped, kept)) => {
                    orphan.deleted = true;
                    eprintln!("gc deleted {}, requested by {who}", orphan.describe());
                    for warning in &kept {
                        eprintln!("gc: {warning}, requested by {who}");
                    }
                    collected.report.warnings.extend(kept);
                }
                // No longer an Orphan, so no longer reported as one, unless a client listed it.
                Ok((Dropped::Held, _)) => {
                    eprintln!(
                        "gc kept {}, a Worktree uses it again, requested by {who}",
                        orphan.describe()
                    );
                    if !limited {
                        continue;
                    }
                    orphan.error = Some(NO_LONGER_AN_ORPHAN.to_owned());
                }
                Err(error) => {
                    let error = format!("{:#}", anyhow::Error::from(error));
                    eprintln!("gc cannot delete {}: {error}, requested by {who}", orphan.describe());
                    orphan.error = Some(error);
                }
            }
            orphans.push(orphan);
        }
        collected.report.orphans = orphans;
    }
    collected.report.orphans.extend(gone);
    // The aliases of the Leases just deleted go with them, in one pass so that a Portless that fails warns once.
    if collected
        .report
        .orphans
        .iter()
        .any(|orphan| orphan.deleted && matches!(orphan.id.kind, OrphanKind::Lease { .. }))
    {
        let registry = Arc::clone(registry);
        // Running `portless` and writing the aliases are blocking.
        match tokio::task::spawn_blocking(move || registry.portless.prune(&registry.leases)).await {
            Ok(warning) => collected.report.warnings.extend(warning),
            Err(error) => eprintln!("cannot remove the Portless aliases of the Leases gc deleted: {error}"),
        }
    }
    if apply {
        let (registry, found, orphans) = (
            Arc::clone(registry),
            Arc::clone(&collected.found),
            collected.report.orphans.clone(),
        );
        // Writing the document of the Isolated containers is blocking.
        if let Err(error) = tokio::task::spawn_blocking(move || forget_removed(&registry, &found, &orphans)).await {
            eprintln!("cannot update the records of the Isolated containers gc removed: {error}");
        }
    }
    Response::Gc(collected.report)
}

/// Keeps in `found` the Orphans `only` lists, in the order they are deleted in, and returns the others `only` lists,
/// each one reported as not deleted since it is no longer an Orphan. An Orphan listed twice counts once.
fn narrow(found: &mut Vec<Orphan>, only: &[OrphanId]) -> Vec<Orphan> {
    let wanted: HashSet<&OrphanId> = only.iter().collect();
    found.retain(|orphan| wanted.contains(&orphan.id));
    let mut reported: HashSet<&OrphanId> = found.iter().map(|orphan| &orphan.id).collect();
    only.iter()
        .filter(|id| reported.insert(id))
        .map(|id| Orphan {
            id: id.clone(),
            deleted: false,
            error: Some(NO_LONGER_AN_ORPHAN.to_owned()),
        })
        .collect()
}

/// The Orphans `gc` found, and what deleting them takes.
struct Collected {
    report: GcReport,
    /// Who asked, `Some` only when the Orphans are to be deleted.
    requester: Option<String>,
    /// How long one command of a Driver may run, by Repository, as the Main worktree sets it.
    driver_timeouts: BTreeMap<PathBuf, Duration>,
    /// The Isolated containers of removed Worktrees, as Docker listed them.
    found: Arc<Vec<Found>>,
}

/// The command that deletes the Orphans again, in the scope of the request: limited to the Repository when
/// `repository`.
fn apply_again(repository: bool) -> &'static str {
    if repository {
        "procly gc --repository --apply"
    } else {
        "procly gc --apply"
    }
}

/// The common git directory of the Repository holding `cwd`, which identifies it. Its Worktrees are not listed here,
/// so that a Repository whose Worktrees git cannot list is reported in `skipped`, as without a scope. Blocking, it runs
/// git.
fn repository_of(cwd: &Path) -> Result<PathBuf, TopologyError> {
    let cwd = topology::canonicalize(cwd)?;
    topology::git_common_dir(&cwd)?.ok_or(TopologyError::NotARepository { dir: cwd })
}

/// The Orphans as they are now, of the Repository `scope` only when given, and who asked to delete them.
fn collect(
    registry: &Registry,
    cwd: &Path,
    apply: bool,
    scope: Option<&Path>,
    peer: Option<i32>,
) -> anyhow::Result<Collected> {
    let leases = registry.leases.bound_to_worktrees()?;
    let resources = registry.resources.all()?;
    let outputs = worktree_dir::list(registry.services.outputs().dir());
    let setups = worktree_dir::list(&registry.setup_logs);
    let isolated = registry.isolated.all()?;

    let repositories: BTreeSet<PathBuf> = leases
        .iter()
        .map(|lease| lease.repository.clone())
        .chain(resources.iter().map(|resource| resource.key.repository.clone()))
        .chain(
            outputs
                .iter()
                .chain(&setups)
                .filter_map(|dir| Some(dir.owner.as_ref()?.repository.clone())),
        )
        .chain(isolated.iter().map(|record| record.repository.clone()))
        // Nothing of a Repository git does not list the Worktrees of is an Orphan, so the others drop out with it.
        .filter(|repository| scope.is_none_or(|scope| repository == scope))
        .collect();
    let (worktrees, skipped) = Removed::list(registry, repositories);
    let listed = &worktrees.listed;
    let removed = |repository: &Path, worktree: &Path| worktrees.is(repository, worktree);

    let mut orphans: Vec<Orphan> = leases
        .into_iter()
        .filter(|lease| removed(&lease.repository, &lease.worktree))
        .map(lease_orphan)
        .collect();
    let resources: Vec<LogicalResource> = resources
        .into_iter()
        .filter(|resource| removed(&resource.key.repository, &resource.key.worktree))
        .collect();
    // The configuration of the Main worktree, read once per Repository that has an orphan resource.
    let configs: BTreeMap<PathBuf, Option<Config>> = resources
        .iter()
        .map(|resource| resource.key.repository.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|repository| {
            let config = main_config(&repository);
            (repository, config)
        })
        .collect();
    for resource in resources {
        let config = configs.get(&resource.key.repository).and_then(Option::as_ref);
        let roots = listed.get(&resource.key.repository);
        let index = registry.indexes.get(&resource.key)?;
        if held(&resource, index, config, roots) {
            continue;
        }
        orphans.push(resource_orphan(resource));
    }
    for (dirs, kind) in [
        (
            outputs,
            (|path| OrphanKind::OutputDirectory { path }) as fn(PathBuf) -> OrphanKind,
        ),
        (setups, |path| OrphanKind::SetupDirectory { path }),
    ] {
        orphans.extend(dirs.into_iter().filter_map(|WorktreeDir { path, owner }| {
            let owner = owner?;
            removed(&owner.repository, &owner.worktree).then(|| Orphan {
                id: OrphanId {
                    kind: kind(path.clone()),
                    repository: owner.repository,
                    worktree: owner.worktree,
                },
                deleted: false,
                error: None,
            })
        }));
    }

    let found = orphan_isolated(isolated, removed, |_| true);
    orphans.extend(isolated_orphans(&found));

    let requester = (apply && !orphans.is_empty()).then(|| requester::describe(peer, cwd));
    let driver_timeouts = configs
        .into_iter()
        .filter_map(|(repository, config)| Some((repository, config?.settings.driver_timeout)))
        .collect();
    Ok(Collected {
        report: GcReport {
            applied: apply,
            orphans,
            skipped,
            warnings: Vec::new(),
        },
        requester,
        driver_timeouts,
        found: Arc::new(found),
    })
}

/// The Orphans of every Repository as they are now, deleting nothing: what `procly doctor` reports. Blocking.
pub(super) fn orphans(registry: &Registry) -> anyhow::Result<GcReport> {
    // The directory only names the requester of a deletion, and nothing is deleted.
    collect(registry, Path::new("/"), false, None, None).map(|collected| collected.report)
}

/// The Worktrees git no longer lists, as it lists them now, with nothing in use in them.
pub(super) struct Removed {
    /// The roots git lists, by Repository, without the Repositories whose Worktrees git cannot list.
    listed: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    in_use: BTreeSet<PathBuf>,
}

impl Removed {
    /// Lists the Worktrees of `repositories`, and the Repositories whose Worktrees git cannot list, nothing of which
    /// is removed. Blocking, it runs git.
    pub(super) fn list(
        registry: &Registry,
        repositories: impl IntoIterator<Item = PathBuf>,
    ) -> (Self, Vec<SkippedRepository>) {
        Self::list_while(registry, repositories, registry.running())
    }

    /// Lists the Worktrees of `repositories` as [`Removed::list`] does, as if what runs were `running`, the Service
    /// names by Worktree. Blocking, it runs git.
    pub(super) fn list_while(
        registry: &Registry,
        repositories: impl IntoIterator<Item = PathBuf>,
        running: BTreeSet<(PathBuf, String)>,
    ) -> (Self, Vec<SkippedRepository>) {
        let mut listed = BTreeMap::new();
        let mut skipped = Vec::new();
        for repository in repositories {
            match topology::listed_roots(&repository) {
                Ok(roots) => {
                    listed.insert(repository, roots);
                }
                Err(error) => skipped.push(SkippedRepository {
                    repository,
                    error: format!("{:#}", anyhow::Error::from(error)),
                }),
            }
        }
        let in_use = in_use(registry, running);
        (Self { listed, in_use }, skipped)
    }

    /// The Worktrees git lists as `listed`, by Repository, of which those `in_use` run something.
    #[cfg(test)]
    pub(super) fn new(listed: BTreeMap<PathBuf, BTreeSet<PathBuf>>, in_use: BTreeSet<PathBuf>) -> Self {
        Self { listed, in_use }
    }

    /// Whether git listed the Worktrees of the Repository `repository`, so that whether one is removed is known.
    pub(super) fn knows(&self, repository: &Path) -> bool {
        self.listed.contains_key(repository)
    }

    /// Whether the Worktree `worktree` of the Repository `repository` is removed.
    pub(super) fn is(&self, repository: &Path, worktree: &Path) -> bool {
        self.listed
            .get(repository)
            .is_some_and(|roots| !roots.contains(worktree))
            && !self.in_use.contains(worktree)
    }
}

/// The Isolated containers of `isolated` whose Worktree is `removed` and that `select` picks, as Docker lists them
/// now. Blocking.
pub(super) fn orphan_isolated(
    isolated: Vec<IsolatedRecord>,
    removed: impl Fn(&Path, &Path) -> bool,
    select: impl Fn(&IsolatedRecord) -> bool,
) -> Vec<Found> {
    // A Pinned branch holds its container whichever Worktree checks it out next, as it holds its Leases.
    let (removed_records, kept_records): (Vec<IsolatedRecord>, Vec<IsolatedRecord>) = isolated
        .into_iter()
        .partition(|record| record.pinned.is_none() && removed(&record.repository, &record.worktree));
    // Compose restarts the stopped container of a project for another Worktree under the same project name, keeping
    // the working directory of the first as its label: a project any kept record has is never touched.
    let kept_projects: BTreeSet<String> = kept_records.into_iter().map(|record| record.project).collect();
    removed_records
        .into_iter()
        .filter(|record| !kept_projects.contains(&record.project) && select(record))
        .map(find)
        // A running container serves someone, whatever Worktree its record names.
        .filter(|found| !found.running)
        .collect()
}

/// The Isolated containers `found` lists, then their volumes.
pub(super) fn isolated_orphans(found: &[Found]) -> Vec<Orphan> {
    let mut orphans: Vec<Orphan> = found
        .iter()
        .filter(|found| found.is_listed())
        .map(|found| Orphan {
            id: OrphanId {
                kind: OrphanKind::IsolatedContainer {
                    service: found.record.service.clone(),
                    project: found.record.project.clone(),
                    compose: found.record.compose.clone(),
                },
                repository: found.record.repository.clone(),
                worktree: found.record.worktree.clone(),
            },
            deleted: false,
            error: None,
        })
        .collect();
    // After every container, which holds its volumes until it is removed. A volume 2 containers of the project mount
    // is listed once.
    let mut volumes = BTreeSet::new();
    for found in found {
        for volume in &found.volumes {
            if volumes.insert((&found.record.project, volume)) {
                orphans.push(Orphan {
                    id: OrphanId {
                        kind: OrphanKind::IsolatedVolume {
                            project: found.record.project.clone(),
                            volume: volume.clone(),
                        },
                        repository: found.record.repository.clone(),
                        worktree: found.record.worktree.clone(),
                    },
                    deleted: false,
                    error: None,
                });
            }
        }
    }
    orphans
}

/// The configuration of the Main worktree of the Repository `repository`, `None` when it cannot be read.
fn main_config(repository: &Path) -> Option<Config> {
    let main = topology::worktrees(repository)
        .ok()?
        .into_iter()
        .find(|worktree| worktree.main)?;
    read_config(&main.path).ok()
}

/// Whether the removed Worktree's `resource` is still held: by the Pinned branch the Worktree was on, while the
/// configuration `config` of the Main worktree pins it or cannot be read, for an index, by nothing it can be matched
/// with, such as an index handed out again after the index document was removed, its key holding `index` now, and for
/// a name, by a Worktree git
/// still lists among `roots` whose directory has the same name, since a Driver that names its resources names them
/// after the Worktree slug alone and such a Worktree uses the same resource.
fn held(
    resource: &LogicalResource,
    index: Option<u32>,
    config: Option<&Config>,
    roots: Option<&BTreeSet<PathBuf>>,
) -> bool {
    if let Some(branch) = &resource.branch
        && config.is_none_or(|config| config.pinned.contains_key(branch))
    {
        return true;
    }
    if resource.indexed {
        return index.is_none_or(|index| index.to_string() != resource.name);
    }
    // A declared name holds no double underscore, so the slug is what follows the first one. A name without one is
    // not a name the Daemon gave a Worktree, and is left alone.
    let Some((_, slug)) = resource.name.split_once("__") else {
        return true;
    };
    roots.is_some_and(|roots| roots.iter().any(|root| topology::slug_of(root) == slug))
}

/// The root of every Worktree where a Service runs, or where `worktree init` runs a setup command: nothing of it is
/// an Orphan while it is in use, even once git no longer lists it. What runs is `running`, the Service names by
/// Worktree.
fn in_use(registry: &Registry, running: BTreeSet<(PathBuf, String)>) -> BTreeSet<PathBuf> {
    let mut in_use: BTreeSet<PathBuf> = running.into_iter().map(|(worktree, _)| worktree).collect();
    let initializing = registry
        .initializing
        .lock()
        .expect("the init lock table mutex is never poisoned, no code panics while holding it");
    in_use.extend(
        initializing
            .iter()
            .filter(|(_, lock)| lock.try_lock().is_err())
            .map(|(worktree, _)| worktree.clone()),
    );
    in_use
}

fn lease_orphan(lease: WorktreeLease) -> Orphan {
    Orphan {
        id: OrphanId {
            kind: OrphanKind::Lease {
                service: lease.service,
                port_name: lease.port_name,
                port: lease.port,
            },
            repository: lease.repository,
            worktree: lease.worktree,
        },
        deleted: false,
        error: None,
    }
}

fn resource_orphan(resource: LogicalResource) -> Orphan {
    let LogicalResource {
        key:
            ResourceKey {
                repository,
                worktree,
                service,
                resource,
            },
        name,
        driver,
        ..
    } = resource;
    Orphan {
        id: OrphanId {
            kind: OrphanKind::LogicalResource {
                service,
                resource,
                name,
                driver,
            },
            repository,
            worktree,
        },
        deleted: false,
        error: None,
    }
}

/// An Isolated container whose Worktree was removed, as Docker lists it now.
#[derive(Debug)]
pub(super) struct Found {
    pub(super) record: IsolatedRecord,
    /// The names of the containers of the record, `None` when Docker did not answer, about them or their volumes.
    containers: Option<Vec<String>>,
    /// Whether one of these containers runs.
    running: bool,
    /// The named volumes of its project it mounts, and those a previous `gc` could not remove, that still exist.
    pub(super) volumes: Vec<String>,
}

impl Found {
    /// Whether the container is an Orphan to list: Docker lists it, or could not tell. One Docker no longer lists is
    /// only a record left, which `gc --apply` forgets.
    fn is_listed(&self) -> bool {
        self.containers.as_ref().is_none_or(|containers| !containers.is_empty())
    }
}

/// Looks the container of `record` and its volumes up in Docker. Blocking.
///
/// When Docker does not tell which volumes it has, the container counts as not looked up, so that it is never
/// removed and its record never forgotten while a volume of it may be left behind.
fn find(record: IsolatedRecord) -> Found {
    let listed = owned_containers(&record);
    let running = listed.iter().flatten().any(|container| container.running);
    let containers: Option<Vec<String>> =
        listed.map(|listed| listed.into_iter().map(|container| container.name).collect());
    let looked_up = || -> Option<Vec<String>> {
        let mut volumes = record.volumes.clone();
        for container in containers.iter().flatten() {
            for volume in mounted_volumes(container, &record.env)? {
                if !volumes.contains(&volume) {
                    volumes.push(volume);
                }
            }
        }
        let of_project = project_volumes(&record.project, &record.env)?;
        volumes.retain(|volume| of_project.contains(volume));
        Some(volumes)
    };
    let (containers, volumes) = match looked_up() {
        Some(volumes) => (containers, volumes),
        None => (None, Vec::new()),
    };
    Found {
        record,
        containers,
        running,
        volumes,
    }
}

/// The containers Docker lists, running or not, as the one of the compose service of `record` in its project, and
/// whose working directory is the directory of its compose file in the Worktree of `record`, so that a project of
/// another Repository under the same name is never touched. `None` when Docker did not answer. Blocking.
fn owned_containers(record: &IsolatedRecord) -> Option<Vec<foreign::Container>> {
    let labels = [
        format!("label=com.docker.compose.project={}", record.project),
        format!("label=com.docker.compose.service={}", record.compose),
    ];
    let listed = foreign::containers(
        &["--all", "--filter", &labels[0], "--filter", &labels[1]],
        Some(&record.env),
    )?;
    // The Worktree is resolved on its own, since the directory of the compose file goes with a removed Worktree.
    let project_dir = match record.project_dir().strip_prefix(&record.worktree) {
        Ok(below) => resolved(&record.worktree).join(below),
        Err(_) => resolved(&record.project_dir()),
    };
    Some(
        listed
            .into_iter()
            .filter(|container| {
                container.is_service(&record.project, &record.compose)
                    && container
                        .working_dir
                        .as_deref()
                        .is_some_and(|dir| resolved(dir) == project_dir)
            })
            .collect(),
    )
}

/// The names of the volumes `container` mounts, anonymous ones included, `None` when Docker did not answer. Blocking.
fn mounted_volumes(container: &str, env: &[(String, String)]) -> Option<Vec<String>> {
    let format = r#"{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}}{{"\n"}}{{end}}{{end}}"#;
    lines(&["container", "inspect", "--format", format, container], env)
}

/// The named volumes compose created for the project `project`: labelled with it and named after it, which a volume
/// the compose file gives a name of its own is not. `None` when Docker did not answer. Blocking.
fn project_volumes(project: &str, env: &[(String, String)]) -> Option<BTreeSet<String>> {
    project_resources("volume", project, env)
}

/// The networks compose created for the project `project`, labelled with it and named after it, which a network
/// the compose file gives a name of its own is not. `None` when Docker did not answer. Blocking.
fn project_networks(project: &str, env: &[(String, String)]) -> Option<BTreeSet<String>> {
    project_resources("network", project, env)
}

/// The names of the `kind`, `volume` or `network`, compose created for the project `project`. Blocking.
fn project_resources(kind: &str, project: &str, env: &[(String, String)]) -> Option<BTreeSet<String>> {
    let label = format!("label=com.docker.compose.project={project}");
    let format = format!("{{{{.Name}}}}\t{{{{.Label \"com.docker.compose.{kind}\"}}}}");
    Some(
        lines(&[kind, "ls", "--filter", &label, "--format", &format], env)?
            .into_iter()
            .filter_map(|line| {
                let (name, key) = line.split_once('\t')?;
                (name == format!("{project}_{key}")).then(|| name.to_owned())
            })
            .collect(),
    )
}

/// Removes the networks compose created for the project `project` once no container of it is left, and returns a
/// warning for each one it keeps: another container is still attached to it, or Docker did not answer. The container
/// and volumes are gone by then, so none of this fails the deletion. A project that still has a container, such as
/// another service of it that is deleted next, keeps its networks, the deletion of its last container removes them.
/// Blocking.
fn remove_networks(project: &str, env: &[(String, String)]) -> Vec<String> {
    let label = format!("label=com.docker.compose.project={project}");
    match lines(&["container", "ls", "--all", "--quiet", "--filter", &label], env) {
        Some(left) if !left.is_empty() => return Vec::new(),
        Some(_) => {}
        None => {
            return vec![format!(
                "the networks of compose project {project} are kept: Docker did not answer"
            )];
        }
    }
    let Some(networks) = project_networks(project, env) else {
        return vec![format!(
            "the networks of compose project {project} are kept: Docker did not answer"
        )];
    };
    networks
        .iter()
        .filter_map(|network| {
            remove(&["network", "rm", network], env).err().map(|error| {
                let reason = match error {
                    DeleteError::Docker { reason, .. } => reason,
                    other => other.to_string(),
                };
                // One line: a warning ends up in a log line and in the report, whatever else Docker printed.
                let reason = reason
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("Docker refused");
                format!("the network {network} of compose project {project} is kept: {reason}")
            })
        })
        .collect()
}

/// The lines `docker args` prints, `None` when it fails or does not answer. Blocking.
fn lines(args: &[&str], env: &[(String, String)]) -> Option<Vec<String>> {
    let mut command = docker(args, env);
    command.stderr(Stdio::null());
    match listeners::bounded_output(&mut command) {
        Ok(Some(output)) if output.status.success() => Some(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        ),
        _ => None,
    }
}

/// `docker args` in `env`, the environment that reaches the engine the container runs on.
fn docker(args: &[&str], env: &[(String, String)]) -> Command {
    let mut command = spawn::command("docker");
    command
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    command
}

/// Runs `docker args` to remove something, which counts as removed when the engine no longer has it. Blocking.
fn remove(args: &[&str], env: &[(String, String)]) -> Result<(), DeleteError> {
    let failed = |reason: String| DeleteError::Docker {
        args: args.join(" "),
        reason,
    };
    let output = docker(args, env)
        .output()
        .map_err(|error| failed(format!("cannot run docker: {error}")))?;
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if output.status.success() || stderr.to_ascii_lowercase().contains("no such ") {
        return Ok(());
    }
    Err(failed(stderr))
}

/// `path` with its symbolic links resolved, through its parent when it no longer exists, as Worktree roots are.
fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .ok()
        .or_else(|| Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?)))
        .unwrap_or_else(|| path.to_owned())
}

/// Updates the record of each container `gc --apply` found: forgotten once it and its volumes are removed, keeping
/// the volumes it could not remove otherwise. A container that could not be removed keeps its record as it is.
pub(super) fn forget_removed(registry: &Registry, found: &[Found], orphans: &[Orphan]) {
    for found in found {
        let record = &found.record;
        let of_record =
            |orphan: &&Orphan| orphan.id.repository == record.repository && orphan.id.worktree == record.worktree;
        let container_removed = !found.is_listed() || orphans.iter().filter(of_record).any(|orphan| {
            orphan.deleted
                && matches!(&orphan.id.kind, OrphanKind::IsolatedContainer { service, .. } if *service == record.service)
        });
        if !container_removed {
            continue;
        }
        let left = found
            .volumes
            .iter()
            .filter(|volume| {
                !orphans.iter().filter(of_record).any(|orphan| {
                    orphan.deleted
                        && matches!(&orphan.id.kind, OrphanKind::IsolatedVolume { volume: removed, .. } if removed == *volume)
                })
            })
            .cloned()
            .collect();
        if let Err(error) = registry.isolated.removed(&record.key(), left) {
            eprintln!("cannot update the record of an Isolated container gc removed: {error:#}");
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum DeleteError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Topology(#[from] TopologyError),
    #[error(transparent)]
    Drop(#[from] DropError),
    #[error("the deletion could not be run: {0}")]
    Blocking(String),
    #[error("cannot remove {path}")]
    Remove {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Docker did not answer, the container could not be looked up")]
    Unanswered,
    #[error("no record of an Isolated container tells the engine the volume is on")]
    Unrecorded,
    #[error("`docker {args}` failed: {reason}")]
    Docker { args: String, reason: String },
}

/// Deletes `orphan`, a Logical resource with Driver commands that may run for `timeout`, or an Isolated container or
/// volume as `found` holds it. A directory, a container or a volume already gone counts as deleted, as does a resource
/// the Driver no longer finds. A Logical resource that is no longer an Orphan by the time its container is held is
/// left as it is, [`Dropped::Held`]. A container that does not run is told with the command to run again, limited to
/// the Repository when `repository`. Returns with it the warnings about what the deletion keeps, see
/// [`delete_blocking`].
async fn delete(
    registry: &Arc<Registry>,
    found: &Arc<Vec<Found>>,
    orphan: &Orphan,
    timeout: Duration,
    repository: bool,
) -> Result<(Dropped, Vec<String>), DeleteError> {
    if let OrphanKind::LogicalResource {
        service,
        resource,
        name,
        driver,
    } = &orphan.id.kind
    {
        let key = ResourceKey {
            repository: orphan.id.repository.clone(),
            worktree: orphan.id.worktree.clone(),
            service: service.clone(),
            resource: resource.clone(),
        };
        let still = {
            let (registry, key, name) = (Arc::clone(registry), key.clone(), name.clone());
            move || {
                let index = registry.indexes.get(&key)?;
                still_orphan(&registry, &key, &name, index)
            }
        };
        let forget = {
            let (registry, name) = (Arc::clone(registry), name.clone());
            move || forget(&registry, &key, &name)
        };
        let to_drop = ToDrop {
            repository: &orphan.id.repository,
            service,
            name,
            driver,
            retry: apply_again(repository),
        };
        return registry
            .composes
            .drop_resource(to_drop, timeout, still, forget)
            .await
            .map(|dropped| (dropped, Vec::new()));
    }
    let (registry, found, orphan) = (Arc::clone(registry), Arc::clone(found), orphan.clone());
    // Writing the documents, removing the directories and running docker are blocking.
    let warnings = tokio::task::spawn_blocking(move || delete_blocking(&registry, &found, &orphan))
        .await
        .map_err(|error| DeleteError::Blocking(error.to_string()))??;
    Ok((Dropped::Dropped, warnings))
}

/// Whether the Logical resource `key`, named `name`, whose key holds the index `index`, is still an Orphan, worked
/// out again from what git lists now, as [`collect`] does. A resource recorded under another name since, or
/// forgotten, is not one. Blocking: it runs git and reads the disk.
fn still_orphan(registry: &Registry, key: &ResourceKey, name: &str, index: Option<u32>) -> Result<bool, DeleteError> {
    let Some(resource) = registry
        .resources
        .all()?
        .into_iter()
        .find(|resource| resource.key == *key && resource.name == name)
    else {
        return Ok(false);
    };
    let roots = topology::listed_roots(&key.repository)?;
    if roots.contains(&key.worktree) || in_use(registry, registry.running()).contains(&key.worktree) {
        return Ok(false);
    }
    let config = main_config(&key.repository);
    Ok(!held(&resource, index, config.as_ref(), Some(&roots)))
}

/// Forgets the dropped Logical resource `key`, named `name`, then frees its index, so that a failure in between leaves
/// an index taken, never a record of an index another Worktree may be granted, and returns `true`. A resource that is
/// no longer an Orphan is left recorded with its index, and `false` returned.
///
/// Worked out again under the lock of the index table: `procly env` and the `up` of a Service process are handed
/// their indexes outside the lock of the container, so a Worktree added again at the same path while the resource
/// was dropped may hold its index again. Git lists such a Worktree before it asks for an index, and one asking once
/// the index is freed is handed it as a new one. Blocking: it runs git and writes the documents.
fn forget(registry: &Registry, key: &ResourceKey, name: &str) -> Result<bool, DeleteError> {
    registry.indexes.free_if(key, |index| {
        if !still_orphan(registry, key, name, index)? {
            return Ok(false);
        }
        registry.resources.forget(key)?;
        Ok(true)
    })
}

/// Deletes `orphan`, anything but a Logical resource, an Isolated container or volume as `found` holds it, and returns
/// the warnings about what it keeps: the networks of the project of an Isolated container that something else still
/// uses. Blocking.
pub(super) fn delete_blocking(
    registry: &Registry,
    found: &[Found],
    orphan: &Orphan,
) -> Result<Vec<String>, DeleteError> {
    let of = |service: &str| {
        found.iter().find(|found| {
            found.record.repository == orphan.id.repository
                && found.record.worktree == orphan.id.worktree
                && found.record.service == service
        })
    };
    match &orphan.id.kind {
        OrphanKind::Lease {
            service,
            port_name,
            port,
        } => {
            // Its alias goes with it, once for all the Leases, see [`run`].
            registry.leases.release(&WorktreeLease {
                repository: orphan.id.repository.clone(),
                worktree: orphan.id.worktree.clone(),
                service: service.clone(),
                port_name: port_name.clone(),
                port: *port,
            })?;
            Ok(Vec::new())
        }
        OrphanKind::LogicalResource { .. } => unreachable!("a Logical resource is deleted under its container"),
        OrphanKind::OutputDirectory { path } | OrphanKind::SetupDirectory { path } => worktree_dir::remove(path)
            .map(|()| Vec::new())
            .map_err(|source| DeleteError::Remove {
                path: path.clone(),
                source,
            }),
        OrphanKind::IsolatedContainer { service, .. } => {
            let Some(found) = of(service) else {
                return Ok(Vec::new());
            };
            let containers = found.containers.as_ref().ok_or(DeleteError::Unanswered)?;
            let mut args = vec!["container", "rm", "--force", "--volumes"];
            args.extend(containers.iter().map(String::as_str));
            remove(&args, &found.record.env)?;
            Ok(remove_networks(&found.record.project, &found.record.env))
        }
        OrphanKind::IsolatedVolume { volume, .. } => {
            // Never the engine of the Daemon in place of the one the volume is on.
            let found = found
                .iter()
                .find(|found| found.record.repository == orphan.id.repository && found.volumes.contains(volume))
                .ok_or(DeleteError::Unrecorded)?;
            remove(&["volume", "rm", volume], &found.record.env).map(|()| Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_to_run_again_keeps_the_scope_of_the_request() {
        assert_eq!(apply_again(true), "procly gc --repository --apply");
        assert_eq!(apply_again(false), "procly gc --apply");
    }
}
