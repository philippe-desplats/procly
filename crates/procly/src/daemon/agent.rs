//! Steering agents to Procly: the Rules block, the Guard and the switch that makes both stand aside (ADR 0008).
//!
//! Procly writes into an instruction file or a settings file only when `agent install` asks it to, and only inside
//! the Worktree. Nothing here ever touches a global file.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::environment::{self, EXCLUDE_FILE, EXCLUSIONS, EnvironmentError, GITIGNORE_FILE, LOCAL_EXCLUSIONS};
use super::hook::{self, HookError, Standing};
use super::managed::{self, Content, ManagedBlocks, ManagedError, Outcome};
use super::off::Offs;
use super::rules::{self, naming};
use super::store::StoreError;
use super::{Registry, blocking, read_config};
use crate::protocol::{
    Agent, BlockOutcome, BlockReport, GuardReport, GuardService, InstallReport, Request, Response, SwitchReport,
    UpdateReport,
};
use crate::topology::{self, Topology, TopologyError};
use crate::{config, printable};

/// The name of the Managed block holding the Rules block.
pub(super) const RULES: &str = "rules";
/// The Claude Code settings of a Worktree, relative to its root.
pub(super) const SETTINGS: &str = ".claude/settings.json";
/// The personal Claude Code settings of a Worktree, relative to its root, which a local install writes the Guard into.
pub(crate) const SETTINGS_LOCAL: &str = ".claude/settings.local.json";
/// The instruction files Procly looks for, in order, when no file is named.
pub(super) const INSTRUCTION_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// The rule Cursor always applies that a local install for Cursor writes the Rules block into, relative to the root
/// of the Worktree. Cursor documents no MCP instructions, and loads this rule even while git excludes it.
pub(super) const CURSOR_RULES: &str = ".cursor/rules/procly.mdc";
/// What opens the Cursor rule Procly creates, before its Rules block: the metadata that makes Cursor apply it to
/// every request. `eject` deletes the file when nothing else is left.
pub(super) const CURSOR_FRONTMATTER: &str =
    "---\ndescription: Run dev servers and containers of this repository through Procly\nalwaysApply: true\n---\n";

#[derive(Debug, thiserror::Error)]
pub(super) enum AgentError {
    #[error(transparent)]
    Topology(#[from] TopologyError),
    #[error(transparent)]
    Managed(#[from] ManagedError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Hook(#[from] HookError),
    #[error(transparent)]
    Environment(#[from] EnvironmentError),
    #[error(transparent)]
    Configuration(anyhow::Error),
    #[error("{file} is outside the Worktree {worktree}, and Procly writes no instruction file outside it")]
    OutsideWorktree { file: PathBuf, worktree: PathBuf },
    #[error(
        "{} is tracked by git, and a local install writes nothing git tracks, name a file git does not track",
        printable::path_line(file)
    )]
    TrackedByLocalInstall { file: PathBuf },
    #[error(
        "{} holds a line break, which the git exclude file cannot match",
        printable::path_line(file)
    )]
    NotExcludable { file: PathBuf },
    #[error("cannot resolve {path}")]
    Resolve {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "{} does not open with `alwaysApply: true`, so Cursor would not apply the Rules block to every request, add it \
         to its metadata or remove the file",
        printable::path_line(file)
    )]
    CursorRuleNotApplied { file: PathBuf },
    #[error("cannot read {}", printable::path_line(path))]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot write {}", printable::path_line(path))]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl From<Outcome> for BlockOutcome {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Written => Self::Written,
            Outcome::Unchanged => Self::Unchanged,
            Outcome::Edited => Self::Edited,
        }
    }
}

