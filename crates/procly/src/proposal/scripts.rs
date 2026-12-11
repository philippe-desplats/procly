//! The Services proposed from the `dev` scripts of the `package.json` files of a Worktree.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::cover::{self, Member};
use super::group::{self, Narrowed};
use super::{Proposal, ProposalError, ServiceEntry, service_name, turbo};
use crate::config::{TLS_PORT_NAME, VERSIONED_FILE};
use crate::{ansi, ports, topology};

/// The JavaScript package manager a Worktree installs with, which runs its scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Manager {
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl Manager {
    /// Read from the lockfile the Worktree holds, `npm` when it holds none.
    fn of(worktree: &Path) -> Self {
        Self::locked(worktree).unwrap_or(Self::Npm)
    }

    /// Read from the lockfile `dir` holds, `None` when it holds none.
    fn locked(dir: &Path) -> Option<Self> {
        [
            ("pnpm-lock.yaml", Self::Pnpm),
            ("bun.lock", Self::Bun),
            ("bun.lockb", Self::Bun),
            ("yarn.lock", Self::Yarn),
        ]
        .into_iter()
        .find(|(lockfile, _)| dir.join(lockfile).exists())
        .map(|(_, manager)| manager)
    }

    /// The command that runs the script `script`.
    fn run(self, script: &str) -> String {
        let program = match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        };
        format!("{program} run {script}")
    }
}

/// The manifest of a package.
const PACKAGE_JSON: &str = "package.json";

/// Reads the `package.json` in `dir`, `None` when there is none.
fn read_package(dir: &Path) -> Result<Option<Value>, ProposalError> {
    let path = dir.join(PACKAGE_JSON);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ProposalError::Read { path, source }),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|source| ProposalError::Json { path, source })
}

/// A package of the Worktree with a `dev` script, which becomes a Service.
#[derive(Debug)]
struct Package {
    /// Where the package sits, relative to the root of the Worktree. Empty for the root itself.
    dir: PathBuf,
    name: String,
    /// The `name` of its `package.json`, the directory name when it has none, which a filter selects the package by.
    manifest_name: String,
    /// The `dev` script of the package.
    script: String,
}

impl Package {
    /// Reads the package in `dir`, `None` when it has no `dev` script.
    fn read(worktree: &Path, dir: PathBuf) -> Result<Option<Self>, ProposalError> {
        let Some(package) = read_package(&worktree.join(&dir))? else {
            return Ok(None);
        };
        let Some(script) = package.pointer("/scripts/dev").and_then(Value::as_str) else {
            return Ok(None);
        };
        let fallback = dir
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let name = package.get("name").and_then(Value::as_str).unwrap_or(&fallback);
        Ok(Some(Self {
            name: service_name(name, &service_name(&fallback, "service")),
            manifest_name: name.to_owned(),
            script: script.to_owned(),
            dir,
        }))
    }

    /// The Service that runs the `dev` script from the root of the Worktree. When the script names a port, the Service
    /// declares it and runs the script itself with that port replaced by its placeholder, since the package manager
    /// would run the script with the literal port.
    fn service(&self, manager: Manager) -> ServiceEntry {
        let (run, ports) = match bind_port(&self.script) {
            Some((port, script)) => (
                self.in_dir(&format!("{} && {script}", self.bins())),
                BTreeMap::from([(port_name(&self.script).to_owned(), port)]),
            ),
            None => (self.in_dir(&manager.run("dev")), BTreeMap::new()),
        };
        ServiceEntry {
            ports,
            ..ServiceEntry::process(run)
        }
    }

    /// The path of `file` in the package, or of its directory with no `file`, as a comment or a note prints it:
    /// relative to the root of the Worktree, and on a single line since a directory name may hold a line break.
    fn display_path(&self, file: Option<&str>) -> String {
        let path = file.map_or_else(|| self.dir.clone(), |file| self.dir.join(file));
        ansi::single_line(&path.display().to_string())
    }

    /// `command` run from the directory of the package.
    fn in_dir(&self, command: &str) -> String {
        if self.dir.as_os_str().is_empty() {
            return command.to_owned();
        }
        format!("cd {} && {command}", shell_word(&self.dir.to_string_lossy()))
    }

