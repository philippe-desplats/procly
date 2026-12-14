//! The Foreign processes a configuration expects: a Port name declared `foreign` gives its Lease to a process Procly
//! does not start, such as a test runner, and a process that listens there is no problem to report.

use std::collections::BTreeSet;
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

/// The pids of the processes expected on the Leases they listen on, as a look at the system finds them, for a check
/// that reads each port after that look. A pid the last look does not expect is looked at again once before it counts
/// as unexpected, since a test runner may have started listening between the look and the read of its port.
pub(super) struct ExpectedPids<L> {
    look: L,
    expected: Option<BTreeSet<i32>>,
    looked_again_for: BTreeSet<i32>,
}

impl<L: FnMut() -> BTreeSet<i32>> ExpectedPids<L> {
    /// Nothing is looked at before the first pid is asked about.
    pub(super) fn new(look: L) -> Self {
        Self {
            look,
            expected: None,
            looked_again_for: BTreeSet::new(),
        }
    }

    /// Whether the process `pid`, found listening on a Lease, is expected there: by the last look, or by a look made
    /// after it was found, once for each pid.
    pub(super) fn contains(&mut self, pid: i32) -> bool {
        let made_now = self.expected.is_none();
        if made_now {
            self.expected = Some((self.look)());
        }
        if !made_now && !self.expects(pid) && self.looked_again_for.insert(pid) {
            self.expected = Some((self.look)());
        }
        self.expects(pid)
    }

    fn expects(&self, pid: i32) -> bool {
        self.expected.as_ref().is_some_and(|expected| expected.contains(&pid))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Expected pids that answer each look from `looks` in turn, the last one once they run out, and count them.
    fn answering<'a>(looks: &'a [&'a [i32]], count: &'a Cell<usize>) -> ExpectedPids<impl FnMut() -> BTreeSet<i32>> {
        ExpectedPids::new(move || {
            let look = looks[count.get().min(looks.len() - 1)];
            count.set(count.get() + 1);
            look.iter().copied().collect()
        })
    }

    #[test]
    fn a_process_that_started_after_the_look_is_judged_on_a_new_look() {
        let count = Cell::new(0);
        let mut expected = answering(&[&[5], &[5, 7]], &count);

        assert!(expected.contains(5));
        assert!(expected.contains(7));
        assert_eq!(count.get(), 2);
    }

    #[test]
    fn a_process_no_look_expects_is_looked_at_again_once_only() {
        let count = Cell::new(0);
        let mut expected = answering(&[&[5]], &count);

        assert!(expected.contains(5));
        assert!(!expected.contains(9));
        assert!(!expected.contains(9));
        assert_eq!(count.get(), 2);
    }

    #[test]
    fn the_first_look_is_made_after_the_first_port_was_read_and_is_not_made_again_for_it() {
        let count = Cell::new(0);
        let mut expected = answering(&[&[], &[9]], &count);

        assert!(!expected.contains(9));
        assert_eq!(count.get(), 1);
        assert!(expected.contains(9));
        assert_eq!(count.get(), 2);
    }
}
