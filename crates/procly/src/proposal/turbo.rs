//! Whether the `turbo.json` of a Worktree passes the port variables of a Group through to the tasks turbo runs, which it
//! drops otherwise in strict mode.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;

use super::group;
use crate::guard::PACKAGE_MANAGERS;
use crate::ports::COVERED_PREFIX;
use crate::printable;
use crate::shell;

/// The env mode in which turbo passes the whole environment to its tasks.
const LOOSE: &str = "loose";

/// Whether the options `options` of turbo run it in loose mode, written `--env-mode=loose` or `--env-mode loose`.
fn runs_loose(options: &[String]) -> bool {
    options
        .iter()
        .any(|word| word.strip_prefix("--env-mode=") == Some(LOOSE))
        || options.windows(2).any(|pair| pair == ["--env-mode", LOOSE])
}

/// The tasks turbo runs in strict mode for the command line `command`, as `dev` in `turbo run dev`, none when it does
/// not run turbo that way. turbo is read behind its launchers and a package manager (`npx turbo`, `pnpm turbo`), and in
/// the command lines given to a shell or to `concurrently`.
fn strict_tasks(command: &str) -> Vec<String> {
    shell::segments(command)
        .iter()
        .flat_map(|segment| {
            if let Some(line) = shell::inner_command_line(&segment.words) {
                return strict_tasks(&line);
            }
            let concurrent = group::concurrent_commands(&segment.words);
            if !concurrent.is_empty() {
                return concurrent.iter().flat_map(|line| strict_tasks(line)).collect();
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
            if runs_loose(own) {
                return Vec::new();
            }
            named_tasks(own).to_vec()
        })
        .collect()
}

/// The task names among the arguments `arguments` of turbo: the words after `run` or `watch`, or from the first one as
/// in `turbo dev`, up to the first option after that. Which options take the next word as their value is not known here,
/// so the word behind one is never taken for a task.
fn named_tasks(arguments: &[String]) -> &[String] {
    let verb = arguments.iter().position(|word| word == "run" || word == "watch");
    let named = match verb {
        // `run` or `watch` starts the tasks when it comes first or behind options, not behind a task.
        Some(at) if at == 0 || arguments[0].starts_with('-') => &arguments[at + 1..],
        _ => arguments,
    };
    let end = named
        .iter()
        .position(|word| word.starts_with('-'))
        .unwrap_or(named.len());
    &named[..end]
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

/// Whether `pattern`, in which `*` stands for any run of characters, an empty one included, matches the whole of
/// `name`.
fn matches_pattern(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = name.strip_prefix(parts.next().unwrap_or_default()) else {
        return false;
    };
    // A pattern without a `*` is a name.
    let Some(end) = parts.next_back() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some(at) = rest.find(part) else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(end)
}

/// Whether `config` passes the port variables `variables` to each of the tasks `tasks`.
fn passes(config: &Value, tasks: &[String], variables: &[String]) -> bool {
    tasks.iter().all(|task| passes_to(config, task, variables))
}

/// An entry of a list of variables in the configuration of turbo.
struct Entry<'a> {
    /// The key that lists it, as `globalEnv` or `tasks.dev.env`.
    key: String,
    pattern: &'a str,
}

/// The entries that count for the task `task`: the global ones, then those listed for that task, under `tasks` as
/// Turborepo 2 names the table, or `pipeline` as Turborepo 1 does.
fn entries<'a>(config: &'a Value, task: &str) -> Vec<Entry<'a>> {
    let global = ["globalPassThroughEnv", "globalEnv"]
        .into_iter()
        .map(|key| (key.to_owned(), config.get(key)));
    let own = ["tasks", "pipeline"].into_iter().flat_map(|table| {
        let entry = config.get(table).and_then(|table| table.get(task));
        ["passThroughEnv", "env"]
            .into_iter()
            .map(move |key| (format!("{table}.{task}.{key}"), entry.and_then(|entry| entry.get(key))))
    });
    global
        .chain(own)
        .flat_map(|(key, list)| {
            list.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(move |pattern| Entry {
                    key: key.clone(),
                    pattern,
                })
        })
        .collect()
}

