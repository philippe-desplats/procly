//! `procly doctor`, the side that touches the state of the Daemon: the checks only a running Daemon can answer, and the
//! readers of the state directory that the client runs itself, so that an unreachable Daemon is still reported.
//!
//! Nothing here changes anything. A check names the command that fixes what it found and never runs it.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::agent::RulesStanding;
use super::compose::shell_word;
use super::container_record::ContainerDocument;
use super::ended::EndedDocument;
use super::expected::ExpectedPids;
use super::hook::{self, Standing};
use super::index::IndexDocument;
use super::isolated_record::{IsolatedDocument, IsolatedRecord};
use super::lease::{LeaseDocument, LeaseKey, Scope};
use super::managed::{ManagedBlocks, ManagedDocument};
use super::off::{OffDocument, Offs};
use super::portless::AliasDocument;
use super::record::ServiceDocument;
use super::resource::ResourceDocument;
use super::runner::Runner;
use super::store::{self, StoreError};
use super::{Registry, agent, blocking, expected, foreign, gc, portless, read_config, worktrunk};
use crate::protocol::{
    Check, CheckStatus, ContainerStatus, DaemonChecks, Occupant, Response, ServiceEnd, ServiceState,
};
use crate::state_dir::StateDir;
use crate::{printable, topology};

/// The check of the state documents.
pub(crate) const STATE_DOCUMENTS: &str = "state_documents";
/// The check of the Rules blocks in the Worktree.
pub(crate) const RULES: &str = "rules";
/// The check of the Guard in the Worktree.
pub(crate) const GUARD: &str = "guard";
/// The check of the Guard of Codex in the Worktree.
pub(crate) const GUARD_CODEX: &str = "guard_codex";
/// The check of the Guard of Cursor in the Worktree.
pub(crate) const GUARD_CURSOR: &str = "guard_cursor";
/// Overrides the directory of the configuration of Codex, as Codex itself reads it.
const CODEX_HOME_ENV: &str = "CODEX_HOME";
/// The check of the `portless` executable.
pub(crate) const PORTLESS: &str = "portless";
/// The check of the Worktrunk hooks in the Worktree.
pub(crate) const WORKTRUNK_HOOKS: &str = "worktrunk_hooks";
/// The check of the ports Leases hold.
pub(crate) const LEASED_PORTS: &str = "leased_ports";
/// The check of the Orphans.
const ORPHANS: &str = "orphans";
/// The check of the Portless aliases.
const PORTLESS_ALIASES: &str = "portless_aliases";
/// The checks only the Daemon answers, which `doctor` reports as skipped when it does not.
pub(crate) const DAEMON_CHECKS: [&str; 3] = [LEASED_PORTS, ORPHANS, PORTLESS_ALIASES];

/// Answers a `Doctor` request with the version of this Daemon and the checks only it can answer.
pub(super) async fn run(registry: &Arc<Registry>) -> Response {
    let reconciled = registry.reconciled().await;
    let registry = Arc::clone(registry);
    // Reading the documents and asking git, Docker and `lsof` are blocking.
    let checks = blocking("the checks could not run", move || Ok(checks(&registry, reconciled))).await;
    match checks {
        Ok(checks) => Response::Doctor(checks),
        Err(message) => Response::Error { message, kind: None },
    }
}

/// The checks only the Daemon can answer, in the order `doctor` lists them, with what the prompt of an agent says of
/// them. A later check is appended to the array and to the call that fills it.
fn checks(registry: &Registry, reconciled: Result<(), String>) -> DaemonChecks {
    let (checks, leased_ports_prompt) = match reconciled {
        Ok(()) => {
            let (leased_ports, prompt) = leased_ports(registry);
            (
                vec![leased_ports, orphans(registry), portless_aliases(registry)],
                prompt,
            )
        }
        // What it recorded is unreadable, which the check of the state documents reports.
        Err(error) => (
            DAEMON_CHECKS
                .into_iter()
                .map(|name| {
                    Check::skipped(
                        name,
                        format!("the Daemon cannot read what it recorded, see {STATE_DOCUMENTS}: {error}"),
                    )
                })
                .collect(),
            Vec::new(),
        ),
    };
    DaemonChecks {
        procly_version: env!("CARGO_PKG_VERSION").to_owned(),
        checks,
        leased_ports_prompt,
        ended_prompt: registry.ended.prompt_lines(),
    }
}

