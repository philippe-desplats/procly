//! Whether the `turbo.json` of a Worktree passes the port variables of a Group through to the tasks turbo runs, which it
//! drops otherwise in strict mode.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::group;
use crate::guard::{PACKAGE_MANAGERS, PACKAGE_OPTIONS_WITH_VALUE};
use crate::shell;

/// The tasks turbo runs for the command line `command`, as `dev` in `turbo run dev`, none when it does not run turbo.
/// turbo is read behind its launchers and a package manager (`npx turbo`, `pnpm turbo`), and in the command lines given
/// to a shell or to `concurrently`.
fn tasks(command: &str) -> Vec<String> {
    shell::segments(command)
        .iter()
        .flat_map(|segment| {
            if let Some(line) = shell::inner_command_line(&segment.words) {
                return tasks(&line);
            }
            let concurrent = group::concurrent_commands(&segment.words);
            if !concurrent.is_empty() {
                return concurrent.iter().flat_map(|line| tasks(line)).collect();
            }
            let words = after_package_manager(shell::strip_launchers(&segment.words));
            let Some((program, rest)) = words.split_first() else {
                return Vec::new();
            };
            if shell::basename(program) != "turbo" {
                return Vec::new();
            }
            // What follows `--` goes to the tasks.
            let own = rest.split(|word| word == "--").next().unwrap_or_default();
            let mut named = shell::positional(own, &PACKAGE_OPTIONS_WITH_VALUE);
            if matches!(named.first(), Some(&("run" | "watch"))) {
                named.remove(0);
            }
            named.into_iter().map(str::to_owned).collect()
        })
        .collect()
}

/// `words` from the binary or the script a package manager runs for them, as `turbo dev` in `bun run turbo dev`, and
/// `words` as they are when they run no package manager.
fn after_package_manager(words: &[String]) -> &[String] {
    match words.split_first() {
        Some((program, rest)) if PACKAGE_MANAGERS.contains(&shell::basename(program)) => {
            let skipped = rest
                .iter()
                .take_while(|word| word.starts_with('-') || *word == "run")
                .count();
            &rest[skipped..]
        }
        _ => words,
    }
}

/// Whether `config` lists the port variables `variables` for the tasks `tasks`: globally, or for one of them, under
/// `tasks` as Turborepo 2 names the table, or `pipeline` as Turborepo 1 does. A wildcard that starts with `PORT_`, such
/// as `PORT_*`, stands for all of them, and so does the list of every one by name.
fn passes(config: &Value, tasks: &[String], variables: &[String]) -> bool {
    let per_task = ["tasks", "pipeline"].into_iter().flat_map(|table| {
        tasks.iter().flat_map(move |task| {
            let entry = config.get(table).and_then(|table| table.get(task));
            ["passThroughEnv", "env"]
                .into_iter()
                .map(move |key| entry.and_then(|entry| entry.get(key)))
        })
    });
    let listed: Vec<&str> = ["globalPassThroughEnv", "globalEnv"]
        .into_iter()
        .map(|key| config.get(key))
        .chain(per_task)
        .filter_map(|list| list.and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let wildcard = listed
        .iter()
        .any(|entry| entry.starts_with("PORT_") && entry.ends_with('*'));
    // A Group whose apps got no port has no variable to list yet, only a wildcard covers the ones declared later.
    let by_name = !variables.is_empty() && variables.iter().all(|variable| listed.contains(&variable.as_str()));
    wildcard || by_name
}

/// `text` without the `//` and `/* */` comments outside its strings, each one replaced by a space. A block comment that
/// never closes stays, so that the text does not parse.
fn without_comments(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_string = false;
    while let Some(c) = rest.chars().next() {
        let mut length = c.len_utf8();
        if in_string {
            if c == '\\' {
                length += rest[length..].chars().next().map_or(0, char::len_utf8);
            }
            in_string = c != '"';
        } else if c == '"' {
            in_string = true;
        } else if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            plain.push(' ');
            continue;
        } else if rest.starts_with("/*")
            && let Some(end) = rest[2..].find("*/")
        {
            rest = &rest[2 + end + 2..];
            plain.push(' ');
            continue;
        }
        plain.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    plain
}

/// The files turbo reads its configuration from, the first one there is being the one read.
const CONFIG_FILES: [&str; 2] = ["turbo.json", "turbo.jsonc"];

/// The configuration of turbo at the root of the Worktree, comments tolerated, with the name of its file. `None` when
/// there is none, or when the one there is does not read as a JSON object, which never stops init.
fn read_config(worktree: &Path) -> Option<(&'static str, Value)> {
    for file in CONFIG_FILES {
        match fs::read_to_string(worktree.join(file)) {
            Ok(text) => {
                let config: Value = serde_json::from_str(&without_comments(&text)).ok()?;
                return config.is_object().then_some((file, config));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

/// The sentence that says the configuration of turbo drops the port variables `variables` of the Group `group`, which
/// runs the command line `command`. `None` when it passes them through, when the Group does not run turbo, and when no
/// configuration of turbo reads.
pub(super) fn dropped_ports(worktree: &Path, group: &str, command: &str, variables: &[String]) -> Option<String> {
    let tasks = tasks(command);
    if tasks.is_empty() {
        return None;
    }
    let (file, config) = read_config(worktree)?;
    (!passes(&config, &tasks, variables)).then(|| {
        format!(
            "Group {group} runs turbo, and {file} does not pass PORT_* through to its tasks, add \"PORT_*\" to \
             globalPassThroughEnv in {file}."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tasks_are_the_names_turbo_is_given_before_its_double_dash() {
        for (command, named) in [
            ("turbo run dev", &["dev"][..]),
            ("turbo dev lint --filter web", &["dev", "lint"]),
            ("turbo watch dev", &["dev"]),
            ("pnpm --silent turbo dev", &["dev"]),
            ("./node_modules/.bin/turbo run dev -- build", &["dev"]),
            ("turbo", &[]),
            ("echo 'turbo run dev'", &[]),
            ("pnpm --filter web dev", &[]),
        ] {
            assert_eq!(tasks(command), named, "{command}");
        }
    }

    #[test]
    fn only_the_comments_outside_strings_are_taken_out() {
        for (text, plain) in [
            (r#"{"a": "http://x /* y */"}"#, r#"{"a": "http://x /* y */"}"#),
            (r#"{"a": "\" // b"}"#, r#"{"a": "\" // b"}"#),
            (r#"{"a": "\\"} // b"#, r#"{"a": "\\"}  "#),
            ("{/* a\n b */}", "{ }"),
            ("{// a\n}", "{ \n}"),
            ("{/*/ a */}", "{ }"),
            ("{} /* never closed", "{} /* never closed"),
            // Characters of several bytes, one of them behind a backslash.
            ("{\"✓\": \"\\✓\"} // ✓", "{\"✓\": \"\\✓\"}  "),
        ] {
            assert_eq!(without_comments(text), plain, "{text}");
        }
    }
}