/// The first of `entries` that takes `name` out: an entry that starts with `!` takes out what it matches, whatever
/// includes it.
fn taking_out<'e, 'a>(entries: &'e [Entry<'a>], name: &str) -> Option<&'e Entry<'a>> {
    entries.iter().find(|entry| {
        entry
            .pattern
            .strip_prefix('!')
            .is_some_and(|pattern| matches_pattern(pattern, name))
    })
}

/// The names to look for in the lists: the port variables `variables`, or the prefix of all those declared later when
/// the covered Services got no port.
fn wanted(variables: &[String]) -> Vec<&str> {
    if variables.is_empty() {
        vec![COVERED_PREFIX]
    } else {
        variables.iter().map(String::as_str).collect()
    }
}

/// Whether one of `entries` lists `name`, one of the names [`wanted`], whatever takes it out.
fn lists(entries: &[Entry], name: &str) -> bool {
    entries.iter().any(|Entry { pattern, .. }| {
        if name == COVERED_PREFIX {
            // There is no variable to match yet, only a wildcard can cover the ones declared later.
            pattern.ends_with('*') && (pattern.starts_with(name) || matches_pattern(pattern, name))
        } else {
            matches_pattern(pattern, name)
        }
    })
}

/// Whether `config` passes the port variables `variables` to the task `task`: every one is listed by an entry that
/// counts for that task, and taken out by none.
fn passes_to(config: &Value, task: &str, variables: &[String]) -> bool {
    let entries = entries(config, task);
    wanted(variables)
        .into_iter()
        .all(|name| lists(&entries, name) && taking_out(&entries, name).is_none())
}

/// Whether each of the tasks `tasks` has every one of the port variables `variables` listed, whatever takes it out.
fn lists_all(config: &Value, tasks: &[String], variables: &[String]) -> bool {
    tasks.iter().all(|task| {
        let entries = entries(config, task);
        wanted(variables).into_iter().all(|name| lists(&entries, name))
    })
}