/// The command that prints the Lease of `service` from its Worktree, as the developer pastes it: the path is quoted
/// when the shell would split it.
fn port_mismatch_fix(worktree: &Path, service: &str) -> String {
    format!(
        "cd {} && procly env {}",
        shell_word(&worktree.to_string_lossy()),
        shell_word(service)
    )
}

/// The commands that stop the running Service `service` of the Main worktree `worktree` and start it again, which
/// moves its Leases to their declared ports.
fn stale_lease_fix(worktree: &Path, service: &str) -> String {
    let service = shell_word(service);
    format!(
        "cd {} && procly down {service} && procly up {service}",
        shell_word(&worktree.to_string_lossy())
    )
}

/// What holds leased ports without being expected there.
struct Holder {
    occupant: Occupant,
    /// The Job or the Service of Procly it is, `None` for what Procly did not start.
    runner: Option<Runner>,
    /// The command the prompt offers an agent that started it: `None` for what only the agent knows how it started.
    stop: Option<String>,
    /// The command that shows it, and stops nothing.
    look: String,
    ports: Vec<u16>,
}

/// The command that shows `occupant`, which holds `port`, and stops nothing.
fn look_command(port: u16, occupant: &Occupant) -> String {
    match occupant {
        Occupant::Process { pid, .. } => format!("ps -o pid,ppid,command -p {pid}"),
        Occupant::Container { .. } => format!("docker ps --filter publish={port}"),
        Occupant::Unknown { find, .. } => find.clone(),
    }
}

/// `commands` as the prompt of a coding agent lists them under a problem, nothing when there is none.
pub(crate) fn command_lines<'a>(commands: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut lines: Vec<String> = commands.into_iter().map(|command| format!("- {command}")).collect();
    if !lines.is_empty() {
        lines.insert(0, "Commands:".to_owned());
    }
    lines
}

/// What holds a port, as a message tells it: the occupant, and what of Procly it is when it is.
pub(super) fn held_by(occupant: &Occupant, runner: Option<&Runner>) -> String {
    let occupant = occupant_text(occupant);
    let Some(runner) = runner else {
        return format!("{occupant}, which Procly did not start");
    };
    let held_by = format!("{occupant}, which {} runs", runner.text());
    match runner.needs() {
        Some(needs) => format!("{held_by}, {needs}"),
        None => held_by,
    }
}

/// What the prompt of a coding agent gives under the `leased_ports` check: the `commands` of Procly that fix it, then,
/// for each of the `holders`, what the agent has to find out before it stops anything. Procly never stops a process it
/// did not start, and a Job or a Service may be in use by another session, so the agent is told to stop only what it
/// started itself.
fn prompt_lines(commands: &[String], holders: &[Holder]) -> Vec<String> {
    let mut lines = command_lines(commands.iter().map(String::as_str));
    for holder in holders {
        let (subject, noun, verb) = if holder.ports.len() == 1 {
            ("Port", "port", "is")
        } else {
            ("Ports", "ports", "are")
        };
        let ports = holder
            .ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(" and ");
        let held_by = match &holder.runner {
            Some(runner) => held_by(&holder.occupant, Some(runner)),
            None => format!("{} and never stops", held_by(&holder.occupant, None)),
        };
        lines.extend([
            format!(
                "{subject} {ports} {verb} held by {held_by}. Find out whether one of your own sessions started it, for \
                 example a dev server or a container you ran. To look, you may run:"
            ),
            format!("- {}", holder.look),
        ]);
        match &holder.stop {
            Some(stop) => lines.extend([
                if matches!(holder.runner, Some(Runner::Shared { .. })) {
                    "If you started it and the Worktrees that need it can do without it, stop it with the command \
                     below, then say what you stopped:"
                } else {
                    "If you started it, stop it with the command below, then say what you stopped:"
                }
                .to_owned(),
                format!("- {stop}"),
            ]),
            None => lines.push(
                "If you started it, stop it the way you started it, for example end that command in your own terminal \
                 session, then say what you stopped."
                    .to_owned(),
            ),
        }
        lines.push(format!(
            "If you did not start it, or you cannot tell, leave it running and tell the developer it holds {noun} \
             {ports}."
        ));
    }
    lines
}