    /// Puts the binaries of the package and of the root of the Worktree on the `PATH`, where a package manager would.
    fn bins(&self) -> String {
        let depth = self.dir.components().count();
        let root = if depth == 0 {
            String::new()
        } else {
            format!(":$PWD/{}node_modules/.bin", "../".repeat(depth))
        };
        format!("export PATH=\"$PWD/node_modules/.bin{root}:$PATH\"")
    }
}

/// The Port name of the port a dev script names, unless the script serves HTTPS.
const PORT_NAME: &str = "http";
/// The flags with which a dev server serves HTTPS, such as `next dev --experimental-https` and `vite --https`.
const HTTPS_FLAGS: [&str; 2] = ["--experimental-https", "--https"];

/// The Port name of the port `script` names: `https` when the script passes one of [`HTTPS_FLAGS`], so that every
/// surface reaches the port over HTTPS and the Group reads `PORT_<SERVICE>_HTTPS`, else `http`. A certificate path is
/// not read as a sign of HTTPS.
fn port_name(script: &str) -> &'static str {
    if script.split_whitespace().any(|word| HTTPS_FLAGS.contains(&word)) {
        TLS_PORT_NAME
    } else {
        PORT_NAME
    }
}
/// The lowest port taken for a dev server's, so that a small number after `-p` is not read as one.
const LOWEST_PORT: u16 = 1024;

/// The ports a dev script writes, in `--port N`, `--port=N`, `-p N` or `PORT=N`, each with where it is written.
fn script_ports(script: &str) -> Vec<(Range<usize>, u16)> {
    let mut tokens = Vec::new();
    let mut start = None;
    for (offset, c) in script.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(from)) => {
                tokens.push((from, &script[from..offset]));
                start = None;
            }
            (false, None) => start = Some(offset),
            _ => {}
        }
    }
    if let Some(from) = start {
        tokens.push((from, &script[from..]));
    }

    let mut found: Vec<(Range<usize>, u16)> = Vec::new();
    for (index, &(from, token)) in tokens.iter().enumerate() {
        let value = if matches!(token, "--port" | "-p") {
            tokens.get(index + 1).copied()
        } else {
            ["--port=", "PORT="]
                .iter()
                .find_map(|prefix| token.strip_prefix(prefix).map(|rest| (from + prefix.len(), rest)))
        };
        if let Some(port) = value.and_then(|(at, text)| port_in(at, text)) {
            found.push(port);
        }
    }
    found
}

/// The port a dev script hardcodes, see [`script_ports`], and the script with it replaced by the placeholder of the Port
/// name. `None` when the script names no port, or names several, since one Port name cannot stand for both.
fn bind_port(script: &str) -> Option<(u16, String)> {
    let found = script_ports(script);
    let (_, port) = found.first()?;
    let port = *port;
    if found.iter().any(|(_, other)| *other != port) {
        return None;
    }
    let mut replaced = script.to_owned();
    for (range, _) in found.into_iter().rev() {
        replaced.replace_range(range, &format!("{{ports.{}}}", port_name(script)));
    }
    Some((port, replaced))
}

/// The port that `text`, found at byte `at` of a script, holds between optional quotes, and where.
fn port_in(at: usize, text: &str) -> Option<(Range<usize>, u16)> {
    let quotes = ['"', '\''];
    let unquoted = text.trim_start_matches(quotes);
    let digits = unquoted.trim_end_matches(quotes);
    let port: u16 = digits.parse().ok().filter(|port| *port >= LOWEST_PORT)?;
    let from = at + (text.len() - unquoted.len());
    Some((from..from + digits.len(), port))
}