/// What the line says of the first `!` entry that is the only thing keeping one of the port variables `variables` from
/// one of the tasks `tasks`: it takes out a variable that another entry lists. `None` when there is no such entry.
fn exclusion(config: &Value, tasks: &[String], variables: &[String]) -> Option<String> {
    tasks.iter().find_map(|task| {
        let entries = entries(config, task);
        wanted(variables)
            .into_iter()
            .filter(|name| lists(&entries, name))
            .find_map(|name| {
                let entry = taking_out(&entries, name)?;
                let excluded = if variables.is_empty() {
                    format!("the {COVERED_PREFIX} variables")
                } else {
                    name.to_owned()
                };
                // The key holds the name of a task, which may hold any character.
                let (pattern, key) = (entry.pattern, printable::line(&entry.key));
                Some(format!("excludes {excluded} with \"{pattern}\" in {key}"))
            })
    })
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
/// runs the command line `command`, and what to change in it: remove the `!` entry that takes out a listed variable,
/// list `PORT_*` for a variable no entry lists, or both. `None` when it passes them through, by its lists or by its
/// loose mode, when the Group does not run turbo in strict mode, when no task is read from the command, and when no
/// configuration of turbo reads.
pub(super) fn dropped_ports(worktree: &Path, group: &str, command: &str, variables: &[String]) -> Option<String> {
    let tasks = strict_tasks(command);
    if tasks.is_empty() {
        return None;
    }
    let (file, config) = read_config(worktree)?;
    // In loose mode turbo passes the whole environment to its tasks.
    if config.get("envMode").and_then(Value::as_str) == Some(LOOSE) {
        return None;
    }
    if passes(&config, &tasks, variables) {
        return None;
    }
    let unlisted = "does not pass PORT_* through to its tasks";
    let add = format!("add \"PORT_*\" to globalPassThroughEnv in {file}.");
    let problem = match exclusion(&config, &tasks, variables) {
        None => format!("{unlisted}, {add}"),
        Some(excluded) if lists_all(&config, &tasks, variables) => format!("{excluded}, remove that entry."),
        Some(excluded) => format!("{excluded} and {unlisted}, remove that entry and {add}"),
    };
    Some(format!("Group {group} runs turbo, and {file} {problem}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tasks_are_the_names_turbo_is_given_before_its_first_option() {
        for (command, named) in [
            ("turbo run dev", &["dev"][..]),
            ("turbo dev lint --filter web", &["dev", "lint"]),
            ("turbo run dev lint --filter web", &["dev", "lint"]),
            ("turbo run dev --concurrency 20", &["dev"]),
            (
                "turbo run dev --concurrency 20 --output-logs new-only --ui stream",
                &["dev"],
            ),
            ("turbo run dev --profile out.json", &["dev"]),
            // What follows an option may be its value, so a task written there is not read.
            ("turbo run dev --parallel lint", &["dev"]),
            ("turbo run --cache-dir .turbo --log-order grouped dev", &[]),
            ("turbo --cache-dir .turbo dev", &[]),
            // `run` and `watch` say where the tasks start, also behind options.
            ("turbo --filter web --filter api run dev", &["dev"]),
            ("turbo --ui stream watch dev", &["dev"]),
            // Behind a task, `run` is the value of an option.
            ("turbo dev --filter run lint", &["dev"]),
            ("turbo run dev --concurrency=20 --parallel", &["dev"]),
            ("turbo watch dev", &["dev"]),
            ("pnpm --silent turbo dev", &["dev"]),
            ("./node_modules/.bin/turbo run dev -- build", &["dev"]),
            ("turbo", &[]),
            ("echo 'turbo run dev'", &[]),
            ("pnpm --filter web dev", &[]),
        ] {
            assert_eq!(strict_tasks(command), named, "{command}");
        }
    }

    #[test]
    fn a_star_stands_for_any_run_of_characters_of_a_whole_name() {
        for (pattern, name, matched) in [
            ("PORT_WEB_HTTP", "PORT_WEB_HTTP", true),
            ("PORT_WEB", "PORT_WEB_HTTP", false),
            ("*", "PORT_WEB_HTTP", true),
            ("PORT_*", "PORT_", true),
            ("ORT_*", "PORT_WEB_HTTP", false),
            ("*_HTTP", "PORT_WEB_HTTP", true),
            ("*_HTT", "PORT_WEB_HTTP", false),
            ("PORT_*_HTTP", "PORT_WEB_HTTP", true),
            // The 2 ends of a pattern do not share a character.
            ("PORT_*_HTTP", "PORT_HTTP", false),
            ("*T_W*B_H*", "PORT_WEB_HTTP", true),
            ("*API*", "PORT_WEB_HTTP", false),
            // The parts come in their order, each after the one before.
            ("*HTTP*WEB*", "PORT_WEB_HTTP", false),
            ("*AB*B", "AB", false),
        ] {
            assert_eq!(matches_pattern(pattern, name), matched, "{pattern} {name}");
        }
    }

    #[test]
    fn the_port_variables_pass_only_when_every_task_passes_them() {
        let tasks = ["dev".to_owned(), "lint".to_owned()];
        let variables = ["PORT_WEB_HTTP".to_owned()];
        // The configuration, whether it passes `variables`, and whether it passes the variables of Services declared later.
        for (config, passed, passed_later) in [
            (r#"{"tasks": {"lint": {"passThroughEnv": ["PORT_*"]}}}"#, false, false),
            (r#"{"tasks": {"dev": {"env": ["PORT_*"]}}}"#, false, false),
            (
                r#"{"tasks": {"dev": {"env": ["PORT_*"]}, "lint": {"env": ["PORT_WEB_HTTP"]}}}"#,
                true,
                false,
            ),
            (r#"{"globalPassThroughEnv": ["PORT_*"]}"#, true, true),
            // A negation of one task takes the variable out of that task only.
            (
                r#"{"globalEnv": ["PORT_*"], "tasks": {"lint": {"env": ["!PORT_WEB_*"]}}}"#,
                false,
                true,
            ),
            (
                r#"{"tasks": {"dev": {"env": ["PORT_*"]}, "lint": {"env": ["PORT_*"]}, "build": {"env": ["!PORT_*"]}}}"#,
                true,
                true,
            ),
        ] {
            let config: Value = serde_json::from_str(config).expect("JSON");
            assert_eq!(passes(&config, &tasks, &variables), passed, "{config}");
            assert_eq!(passes(&config, &tasks, &[]), passed_later, "{config} without variables");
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