/// The Services that ended on a Port mismatch and the Leases of running Services of the Main worktree that differ from
/// their declared port, each as a problem and the command that fixes it.
fn service_problems(registry: &Registry) -> (Vec<String>, Vec<String>) {
    let mut problems = Vec::new();
    let mut fixes = Vec::new();
    for (topology, status) in registry.services.statuses() {
        if let ServiceState::Ended {
            end: ServiceEnd::PortMismatch { leased, actual, .. },
        } = status.state
        {
            let worktree = topology.worktree.path.display();
            problems.push(format!(
                "service {} of {worktree} listened on port {actual} instead of its Lease, port {leased} (Port mismatch)",
                status.service
            ));
            fixes.push(port_mismatch_fix(&topology.worktree.path, &status.service));
        }
        for stale in super::status::stale_leases(registry, &topology, &status) {
            problems.push(format!(
                "lease {}.{} port {} of {} differs from its declared port {}, service {} runs on it and keeps it \
                 until it stops",
                stale.service,
                stale.port_name,
                stale.port,
                topology.worktree.path.display(),
                stale.declared,
                status.service,
            ));
            fixes.push(stale_lease_fix(&topology.worktree.path, &status.service));
        }
    }
    (problems, fixes)
}

/// Whether a Service ended on a Port mismatch, whether a running Service of the Main worktree holds a Lease that
/// differs from its declared port, and whether something holds a port a Lease holds without being expected there, a
/// Job or a Service of Procly included. With it, what the prompt of a coding agent gives under it in place of its fix.
fn leased_ports(registry: &Registry) -> (Check, Vec<String>) {
    let (mut problems, mut fixes) = service_problems(registry);
    // What is fixed so far is fixed with the commands of Procly, which an agent may run.
    let mut commands = fixes.clone();
    let mut holders: Vec<Holder> = Vec::new();
    let leases = match registry.leases.all() {
        Ok(leases) => leases,
        Err(error) => {
            let why = format!("{:#}", anyhow::Error::from(error));
            return (Check::skipped(LEASED_PORTS, why), Vec::new());
        }
    };
    let running = registry.running();
    // The whole system is looked at only when a process holds a Lease, and again for a process that look does not
    // expect, which may have started after it.
    let expected = RefCell::new(ExpectedPids::new(|| {
        foreign::listening()
            .into_iter()
            .filter(|(listener, directory)| expected::is_expected(registry, listener, directory))
            .map(|(listener, _)| listener.pid)
            .collect()
    }));
    let containers = registry.composes.isolated();
    // Left empty when the records cannot be read, which another check reports.
    let records = registry.isolated.all().unwrap_or_default();
    for (lease, port) in leases {
        // A Service keeps the Leases it was started on until it stops, also once its Worktree has left their Pinned
        // branch.
        if registry.services.runs_on(port) {
            continue;
        }
        let Some(bound_to) = bound_while_stopped(&lease, &running) else {
            continue;
        };
        let Some((occupant, stop)) = foreign::unexpected_occupant(port, |pid| expected.borrow_mut().contains(pid))
        else {
            continue;
        };
        if left_on_its_isolated_container(&lease, &occupant, &containers, &records) {
            continue;
        }
        let runner = Runner::of(registry, &occupant);
        problems.push(format!(
            "lease {}.{} port {port} of {bound_to} is held by {}",
            lease.service,
            lease.port_name,
            held_by(&occupant, runner.as_ref()),
        ));
        // What the prompt offers to stop: what Procly has a command for, and the Shared container by its own.
        let offered = match &runner {
            Some(Runner::Shared { .. }) => stop.clone(),
            runner => runner.as_ref().and_then(Runner::stop),
        };
        match (runner.as_ref().and_then(Runner::stop).or(stop), &occupant) {
            (Some(stop), _) => fixes.push(stop),
            (None, Occupant::Unknown { find, .. }) => fixes.push(find.clone()),
            (None, _) => {}
        }
        match holders.iter_mut().find(|holder| holder.occupant == occupant) {
            Some(holder) => holder.ports.push(port),
            None => holders.push(Holder {
                look: runner
                    .as_ref()
                    .map_or_else(|| look_command(port, &occupant), Runner::look),
                runner,
                stop: offered,
                occupant,
                ports: vec![port],
            }),
        }
    }
    if problems.is_empty() {
        let passed = Check::passed(
            LEASED_PORTS,
            "every leased port is free or held by what it is leased to",
        );
        return (passed, Vec::new());
    }
    // A process holding 2 leased ports is stopped once.
    once_each(&mut fixes);
    once_each(&mut commands);
    let failed = Check::failed(
        LEASED_PORTS,
        problems.join("\n"),
        (!fixes.is_empty()).then(|| fixes.join("\n")),
    );
    (failed, prompt_lines(&commands, &holders))
}

