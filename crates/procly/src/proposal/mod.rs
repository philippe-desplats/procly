//! `procly init`: a `procly.toml` proposed from the package scripts and the compose file of a Worktree.
//!
//! The proposal is a starting point to review, not a guess to trust: it declares only what the Worktree states, and
//! leaves out what it would have to invent, such as the port of a dev server that its package states nowhere.

mod compose;
mod cover;
mod group;
mod scripts;
mod turbo;

pub(crate) use compose::bundled_driver;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::topology::TopologyError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProposalError {
    #[error("cannot read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid JSON in {path}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid YAML in {path}")]
    Yaml {
        path: PathBuf,
        #[source]
        source: serde_yaml_ng::Error,
    },
    #[error("{path} has no `services` table of compose services")]
    NoComposeServices { path: PathBuf },
    #[error("{dir} has no dev script in a package.json and no compose file, so there is nothing to propose")]
    Nothing { dir: PathBuf },
    #[error(
        "{dir} has no package.json with a dev script at its root nor among the files git tracks, and no compose file, \
         so there is nothing to propose"
    )]
    NothingTracked { dir: PathBuf },
    #[error("cannot list the package.json files git tracks in {dir}")]
    Tracked {
        dir: PathBuf,
        #[source]
        source: TopologyError,
    },
}

/// One `[services.<name>]` table of the proposal. The fields are written in the order they are declared here, the keys
/// before the tables.
#[derive(Debug, Default, Serialize)]
struct ServiceEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    covers: Option<Vec<String>>,
    /// The Driver that gives each Worktree its own Logical resources, a Compose service without one runs Shared.
    #[serde(skip_serializing_if = "Option::is_none")]
    driver: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<HealthEntry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    ports: BTreeMap<String, u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    resources: BTreeMap<String, ResourceEntry>,
}

/// The `health` table of a Service that declares several Port names.
#[derive(Debug, Serialize)]
struct HealthEntry {
    /// The Port name the health check probes.
    port: String,
}

/// One Logical resource of a Compose service.
#[derive(Debug, Serialize)]
struct ResourceEntry {
    /// The name in the Main worktree, unset for a Driver that numbers its resources.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl ServiceEntry {
    /// A Process service that runs `run`.
    fn process(run: String) -> Self {
        Self {
            run: Some(run),
            ..Self::default()
        }
    }
}

/// The Services proposed so far, by name.
#[derive(Debug, Default, Serialize)]
struct Proposal {
    services: BTreeMap<String, ServiceEntry>,
    /// What the proposal tells the user on the way, a choice it made that deserves a second look.
    #[serde(skip)]
    notes: Vec<String>,
    /// A comment written right above the table of a Service, by the name of the Service.
    #[serde(skip)]
    comments: BTreeMap<String, String>,
    /// The ports the package Services declare, each with the names of those Services and the file each read it from.
    #[serde(skip)]
    package_ports: BTreeMap<u16, BTreeMap<String, String>>,
}

impl Proposal {
    /// Adds a Service under a name based on `base` that no other Service of the proposal has, and returns it.
    fn add(&mut self, base: &str, entry: ServiceEntry) -> String {
        self.add_with(base, |_| entry)
    }

    /// Adds the Service `entry` builds once it knows its name, which its own templates may need.
    fn add_with(&mut self, base: &str, entry: impl FnOnce(&str) -> ServiceEntry) -> String {
        let taken: BTreeSet<&String> = self.services.keys().collect();
        let name = unique(&taken, base);
        let entry = entry(&name);
        self.services.insert(name.clone(), entry);
        name
    }
}

/// `base`, or `base-2`, `base-3` and so on when the name is taken.
fn unique(taken: &BTreeSet<&String>, base: &str) -> String {
    if !taken.contains(&base.to_owned()) {
        return base.to_owned();
    }
    (2..=u32::MAX)
        .map(|n| format!("{base}-{n}"))
        .find(|candidate| !taken.contains(candidate))
        .expect("a proposal holds far fewer Services than there are numbers to try")
}

