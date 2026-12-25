//! What Procly runs that holds a port, so that a message names it rather than saying that Procly did not start it.

use std::path::{Path, PathBuf};

use nix::unistd::{Pid, getpgid, getsid};

use super::Registry;
use super::compose::shell_word;
use crate::printable;
use crate::protocol::Occupant;

/// A Job or a Service of Procly that holds a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Runner {
    /// A Job, with the Worktree it runs in, or its working directory outside any Repository.
    Job { id: String, directory: PathBuf },
    /// A Service of one Worktree: a Process service, a Group, or an Isolated container.
    Service { name: String, worktree: PathBuf },
    /// The container every Worktree of a Repository shares, whose compose file lives in `directory`.
    Shared { name: String, directory: PathBuf },
}

impl Runner {
    /// What of Procly `occupant` is, `None` for what Procly did not start. Blocking: it reads the processes of the
    /// system.
    pub(super) fn of(registry: &Registry, occupant: &Occupant) -> Option<Self> {
        match occupant {
            Occupant::Process { pid, .. } => Self::of_process(registry, Pid::from_raw(*pid)),
            Occupant::Container {
                project: Some(project),
                service: Some(compose),
                ..
            } => registry.composes.run_by(project, compose).map(|(key, directory)| {
                let (_, name, worktree) = key;
                match worktree {
                    Some(worktree) => Self::Service { name, worktree },
                    None => Self::Shared { name, directory },
                }
            }),
            Occupant::Container { .. } | Occupant::Unknown { .. } => None,
        }
    }

    /// A process belongs to what leads its process group or its session: the shell of a Job, or the tree of a Service.
    fn of_process(registry: &Registry, pid: Pid) -> Option<Self> {
        let groups = [getpgid(Some(pid)).ok(), getsid(Some(pid)).ok()];
        let holds = |group: Pid| groups.contains(&Some(group));
        if let Some((id, directory)) = registry.jobs.running_as(holds) {
            return Some(Self::Job { id, directory });
        }
        registry
            .services
            .running_as(holds)
            .map(|(worktree, name)| Self::Service { name, worktree })
    }

    /// The Job or the Service, as a message names it.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Job { id, directory } => format!("job {id} of {}", printable::path_line(directory)),
            Self::Service { name, worktree } => format!(
                "service {} of {}",
                printable::line(name),
                printable::path_line(worktree)
            ),
            Self::Shared { name, directory } => format!(
                "service {} shared by the Worktrees of {}",
                printable::line(name),
                printable::path_line(directory)
            ),
        }
    }

    /// The command that shows its output, and stops nothing.
    pub(super) fn look(&self) -> String {
        match self {
            Self::Job { id, .. } => format!("procly logs {id}"),
            Self::Service { name, worktree } => in_directory(worktree, "logs", name),
            Self::Shared { name, directory } => in_directory(directory, "logs", name),
        }
    }

    /// The command of Procly that stops it. `None` for a Job, which Procly has no command to stop.
    pub(super) fn stop(&self) -> Option<String> {
        match self {
            Self::Job { .. } => None,
            Self::Service { name, worktree } => Some(in_directory(worktree, "down", name)),
            Self::Shared { name, directory } => Some(in_directory(directory, "down", name)),
        }
    }
}

/// `procly <command> <service>` from `directory`, as the developer pastes it.
fn in_directory(directory: &Path, command: &str, service: &str) -> String {
    format!(
        "cd {} && procly {command} {}",
        shell_word(&directory.to_string_lossy()),
        shell_word(service)
    )
}