/// What `lease` is bound to, as the message of `leased_ports` names it: its Worktree, or its Pinned branch, with its
/// Repository once that one is removed. `None` while its Service is one of the `running` ones there, so that the Lease
/// is in use.
fn bound_while_stopped(lease: &LeaseKey, running: &BTreeSet<(PathBuf, String)>) -> Option<String> {
    let bound_to = match &lease.scope {
        Scope::Worktree(worktree) => {
            let runs = running.contains(&(worktree.clone(), lease.service.clone()));
            (!runs).then(|| worktree.display().to_string())
        }
        Scope::Branch(branch) => {
            let runs = runs_on_branch(running, &lease.repository, branch, &lease.service);
            (!runs).then(|| format!("the Pinned branch {branch}"))
        }
    }?;
    if lease.repository.exists() {
        return Some(bound_to);
    }
    // The common git directory of a Repository with a working tree is its `.git`.
    let repository = match lease.repository.parent() {
        Some(root) if lease.repository.ends_with(".git") => root,
        _ => &lease.repository,
    };
    Some(format!(
        "{bound_to} of the removed Repository {}",
        printable::path_line(repository)
    ))
}

/// Whether `service` is one of the `running` Services of a Worktree that takes the Leases of the Pinned branch `branch`
/// of `repository`: one that has the branch checked out, the Main worktree aside (ADR 0006).
fn runs_on_branch(running: &BTreeSet<(PathBuf, String)>, repository: &Path, branch: &str, service: &str) -> bool {
    topology::worktrees_on_branches(repository)
        .unwrap_or_default()
        .iter()
        .any(|(worktree, on)| {
            !worktree.main
                && on.as_deref() == Some(branch)
                && running.contains(&(worktree.path.clone(), service.to_owned()))
        })
}

/// Whether `lease` is of a Pinned branch and `occupant` is one of the running Isolated `containers` of its Service
/// that started on that branch, as `records` tell, which publishes the Leases it was started on, whatever branch its
/// Worktree has checked out since.
fn left_on_its_isolated_container(
    lease: &LeaseKey,
    occupant: &Occupant,
    containers: &[(PathBuf, ContainerStatus)],
    records: &[IsolatedRecord],
) -> bool {
    let Scope::Branch(branch) = &lease.scope else {
        return false;
    };
    let Occupant::Container {
        project: Some(project),
        service: Some(compose),
        ..
    } = occupant
    else {
        return false;
    };
    containers.iter().any(|(worktree, container)| {
        container.service == lease.service
            && container.project == *project
            && container.compose == *compose
            && records.iter().any(|record| {
                record.repository == lease.repository
                    && record.worktree == *worktree
                    && record.service == lease.service
                    && record.pinned.as_ref() == Some(branch)
            })
    })
}

/// Leaves each command of `commands` once, where it first stands.
fn once_each(commands: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    commands.retain(|command| seen.insert(command.clone()));
}

/// What holds a port, as the message of a check tells it.
pub(super) fn occupant_text(occupant: &Occupant) -> String {
    match occupant {
        Occupant::Container { name, .. } => format!("container {name}"),
        Occupant::Process { pid, command } => format!("process {pid} {command}"),
        Occupant::Unknown { container: true, .. } => "a container Docker did not name in time".to_owned(),
        Occupant::Unknown { .. } => "something Procly cannot name".to_owned(),
    }
}

/// Whether removed Worktrees left something behind, which `procly gc` lists.
fn orphans(registry: &Registry) -> Check {
    match gc::orphans(registry) {
        Ok(report) if report.orphans.is_empty() => Check::passed(ORPHANS, "no removed Worktree left anything behind"),
        Ok(report) => {
            let count = report.orphans.len();
            Check::failed(
                ORPHANS,
                format!(
                    "{count} {} left by removed Worktrees",
                    if count == 1 { "Orphan" } else { "Orphans" }
                ),
                Some("procly gc".to_owned()),
            )
        }
        Err(error) => Check::skipped(ORPHANS, format!("{error:#}")),
    }
}

/// Whether a Portless alias Procly made outlived its Lease, which a removal that failed leaves behind.
fn portless_aliases(registry: &Registry) -> Check {
    let unheld = match registry.portless.unheld(&registry.leases) {
        Ok(unheld) => unheld,
        Err(error) => return Check::skipped(PORTLESS_ALIASES, format!("{:#}", anyhow::Error::from(error))),
    };
    if unheld.is_empty() {
        return Check::passed(PORTLESS_ALIASES, "every Portless alias Procly made is held by a Lease");
    }
    let problems: Vec<String> = unheld
        .iter()
        .map(|alias| {
            if alias.superseded {
                format!(
                    "the Portless alias {} was replaced by another name and not removed",
                    alias.name
                )
            } else {
                format!(
                    "the Portless alias {} points to port {}, which no Lease holds",
                    alias.name, alias.port
                )
            }
        })
        .collect();
    let fixes: Vec<String> = unheld
        .iter()
        .map(|alias| format!("{} alias --remove {}", portless::BINARY, alias.name))
        .collect();
    Check::failed(PORTLESS_ALIASES, problems.join("\n"), Some(fixes.join("\n")))
}