/// Answers an `AgentInstall`, `AgentUpdate`, `Switch`, `Guard` or `Steering` request. Resolving the Topology runs git
/// and writing a file is blocking, so the work runs on a thread that may block.
pub(super) async fn answer(registry: &Arc<Registry>, request: Request) -> Response {
    let registry = Arc::clone(registry);
    let work = move || match request {
        Request::AgentInstall {
            cwd,
            file,
            local,
            agents,
        } => install(&registry, &cwd, file.as_deref(), local, &agents).map(Response::AgentInstall),
        Request::AgentUpdate { cwd } => update(&registry, &cwd).map(Response::AgentUpdate),
        Request::Switch { cwd, off } => switch(&registry, &cwd, off).map(Response::Switched),
        Request::Guard { cwd } => guard(&registry, &cwd),
        Request::Steering { cwd } => Ok(Response::Steering {
            lines: steering(&registry, &cwd),
        }),
        other => unreachable!("only agent requests are handed to the agent module, not {other:?}"),
    };
    blocking("the agent request could not be answered", move || Ok(work()?))
        .await
        .unwrap_or_else(|message| Response::Error { message, kind: None })
}

/// The line of the Rules block naming the Services the versioned `procly.toml` of `worktree` declares, in the order
/// of the file, the Groups last with the Services each one covers there. The local file is personal and excluded from
/// git, so what it declares never ends in an instruction file that is committed. `None` when the versioned file
/// declares no Service, or when the configuration cannot be read: the Rules block is still written, without the line.
/// Blocking, it reads the configuration.
pub(super) fn services_line(worktree: &Path) -> Option<String> {
    // A configuration that is not valid names nothing, as `procly up` would refuse it.
    read_config(worktree).ok()?;
    let text = std::fs::read_to_string(worktree.join(config::VERSIONED_FILE)).ok()?;
    let declared = versioned_services(&text);
    let borrowed: Vec<(&str, Option<&[String]>)> = declared
        .iter()
        .map(|(name, covers)| (name.as_str(), covers.as_deref()))
        .collect();
    naming(&borrowed)
}

/// The Services `text`, a versioned `procly.toml`, declares, in the order of the file, each with the Services it covers
/// when it is a Group. A file that cannot be parsed declares none.
fn versioned_services(text: &str) -> Vec<(String, Option<Vec<String>>)> {
    let Ok(document) = toml::de::DeTable::parse(text) else {
        return Vec::new();
    };
    let Some(services) = document
        .get_ref()
        .get("services")
        .and_then(|services| services.get_ref().as_table())
    else {
        return Vec::new();
    };
    let mut declared: Vec<_> = services
        .iter()
        .map(|(name, service)| {
            let covers = service
                .get_ref()
                .as_table()
                .and_then(|service| service.get("covers"))
                .and_then(|covers| covers.get_ref().as_array())
                .map(|covers| {
                    covers
                        .iter()
                        .filter_map(|covered| covered.get_ref().as_str().map(str::to_owned))
                        .collect()
                });
            (name.span().start, name.get_ref().to_string(), covers)
        })
        .collect();
    declared.sort_by_key(|(start, _, _)| *start);
    declared.into_iter().map(|(_, name, covers)| (name, covers)).collect()
}

