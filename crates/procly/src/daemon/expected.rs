//! The Foreign processes a configuration expects: a Port name declared `foreign` gives its Lease to a process Procly
//! does not start, such as a test runner, and a process that listens there is no problem to report.

use std::path::{Path, PathBuf};

use super::lease::Scope;
use super::listeners::Listener;
use super::{Registry, foreign, read_config};
use crate::topology;

/// Whether the process `listener`, whose working directory is `directory`, its symbolic links resolved, is expected
/// where it listens: each port it listens on is the Lease of a Port name declared `foreign` in the Worktree that holds
/// its directory. Not expected when the Leases, the Worktrees or the configuration cannot be read, so that the process
/// is reported. Blocking: it runs `git` and reads the configuration, for a process that listens on Leases only.
pub(super) fn is_expected(registry: &Registry, listener: &Listener, directory: &Path) -> bool {
    let Ok(Some(leases)) = registry.leases.bound_to_all(&listener.ports) else {
        return false;
    };
    let Some(repository) = leases.first().map(|lease| &lease.repository) else {
        return false;
    };
    let Ok(worktrees) = topology::worktrees_on_branches(repository) else {
        return false;
    };
    let roots: Vec<PathBuf> = worktrees.iter().map(|(worktree, _)| worktree.path.clone()).collect();
    let Some((worktree, branch)) = foreign::deepest(&roots, directory).map(|index| &worktrees[index]) else {
        return false;
    };
    let Ok(config) = read_config(&worktree.path) else {
        return false;
    };
    leases.iter().all(|lease| {
        let of_worktree = match &lease.scope {
            Scope::Worktree(path) => *path == worktree.path,
            // The Main worktree keeps Leases of its own, whatever its branch.
            Scope::Branch(name) => !worktree.main && branch.as_ref() == Some(name) && config.pinned.contains_key(name),
        };
        of_worktree
            && lease.repository == *repository
            && config
                .services
                .get(&lease.service)
                .and_then(|service| service.ports.get(&lease.port_name))
                .is_some_and(|port| port.foreign)
    })
}