/// Whether every document of the state directory can be read, as the next request that needs it reads it.
pub(crate) fn state_documents(state: &StateDir) -> Check {
    type Readable = fn(&Path) -> Result<(), StoreError>;
    // The state directory names the path of each document, only the module owning it knows its format.
    let documents: [(PathBuf, Readable); 10] = [
        (state.leases(), store::readable::<LeaseDocument>),
        (state.indexes(), store::readable::<IndexDocument>),
        (state.resources(), store::readable::<ResourceDocument>),
        (state.services(), store::readable::<ServiceDocument>),
        (state.containers(), store::readable::<ContainerDocument>),
        (state.isolated(), store::readable::<IsolatedDocument>),
        (state.off(), store::readable::<OffDocument>),
        (state.managed_blocks(), store::readable::<ManagedDocument>),
        (state.portless_aliases(), store::readable::<AliasDocument>),
        (state.ended(), store::readable::<EndedDocument>),
    ];
    let mut problems = String::new();
    let mut fixes = Vec::new();
    for (path, readable) in documents {
        let Err(error) = readable(&path) else { continue };
        if !problems.is_empty() {
            problems.push('\n');
        }
        // A document written by a newer procly is not broken, and moving it aside would lose what that one recorded.
        let newer = matches!(error, StoreError::Version { .. });
        let _ = write!(problems, "{:#}", anyhow::Error::from(error));
        if !newer {
            fixes.push(format!("mv {} {}.broken", path.display(), path.display()));
        }
    }
    if problems.is_empty() {
        return Check::passed(STATE_DOCUMENTS, "every state document can be read");
    }
    Check::failed(STATE_DOCUMENTS, problems, (!fixes.is_empty()).then(|| fixes.join("\n")))
}

/// Whether the Worktrunk hooks block of the Worktree `worktree` is in place as Procly recorded it. `unplaced` says why
/// there is no Worktree when there is none.
pub(crate) fn worktrunk_hooks(state: &StateDir, worktree: Option<&Path>, unplaced: &str) -> Check {
    let Some(worktree) = worktree else {
        return Check::skipped(WORKTRUNK_HOOKS, unplaced);
    };
    let file = worktree.join(worktrunk::CONFIG);
    let standing = worktrunk::standing(&ManagedBlocks::new(state.managed_blocks()), &file);
    let file = file.display();
    from_standing(
        WORKTRUNK_HOOKS,
        standing,
        &Messages {
            intact: format!("{file} holds the Worktrunk hooks as Procly wrote them"),
            absent: format!(
                "{file} holds no Worktrunk hooks, `procly worktree hooks` writes them if you use Worktrunk"
            ),
            missing: format!("{file} no longer holds the Worktrunk hooks Procly wrote"),
            edited: format!(
                "the Worktrunk hooks block in {file} is not the one Procly recorded, or sits under a table header, \
                 `procly worktree hooks` leaves it as it is, restore the lines between its markers by hand, at the \
                 root of the file"
            ),
            fix: "procly worktree hooks",
        },
    )
}

/// What a check of a Managed block says for each [`Standing`] of the block, and the command that puts it back.
struct Messages {
    intact: String,
    absent: String,
    missing: String,
    edited: String,
    fix: &'static str,
}

/// The check `name` for a block at `standing`: passed when intact, skipped when Procly never wrote it, failed with the
/// command `messages.fix` when it vanished, and failed with none when it was edited, since the command leaves an edited
/// block as it is.
fn from_standing<E: Into<anyhow::Error>>(
    name: &'static str,
    standing: Result<Standing, E>,
    messages: &Messages,
) -> Check {
    match standing {
        Ok(Standing::Intact) => Check::passed(name, messages.intact.clone()),
        Ok(Standing::Absent) => Check::skipped(name, messages.absent.clone()),
        Ok(Standing::Missing) => Check::failed(name, messages.missing.clone(), Some(messages.fix.to_owned())),
        Ok(Standing::Edited) => Check::failed(name, messages.edited.clone(), None),
        Err(error) => Check::failed(name, format!("{:#}", error.into()), None),
    }
}