/// Writes the Rules block into the instruction file and the Guard into the Claude Code settings of the Worktree
/// holding `cwd`. Without `file`, the instruction file is the `AGENTS.md` of the Worktree, or its `CLAUDE.md` when
/// that is the only one, and `AGENTS.md` is created when there is neither.
///
/// A `local` install writes nothing git tracks. The Guard goes into the personal settings, the Rules block only into
/// the file `file` names, since the agents get it from the MCP server otherwise, and the files it writes are added to
/// the shared git exclude file of the Repository.
pub(super) fn install(
    registry: &Registry,
    cwd: &Path,
    file: Option<&Path>,
    local: bool,
    agents: &[Agent],
) -> Result<InstallReport, AgentError> {
    let _installing = registry
        .agent
        .lock()
        .expect("the agent mutex is never poisoned, no code panics while holding it");
    let topology = topology_in(cwd)?;
    let worktree = &topology.worktree.path;
    let instructions = match (file, local) {
        (None, true) => None,
        (requested, _) => Some(contained(worktree, &instruction_file(worktree, requested))?),
    };
    let off = registry.offs.is_off(&topology.git_common_dir)?;

    // The file of each Guard, read before anything is written, since a file that is not JSON is the likelier failure
    // and nothing is written then. The CLI tells the developer when the Guard of Claude Code stays where it was, from
    // the file it gets back.
    let mut guards = Vec::new();
    for agent in asked(agents) {
        let file = match agent {
            Agent::Claude => guard_file(&registry.managed, worktree, local)?,
            Agent::Codex => worktree.join(hook::CODEX_HOOKS),
            Agent::Cursor => worktree.join(hook::CURSOR_HOOKS),
        };
        let file = contained(worktree, &file)?;
        hook::check(&file)?;
        guards.push((agent, file));
    }
    // Cursor documents no MCP instructions, so a local install for Cursor writes them into a rule it always applies.
    let cursor_rules = if local && guards.iter().any(|(agent, _)| *agent == Agent::Cursor) {
        Some(contained(worktree, &worktree.join(CURSOR_RULES))?)
    } else {
        None
    };
    // Named with `--file` too, the Cursor rule is written once, with its metadata.
    let instructions = instructions.filter(|file| Some(file) != cursor_rules.as_ref());
    if local {
        let mut added = Vec::new();
        for (agent, file) in &guards {
            match agent {
                Agent::Claude if file.ends_with(SETTINGS_LOCAL) => added.push(environment::local_settings_line()),
                // The settings of the Repository, which hold a Guard Procly leaves where it is.
                Agent::Claude => {}
                // The hooks file of the agent, which the team must not version already, unless it holds a Guard
                // already, which Procly leaves where it is as it does for Claude Code.
                Agent::Codex | Agent::Cursor if holds_guard(hook::standing(&registry.managed, file)?) => {}
                Agent::Codex | Agent::Cursor => added.push(local_pattern(worktree, file)?),
            }
        }
        for file in instructions.iter().chain(&cursor_rules) {
            added.push(local_pattern(worktree, file)?);
        }
        if let Some(file) = &cursor_rules {
            check_cursor_rules(file)?;
        }
        // Before the Guards and the Rules, so that what they write never shows in `git status`, even for a moment.
        exclude_local(registry, &topology, &added)?;
    }
    let mut reports = Vec::new();
    for (agent, file) in guards {
        let outcome = hook::install(&registry.managed, &file)?;
        reports.push(GuardReport {
            agent,
            file,
            outcome: outcome.into(),
        });
    }
    let rules = instructions
        .map(|instructions| write_rules(registry, worktree, instructions, off))
        .transpose()?;
    let cursor_rules = cursor_rules
        .map(|file| {
            open_cursor_rules(&file)?;
            write_rules(registry, worktree, file, off)
        })
        .transpose()?;
    let guard = reports
        .iter()
        .find(|report| report.agent == Agent::Claude)
        .map(|report| BlockReport {
            file: report.file.clone(),
            outcome: report.outcome,
        });
    Ok(InstallReport {
        rules,
        guard,
        guards: reports,
        off,
        local,
        cursor_rules,
    })
}

