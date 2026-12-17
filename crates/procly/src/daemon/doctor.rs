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
use super::expected::ExpectedPids;
use super::hook::{self, Standing};
use super::index::IndexDocument;
use super::isolated_record::IsolatedDocument;
use super::lease::LeaseDocument;
use super::managed::{ManagedBlocks, ManagedDocument};
use super::off::{OffDocument, Offs};
use super::portless::AliasDocument;
use super::record::ServiceDocument;
use super::resource::ResourceDocument;
use super::store::{self, StoreError};
use super::{Registry, agent, blocking, expected, foreign, gc, portless, read_config, worktrunk};
use crate::protocol::{Check, CheckStatus, DaemonChecks, Occupant, Response, ServiceEnd, ServiceState};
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
const LEASED_PORTS: &str = "leased_ports";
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
        Ok(checks) => Response::Doctor(DaemonChecks {
            procly_version: env!("CARGO_PKG_VERSION").to_owned(),
            checks,
        }),
        Err(message) => Response::Error { message, kind: None },
    }
}

/// The checks only the Daemon can answer, in the order `doctor` lists them. A later check is appended to the array and
/// to the call that fills it.
fn checks(registry: &Registry, reconciled: Result<(), String>) -> Vec<Check> {
    match reconciled {
        Ok(()) => vec![leased_ports(registry), orphans(registry), portless_aliases(registry)],
        // What it recorded is unreadable, which the check of the state documents reports.
        Err(error) => DAEMON_CHECKS
            .into_iter()
            .map(|name| {
                Check::skipped(
                    name,
                    format!("the Daemon cannot read what it recorded, see {STATE_DOCUMENTS}: {error}"),
                )
            })
            .collect(),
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

/// Whether a Service ended on a Port mismatch, whether a running Service of the Main worktree holds a Lease that
/// differs from its declared port, and whether something Procly did not start holds a port a Lease holds without being
/// expected there.
fn leased_ports(registry: &Registry) -> Check {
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
    let leases = match registry.leases.bound_to_worktrees() {
        Ok(leases) => leases,
        Err(error) => return Check::skipped(LEASED_PORTS, format!("{:#}", anyhow::Error::from(error))),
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
    for lease in leases {
        if running.contains(&(lease.worktree.clone(), lease.service.clone())) {
            continue;
        }
        let Some((occupant, stop)) =
            foreign::unexpected_occupant(lease.port, |pid| expected.borrow_mut().contains(pid))
        else {
            continue;
        };
        problems.push(format!(
            "lease {}.{} port {} of {} is held by {}, which Procly did not start",
            lease.service,
            lease.port_name,
            lease.port,
            lease.worktree.display(),
            occupant_text(&occupant),
        ));
        match (stop, &occupant) {
            (Some(stop), _) => fixes.push(stop),
            (None, Occupant::Unknown { find, .. }) => fixes.push(find.clone()),
            (None, _) => {}
        }
    }
    if problems.is_empty() {
        return Check::passed(
            LEASED_PORTS,
            "every leased port is free or held by what it is leased to",
        );
    }
    // A process holding 2 leased ports is stopped once.
    let mut seen = BTreeSet::new();
    fixes.retain(|fix| seen.insert(fix.clone()));
    Check::failed(
        LEASED_PORTS,
        problems.join("\n"),
        (!fixes.is_empty()).then(|| fixes.join("\n")),
    )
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
    let documents: [(PathBuf, Readable); 9] = [
        (state.leases(), store::readable::<LeaseDocument>),
        (state.indexes(), store::readable::<IndexDocument>),
        (state.resources(), store::readable::<ResourceDocument>),
        (state.services(), store::readable::<ServiceDocument>),
        (state.containers(), store::readable::<ContainerDocument>),
        (state.isolated(), store::readable::<IsolatedDocument>),
        (state.off(), store::readable::<OffDocument>),
        (state.managed_blocks(), store::readable::<ManagedDocument>),
        (state.portless_aliases(), store::readable::<AliasDocument>),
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
