//! The Guard: the hook Procly registers in the configuration of a coding agent in a Worktree, a `PreToolUse` hook
//! of the Claude Code settings or of `.codex/hooks.json`, or a `beforeShellExecution` hook of `.cursor/hooks.json`.
//!
//! JSON holds no comments, so the Guard has no markers. It is the hook whose command is the `procly guard` of its
//! agent, and
//! the fingerprint of the group Procly wrote is recorded as for any Managed block, which tells a group Procly wrote
//! from one the user edited (ADR 0008).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::managed::{self, ManagedBlocks, ManagedError, Origin, Outcome, Removal};
use crate::protocol::Agent;

/// The command of the hook, which reads the tool call on its standard input.
pub(crate) const COMMAND: &str = "procly guard";
/// The name the fingerprint of the Guard is recorded under.
pub(super) const BLOCK: &str = "guard";

#[derive(Debug, thiserror::Error)]
pub(super) enum HookError {
    #[error(transparent)]
    Managed(#[from] ManagedError),
    #[error("cannot read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot parse {path}, fix or remove it")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("cannot add the Guard to {path}: {what}")]
    Shape { path: PathBuf, what: &'static str },
}

/// The hooks file of Codex in a Worktree, relative to its root.
pub(crate) const CODEX_HOOKS: &str = ".codex/hooks.json";
/// The hooks file of Cursor in a Worktree, relative to its root.
pub(crate) const CURSOR_HOOKS: &str = ".cursor/hooks.json";

/// The agent a settings or hooks file belongs to, told by its path: Cursor and Codex by the name of their hooks file,
/// Claude Code for any settings file.
pub(crate) fn agent_of(file: &Path) -> Agent {
    if file.ends_with(CURSOR_HOOKS) {
        Agent::Cursor
    } else if file.ends_with(CODEX_HOOKS) {
        Agent::Codex
    } else {
        Agent::Claude
    }
}

/// The command of the hook of `agent`, which reads the call of the agent on its standard input. Codex sends what
/// Claude Code sends and reads the same answer, so its Guard is the plain `procly guard`, which any release of Procly
/// answers. Cursor needs JSON on every answer, and a Procly too old to know `--agent` exits with 2, which Cursor reads
/// as a refusal, so its shell falls back on an allow when the command fails.
pub(crate) fn command(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude | Agent::Codex => COMMAND,
        Agent::Cursor => r#"procly guard --agent cursor || echo '{"permission":"allow"}'"#,
    }
}

/// The event of `hooks` the Guard of `agent` is registered under.
pub(crate) fn event(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude | Agent::Codex => "PreToolUse",
        Agent::Cursor => "beforeShellExecution",
    }
}

/// The entry Procly writes under the event: a group on the Bash tool for Claude Code and Codex, whose matcher Codex
/// reads as a regular expression, and a lone command for Cursor, whose hook sees every shell command.
fn entry(agent: Agent) -> Value {
    match agent {
        Agent::Claude => json!({
            "matcher": "Bash",
            "hooks": [{ "type": "command", "command": COMMAND }],
        }),
        Agent::Codex => json!({
            "matcher": "^Bash$",
            "hooks": [{ "type": "command", "command": command(agent) }],
        }),
        Agent::Cursor => json!({ "command": command(agent) }),
    }
}

/// Whether an entry under the event runs the Guard of `agent`.
fn is_guard(agent: Agent, entry: &Value) -> bool {
    match agent {
        Agent::Claude | Agent::Codex => entry["hooks"]
            .as_array()
            .is_some_and(|hooks| hooks.iter().any(|hook| hook["command"] == command(agent))),
        Agent::Cursor => entry["command"] == command(agent),
    }
}