/// Brings what Procly wrote to steer agents in the Worktree holding `cwd` up to date: its Rules blocks and its Guards,
/// wherever an install put them. Adds no block and no Guard, and puts back none that was removed.
///
/// Nothing is written when the configuration cannot be read, since the Rules block would lose the names of the
/// Services, nor when a hooks file that names the Guard is no JSON.
pub(super) fn update(registry: &Registry, cwd: &Path) -> Result<UpdateReport, AgentError> {
    let _updating = registry
        .agent
        .lock()
        .expect("the agent mutex is never poisoned, no code panics while holding it");
    let topology = topology_in(cwd)?;
    let worktree = &topology.worktree.path;
    read_config(worktree).map_err(AgentError::Configuration)?;
    let off = registry.offs.is_off(&topology.git_common_dir)?;
    let mut installed = Vec::new();
    for (agent, name) in [
        (Agent::Claude, SETTINGS),
        (Agent::Claude, SETTINGS_LOCAL),
        (Agent::Codex, hook::CODEX_HOOKS),
        (Agent::Cursor, hook::CURSOR_HOOKS),
    ] {
        // A file that links out of the Worktree is none Procly wrote into, and 2 names may lead to 1 file.
        let Ok(file) = contained(worktree, &worktree.join(name)) else {
            continue;
        };
        if installed.iter().any(|(_, known)| *known == file) {
            continue;
        }
        let holds = match hook::standing(&registry.managed, &file) {
            Ok(standing) => holds_guard(standing),
            Err(error) if hook::names_guard(&file) => return Err(error.into()),
            // A file nobody can parse, and that names no Guard, is the business of the developer.
            Err(_) => false,
        };
        if holds {
            hook::check(&file)?;
            installed.push((agent, file));
        }
    }
    let mut rules = Vec::new();
    for file in rules_files(&registry.managed, &topology)? {
        rules.push(write_rules(registry, worktree, file, off)?);
    }
    let mut guards = Vec::new();
    for (agent, file) in installed {
        let outcome = hook::install(&registry.managed, &file)?.into();
        guards.push(GuardReport { agent, file, outcome });
    }
    Ok(UpdateReport { off, rules, guards })
}

/// Writes the Rules block into `file`, in `worktree`, naming the Services [`rules_services`] gives for it.
fn write_rules(registry: &Registry, worktree: &Path, file: PathBuf, off: bool) -> Result<BlockReport, AgentError> {
    let services = rules_services(worktree, &file);
    let outcome = registry.managed.write_apart(
        &file,
        RULES,
        &rules::lines(off, services.as_deref()),
        &rules::written_by_a_release,
    )?;
    Ok(BlockReport {
        file,
        outcome: outcome.into(),
    })
}