/// `text` as one word of a shell command.
pub(super) fn shell_word(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./@%+=:,-".contains(c))
    {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The workspace patterns of the Worktree: the `workspaces` of its root `package.json`, as a list or as a table with
/// `packages`, then the `packages` of its `pnpm-workspace.yaml`.
fn workspace_patterns(worktree: &Path, root: &Value) -> Result<Vec<String>, ProposalError> {
    let strings = |value: Option<&Value>| -> Vec<String> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|pattern| pattern.as_str().map(str::to_owned))
            .collect()
    };
    let workspaces = root.get("workspaces");
    let mut patterns = strings(
        workspaces
            .filter(|value| value.is_array())
            .or(workspaces.and_then(|value| value.get("packages"))),
    );

    let path = worktree.join("pnpm-workspace.yaml");
    match fs::read_to_string(&path) {
        Ok(text) => {
            let yaml: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(&text).map_err(|source| ProposalError::Yaml { path, source })?;
            patterns.extend(
                yaml.get("packages")
                    .and_then(serde_yaml_ng::Value::as_sequence)
                    .into_iter()
                    .flatten()
                    .filter_map(|pattern| pattern.as_str().map(str::to_owned)),
            );
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(ProposalError::Read { path, source }),
    }
    Ok(patterns)
}

/// The directories, relative to the root of the Worktree, that a workspace pattern names. A segment is a directory
/// name, `*` for any directory or `**` for any depth of them.
fn expand(worktree: &Path, pattern: &str) -> Result<Vec<PathBuf>, ProposalError> {
    let mut dirs = vec![PathBuf::new()];
    for segment in pattern
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
    {
        let mut next = Vec::new();
        for dir in dirs {
            if segment == "**" {
                next.push(dir.clone());
                descendants(worktree, &dir, &mut next, 0)?;
            } else if segment == "*" {
                next.extend(subdirectories(worktree, &dir)?);
            } else if !segment.contains('*') && worktree.join(&dir).join(segment).is_dir() {
                next.push(dir.join(segment));
            }
        }
        dirs = next;
    }
    Ok(dirs)
}

/// How deep `**` looks, so that a symlink loop ends.
const MAX_DEPTH: usize = 8;

/// Adds to `found` every directory below `dir`, at any depth, in name order.
fn descendants(worktree: &Path, dir: &Path, found: &mut Vec<PathBuf>, depth: usize) -> Result<(), ProposalError> {
    if depth == MAX_DEPTH {
        return Ok(());
    }
    for child in subdirectories(worktree, dir)? {
        found.push(child.clone());
        descendants(worktree, &child, found, depth + 1)?;
    }
    Ok(())
}

/// The directories inside `dir`, hidden ones and `node_modules` left out, in name order.
fn subdirectories(worktree: &Path, dir: &Path) -> Result<Vec<PathBuf>, ProposalError> {
    let path = worktree.join(dir);
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(ProposalError::Read { path, source }),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ProposalError::Read {
            path: path.clone(),
            source,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && name != "node_modules" && entry.path().is_dir() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names.into_iter().map(|name| dir.join(name)).collect())
}

/// The packages of the workspaces the Worktree declares that have a `dev` script, in the order of their directories.
fn workspace_packages(worktree: &Path, root: &Value) -> Result<Vec<Package>, ProposalError> {
    let mut included = BTreeSet::new();
    let mut excluded = BTreeSet::new();
    for pattern in workspace_patterns(worktree, root)? {
        match pattern.strip_prefix('!') {
            Some(pattern) => excluded.extend(expand(worktree, pattern)?),
            None => included.extend(expand(worktree, &pattern)?),
        }
    }
    let mut packages = Vec::new();
    for dir in included.difference(&excluded).filter(|dir| !dir.as_os_str().is_empty()) {
        packages.extend(Package::read(worktree, dir.clone())?);
    }
    Ok(packages)
}

/// The packages with a `dev` script whose `package.json` git tracks below the root of the Worktree, in the order of
/// their directories.
fn tracked_packages(worktree: &Path) -> Result<Vec<Package>, ProposalError> {
    let manifests =
        topology::tracked(worktree, &format!("*{PACKAGE_JSON}")).map_err(|source| ProposalError::Tracked {
            dir: worktree.to_owned(),
            source,
        })?;
    let mut packages = Vec::new();
    for manifest in manifests {
        if manifest.file_name() != Some(OsStr::new(PACKAGE_JSON)) {
            continue;
        }
        let Some(dir) = manifest.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
            continue;
        };
        packages.extend(Package::read(worktree, dir.to_owned())?);
    }
    packages.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(packages)
}