/// Whether the Rules blocks of the Worktree `worktree` are the ones Procly would write now. An older one still steers,
/// and an edited one is the choice of the developer, so neither is a problem. `unplaced` says why there is no Worktree
/// when there is none.
pub(crate) fn rules(state: &StateDir, worktree: Option<&Path>, unplaced: &str) -> Check {
    let Some(worktree) = worktree else {
        return Check::skipped(RULES, unplaced);
    };
    if read_config(worktree).is_err() {
        return Check::skipped(
            RULES,
            "the configuration cannot be read, so the Services to name are unknown",
        );
    }
    let managed = ManagedBlocks::new(state.managed_blocks());
    let standings = match agent::rules_standings(&managed, &Offs::new(state.off()), worktree) {
        Ok(standings) => standings,
        Err(error) => return Check::failed(RULES, format!("{:#}", anyhow::Error::from(error)), None),
    };
    if standings.is_empty() {
        return Check::skipped(
            RULES,
            "no instruction file of this Worktree holds a Rules block, `procly agent install` writes it if you want \
             your agents steered",
        );
    }
    let mut current = Vec::new();
    let mut warnings = Vec::new();
    let mut outdated = false;
    for (file, standing) in &standings {
        let file = printable::path_line(file);
        match standing {
            RulesStanding::Current => current.push(format!("the Rules block in {file} is up to date")),
            RulesStanding::Outdated => {
                outdated = true;
                warnings.push(format!(
                    "the Rules block in {file} is not the one this procly writes for the Services declared here"
                ));
            }
            RulesStanding::Edited => warnings.push(format!(
                "the Rules block in {file} was edited, or written by a newer procly, so this one leaves it as it is"
            )),
        }
    }
    if warnings.is_empty() {
        return Check::passed(RULES, current.join("\n"));
    }
    Check::warning(
        RULES,
        warnings.join("\n"),
        outdated.then(|| "procly agent update".to_owned()),
    )
}

/// Whether the Guard of the Worktree `worktree` is in place as Procly recorded it. `unplaced` says why there is no
/// Worktree when there is none.
pub(crate) fn guard(state: &StateDir, worktree: Option<&Path>, unplaced: &str) -> Check {
    let Some(worktree) = worktree else {
        return Check::skipped(GUARD, unplaced);
    };
    let managed = ManagedBlocks::new(state.managed_blocks());
    // The personal settings when a local install put the Guard there, the settings of the Repository otherwise. A
    // settings file that cannot be read is reported by the check of the settings of the Repository.
    let file = agent::checked_guard_file(&managed, worktree).unwrap_or_else(|_| worktree.join(agent::SETTINGS));
    let standing = hook::standing(&managed, &file);
    let fix = if file.ends_with(agent::SETTINGS_LOCAL) {
        "procly agent install --local"
    } else {
        "procly agent install"
    };
    let file = file.display();
    from_standing(
        GUARD,
        standing,
        &Messages {
            intact: format!("{file} registers the Guard as Procly wrote it"),
            absent: format!("{file} holds no Guard, `procly agent install` writes it if you want your agents steered"),
            missing: format!("{file} no longer registers the Guard Procly wrote"),
            edited: format!(
                "the Guard in {file} is not the one Procly recorded, `procly agent install` leaves it as it is, \
                 restore the hook group running `{}` by hand",
                hook::COMMAND
            ),
            fix,
        },
    )
}

/// Whether the Guard of Codex in the Worktree `worktree` is in place as Procly recorded it, and whether Codex trusts
/// the Worktree, since Codex loads the hooks of a project only when it does. `unplaced` says why there is no Worktree
/// when there is none.
pub(crate) fn guard_codex(state: &StateDir, worktree: Option<&Path>, unplaced: &str) -> Check {
    let Some(worktree) = worktree else {
        return Check::skipped(GUARD_CODEX, unplaced);
    };
    let check = agent_guard(
        state,
        worktree,
        GUARD_CODEX,
        hook::CODEX_HOOKS,
        "procly agent install --agent codex",
    );
    if check.status != CheckStatus::Passed {
        return check;
    }
    match codex_trusts(worktree) {
        Some(false) => Check::warning(
            GUARD_CODEX,
            format!(
                "{}, but Codex does not trust {}, and it loads the hooks of a trusted project only. Trust the \
                 project when Codex asks, then approve the Guard in /hooks",
                check.message,
                printable::path_line(worktree)
            ),
            None,
        ),
        _ => Check::passed(
            GUARD_CODEX,
            format!("{}, Codex runs it once you approve it in /hooks", check.message),
        ),
    }
}