/// The text of the Cursor rule `file`, `None` when it is missing or holds nothing but blanks.
fn cursor_rules_text(file: &Path) -> Result<Option<String>, AgentError> {
    match std::fs::read_to_string(file) {
        Ok(text) if !text.trim().is_empty() => Ok(Some(text)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(AgentError::Read {
            path: file.to_owned(),
            source,
        }),
    }
}

/// Refuses a Cursor rule `file` that holds something but does not open with metadata holding `alwaysApply: true`,
/// since the Rules block written into it would not reach every request. Checked before anything is written.
fn check_cursor_rules(file: &Path) -> Result<(), AgentError> {
    let Some(text) = cursor_rules_text(file)? else {
        return Ok(());
    };
    let applied = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .is_some_and(|(metadata, _)| metadata.lines().any(|line| line.trim() == "alwaysApply: true"));
    if applied {
        Ok(())
    } else {
        Err(AgentError::CursorRuleNotApplied { file: file.to_owned() })
    }
}

/// Opens the Cursor rule `file` with [`CURSOR_FRONTMATTER`] when it is missing or empty, so that the Rules block
/// written after it is one Cursor always applies. A rule that holds something keeps its own metadata, which
/// [`check_cursor_rules`] found applied.
fn open_cursor_rules(file: &Path) -> Result<(), AgentError> {
    let write_error = |source| AgentError::Write {
        path: file.to_owned(),
        source,
    };
    if cursor_rules_text(file)?.is_some() {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(write_error)?;
    }
    std::fs::write(file, CURSOR_FRONTMATTER).map_err(write_error)
}

/// The agents an install equips, each once and in a fixed order: Claude Code alone when none is named.
fn asked(agents: &[Agent]) -> Vec<Agent> {
    let mut asked: Vec<Agent> = if agents.is_empty() {
        vec![Agent::Claude]
    } else {
        agents.to_vec()
    };
    asked.sort_unstable();
    asked.dedup();
    asked
}

/// The settings file of the Worktree `worktree` the Guard belongs in. A Guard the settings hold stays in its file,
/// whatever `local` asks for, so that installing again never moves it, never adds a second one, and never writes into
/// a file the team versions without being asked. Otherwise a `local` install picks the personal settings, and the
/// other one the settings of the Repository. A Guard that left its file, as after a `git checkout` of the settings,
/// holds no place: it is written where the flag says.
pub(super) fn guard_file(managed: &ManagedBlocks, worktree: &Path, local: bool) -> Result<PathBuf, AgentError> {
    let (asked, other) = if local {
        (worktree.join(SETTINGS_LOCAL), worktree.join(SETTINGS))
    } else {
        (worktree.join(SETTINGS), worktree.join(SETTINGS_LOCAL))
    };
    if !holds_guard(hook::standing(managed, &asked)?) && holds_guard(hook::standing(managed, &other)?) {
        return Ok(other);
    }
    Ok(asked)
}

/// The settings file of the Worktree `worktree` whose Guard `doctor` checks: the one that holds a Guard, the
/// settings of the Repository first, else the personal settings when only they lost the Guard Procly wrote there,
/// else the settings of the Repository.
pub(super) fn checked_guard_file(managed: &ManagedBlocks, worktree: &Path) -> Result<PathBuf, AgentError> {
    let (shared, personal) = (worktree.join(SETTINGS), worktree.join(SETTINGS_LOCAL));
    let (in_shared, in_personal) = (hook::standing(managed, &shared)?, hook::standing(managed, &personal)?);
    let personal_wins = !holds_guard(in_shared)
        && (holds_guard(in_personal) || (in_personal == Standing::Missing && in_shared != Standing::Missing));
    Ok(if personal_wins { personal } else { shared })
}

/// Whether a settings file in `standing` holds a Guard, whoever wrote it.
fn holds_guard(standing: Standing) -> bool {
    matches!(standing, Standing::Intact | Standing::Edited)
}

/// The exclusion pattern of the instruction file `instructions` of a local install, which git must not track already,
/// since excluding a tracked file changes nothing and the Rules block would show in `git status`.
fn local_pattern(worktree: &Path, instructions: &Path) -> Result<String, AgentError> {
    let relative = instructions
        .strip_prefix(worktree)
        .map_err(|_| AgentError::OutsideWorktree {
            file: instructions.to_owned(),
            worktree: worktree.to_owned(),
        })?
        .to_string_lossy()
        .into_owned();
    if !topology::tracked(worktree, &format!(":(literal){relative}"))?.is_empty() {
        return Err(AgentError::TrackedByLocalInstall {
            file: instructions.to_owned(),
        });
    }
    environment::exclusion_pattern(&relative).ok_or_else(|| AgentError::NotExcludable {
        file: instructions.to_owned(),
    })
}

/// Adds `added`, paths relative to the root of the Worktree, to the Managed block excluding the files of a local
/// install, in the shared git exclude file of the Repository, and makes sure the generated files are excluded too.
/// Never the `.gitignore`, which git tracks: one that already holds the block of the generated files is left as it is.
fn exclude_local(registry: &Registry, topology: &Topology, added: &[String]) -> Result<(), AgentError> {
    if !ManagedBlocks::holds(&topology.worktree.path.join(GITIGNORE_FILE), EXCLUSIONS)? {
        environment::exclude(registry, topology, false)?;
    }
    let file = topology.git_common_dir.join(EXCLUDE_FILE);
    let content = match ManagedBlocks::content(&file, LOCAL_EXCLUSIONS)? {
        Content::Closed(content) => Some(content),
        Content::Absent | Content::Unclosed => None,
    };
    let lines = environment::local_exclusion_lines(content.as_deref(), added);
    if registry.managed.write(&file, LOCAL_EXCLUSIONS, &lines)? == Outcome::Edited {
        eprintln!(
            "the local exclusion block in {} was edited, left as it is, check that it still excludes {}",
            printable::path_line(&file),
            printable::line(&added.join(", "))
        );
    }
    Ok(())
}

/// The lines of the Rules block the MCP server gives an agent working in `cwd`, `None` when nothing is to be steered
/// there: outside a git Repository, in a Repository that is Off, and in a Worktree whose configuration cannot be read
/// or declares no Service. Unlike the Rules block of an instruction file, which may be committed, the Services come
/// from the whole configuration, `procly.local.toml` included, since the instructions are never written anywhere.
pub(super) fn steering(registry: &Registry, cwd: &Path) -> Option<Vec<String>> {
    let topology = topology_in(cwd).ok()?;
    if registry.offs.is_off(&topology.git_common_dir).ok()? {
        return None;
    }
    let services = configured_services(&topology.worktree.path)?;
    Some(steering_lines(&services))
}

/// The line naming the Services the whole configuration of `worktree` declares, `procly.local.toml` included, for
/// what is never committed. `None` when it cannot be read or declares no Service. Blocking, it reads the
/// configuration.
fn configured_services(worktree: &Path) -> Option<String> {
    let config = read_config(worktree).ok()?;
    let declared: Vec<(&str, Option<&[String]>)> = config
        .services
        .iter()
        .map(|(name, service)| (name.as_str(), service.covers.as_deref()))
        .collect();
    naming(&declared)
}

/// The line naming the Services in the Rules block of `file`, in `worktree`: those of the whole configuration in the
/// Cursor rule while git ignores it, as after a local install, since it is never committed then, and those of the
/// versioned `procly.toml` in any other file, a Cursor rule the team versions included. Blocking, it reads the
/// configuration and runs git.
pub(super) fn rules_services(worktree: &Path, file: &Path) -> Option<String> {
    if file.ends_with(CURSOR_RULES) && topology::ignored(worktree, file) {
        configured_services(worktree)
    } else {
        services_line(worktree)
    }
}

/// The Rules block as the instructions of the MCP server: no heading, no blank line, and the rule not to start a dev
/// server right after the opening sentence, since a client may keep only the start of the instructions.
fn steering_lines(services: &str) -> Vec<String> {
    let lines = rules::lines(false, Some(services));
    let is_rule = |line: &str| line.starts_with("- Never");
    let opening = lines
        .iter()
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("- "));
    let never = lines.iter().filter(|line| is_rule(line));
    let rest = lines.iter().filter(|line| line.starts_with("- ") && !is_rule(line));
    opening
        .chain(never)
        .chain(rest)
        .map(|line| (*line).to_owned())
        .collect()
}