/// Adds the Service of `package` to the proposal and returns its name. When its script writes no port, the Service
/// declares the `PORT` of the `.env.example` of its package, with a comment that names that file. A Service left with no
/// port gets a note.
fn add_package(
    worktree: &Path,
    package: &Package,
    manager: Manager,
    proposal: &mut Proposal,
) -> Result<String, ProposalError> {
    let file = package.display_path(Some(ENV_EXAMPLE));
    let written = !script_ports(&package.script).is_empty();
    let example = if written {
        None
    } else {
        example_port(worktree, &package.dir)?
    };
    let mut service = package.service(manager);
    if let Some(port) = example {
        service.ports.insert(PORT_NAME.to_owned(), port);
    }
    let declared = service.ports.values().next().copied();
    let name = proposal.add(&package.name, service);
    if let Some(port) = example {
        proposal
            .comments
            .insert(name.clone(), format!("port {port} read from {file}"));
    }
    if let Some(port) = declared {
        let read_from = if written {
            package.display_path(Some(PACKAGE_JSON))
        } else {
            file
        };
        proposal
            .package_ports
            .entry(port)
            .or_default()
            .insert(name.clone(), read_from);
    } else {
        let why = if written {
            "its dev script writes several different ones, so none is taken".to_owned()
        } else {
            format!("none was found in its dev script nor in {file}")
        };
        proposal.notes.push(format!(
            "the Service {name} has no port: {why}, declare one if the Service listens."
        ));
    }
    Ok(name)
}

/// Adds one Service per package with a `dev` script below the root of a Worktree that has no root `package.json`, each
/// run through the package manager of its own lockfile, else of the root's. Run from the directory `from` of such a
/// package, init proposes that package alone.
fn propose_nested(worktree: &Path, from: &Path, proposal: &mut Proposal) -> Result<(), ProposalError> {
    let root_manager = Manager::locked(worktree);
    // A package whose directory holds its own `procly.toml` is a separate project, which that file declares.
    let (separate, mut packages): (Vec<Package>, Vec<Package>) = tracked_packages(worktree)?
        .into_iter()
        .partition(|package| worktree.join(&package.dir).join(VERSIONED_FILE).exists());
    let from = from.strip_prefix(worktree).unwrap_or(Path::new(""));
    if let Some(at) = packages.iter().position(|package| package.dir == from) {
        packages = vec![packages.swap_remove(at)];
    } else {
        proposal.notes.extend(separate.iter().map(|package| {
            let manifest = package.display_path(Some(PACKAGE_JSON));
            let dir = package.display_path(None);
            format!(
                "{manifest} has a dev script, but {dir} holds its own {VERSIONED_FILE}, so it is a separate project \
                 and is not proposed."
            )
        }));
    }
    for package in packages {
        let manager = Manager::locked(&worktree.join(&package.dir))
            .or(root_manager)
            .unwrap_or(Manager::Npm);
        add_package(worktree, &package, manager, proposal)?;
    }
    Ok(())
}

/// Adds the Services the `dev` scripts of the Worktree rooted at `worktree` call for: one per workspace package with
/// a `dev` script, and a Group for the `dev` script of the root that covers them, or, without workspaces, one for the
/// root package. A Worktree with no root `package.json` gets one per package below its root instead, see
/// [`propose_nested`]. Then names the Services that declare the same port, see [`note_shared_ports`]. Tells whether the
/// Worktree has a root `package.json`.
pub(super) fn propose(worktree: &Path, from: &Path, proposal: &mut Proposal) -> Result<bool, ProposalError> {
    let root = read_package(worktree)?;
    match &root {
        Some(root) => propose_root(worktree, root, proposal)?,
        None => propose_nested(worktree, from, proposal)?,
    }
    note_shared_ports(proposal);
    Ok(root.is_some())
}