/// Fails when the Guard of `agent` cannot be added to `settings`, the content of `file`: settings that are not an
/// object, `hooks` that is not an object, an event that is not an array, or a Cursor file of another version than 1,
/// the only one Procly knows.
fn check_shape(file: &Path, agent: Agent, settings: &Value) -> Result<(), HookError> {
    let shape = |what| HookError::Shape {
        path: file.to_owned(),
        what,
    };
    let object = settings
        .as_object()
        .ok_or_else(|| shape("the settings are not a JSON object"))?;
    if agent == Agent::Cursor && object.get("version").is_some_and(|version| *version != json!(1)) {
        return Err(shape("its version is not 1, the only one Procly knows"));
    }
    if let Some(hooks) = object.get("hooks") {
        let hooks = hooks.as_object().ok_or_else(|| shape("`hooks` is not an object"))?;
        if hooks.get(event(agent)).is_some_and(|groups| !groups.is_array()) {
            return Err(shape("the event of the Guard under `hooks` is not an array"));
        }
    }
    Ok(())
}

/// Fails when the Guard cannot be added to `file`, a file that is not JSON or not of the shape its agent reads.
/// Reads the file, writes nothing, so that an install checks every file before it writes any.
pub(super) fn check(file: &Path) -> Result<(), HookError> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(HookError::Read {
                path: file.to_owned(),
                source,
            });
        }
    };
    check_shape(file, agent_of(file), &parse_settings(file, &text)?)
}

/// Whether the text of `file` names the Guard of its agent, for a file that cannot be parsed.
pub(super) fn names_guard(file: &Path) -> bool {
    fs::read_to_string(file).is_ok_and(|text| text.contains(COMMAND))
}

/// Where the Guard of a settings file stands against what Procly recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    /// The settings hold the group Procly wrote, as it recorded it.
    Intact,
    /// The settings hold a group running `procly guard` that is not the one Procly recorded.
    Edited,
    /// Procly recorded a Guard in this file, and the settings no longer hold it.
    Missing,
    /// Procly never wrote a Guard in this file, and the settings hold none.
    Absent,
}

/// Where the Guard of the settings file `file` stands. Reads the file and the record, writes neither.
pub(super) fn standing(managed: &ManagedBlocks, file: &Path) -> Result<Standing, HookError> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(HookError::Read {
                path: file.to_owned(),
                source,
            });
        }
    };
    let settings = parse_settings(file, &text)?;
    let agent = agent_of(file);
    let found = settings["hooks"][event(agent)]
        .as_array()
        .and_then(|groups| groups.iter().find(|group| is_guard(agent, group)));
    let Some(found) = found else {
        let recorded = managed.files_holding(BLOCK)?.iter().any(|recorded| recorded == file);
        return Ok(if recorded { Standing::Missing } else { Standing::Absent });
    };
    let ours = managed.is_recorded(file, BLOCK, &compact(found))?
        || (*found == entry(agent) && !managed.departs_from_record(file, BLOCK, &compact(found))?);
    Ok(if ours { Standing::Intact } else { Standing::Edited })
}

/// Makes the settings file `file` register the Guard, creating the file and its directory when they are missing.
/// Everything else in the file is kept, and a Guard the user edited is left alone.
pub(super) fn install(managed: &ManagedBlocks, file: &Path) -> Result<Outcome, HookError> {
    let (text, existed) = match fs::read_to_string(file) {
        Ok(text) => (text, true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (String::new(), false),
        Err(source) => {
            return Err(HookError::Read {
                path: file.to_owned(),
                source,
            });
        }
    };
    let layout = Layout::of(&text);
    let mut settings = parse_settings(file, &text)?;
    let agent = agent_of(file);
    let shape = |what| HookError::Shape {
        path: file.to_owned(),
        what,
    };
    check_shape(file, agent, &settings)?;
    let object = settings
        .as_object_mut()
        .ok_or_else(|| shape("the settings are not a JSON object"))?;
    if agent == Agent::Cursor && !object.contains_key("version") {
        // Cursor reads a hooks file only with its version, which comes first as in the files Cursor writes.
        let mut versioned = Map::from_iter([("version".to_owned(), json!(1))]);
        versioned.append(object);
        *object = versioned;
    }
    let groups = object
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| shape("`hooks` is not an object"))?
        .entry(event(agent))
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| shape("the event of the Guard under `hooks` is not an array"))?;

    // The file is written again as a whole, so its text is kept to give it back to the byte.
    let mut origin = None;
    let outcome = match groups.iter().position(|group| is_guard(agent, group)) {
        None => {
            groups.push(entry(agent));
            origin = Some(Origin {
                existed,
                newline_added: false,
                blank_line_added: false,
                original: existed.then_some(text),
            });
            Outcome::Written
        }
        Some(at) if groups[at] == entry(agent) => Outcome::Unchanged,
        Some(at) if managed.is_recorded(file, BLOCK, &compact(&groups[at]))? => {
            groups[at] = entry(agent);
            Outcome::Written
        }
        Some(_) => Outcome::Edited,
    };
    if outcome == Outcome::Written {
        // `text` is moved into the origin when the Guard is new, so the layout is read before.
        managed::write_text(file, &layout.render(&settings))?;
        managed.record(file, BLOCK, &compact(&entry(agent)), origin)?;
    }
    Ok(outcome)
}