/// The files of the Repository that may hold a Rules block, each with its Worktree: the ones Procly recorded one in,
/// and, in the Worktree of `topology`, the ones it writes by default, where the block may have come with a checkout. The
/// block of another Worktree that Procly never wrote there is left to git. Symlinks are resolved, so that a file two
/// names lead to counts once, and a link is written through. One that leads out of its Worktree is left out. Blocking,
/// it runs git.
fn rules_places(managed: &ManagedBlocks, topology: &Topology) -> Result<BTreeMap<PathBuf, PathBuf>, AgentError> {
    let worktrees = topology::worktrees(&topology.git_common_dir)?;
    let defaults = INSTRUCTION_FILES
        .iter()
        .chain(&[CURSOR_RULES])
        .map(|name| topology.worktree.path.join(name));
    let mut places = BTreeMap::new();
    for file in managed.files_holding(RULES)?.into_iter().chain(defaults) {
        // The deepest Worktree holding the file, since a Worktree may sit inside another one.
        let ours = worktrees
            .iter()
            .filter(|worktree| file.starts_with(&worktree.path))
            .max_by_key(|worktree| worktree.path.components().count());
        if let Some(worktree) = ours
            && let Ok(file) = contained(&worktree.path, &file)
        {
            places.insert(file, worktree.path.clone());
        }
    }
    Ok(places)
}