/// Says which package Services declare the same port, which the Main worktree cannot bind twice: one note per such port,
/// also written as a comment above the first of its Services.
fn note_shared_ports(proposal: &mut Proposal) {
    for (port, services) in &proposal.package_ports {
        let names: Vec<&str> = services.keys().map(String::as_str).collect();
        let Some((last, others @ [first, ..])) = names.split_last() else {
            continue;
        };
        let quantifier = if others.len() == 1 { "both" } else { "all" };
        let files: Vec<&str> = services.values().map(String::as_str).collect();
        let line = format!(
            "{} and {last} {quantifier} declare port {port} ({}), the Main worktree can bind it only once",
            others.join(", "),
            files.join(", ")
        );
        let comment = proposal.comments.entry((*first).to_owned()).or_default();
        if !comment.is_empty() {
            comment.push('\n');
        }
        comment.push_str(&line);
        proposal.notes.push(line);
    }
}

/// Adds the Services the root `package.json` `root` of the Worktree and its workspaces call for, see [`propose`].
fn propose_root(worktree: &Path, root: &Value, proposal: &mut Proposal) -> Result<(), ProposalError> {
    let manager = Manager::of(worktree);
    let packages = workspace_packages(worktree, root)?;
    let root_package = Package::read(worktree, PathBuf::new())?;
    if packages.is_empty() {
        if let Some(package) = root_package {
            add_package(worktree, &package, manager, proposal)?;
        }
        return Ok(());
    }
    let members: Vec<Member> = packages
        .iter()
        .map(|package| {
            Ok(Member {
                service: add_package(worktree, package, manager, proposal)?,
                dir: package.dir.clone(),
                package: package.manifest_name.clone(),
            })
        })
        .collect::<Result<_, ProposalError>>()?;
    if let Some(root_package) = root_package {
        let mut covers: Vec<String> = members.iter().map(|member| member.service.clone()).collect();
        covers.sort();
        // The Group runs the root script as it is, unless it lists commands that were not recognised as dev servers.
        // Then it runs the ones that were, and covers the Services they start. The Services it covers get their ports
        // from their own Leases.
        // The command line the Group ends up running, which `run` only names for a whole root script.
        let mut group_command = root_package.script.clone();
        let run = match group::narrow(&root_package.script) {
            Narrowed::Whole => manager.run("dev"),
            Narrowed::Kept {
                run,
                commands,
                mut notes,
            } => {
                match cover::covered(&commands, &members) {
                    Ok(covered) => covers = covered,
                    Err(untied) => {
                        notes.extend(untied);
                        proposal.notes.extend(notes);
                        return Ok(());
                    }
                }
                proposal.notes.extend(notes);
                group_command.clone_from(&run);
                run
            }
            Narrowed::Nothing { notes } => {
                proposal.notes.extend(notes);
                return Ok(());
            }
        };
        let fixed = fixed_ports(worktree, &packages, &members, &covers)?;
        let variables: Vec<String> = covers
            .iter()
            .flat_map(|service| {
                let declared = proposal
                    .services
                    .get(service)
                    .into_iter()
                    .flat_map(|entry| entry.ports.keys());
                declared.map(move |port_name| ports::covered_variable(service, port_name))
            })
            .collect();
        let group = proposal.add(
            "dev",
            ServiceEntry {
                covers: Some(covers),
                ..ServiceEntry::process(run)
            },
        );
        // The Leases of a secondary Worktree reach the covered Services only through these variables, a Group gets no
        // `PORT`.
        let warning = format!(
            "Group {group} isolates a secondary Worktree only when each Service it covers reads its port from \
             PORT_<SERVICE>_<NAME>, otherwise start the Services one by one"
        );
        let named: Vec<String> = fixed
            .iter()
            .map(|fixed| format!("{} has port {} written in {}", fixed.service, fixed.port, fixed.place))
            .collect();
        proposal.notes.push(if named.is_empty() {
            format!("the {warning}.")
        } else {
            format!("the {warning}, and {}.", named.join(", "))
        });
        let mut comment = format!("The {warning}.");
        if let Some(dropped) = turbo::dropped_ports(worktree, &group, &group_command, &variables) {
            proposal.notes.push(format!("the {dropped}"));
            comment = format!("{comment}\nThe {dropped}");
        }
        proposal.comments.insert(group, comment);
    }
    Ok(())
}