/// Whether the Guard of Cursor in the Worktree `worktree` is in place as Procly recorded it. `unplaced` says why
/// there is no Worktree when there is none.
pub(crate) fn guard_cursor(state: &StateDir, worktree: Option<&Path>, unplaced: &str) -> Check {
    let Some(worktree) = worktree else {
        return Check::skipped(GUARD_CURSOR, unplaced);
    };
    agent_guard(
        state,
        worktree,
        GUARD_CURSOR,
        hook::CURSOR_HOOKS,
        "procly agent install --agent cursor",
    )
}

/// The check `name` of the Guard of an agent in its hooks file `hooks`, relative to the Worktree `worktree`, with `fix`
/// as the command that writes it again.
fn agent_guard(state: &StateDir, worktree: &Path, name: &'static str, hooks: &str, fix: &'static str) -> Check {
    let file = worktree.join(hooks);
    let standing = hook::standing(&ManagedBlocks::new(state.managed_blocks()), &file);
    let command = hook::command(hook::agent_of(&file));
    let file = printable::path_line(&file);
    from_standing(
        name,
        standing,
        &Messages {
            intact: format!("{file} registers the Guard as Procly wrote it"),
            absent: format!("{file} holds no Guard, `{fix}` writes it if you want this agent steered"),
            missing: format!("{file} no longer registers the Guard Procly wrote"),
            edited: format!(
                "the Guard in {file} is not the one Procly recorded, `procly agent install` leaves it as it is, \
                 restore the hook running `{command}` by hand"
            ),
            fix,
        },
    )
}

/// Whether the configuration of Codex marks the Worktree `worktree`, or the Main worktree of its Repository, as
/// trusted, `None` when it cannot be read. Codex records the trust of a project as `trust_level = "trusted"` in the
/// table of its path under `projects`.
fn codex_trusts(worktree: &Path) -> Option<bool> {
    let home = std::env::var_os(CODEX_HOME_ENV)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))?;
    let text = std::fs::read_to_string(home.join("config.toml")).ok()?;
    let config: toml::Table = text.parse().ok()?;
    let projects = config.get("projects").and_then(toml::Value::as_table)?;
    let trusted = |path: &Path| {
        projects
            .get(&*path.to_string_lossy())
            .and_then(|project| project.get("trust_level"))
            .and_then(toml::Value::as_str)
            == Some("trusted")
    };
    // Codex may record the trust of a linked Worktree under the Main worktree of its Repository.
    let main = topology::resolve(worktree)
        .ok()
        .flatten()
        .and_then(|topology| topology::worktrees(&topology.git_common_dir).ok())
        .and_then(|worktrees| worktrees.into_iter().find(|worktree| worktree.main))
        .map(|main| main.path);
    Some(
        trusted(worktree)
            || worktree.canonicalize().is_ok_and(|canonical| trusted(&canonical))
            || main.is_some_and(|main| trusted(&main)),
    )
}