/// Takes the Guard out of the settings file `file` when Procly wrote it and nobody edited it. The hooks the user has
/// stay, and the keys that end up empty go, so that a file Procly created is deleted with it.
pub(super) fn remove(managed: &ManagedBlocks, file: &Path) -> Result<Removal, HookError> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Removal::Absent),
        Err(source) => {
            return Err(HookError::Read {
                path: file.to_owned(),
                source,
            });
        }
    };
    let Ok(mut settings) = serde_json::from_str::<Value>(&text) else {
        // A file that is no JSON cannot be told apart from an edited Guard once it names the command.
        return Ok(if text.contains(command(agent_of(file))) {
            Removal::Edited
        } else {
            Removal::Absent
        });
    };
    let agent = agent_of(file);
    let Some(groups) = settings
        .get_mut("hooks")
        .and_then(|hooks| hooks.get_mut(event(agent)))
        .and_then(Value::as_array_mut)
    else {
        return Ok(Removal::Absent);
    };
    let Some(at) = groups.iter().position(|group| is_guard(agent, group)) else {
        // The developer took the Guard out by hand, so its fingerprint describes nothing anymore.
        managed.forget_block(file, BLOCK)?;
        return Ok(Removal::Absent);
    };
    if groups[at] != entry(agent) && !managed.is_recorded(file, BLOCK, &compact(&groups[at]))? {
        return Ok(Removal::Edited);
    }
    groups.remove(at);
    let origin = managed.origin(file, BLOCK)?;
    // The version Procly gave a Cursor file that had none goes with the Guard. Without a record, it is unknown and
    // stays.
    let version_added = agent == Agent::Cursor
        && origin.as_ref().is_some_and(|origin| match origin.original.as_deref() {
            None => !origin.existed,
            Some(original) => parse_settings(file, original).is_ok_and(|parsed| parsed.get("version").is_none()),
        });
    if version_added && let Some(object) = settings.as_object_mut() {
        object.shift_remove("version");
    }
    // The file as the developer had it when nothing else changed in it, layout included, or else as the settings
    // are now without the Guard.
    let original = origin
        .as_ref()
        .and_then(|origin| origin.original.as_deref())
        .filter(|original| {
            let unchanged = |settings: &Value| parse_settings(file, original).is_ok_and(|parsed| parsed == *settings);
            let mut pruned = settings.clone();
            prune_empty_hooks(&mut pruned, agent);
            unchanged(&settings) || unchanged(&pruned)
        });
    let created = !origin.as_ref().is_some_and(|origin| origin.existed);
    prune_empty_hooks(&mut settings, agent);
    let deleted = created && settings.as_object().is_some_and(Map::is_empty);
    if deleted {
        fs::remove_file(file).map_err(|source| ManagedError::Remove {
            path: file.to_owned(),
            source,
        })?;
    } else if let Some(original) = original {
        managed::write_text(file, original)?;
    } else {
        managed::write_text(file, &Layout::of(&text).render(&settings))?;
    }
    managed.forget_block(file, BLOCK)?;
    Ok(Removal::Removed { deleted })
}