/// The files of the Worktree of `topology` that hold a Rules block, and no file of another Worktree is read.
fn rules_files(managed: &ManagedBlocks, topology: &Topology) -> Result<Vec<PathBuf>, AgentError> {
    let mut files = Vec::new();
    for (file, worktree) in rules_places(managed, topology)? {
        if worktree == topology.worktree.path && holds_rules(&file)? {
            files.push(file);
        }
    }
    Ok(files)
}

/// Whether `file` holds a Rules block. One that is no text holds none, since Procly could not have written it there.
fn holds_rules(file: &Path) -> Result<bool, ManagedError> {
    match ManagedBlocks::holds(file, RULES) {
        Err(ManagedError::Read { source, .. }) if source.kind() == io::ErrorKind::InvalidData => Ok(false),
        held => held,
    }
}

/// Where a Rules block stands against the one Procly would write in its place now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RulesStanding {
    Current,
    /// Procly wrote it, and it is the one of another release, of other declared Services, or of the Repository before
    /// it was switched Off or back On. `agent update` rewrites it.
    Outdated,
    /// It is neither the one of this Procly nor of an earlier release, since it was edited or a newer Procly wrote it,
    /// so nothing rewrites it.
    Edited,
}

/// The Rules blocks of the Worktree rooted at `worktree`, each with where it stands. Reads the files and the records
/// of the Daemon, writes nothing and needs no Daemon. Blocking, it runs git.
pub(super) fn rules_standings(
    managed: &ManagedBlocks,
    offs: &Offs,
    worktree: &Path,
) -> Result<Vec<(PathBuf, RulesStanding)>, AgentError> {
    let topology = topology_in(worktree)?;
    let off = offs.is_off(&topology.git_common_dir)?;
    let mut standings = Vec::new();
    for file in rules_files(managed, &topology)? {
        let services = rules_services(&topology.worktree.path, &file);
        let standing = match ManagedBlocks::content(&file, RULES)? {
            Content::Closed(content) if content == managed::joined(&rules::lines(off, services.as_deref())) => {
                RulesStanding::Current
            }
            Content::Closed(content)
                if rules::written_by_a_release(&content) || managed.is_recorded(&file, RULES, &content)? =>
            {
                RulesStanding::Outdated
            }
            Content::Closed(_) | Content::Unclosed | Content::Absent => RulesStanding::Edited,
        };
        standings.push((file, standing));
    }
    Ok(standings)
}

/// Switches the Repository holding `cwd` Off or back On, and rewrites the Rules blocks of [`rules_places`] to match. A
/// Rules block the user edited is left as it is, and one whose file lost it is not written back.
pub(super) fn switch(registry: &Registry, cwd: &Path, off: bool) -> Result<SwitchReport, AgentError> {
    let _switching = registry
        .agent
        .lock()
        .expect("the agent mutex is never poisoned, no code panics while holding it");
    let topology = topology_in(cwd)?;
    registry.offs.set(&topology.git_common_dir, off)?;
    let mut reports = Vec::new();
    for (file, worktree) in rules_places(&registry.managed, &topology)? {
        if holds_rules(&file)? {
            // The Services are read again, from the Worktree of the file, as `agent install` would.
            reports.push(write_rules(registry, &worktree, file, off)?);
        }
    }
    Ok(SwitchReport { off, rules: reports })
}

/// Whether the Repository holding `cwd` is Off, where `cwd` is relative to the root of its Worktree (`None` when it cannot be placed), and the Services the
/// Worktree declares with the compose file it declares, which the Guard matches the command it blocks against and
/// names in its answer. A configuration that cannot be read declares none: the Guard still answers.
pub(super) fn guard(registry: &Registry, cwd: &Path) -> Result<Response, AgentError> {
    let topology = topology_in(cwd)?;
    let off = registry.offs.is_off(&topology.git_common_dir)?;
    let directory = topology::canonicalize(cwd)
        .ok()
        .and_then(|cwd| cwd.strip_prefix(&topology.worktree.path).map(Path::to_owned).ok());
    let (services, compose_file) = read_config(&topology.worktree.path)
        .map(|config| {
            let services = config
                .services
                .into_iter()
                .map(|(name, declared)| GuardService {
                    name,
                    run: declared.run,
                    compose: declared.compose,
                })
                .collect();
            (services, config.settings.compose_file)
        })
        .unwrap_or_default();
    Ok(Response::Guard {
        off,
        directory,
        root: topology.worktree.path,
        services,
        compose_file,
    })
}