/// A port a Service a Group covers binds whatever the Lease, since it is written in a file of its package.
#[derive(Debug)]
struct FixedPort {
    service: String,
    port: u16,
    /// Where the port is written, as stderr names it, on a single line whatever the directory of the package is called.
    place: String,
}

/// The example of an Env file a package may hold, whose `PORT` key is the port the package reads when its own Env file,
/// which init never reads, copies it.
const ENV_EXAMPLE: &str = ".env.example";

/// The fixed ports of the `covers` among the `members` of the Worktree, in the order of their Service names: a port the
/// `dev` script of the package writes, or else a `PORT` key of its `.env.example`.
fn fixed_ports(
    worktree: &Path,
    packages: &[Package],
    members: &[Member],
    covers: &[String],
) -> Result<Vec<FixedPort>, ProposalError> {
    let mut fixed = Vec::new();
    for (package, member) in packages.iter().zip(members) {
        if !covers.contains(&member.service) {
            continue;
        }
        let found = match bind_port(&package.script) {
            Some((port, _)) => {
                let manifest = package.display_path(Some(PACKAGE_JSON));
                Some((port, format!("the dev script of {manifest}")))
            }
            None => example_port(worktree, &package.dir)?.map(|port| (port, package.display_path(Some(ENV_EXAMPLE)))),
        };
        if let Some((port, place)) = found {
            fixed.push(FixedPort {
                service: member.service.clone(),
                port,
                place,
            });
        }
    }
    fixed.sort_by(|a, b| a.service.cmp(&b.service));
    Ok(fixed)
}

/// The `PORT` the `.env.example` of the package in `dir` sets, `None` when it has no such file or no such key. Several
/// assignments leave the last one that is a port number, as a dotenv loader keeps the last assignment of a key.
fn example_port(worktree: &Path, dir: &Path) -> Result<Option<u16>, ProposalError> {
    let path = worktree.join(dir).join(ENV_EXAMPLE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(ProposalError::Read { path, source }),
    };
    // A comment in another encoding than UTF-8 hides no `PORT`.
    Ok(String::from_utf8_lossy(&bytes).lines().rev().find_map(port_assignment))
}