/// Whether Portless is on in the Worktree, and the `portless` executable it needs is on the `PATH`. `on` is what the
/// configuration of the Worktree gives, `None` when it cannot be read, which the `configuration` check reports.
pub(crate) fn portless_binary(on: Option<bool>) -> Check {
    match on {
        None => Check::skipped(PORTLESS, "the configuration cannot be read, see configuration"),
        Some(false) => Check::skipped(PORTLESS, "settings.portless is not on, nothing calls portless"),
        Some(true) if portless::installed() => Check::passed(
            PORTLESS,
            format!("settings.portless is on and {} is on the PATH", portless::BINARY),
        ),
        Some(true) => Check::failed(
            PORTLESS,
            format!(
                "settings.portless is on and {} is not on the PATH, `procly up` makes no alias",
                portless::BINARY
            ),
            Some(format!("npm install --global {}", portless::BINARY)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_lease_is_spared_for_the_isolated_container_of_its_service_only() {
        let lease = |scope: Scope| LeaseKey {
            repository: PathBuf::from("/p/work/acme/.git"),
            scope,
            service: "db".to_owned(),
            port_name: "db".to_owned(),
        };
        let pinned = lease(Scope::Branch("develop".to_owned()));
        let record = |worktree: &str, pinned: Option<&str>| IsolatedRecord {
            repository: PathBuf::from("/p/work/acme/.git"),
            worktree: PathBuf::from(worktree),
            service: "db".to_owned(),
            compose: "postgres".to_owned(),
            project: "acme-develop".to_owned(),
            env: Vec::new(),
            pinned: pinned.map(str::to_owned),
            volumes: Vec::new(),
            retention: crate::config::Retention::default(),
            removed_ms: None,
            compose_file: None,
        };
        let records = [record("/p/work/acme-develop", Some("develop"))];
        let running = [(
            PathBuf::from("/p/work/acme-develop"),
            ContainerStatus {
                service: "db".to_owned(),
                project: "acme-develop".to_owned(),
                compose: "postgres".to_owned(),
                port: Some(5433),
            },
        )];
        let published = |project: &str, compose: &str| Occupant::Container {
            name: "acme-1".to_owned(),
            project: Some(project.to_owned()),
            service: Some(compose.to_owned()),
        };
        let its_own = published("acme-develop", "postgres");

        assert!(left_on_its_isolated_container(&pinned, &its_own, &running, &records));
        let of_worktree = lease(Scope::Worktree(PathBuf::from("/p/work/acme")));
        assert!(!left_on_its_isolated_container(
            &of_worktree,
            &its_own,
            &running,
            &records
        ));
        let of_another_service = LeaseKey {
            service: "web".to_owned(),
            ..pinned.clone()
        };
        assert!(!left_on_its_isolated_container(
            &of_another_service,
            &its_own,
            &running,
            &records
        ));
        for foreign in [published("acme", "postgres"), published("acme-develop", "adminer")] {
            assert!(
                !left_on_its_isolated_container(&pinned, &foreign, &running, &records),
                "{foreign:?}"
            );
        }
        let of_another_repository = IsolatedRecord {
            repository: PathBuf::from("/p/work/globex/.git"),
            ..record("/p/work/acme-develop", Some("develop"))
        };
        for never_on_the_branch in [
            record("/p/work/acme-develop", None),
            record("/p/work/acme-develop", Some("staging")),
            record("/p/work/acme-feature", Some("develop")),
            of_another_repository,
        ] {
            assert!(
                !left_on_its_isolated_container(
                    &pinned,
                    &its_own,
                    &running,
                    std::slice::from_ref(&never_on_the_branch)
                ),
                "{never_on_the_branch:?}"
            );
        }
    }

    #[test]
    fn the_prompt_shows_a_foreign_container_and_an_unnamed_holder_with_commands_that_stop_neither() {
        let holder = |port: u16, occupant: Occupant| Holder {
            look: look_command(port, &occupant),
            runner: None,
            stop: None,
            occupant,
            ports: vec![port],
        };
        let container = Occupant::Container {
            name: "acme-db-1".to_owned(),
            project: None,
            service: None,
        };
        let unnamed = Occupant::Unknown {
            find: "lsof -nP -iTCP:6379 -sTCP:LISTEN".to_owned(),
            container: false,
        };

        let lines = prompt_lines(&[], &[holder(5432, container), holder(6379, unnamed)]);

        let started = "If you started it, stop it the way you started it, for example end that command in your own \
                       terminal session, then say what you stopped.";
        assert_eq!(
            lines,
            [
                "Port 5432 is held by container acme-db-1, which Procly did not start and never stops. Find out \
                 whether one of your own sessions started it, for example a dev server or a container you ran. To \
                 look, you may run:",
                "- docker ps --filter publish=5432",
                started,
                "If you did not start it, or you cannot tell, leave it running and tell the developer it holds port \
                 5432.",
                "Port 6379 is held by something Procly cannot name, which Procly did not start and never stops. Find \
                 out whether one of your own sessions started it, for example a dev server or a container you ran. \
                 To look, you may run:",
                "- lsof -nP -iTCP:6379 -sTCP:LISTEN",
                started,
                "If you did not start it, or you cannot tell, leave it running and tell the developer it holds port \
                 6379.",
            ]
        );
    }

    #[test]
    fn the_fix_of_a_port_mismatch_quotes_a_worktree_path_the_shell_would_split() {
        assert_eq!(
            port_mismatch_fix(Path::new("/p/work/acme/my web"), "web"),
            "cd '/p/work/acme/my web' && procly env web"
        );
        assert_eq!(
            port_mismatch_fix(Path::new("/p/work/it's"), "web"),
            r"cd '/p/work/it'\''s' && procly env web"
        );
        assert_eq!(
            port_mismatch_fix(Path::new("/p/work/acme/web"), "web"),
            "cd /p/work/acme/web && procly env web"
        );
    }
}