/// The instruction file to write: the one asked for, or the default one.
fn instruction_file(worktree: &Path, requested: Option<&Path>) -> PathBuf {
    requested.map_or_else(
        || {
            let existing = INSTRUCTION_FILES.iter().find(|name| worktree.join(name).is_file());
            worktree.join(existing.unwrap_or(&INSTRUCTION_FILES[0]))
        },
        Path::to_owned,
    )
}

/// `requested` with its symlinks resolved, which must sit inside the Worktree.
pub(super) fn contained(worktree: &Path, requested: &Path) -> Result<PathBuf, AgentError> {
    let outside = || AgentError::OutsideWorktree {
        file: requested.to_owned(),
        worktree: worktree.to_owned(),
    };
    // The part of the path that does not exist yet is added back to the part that does. A `..` in it is refused, since
    // it could climb out of the Worktree after the check.
    let mut existing = requested;
    let mut missing = Vec::new();
    while !existing.exists() {
        missing.push(existing.file_name().ok_or_else(outside)?);
        existing = existing.parent().ok_or_else(outside)?;
    }
    // Through symlinks, so that a link pointing out of the Worktree is refused, and one pointing inside is written
    // through instead of being replaced by a regular file.
    let mut resolved = existing.canonicalize().map_err(|source| AgentError::Resolve {
        path: existing.to_owned(),
        source,
    })?;
    resolved.extend(missing.iter().rev());
    if resolved.starts_with(worktree) && !resolved.is_dir() {
        Ok(resolved)
    } else {
        Err(outside())
    }
}

/// The Repository and the Worktree holding `cwd`, which must be in a git Repository.
pub(super) fn topology_in(cwd: &Path) -> Result<Topology, AgentError> {
    let cwd = topology::canonicalize(cwd)?;
    topology::resolve(&cwd)?.ok_or(AgentError::Topology(TopologyError::NotARepository { dir: cwd }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn the_services_are_placed_in_the_order_the_versioned_file_declares_them() {
        let declared = versioned_services(
            "[services.web]\nrun = 'y'\n[services.dev]\ncovers = ['web', 'api']\n[services.api]\nrun = 'x'\n\
             [services.web.health]\npath = '/'\n[settings]\nservices.zeta.run = 'z'\n",
        );

        assert_eq!(
            declared,
            vec![
                ("web".to_owned(), None),
                ("dev".to_owned(), Some(names(&["web", "api"]))),
                ("api".to_owned(), None),
            ]
        );
    }

    #[test]
    fn the_steering_lines_open_with_the_rule_not_to_start_a_dev_server() {
        let services = "- The services of this repository: `web`.";
        let lines = steering_lines(services);

        assert!(
            lines[0].starts_with("Dev servers, queue workers and containers"),
            "{lines:?}"
        );
        assert!(lines[1].starts_with("- Never start a dev server"), "{lines:?}");
        assert_eq!(lines[2], "- The services of this repository: `web`.");
        assert!(
            lines.iter().all(|line| !line.is_empty() && !line.starts_with('#')),
            "{lines:?}"
        );
        // The opening sentence and every rule, none lost in the reordering.
        let bullets = rules::lines(false, Some(services))
            .iter()
            .filter(|line| line.starts_with("- "))
            .count();
        assert_eq!(lines.len(), bullets + 1);
    }

    #[test]
    fn a_versioned_file_that_cannot_be_parsed_declares_no_service() {
        assert_eq!(versioned_services("[services.web"), Vec::new());
    }
}
