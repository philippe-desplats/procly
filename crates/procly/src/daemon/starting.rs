//! The Services whose start is under way. They count as running for their Leases (ADR 0006), from just before the
//! grant of the Leases they start on until their start is recorded or has failed, so that no other grant moves a Lease
//! of the Main worktree to its declared port while its Service starts on another one. The grant of the start itself
//! does not count its own Service as running, see [`Registry::running_besides`](super::Registry).
//!
//! The set lives in memory only: a Daemon that restarts during a start finds nothing recorded for it, so the Service
//! is stopped and its Leases are those of a stopped Service.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Set to a directory, it holds every start in the Daemon that reads it right after its Leases are granted: the start
/// of the Service or Group `<name>` writes `<name>.waiting` there, then waits until `<name>.go` exists, [`GATE_BOUND`]
/// at most, so that a test can act while it is being started. A start held there holds the locks it took, so other
/// starts wait too.
const TEST_START_GATE_ENV: &str = "PROCLY_TEST_START_GATE";
/// The longest a start waits at the gate of a test.
const GATE_BOUND: Duration = Duration::from_secs(30);
/// How often a start held at the gate of a test looks whether it may go on.
const GATE_POLL: Duration = Duration::from_millis(20);

/// The Worktree root and the name of every Service being started, each counted once per start under way.
type Table = BTreeMap<(PathBuf, String), usize>;

/// The Services being started. Its lock is never held while asking for the Leases, so a grant may read it.
#[derive(Debug, Default)]
pub(super) struct Starting(Arc<Mutex<Table>>);

impl Starting {
    /// Counts the Services `names` of `worktree` as being started until the hold is dropped, which a start does once it
    /// is recorded or has failed.
    pub(super) fn hold(&self, worktree: &Path, names: &[String]) -> StartHold {
        let keys: Vec<(PathBuf, String)> = names.iter().map(|name| (worktree.to_owned(), name.clone())).collect();
        let mut table = lock(&self.0);
        for key in &keys {
            *table.entry(key.clone()).or_default() += 1;
        }
        drop(table);
        StartHold {
            table: Arc::clone(&self.0),
            keys,
        }
    }

    /// The Worktree root and the name of every Service being started.
    pub(super) fn keys(&self) -> BTreeSet<(PathBuf, String)> {
        lock(&self.0).keys().cloned().collect()
    }
}

/// The Services of one start, counted as being started until it is dropped.
#[derive(Debug)]
pub(super) struct StartHold {
    table: Arc<Mutex<Table>>,
    keys: Vec<(PathBuf, String)>,
}

impl Drop for StartHold {
    fn drop(&mut self) {
        let mut table = lock(&self.table);
        for key in &self.keys {
            if let Some(count) = table.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    table.remove(key);
                }
            }
        }
    }
}

fn lock(table: &Mutex<Table>) -> MutexGuard<'_, Table> {
    table
        .lock()
        .expect("the starting mutex is never poisoned, no code panics while holding it")
}

/// Holds the start of `name` at the gate a test set with [`TEST_START_GATE_ENV`], and returns at once otherwise. Called
/// once the Leases of the start are granted. Blocking.
pub(super) fn gate(name: &str) {
    static GATE: OnceLock<Option<PathBuf>> = OnceLock::new();
    let Some(directory) = GATE.get_or_init(|| std::env::var_os(TEST_START_GATE_ENV).map(PathBuf::from)) else {
        return;
    };
    if let Err(error) = std::fs::write(directory.join(format!("{name}.waiting")), "") {
        eprintln!("cannot tell the test gate that service {name} waits: {error}");
        return;
    }
    let go = directory.join(format!("{name}.go"));
    let deadline = Instant::now() + GATE_BOUND;
    while !go.exists() && Instant::now() < deadline {
        std::thread::sleep(GATE_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> (PathBuf, String) {
        (PathBuf::from("/p/work/acme/web"), name.to_owned())
    }

    #[test]
    fn a_service_is_being_started_while_a_hold_of_it_lasts() {
        let starting = Starting::default();
        let worktree = Path::new("/p/work/acme/web");

        let first = starting.hold(worktree, &["web".to_owned(), "api".to_owned()]);
        let second = starting.hold(worktree, &["web".to_owned()]);

        assert_eq!(starting.keys(), BTreeSet::from([key("api"), key("web")]));
        drop(first);
        assert_eq!(starting.keys(), BTreeSet::from([key("web")]));
        drop(second);
        assert_eq!(starting.keys(), BTreeSet::new());
    }
}