/// The port a line of an Env file assigns to `PORT`, as in `PORT=3000`, `export PORT="3000"` or `PORT = 3000`.
fn port_assignment(line: &str) -> Option<u16> {
    let line = line.trim();
    let line = line.strip_prefix("export ").unwrap_or(line);
    let (key, value) = line.split_once('=')?;
    if key.trim() != "PORT" {
        return None;
    }
    let quotes = ['"', '\''];
    let value = value.split('#').next().unwrap_or_default().trim();
    value.trim_matches(quotes).parse().ok().filter(|port| *port > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound(script: &str) -> Option<(u16, String)> {
        bind_port(script)
    }

    #[test]
    fn a_port_after_a_flag_or_an_assignment_is_replaced_by_the_placeholder() {
        for (script, port, replaced) in [
            ("next dev --port 3001", 3001, "next dev --port {ports.http}"),
            ("vite --port=5173 --host", 5173, "vite --port={ports.http} --host"),
            ("serve -p 4000 .", 4000, "serve -p {ports.http} ."),
            ("PORT=3333 node server.js", 3333, "PORT={ports.http} node server.js"),
            (
                "cross-env PORT=\"1080\" mailer",
                1080,
                "cross-env PORT=\"{ports.http}\" mailer",
            ),
            (
                "a --port 3000 && b --port 3000",
                3000,
                "a --port {ports.http} && b --port {ports.http}",
            ),
        ] {
            assert_eq!(bound(script), Some((port, replaced.to_owned())), "{script}");
        }
    }

    #[test]
    fn a_script_serving_https_names_its_port_https_and_nothing_else_does() {
        for (script, replaced) in [
            (
                "next dev --experimental-https --port 3001",
                "next dev --experimental-https --port {ports.https}",
            ),
            ("vite --https --port=5173", "vite --https --port={ports.https}"),
            (
                "next dev --port 3001 --experimental-https-key ./key.pem",
                "next dev --port {ports.http} --experimental-https-key ./key.pem",
            ),
            (
                "node ace serve --port 3333 --cert ./https/cert.pem",
                "node ace serve --port {ports.http} --cert ./https/cert.pem",
            ),
        ] {
            assert_eq!(
                bound(script).map(|(_, script)| script).as_deref(),
                Some(replaced),
                "{script}"
            );
        }
    }

    #[test]
    fn a_script_without_exactly_one_port_above_the_lowest_is_left_alone() {
        for script in [
            "node server.js",
            "a --port 3000 & b --port 3001",
            "jest -p 2",
            "tsc -p tsconfig.json",
            "next dev --port",
            "serve --port 3000;",
            "NODE_PORT=3000 node server.js",
            "vite --port 70000",
        ] {
            assert_eq!(bound(script), None, "{script}");
        }
    }

    #[test]
    fn a_directory_is_one_shell_word() {
        assert_eq!(shell_word("apps/web"), "apps/web");
        assert_eq!(shell_word("apps/my app"), "'apps/my app'");
        assert_eq!(shell_word("apps/it's"), "'apps/it'\\''s'");
    }

    #[test]
    fn the_binaries_of_the_package_and_of_the_root_are_put_on_the_path() {
        let package = |dir: &str| Package {
            dir: PathBuf::from(dir),
            name: "x".to_owned(),
            manifest_name: "x".to_owned(),
            script: String::new(),
        };
        assert_eq!(package("").bins(), "export PATH=\"$PWD/node_modules/.bin:$PATH\"");
        assert_eq!(
            package("apps/web").bins(),
            "export PATH=\"$PWD/node_modules/.bin:$PWD/../../node_modules/.bin:$PATH\""
        );
    }

    #[test]
    fn the_package_manager_is_read_from_the_lockfile() {
        let worktree = tempfile::tempdir().unwrap();
        assert_eq!(Manager::of(worktree.path()), Manager::Npm);
        for (lockfile, manager) in [
            ("yarn.lock", Manager::Yarn),
            ("bun.lockb", Manager::Bun),
            ("bun.lock", Manager::Bun),
            ("pnpm-lock.yaml", Manager::Pnpm),
        ] {
            fs::write(worktree.path().join(lockfile), "").unwrap();
            assert_eq!(Manager::of(worktree.path()), manager, "{lockfile}");
        }
    }

    #[test]
    fn a_workspace_pattern_names_directories_by_name_or_with_a_star() {
        let worktree = tempfile::tempdir().unwrap();
        for dir in ["apps/web", "apps/api", "apps/.hidden", "apps/node_modules", "tools/cli"] {
            fs::create_dir_all(worktree.path().join(dir)).unwrap();
        }
        let dirs = |pattern: &str| expand(worktree.path(), pattern).unwrap();
        assert_eq!(dirs("apps/*"), [PathBuf::from("apps/api"), PathBuf::from("apps/web")]);
        assert_eq!(dirs("./tools/cli/"), [PathBuf::from("tools/cli")]);
        assert_eq!(dirs("*/web"), [PathBuf::from("apps/web")]);
        assert_eq!(dirs("missing/*"), Vec::<PathBuf>::new());
        assert_eq!(
            dirs("apps/w*"),
            Vec::<PathBuf>::new(),
            "only whole-segment stars are read"
        );
    }

    #[test]
    fn the_port_an_env_line_assigns_is_read_from_the_forms_dotenv_files_use() {
        for (line, port) in [
            ("PORT=3000", Some(3000)),
            ("  export PORT=\"3001\"", Some(3001)),
            ("PORT = '3002' # the web package", Some(3002)),
            ("API_PORT=3003", None),
            ("# PORT=3004", None),
            ("PORT=", None),
            ("PORT=${WEB_PORT}", None),
            ("PORT=0", None),
        ] {
            assert_eq!(port_assignment(line), port, "{line}");
        }
    }
}