/// Removes the event of the Guard and `hooks` from the settings when the Guard was all they held.
fn prune_empty_hooks(settings: &mut Value, agent: Agent) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    if hooks
        .get(event(agent))
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        hooks.shift_remove(event(agent));
    }
    if hooks.is_empty() {
        settings
            .as_object_mut()
            .expect("the settings are an object, they held `hooks`")
            .shift_remove("hooks");
    }
}

/// The settings a file holds, an empty file being empty settings.
fn parse_settings(file: &Path, text: &str) -> Result<Value, HookError> {
    if text.trim().is_empty() {
        Ok(Value::Object(Map::new()))
    } else {
        serde_json::from_str(text).map_err(|source| HookError::Parse {
            path: file.to_owned(),
            source,
        })
    }
}

/// How a settings file lays itself out: the indentation of one nesting level and whether the text ends with a newline.
/// Writing the settings back in the layout they were read in keeps a tracked file's diff down to what Procly changed.
struct Layout {
    indent: String,
    newline: bool,
}

impl Layout {
    /// The layout of `text`: the leading whitespace of its first indented line (tabs or spaces, as many as it finds)
    /// and whether it ends with a newline. A file with no indented line, so empty or on one line, gets two spaces and
    /// a newline.
    fn of(text: &str) -> Self {
        let indent = text.lines().find_map(|line| {
            let first = line.chars().next().filter(|first| matches!(first, ' ' | '\t'))?;
            Some(line.chars().take_while(|&c| c == first).collect::<String>())
        });
        match indent {
            Some(indent) => Self {
                indent,
                newline: text.ends_with('\n'),
            },
            None => Self {
                indent: "  ".to_owned(),
                newline: true,
            },
        }
    }

    /// `settings` as pretty JSON in this layout.
    fn render(&self, settings: &Value) -> String {
        let mut bytes = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        settings
            .serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, formatter))
            .expect("a JSON value always serializes");
        let mut text = String::from_utf8(bytes).expect("JSON text is UTF-8");
        if self.newline {
            text.push('\n');
        }
        text
    }
}