/// A Service name made of what a package or compose name holds that a placeholder can carry: lowercase letters,
/// digits, hyphens and underscores.
fn service_name(raw: &str, fallback: &str) -> String {
    let name: String = raw
        .rsplit('/')
        .next()
        .unwrap_or(raw)
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    if name.is_empty() {
        fallback.to_owned()
    } else {
        name.to_owned()
    }
}

/// `text` on a single line, each control character a space, so that a name read from the Worktree, which may hold a
/// line break, does not end the TOML comment or the line of stderr it is written in.
pub(crate) fn single_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// A `procly.toml` proposed, and what the proposal tells the user about it.
#[derive(Debug)]
pub(crate) struct Proposed {
    pub(crate) toml: String,
    /// The choices the proposal made that deserve a second look, one sentence each.
    pub(crate) notes: Vec<String>,
}

/// The `procly.toml` proposed for the Worktree rooted at `worktree`, when init runs from the directory `from`, in the
/// Repository called `repository`, which names what the Worktree does not.
pub(crate) fn propose(worktree: &Path, from: &Path, repository: &str) -> Result<Proposed, ProposalError> {
    let mut proposal = Proposal::default();
    let has_root = scripts::propose(worktree, from, &mut proposal)?;
    compose::propose(worktree, repository, &mut proposal)?;
    if proposal.services.is_empty() {
        let dir = worktree.to_owned();
        return Err(if has_root {
            ProposalError::Nothing { dir }
        } else {
            ProposalError::NothingTracked { dir }
        });
    }
    let body = toml::to_string(&proposal).expect("a proposal holds only strings, numbers and tables, which serialize");
    let body = with_comments(&body, &proposal.comments);
    Ok(Proposed {
        toml: format!(
            "# Proposed by `procly init`. Review it before you commit it, `procly up` starts what it declares.\n\n{body}"
        ),
        notes: proposal.notes,
    })
}

/// `body` with each comment of `comments` written right above the table of its Service, one comment line per line of
/// its text, each control character left in a line a space. A Service name of a proposal is a bare TOML key, so its
/// table is written `[services.<name>]`.
fn with_comments(body: &str, comments: &BTreeMap<String, String>) -> String {
    let mut text = String::with_capacity(body.len());
    for line in body.split_inclusive('\n') {
        let comment = line
            .trim_end()
            .strip_prefix("[services.")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|name| comments.get(name));
        for comment in comment.into_iter().flat_map(|comment| comment.lines()) {
            text.push_str("# ");
            text.push_str(&single_line(comment));
            text.push('\n');
        }
        text.push_str(line);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_is_written_above_the_table_of_its_service_only() {
        let body = "[services.api]\nrun = \"a\"\n\n[services.dev]\nrun = \"b\"\n\n[services.dev.env]\nX = \"1\"\n";
        let comments = BTreeMap::from([("dev".to_owned(), "the Group".to_owned())]);
        assert_eq!(
            with_comments(body, &comments),
            "[services.api]\nrun = \"a\"\n\n# the Group\n[services.dev]\nrun = \"b\"\n\n[services.dev.env]\nX = \"1\"\n"
        );
    }

    #[test]
    fn a_control_character_of_a_comment_line_is_a_space() {
        let comments = BTreeMap::from([("dev".to_owned(), "one\rtwo\nthree\u{1b}four".to_owned())]);
        assert_eq!(
            with_comments("[services.dev]\n", &comments),
            "# one two\n# three four\n[services.dev]\n"
        );
    }

    #[test]
    fn a_service_name_drops_the_scope_and_keeps_what_a_placeholder_carries() {
        for (raw, name) in [
            ("@acme/web", "web"),
            ("My App", "my-app"),
            ("api_v2", "api_v2"),
            ("web.app", "web-app"),
            ("@acme/", "app"),
            ("---", "app"),
        ] {
            assert_eq!(service_name(raw, "app"), name, "{raw}");
        }
    }

    #[test]
    fn a_taken_name_is_numbered() {
        let mut proposal = Proposal::default();
        assert_eq!(proposal.add("web", ServiceEntry::default()), "web");
        assert_eq!(proposal.add("web", ServiceEntry::default()), "web-2");
        assert_eq!(proposal.add("web", ServiceEntry::default()), "web-3");
    }
}
