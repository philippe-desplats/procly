//! What a Daemon stop ended: the Services and Jobs that ran in each Worktree when the Daemon was told to stop, written to
//! a document of the state directory before they are ended, so that the next Daemon tells which ones to start again.
//!
//! Nothing here starts anything. A Service leaves the list once it is started again by any path, on its own or through
//! its Group, and the whole list of a Worktree goes once it is dismissed or the Worktree is released. A Group whose
//! Service starts on its own gives its place to the other Services it covered.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use super::compose::shell_word;
use super::store::{self, StoreError};
use crate::printable;
use crate::protocol::{EndedByDaemonStop, InterruptedJob};
use crate::topology::{Topology, Worktree};

/// The version of the format of the document, bumped when a field changes meaning or disappears.
const DOCUMENT_VERSION: u32 = 1;

/// A Service that runs, as much as the list needs to know of it.
#[derive(Debug, Clone)]
pub(crate) struct ServiceRun {
    pub(crate) name: String,
    /// The Services it covers, none unless it is a Group.
    pub(crate) covers: Vec<String>,
}

impl ServiceRun {
    /// The Service `name`, which covers none.
    pub(super) fn alone(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            covers: Vec::new(),
        }
    }
}

/// What the Daemon stops ended in one Worktree and nothing took off the list since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EndedRecord {
    /// The common git directory identifying the Repository.
    repository: PathBuf,
    worktree: Worktree,
    /// The Services by name, each with the ones it covered when it ran, none unless it is a Group. A Group and a Service
    /// it covers are never both there, since neither starts while the other runs on its own.
    services: BTreeMap<String, Vec<String>>,
    jobs: Vec<InterruptedJob>,
}

impl EndedRecord {
    fn is_empty(&self) -> bool {
        self.services.is_empty() && self.jobs.is_empty()
    }

    /// Takes `run` off the list with the Services it covers, since it runs, and the Groups that cover it, since none of
    /// them can start over it. The other Services such a Group covered ended with it, so they take its place, apart from
    /// the ones that `runs` says run again.
    fn clear(&mut self, run: &ServiceRun, runs: impl Fn(&str) -> bool) {
        let ServiceRun { name, covers } = run;
        let mut ended_with_their_group = Vec::new();
        self.services.retain(|listed, listed_covers| {
            let gone = listed == name || listed_covers.contains(name);
            if gone {
                ended_with_their_group.append(listed_covers);
            }
            !gone && !covers.contains(listed)
        });
        for covered in ended_with_their_group {
            if covered != *name && !covers.contains(&covered) && !runs(&covered) {
                self.services.entry(covered).or_default();
            }
        }
    }

    fn topology(&self) -> Topology {
        Topology {
            git_common_dir: self.repository.clone(),
            worktree: self.worktree.clone(),
        }
    }

    fn report(&self) -> EndedByDaemonStop {
        EndedByDaemonStop {
            services: self.services.keys().cloned().collect(),
            covered: self.services.values().flatten().cloned().collect(),
            jobs: self.jobs.clone(),
            start_command: start_command(&self.worktree.path, self.services.keys()),
        }
    }
}

/// The command that starts `services` of the Worktree at `worktree` again, written so that a paste runs it there
/// whatever the shell is in and leaves the shell where it was. `None` without a Service.
fn start_command<'a>(worktree: &Path, services: impl Iterator<Item = &'a String>) -> Option<String> {
    let ups: Vec<String> = services
        .map(|service| format!("procly up {}", shell_word(service)))
        .collect();
    (!ups.is_empty()).then(|| {
        format!(
            "(cd {} && {})",
            shell_word(&worktree.to_string_lossy()),
            ups.join(" && ")
        )
    })
}

/// The document holding every record.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct EndedDocument {
    worktrees: Vec<EndedRecord>,
}

impl store::Stored for EndedDocument {
    const VERSION: u32 = DOCUMENT_VERSION;
}

/// The records by the root of their Worktree.
type Table = BTreeMap<PathBuf, EndedRecord>;

/// What the previous Daemons ended as they stopped, kept in its document on every change.
#[derive(Debug)]
pub(super) struct EndedRecords {
    path: PathBuf,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// Read from the document on the first request, as the Leases are. `None` until then, and as long as the document
    /// cannot be read, so that nothing is ever written over it.
    table: Option<Table>,
    /// Set once this Daemon recorded what its own stop ends: a start that was under way then does not take its Service
    /// off the list, since that Service is ended with the others.
    stopping: bool,
}