fn compact(group: &Value) -> String {
    serde_json::to_string(group).expect("a JSON value always serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Value {
        entry(Agent::Claude)
    }

    fn fixture() -> (tempfile::TempDir, ManagedBlocks, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let blocks = ManagedBlocks::new(dir.path().join("managed-blocks.json"));
        let file = dir.path().join(".claude/settings.json");
        (dir, blocks, file)
    }

    fn settings(file: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
    }

    #[test]
    fn the_guard_of_cursor_is_a_versioned_shell_hook_and_leaves_with_the_file_procly_created() {
        let (dir, blocks, _) = fixture();
        let file = dir.path().join(CURSOR_HOOKS);

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);
        assert_eq!(
            settings(&file),
            json!({ "version": 1, "hooks": { "beforeShellExecution": [{ "command": command(Agent::Cursor) }] } })
        );
        assert_eq!(fs::read_to_string(&file).unwrap().find("\"version\""), Some(4));
        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Unchanged);
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Intact);

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: true });
        assert!(!file.exists());
    }

    #[test]
    fn the_guard_of_cursor_keeps_the_hooks_and_the_version_the_developer_has() {
        let (dir, blocks, _) = fixture();
        let file = dir.path().join(CURSOR_HOOKS);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let own = r#"{"version":1,"hooks":{"afterFileEdit":[{"command":"fmt"}]}}"#;
        fs::write(&file, own).unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);
        let written = settings(&file);
        assert_eq!(written["hooks"]["afterFileEdit"][0]["command"], "fmt");
        assert_eq!(
            written["hooks"]["beforeShellExecution"][0]["command"],
            command(Agent::Cursor)
        );

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });
        assert_eq!(fs::read_to_string(&file).unwrap(), own);
    }

    #[test]
    fn the_version_procly_gave_a_cursor_file_goes_with_the_guard() {
        let (dir, blocks, _) = fixture();
        let file = dir.path().join(CURSOR_HOOKS);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let own = "{\"hooks\":{\"afterFileEdit\":[{\"command\":\"fmt\"}]}}\n";
        fs::write(&file, own).unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);
        assert_eq!(settings(&file)["version"], 1);

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });
        assert_eq!(fs::read_to_string(&file).unwrap(), own);
    }

    #[test]
    fn a_cursor_file_of_another_version_or_shape_is_refused_before_anything_is_written() {
        let (dir, blocks, _) = fixture();
        let file = dir.path().join(CURSOR_HOOKS);
        fs::create_dir_all(file.parent().unwrap()).unwrap();

        for text in [
            r#"{"version":2,"hooks":{}}"#,
            "[]",
            r#"{"hooks":[]}"#,
            r#"{"hooks":{"beforeShellExecution":{}}}"#,
        ] {
            fs::write(&file, text).unwrap();
            assert!(matches!(check(&file), Err(HookError::Shape { .. })), "{text}");
            assert!(
                matches!(install(&blocks, &file), Err(HookError::Shape { .. })),
                "{text}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        assert!(
            check(&dir.path().join(CODEX_HOOKS)).is_ok(),
            "a missing file takes the Guard"
        );
    }

    #[test]
    fn the_guard_of_codex_is_a_pre_tool_use_group_on_the_bash_tool_only() {
        let (dir, blocks, _) = fixture();
        let file = dir.path().join(CODEX_HOOKS);

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);

        assert_eq!(
            settings(&file),
            json!({ "hooks": { "PreToolUse": [{
                "matcher": "^Bash$",
                "hooks": [{ "type": "command", "command": "procly guard" }],
            }] } })
        );
        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: true });
    }

    #[test]
    fn the_guard_of_one_agent_is_not_taken_for_the_guard_of_another() {
        assert!(!is_guard(Agent::Cursor, &entry(Agent::Codex)));
        assert!(!is_guard(Agent::Cursor, &entry(Agent::Claude)));
        assert!(is_guard(Agent::Codex, &entry(Agent::Codex)));
        assert_eq!(agent_of(Path::new("/p/work/acme/.cursor/hooks.json")), Agent::Cursor);
        assert_eq!(agent_of(Path::new("/p/work/acme/.codex/hooks.json")), Agent::Codex);
        assert_eq!(
            agent_of(Path::new("/p/work/acme/.claude/settings.local.json")),
            Agent::Claude
        );
    }

    #[test]
    fn the_guard_is_registered_in_a_settings_file_that_does_not_exist_yet() {
        let (_dir, blocks, file) = fixture();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);

        assert_eq!(settings(&file), json!({ "hooks": { "PreToolUse": [group()] } }));
    }

    #[test]
    fn the_settings_and_hooks_of_the_developer_are_kept_in_their_order() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            r#"{"model":"opus","hooks":{"PostToolUse":[{"hooks":[{"type":"command","command":"fmt"}]}],"PreToolUse":[{"matcher":"Edit","hooks":[{"type":"command","command":"lint"}]}]},"env":{"A":"1"}}"#,
        )
        .unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);

        let written = settings(&file);
        let keys: Vec<_> = written.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "hooks", "env"]);
        assert_eq!(written["hooks"]["PostToolUse"][0]["hooks"][0]["command"], "fmt");
        assert_eq!(written["hooks"]["PreToolUse"][0]["matcher"], "Edit");
        assert_eq!(written["hooks"]["PreToolUse"][1], group());
    }

    #[test]
    fn a_tab_indented_settings_file_keeps_its_tabs_and_gains_only_the_hooks_key() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "{\n\t\"model\": \"opus\",\n\t\"env\": {\n\t\t\"A\": \"1\"\n\t}\n}\n",
        )
        .unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);

        let expected = concat!(
            "{\n",
            "\t\"model\": \"opus\",\n",
            "\t\"env\": {\n",
            "\t\t\"A\": \"1\"\n",
            "\t},\n",
            "\t\"hooks\": {\n",
            "\t\t\"PreToolUse\": [\n",
            "\t\t\t{\n",
            "\t\t\t\t\"matcher\": \"Bash\",\n",
            "\t\t\t\t\"hooks\": [\n",
            "\t\t\t\t\t{\n",
            "\t\t\t\t\t\t\"type\": \"command\",\n",
            "\t\t\t\t\t\t\"command\": \"procly guard\"\n",
            "\t\t\t\t\t}\n",
            "\t\t\t\t]\n",
            "\t\t\t}\n",
            "\t\t]\n",
            "\t}\n",
            "}\n",
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    #[test]
    fn a_four_space_settings_file_keeps_its_four_spaces() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{\n    \"model\": \"opus\"\n}\n").unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);

        let expected = concat!(
            "{\n",
            "    \"model\": \"opus\",\n",
            "    \"hooks\": {\n",
            "        \"PreToolUse\": [\n",
            "            {\n",
            "                \"matcher\": \"Bash\",\n",
            "                \"hooks\": [\n",
            "                    {\n",
            "                        \"type\": \"command\",\n",
            "                        \"command\": \"procly guard\"\n",
            "                    }\n",
            "                ]\n",
            "            }\n",
            "        ]\n",
            "    }\n",
            "}\n",
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    #[test]
    fn a_settings_file_without_a_trailing_newline_stays_without_one() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{\n\t\"model\": \"opus\"\n}").unwrap();

        install(&blocks, &file).unwrap();

        let written = fs::read_to_string(&file).unwrap();
        assert!(written.ends_with("\n}"), "{written:?}");
        assert!(written.starts_with("{\n\t\"model\": \"opus\",\n"), "{written:?}");
    }

    #[test]
    fn a_compact_settings_file_gets_two_spaces_and_a_newline() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, r#"{"model":"opus"}"#).unwrap();

        install(&blocks, &file).unwrap();

        let written = fs::read_to_string(&file).unwrap();
        assert!(
            written.starts_with("{\n  \"model\": \"opus\",\n  \"hooks\": {\n"),
            "{written:?}"
        );
        assert!(written.ends_with("}\n"), "{written:?}");
    }

    #[test]
    fn a_second_install_changes_nothing() {
        let (_dir, blocks, file) = fixture();
        install(&blocks, &file).unwrap();
        let first = fs::read(&file).unwrap();

        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Unchanged);

        assert_eq!(fs::read(&file).unwrap(), first);
    }

    #[test]
    fn an_edited_guard_is_left_alone_and_one_procly_wrote_earlier_is_updated() {
        let (_dir, blocks, file) = fixture();
        install(&blocks, &file).unwrap();

        // The developer narrowed the matcher of the Guard.
        let mut edited = settings(&file);
        edited["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash|Task");
        fs::write(&file, serde_json::to_string_pretty(&edited).unwrap()).unwrap();
        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Edited);
        assert_eq!(settings(&file), edited);

        // A group an earlier Procly wrote is recorded, so a later Procly may replace it.
        let older = json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "procly guard" }, { "type": "command", "command": "older" }] });
        let mut earlier = settings(&file);
        earlier["hooks"]["PreToolUse"][0] = older.clone();
        fs::write(&file, serde_json::to_string_pretty(&earlier).unwrap()).unwrap();
        blocks.record(&file, BLOCK, &compact(&older), None).unwrap();
        assert_eq!(install(&blocks, &file).unwrap(), Outcome::Written);
        assert_eq!(settings(&file)["hooks"]["PreToolUse"][0], group());
    }

    #[test]
    fn the_standing_of_the_guard_tells_a_missing_one_from_an_edited_one_and_changes_nothing() {
        let (_dir, blocks, file) = fixture();
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Absent);

        install(&blocks, &file).unwrap();
        let installed = fs::read(&file).unwrap();
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Intact);

        let mut edited = settings(&file);
        edited["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash|Task");
        fs::write(&file, serde_json::to_string_pretty(&edited).unwrap()).unwrap();
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Edited);

        fs::write(&file, "{}").unwrap();
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Missing);

        fs::write(&file, &installed).unwrap();
        assert_eq!(standing(&blocks, &file).unwrap(), Standing::Intact);
        assert_eq!(fs::read(&file).unwrap(), installed);
    }

    #[test]
    fn a_settings_file_that_is_not_json_is_refused_and_left_as_it_is() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{ not json").unwrap();

        let error = install(&blocks, &file).unwrap_err();

        assert!(matches!(error, HookError::Parse { .. }), "{error}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    }

    #[test]
    fn removing_the_guard_deletes_the_settings_file_it_created_and_forgets_it() {
        let (_dir, blocks, file) = fixture();
        install(&blocks, &file).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: true });

        assert!(!file.exists());
        assert_eq!(blocks.files_holding(BLOCK).unwrap(), Vec::<PathBuf>::new());
        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Absent);
    }

    #[test]
    fn removing_the_guard_keeps_every_other_hook_and_setting_in_their_order() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let own = r#"{"model":"opus","hooks":{"PostToolUse":[{"hooks":[{"type":"command","command":"fmt"}]}],"PreToolUse":[{"matcher":"Edit","hooks":[{"type":"command","command":"lint"}]}]},"env":{"A":"1"}}"#;
        fs::write(&file, own).unwrap();
        install(&blocks, &file).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });

        let written = settings(&file);
        assert_eq!(written, serde_json::from_str::<Value>(own).unwrap());
        let keys: Vec<_> = written.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["model", "hooks", "env"]);
    }

    #[test]
    fn removing_the_guard_drops_the_hooks_it_alone_filled() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, r#"{"model":"opus"}"#).unwrap();
        install(&blocks, &file).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });

        assert_eq!(settings(&file), json!({ "model": "opus" }));
    }

    #[test]
    fn an_edited_guard_or_a_file_that_is_not_json_is_left_alone() {
        let (_dir, blocks, file) = fixture();
        install(&blocks, &file).unwrap();
        let mut edited = settings(&file);
        edited["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash|Task");
        let text = serde_json::to_string_pretty(&edited).unwrap();
        fs::write(&file, &text).unwrap();
        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Edited);
        assert_eq!(fs::read_to_string(&file).unwrap(), text);

        fs::write(&file, "{ procly guard").unwrap();
        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Edited);
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Absent);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ not json");
    }

    #[test]
    fn removing_the_guard_gives_the_file_back_in_the_layout_the_developer_wrote() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let own = "{\n    \"model\": \"opus\"\n}\n";
        fs::write(&file, own).unwrap();
        install(&blocks, &file).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });

        assert_eq!(fs::read_to_string(&file).unwrap(), own);
    }

    #[test]
    fn an_empty_settings_file_stays_an_empty_file_and_a_missing_one_goes() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "").unwrap();
        install(&blocks, &file).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });

        assert_eq!(fs::read(&file).unwrap(), b"");
    }

    #[test]
    fn a_settings_file_changed_since_the_guard_went_in_keeps_the_changes() {
        let (_dir, blocks, file) = fixture();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{\n    \"model\": \"opus\"\n}\n").unwrap();
        install(&blocks, &file).unwrap();
        let mut changed = settings(&file);
        changed["model"] = json!("sonnet");
        fs::write(&file, serde_json::to_string_pretty(&changed).unwrap()).unwrap();

        assert_eq!(remove(&blocks, &file).unwrap(), Removal::Removed { deleted: false });

        assert_eq!(settings(&file), json!({ "model": "sonnet" }));
    }
}