impl EndedRecords {
    /// The records stored in the document at `path`.
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::default(),
        }
    }

    /// Adds what the stop of this Daemon is about to end to what is still listed, each Service in place of the listed
    /// ones [`EndedRecord::clear`] names, then drops the Worktrees whose directory is gone, which nothing else would
    /// ever take off the list. A record that cannot be written costs the list and never the stop. Blocking.
    pub(super) fn record(&self, services: Vec<(Topology, ServiceRun)>, jobs: Vec<(Topology, InterruptedJob)>) {
        let mut state = self.state();
        state.stopping = true;
        let recorded = self.change(&mut state, |table| {
            for (topology, run) in services {
                let record = entry(table, topology);
                // Another Service that runs is recorded too, in its own turn.
                record.clear(&run, |_| false);
                record.services.insert(run.name, run.covers);
            }
            for (topology, job) in jobs {
                entry(table, topology).jobs.push(job);
            }
            table.retain(|worktree, _| worktree.is_dir());
        });
        if let Err(error) = recorded {
            log(error);
        }
    }

    /// Takes off the list of `worktree` what [`EndedRecord::clear`] names for `run`, which runs again. `runs` tells
    /// whether another Service of the Worktree runs. A record that cannot be written costs the start nothing. Blocking.
    pub(super) fn started(&self, worktree: &Path, run: &ServiceRun, runs: impl Fn(&str) -> bool) {
        let mut state = self.state();
        if state.stopping {
            return;
        }
        let cleared = self.change(&mut state, |table| {
            if let Some(record) = table.get_mut(worktree) {
                record.clear(run, runs);
                if record.is_empty() {
                    table.remove(worktree);
                }
            }
        });
        if let Err(error) = cleared {
            log(error);
        }
    }

    /// Forgets the whole list of `worktree`, which was dismissed or whose Worktree is released. The list stays when the
    /// document cannot be written, since the next Daemon would bring it back. Blocking.
    pub(super) fn forget(&self, worktree: &Path) -> Result<(), StoreError> {
        self.change(&mut self.state(), |table| {
            table.remove(worktree);
        })
    }

    /// The list of each Worktree that has one and whose directory still exists, by the root of the Worktree. Empty when
    /// the document cannot be read, which `doctor` reports. Blocking.
    pub(super) fn reports(&self) -> Vec<(Topology, EndedByDaemonStop)> {
        let mut state = self.state();
        let Ok(table) = self.table(&mut state) else {
            return Vec::new();
        };
        table
            .values()
            .filter(|record| record.worktree.path.is_dir())
            .map(|record| (record.topology(), record.report()))
            .collect()
    }

    /// What the prompt of a coding agent says of the ended Services of every Worktree, one line each, empty when there is
    /// none. An agent is told to start what it needs only, the others may belong to a session that is over.
    pub(super) fn prompt_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .reports()
            .into_iter()
            .flat_map(|(topology, ended)| {
                let worktree = topology.worktree.path;
                ended
                    .services
                    .into_iter()
                    .filter_map(|service| {
                        let command = start_command(&worktree, std::iter::once(&service))?;
                        Some(format!(
                            "- {} of {}: {}",
                            printable::line(&service),
                            printable::path_line(&worktree),
                            printable::line(&command)
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if !lines.is_empty() {
            lines.insert(
                0,
                "A Daemon stop ended the Services below, and nothing started them again. This is no problem to \
                 fix: start again only the ones your own work needs, each with the command after it, and tell the \
                 developer about the others."
                    .to_owned(),
            );
        }
        lines
    }

    /// The table of `state`, read from the document when it was not yet.
    fn table<'a>(&self, state: &'a mut State) -> Result<&'a mut Table, StoreError> {
        let table = match state.table.take() {
            Some(table) => table,
            None => store::load::<EndedDocument>(&self.path, DOCUMENT_VERSION)?
                .into_iter()
                .flat_map(|document| document.worktrees)
                .map(|record| (record.worktree.path.clone(), record))
                .collect(),
        };
        Ok(state.table.insert(table))
    }

    /// Makes `change` to the table and writes it, and holds it once it is written. Nothing is written when it changes
    /// nothing.
    fn change(&self, state: &mut State, change: impl FnOnce(&mut Table)) -> Result<(), StoreError> {
        let table = self.table(state)?;
        let mut changed = table.clone();
        change(&mut changed);
        if changed != *table {
            let document = EndedDocument {
                worktrees: changed.values().cloned().collect(),
            };
            store::save(&self.path, DOCUMENT_VERSION, &document)?;
            *table = changed;
        }
        Ok(())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("the ended records mutex is never poisoned, no code panics while holding it")
    }
}

/// The record of the Worktree of `topology`, added empty when it has none.
fn entry(table: &mut Table, topology: Topology) -> &mut EndedRecord {
    let Topology {
        git_common_dir,
        worktree,
    } = topology;
    table.entry(worktree.path.clone()).or_insert_with(|| EndedRecord {
        repository: git_common_dir,
        worktree,
        services: BTreeMap::new(),
        jobs: Vec::new(),
    })
}

fn log(error: StoreError) {
    eprintln!("{:#}", anyhow::Error::from(error));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topology(worktree: &Path) -> Topology {
        Topology {
            git_common_dir: worktree.join(".git"),
            worktree: Worktree {
                path: worktree.to_owned(),
                slug: "app".to_owned(),
                main: true,
            },
        }
    }

    /// The Service `name` of `worktree`, no Group, as a stop records it.
    fn ending(worktree: &Path, name: &str) -> (Topology, ServiceRun) {
        (topology(worktree), ServiceRun::alone(name))
    }

    fn services(records: &EndedRecords) -> Vec<String> {
        records
            .reports()
            .into_iter()
            .flat_map(|(_, ended)| ended.services)
            .collect()
    }

    #[test]
    fn a_start_under_way_when_the_daemon_stops_leaves_its_service_on_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let records = EndedRecords::new(dir.path().join("ended.json"));
        records.record(vec![ending(dir.path(), "web")], Vec::new());

        records.started(dir.path(), &ServiceRun::alone("web"), |_| false);

        assert_eq!(services(&records), ["web"]);
        // The next Daemon is not the one that stopped, so a start counts again there.
        let next = EndedRecords::new(dir.path().join("ended.json"));
        assert_eq!(services(&next), ["web"]);
        next.started(dir.path(), &ServiceRun::alone("web"), |_| false);
        assert_eq!(next.reports(), []);
        assert_eq!(EndedRecords::new(dir.path().join("ended.json")).reports(), []);
    }

    #[test]
    fn a_service_a_listed_group_covered_takes_its_place_unless_it_runs_or_the_group_starts_again() {
        let run = |name: &str, covers: &[&str]| ServiceRun {
            name: name.to_owned(),
            covers: covers.iter().map(|&covered| covered.to_owned()).collect(),
        };
        let after = |started: ServiceRun, running: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            let records = EndedRecords::new(dir.path().join("ended.json"));
            let group = (topology(dir.path()), run("dev", &["api", "web", "worker"]));
            records.record(vec![group], Vec::new());
            let next = EndedRecords::new(dir.path().join("ended.json"));
            next.started(dir.path(), &started, |name| running.contains(&name));
            services(&next)
        };

        assert_eq!(after(run("api", &[]), &["api"]), ["web", "worker"]);
        assert_eq!(after(run("api", &[]), &["api", "web"]), ["worker"]);
        let whole = run("dev", &["api", "web", "worker"]);
        assert_eq!(after(whole, &["dev"]), Vec::<String>::new());
        // The Group covers one Service less since, which the start of the Group does not start.
        assert_eq!(after(run("dev", &["api", "web"]), &["dev"]), ["worker"]);
        assert_eq!(after(run("other", &[]), &["other"]), ["dev"]);
    }

    #[test]
    fn a_stop_drops_the_worktrees_whose_directory_is_gone_and_a_report_leaves_them_out() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, gone) = (dir.path().join("kept"), dir.path().join("gone"));
        for worktree in [&kept, &gone] {
            std::fs::create_dir(worktree).unwrap();
        }
        let path = dir.path().join("ended.json");
        let both = vec![ending(&kept, "web"), ending(&gone, "api")];
        EndedRecords::new(path.clone()).record(both, Vec::new());
        std::fs::remove_dir(&gone).unwrap();

        let next = EndedRecords::new(path.clone());
        assert_eq!(services(&next), ["web"]);
        assert!(std::fs::read_to_string(&path).unwrap().contains("api"));
        next.record(Vec::new(), Vec::new());

        assert!(!std::fs::read_to_string(&path).unwrap().contains("api"));
        assert_eq!(services(&next), ["web"]);
    }

    #[test]
    fn a_document_that_cannot_be_read_is_never_written_over_and_counts_again_once_fixed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ended.json");
        let newer = r#"{"version": 2, "worktrees": "in a shape of its own"}"#;
        std::fs::write(&path, newer).unwrap();
        let records = EndedRecords::new(path.clone());

        assert_eq!(records.reports(), []);
        assert!(matches!(
            records.forget(dir.path()),
            Err(StoreError::Version { found: 2, .. })
        ));
        records.record(vec![ending(dir.path(), "web")], Vec::new());

        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        std::fs::remove_file(&path).unwrap();
        records.record(vec![ending(dir.path(), "web")], Vec::new());
        assert_eq!(services(&records), ["web"]);
    }

    #[test]
    fn a_dismiss_that_cannot_be_written_fails_and_keeps_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let records = EndedRecords::new(state.join("ended.json"));
        records.record(vec![ending(dir.path(), "web")], Vec::new());
        std::fs::remove_dir_all(&state).unwrap();

        assert!(records.forget(dir.path()).is_err());

        assert_eq!(services(&records), ["web"]);
    }

    #[test]
    fn the_start_command_quotes_what_a_shell_would_split() {
        let (web, odd) = ("web".to_owned(), "my web".to_owned());

        assert_eq!(
            start_command(Path::new("/p/my app"), [&web, &odd].into_iter()).as_deref(),
            Some("(cd '/p/my app' && procly up web && procly up 'my web')")
        );
        assert_eq!(start_command(Path::new("/p/app"), std::iter::empty()), None);
    }
}
