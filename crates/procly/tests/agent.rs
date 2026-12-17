//! `procly agent install`, `off`, `on` and the Claude Code Guard: agents are steered to Procly without editing
//! anything behind the developer's back (ADR 0008).

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use common::released::RELEASED_RULES;
use common::{CURSOR_RULE, Procly, assert_success, git_repository, git_worktree_add, stderr, stdout};

const RULES_OPEN: &str = "<!-- >>> procly managed block: rules >>> -->";
const RULES_CLOSE: &str = "<!-- <<< procly managed block: rules <<< -->";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("the path has a parent")).expect("create the parent");
    fs::write(path, text).expect("write the file");
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).expect("read the file")
}

/// A Repository whose Main worktree holds an `AGENTS.md` the developer wrote.
fn repository_with_instructions(procly: &Procly) -> PathBuf {
    let main = git_repository(procly.scratch(), "app");
    write(&main.join("AGENTS.md"), "# App\n\nBuild with make.\n");
    main
}

/// The text between the markers of the Rules block, empty when the file holds none.
fn rules_block(text: &str) -> &str {
    let Some((_, after)) = text.split_once(RULES_OPEN) else {
        return "";
    };
    after.split_once(RULES_CLOSE).map_or("", |(block, _)| block)
}

#[test]
fn the_rules_block_is_written_only_by_the_explicit_command_and_a_second_run_changes_nothing() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    let before = read(&main.join("AGENTS.md"));

    // Nothing else Procly does touches an instruction file.
    assert_success(&procly.procly_in(&main, &["status"]));
    assert_eq!(read(&main.join("AGENTS.md")), before);

    let output = procly.procly_in(&main, &["agent", "install"]);

    assert_success(&output);
    let text = read(&main.join("AGENTS.md"));
    assert!(
        text.starts_with(&before),
        "the developer's own text comes first: {text}"
    );
    assert!(rules_block(&text).contains("`procly up <service>`"), "{text}");
    assert!(stdout(&output).contains("rules"), "{}", stdout(&output));

    let second = procly.procly_in(&main, &["agent", "install"]);

    assert_success(&second);
    assert_eq!(read(&main.join("AGENTS.md")), text);
    assert!(stdout(&second).contains("unchanged"), "{}", stdout(&second));
}

#[test]
fn an_instruction_file_is_found_by_name_and_created_when_there_is_none() {
    let procly = Procly::new();
    let only_claude = git_repository(procly.scratch(), "claude-only");
    write(&only_claude.join("CLAUDE.md"), "# Claude only\n");
    let neither = git_repository(procly.scratch(), "neither");
    let both = git_repository(procly.scratch(), "both");
    write(&both.join("AGENTS.md"), "# Agents\n");
    write(&both.join("CLAUDE.md"), "@AGENTS.md\n");

    for repository in [&only_claude, &neither, &both] {
        assert_success(&procly.procly_in(repository, &["agent", "install"]));
    }

    assert!(read(&only_claude.join("CLAUDE.md")).contains(RULES_OPEN));
    assert!(!only_claude.join("AGENTS.md").exists());
    assert!(read(&neither.join("AGENTS.md")).starts_with(RULES_OPEN));
    assert!(read(&both.join("AGENTS.md")).contains(RULES_OPEN));
    assert_eq!(read(&both.join("CLAUDE.md")), "@AGENTS.md\n");
}

#[test]
fn a_rules_block_the_developer_edited_is_left_untouched() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let edited = read(&main.join("AGENTS.md")).replace("Never start", "Please avoid starting");
    write(&main.join("AGENTS.md"), &edited);

    let output = procly.procly_in(&main, &["agent", "install"]);

    assert_success(&output);
    assert_eq!(read(&main.join("AGENTS.md")), edited);
    assert!(stdout(&output).contains("edited"), "{}", stdout(&output));
    assert!(
        stderr(&output).contains("was edited, left as it is"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn no_instruction_file_outside_the_worktree_is_ever_written() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    let home = procly.scratch().join("home");
    let global = home.join(".claude/CLAUDE.md");
    write(&global, "my global rules\n");
    let linked = main.join("linked.md");
    std::os::unix::fs::symlink(&global, &linked).expect("link the global file");

    for file in [global.to_str().unwrap(), "../home/.claude/CLAUDE.md", "linked.md"] {
        let output = procly
            .command()
            .current_dir(&main)
            .env("HOME", &home)
            .args(["agent", "install", "--file", file])
            .output()
            .expect("procly runs");
        assert_eq!(output.status.code(), Some(125), "{file}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("outside the Worktree"),
            "{file}: {}",
            stderr(&output)
        );
    }

    assert_eq!(read(&global), "my global rules\n");
    assert_eq!(read(&main.join("AGENTS.md")), "# App\n\nBuild with make.\n");
    // A plain install never looks at the home directory either.
    let output = procly
        .command()
        .current_dir(&main)
        .env("HOME", &home)
        .args(["agent", "install"])
        .output()
        .expect("procly runs");
    assert_success(&output);
    assert_eq!(read(&global), "my global rules\n");
}

#[test]
fn a_default_file_or_settings_directory_that_links_out_of_the_worktree_is_refused() {
    let procly = Procly::new();
    let home = procly.scratch().join("home");
    let global = home.join(".claude/CLAUDE.md");
    write(&global, "my global rules\n");
    let linked_file = git_repository(procly.scratch(), "linked-file");
    std::os::unix::fs::symlink(&global, linked_file.join("AGENTS.md")).expect("link the global file");
    let linked_dir = git_repository(procly.scratch(), "linked-dir");
    std::os::unix::fs::symlink(home.join(".claude"), linked_dir.join(".claude")).expect("link the global directory");

    for repository in [&linked_file, &linked_dir] {
        let output = procly.procly_in(repository, &["agent", "install"]);
        assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
        assert!(stderr(&output).contains("outside the Worktree"), "{}", stderr(&output));
    }

    assert_eq!(read(&global), "my global rules\n");
    assert!(!home.join(".claude/settings.json").exists());
}

#[test]
fn a_named_file_inside_the_worktree_takes_the_rules_block() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);

    let output = procly.procly_in(&main, &["agent", "install", "--file", "docs/agents.md"]);

    assert_success(&output);
    assert!(read(&main.join("docs/agents.md")).contains(RULES_OPEN));
    assert_eq!(read(&main.join("AGENTS.md")), "# App\n\nBuild with make.\n");
}

fn settings(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&read(&dir.join(".claude/settings.json"))).expect("the settings are JSON")
}

#[test]
fn the_guard_is_registered_once_next_to_the_hooks_the_developer_already_has() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join(".claude/settings.json"),
        r#"{"model":"opus","hooks":{"PreToolUse":[{"matcher":"Edit","hooks":[{"type":"command","command":"lint"}]}]}}"#,
    );

    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let first = read(&main.join(".claude/settings.json"));
    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    assert_eq!(read(&main.join(".claude/settings.json")), first);
    let groups = settings(&main)["hooks"]["PreToolUse"].clone();
    assert_eq!(groups.as_array().unwrap().len(), 2, "{groups}");
    assert_eq!(groups[0]["hooks"][0]["command"], "lint");
    assert_eq!(groups[1]["matcher"], "Bash");
    assert_eq!(groups[1]["hooks"][0]["command"], "procly guard");
    assert_eq!(settings(&main)["model"], "opus");
}

#[test]
fn the_guard_goes_into_a_tab_indented_settings_file_without_reindenting_it() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join(".claude/settings.json"),
        "{\n\t\"model\": \"opus\",\n\t\"env\": {\n\t\t\"A\": \"1\"\n\t}\n}\n",
    );

    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    let written = read(&main.join(".claude/settings.json"));
    let kept =
        "{\n\t\"model\": \"opus\",\n\t\"env\": {\n\t\t\"A\": \"1\"\n\t},\n\t\"hooks\": {\n\t\t\"PreToolUse\": [\n";
    assert!(written.starts_with(kept), "{written:?}");
    assert!(written.ends_with("\t}\n}\n"), "{written:?}");
    assert!(written.lines().all(|line| !line.starts_with(' ')), "{written:?}");
    assert_eq!(
        settings(&main)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "procly guard"
    );
}

#[test]
fn the_guard_goes_into_a_four_space_settings_file_without_reindenting_it() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(&main.join(".claude/settings.json"), "{\n    \"model\": \"opus\"\n}\n");

    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    let written = read(&main.join(".claude/settings.json"));
    let kept = "{\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"PreToolUse\": [\n";
    assert!(written.starts_with(kept), "{written:?}");
    assert!(written.ends_with("    }\n}\n"), "{written:?}");
    assert_eq!(
        settings(&main)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "procly guard"
    );
}

#[test]
fn a_settings_file_that_is_not_json_stops_the_install_before_anything_is_written() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(&main.join(".claude/settings.json"), "{ not json");

    let output = procly.procly_in(&main, &["agent", "install"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("settings.json"), "{}", stderr(&output));
    assert_eq!(read(&main.join(".claude/settings.json")), "{ not json");
    assert_eq!(read(&main.join("AGENTS.md")), "# App\n\nBuild with make.\n");
}

/// Runs `procly guard` from `dir` the way Claude Code does before a tool call, with the call on its standard input.
fn guard_input(procly: &Procly, dir: &Path, input: &serde_json::Value) -> Output {
    let mut child = procly
        .command()
        .current_dir(dir)
        .arg("guard")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("procly guard runs");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input.to_string().as_bytes())
        .expect("write the tool call");
    child.wait_with_output().expect("procly guard ends")
}

/// A Bash tool call of `command` made from `dir`.
fn guard(procly: &Procly, dir: &Path, command: &str) -> Output {
    guard_input(
        procly,
        dir,
        &serde_json::json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": command },
            "cwd": dir,
        }),
    )
}

/// The reason the Guard gave for denying the call, `None` when it let it through.
fn denial(output: &Output) -> Option<String> {
    assert_success(output);
    let text = stdout(output);
    if text.trim().is_empty() {
        return None;
    }
    let answer: serde_json::Value = serde_json::from_str(&text).expect("the Guard answers in JSON");
    assert_eq!(answer["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
    Some(
        answer["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .expect("a reason")
            .to_owned(),
    )
}

/// A Repository declaring the Services `web` and `api`.
fn repository_with_services(procly: &Procly) -> PathBuf {
    let main = repository_with_instructions(procly);
    write(
        &main.join("procly.toml"),
        "[services.web]\nrun = 'npm run dev'\n[services.api]\nrun = 'node api.js'\n",
    );
    main
}

#[test]
fn the_guard_lets_a_heredoc_write_text_naming_a_dev_command_and_blocks_the_one_a_message_runs() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    let written = guard(
        &procly,
        &main,
        "git commit --file - <<'EOF'\nfix(web): keep `npm run dev` working\nEOF",
    );
    let run = guard(&procly, &main, "git commit -m \"keep `npm run dev` working\"");

    assert_eq!(denial(&written), None);
    let reason = denial(&run).expect("the backticks of a double-quoted message run npm run dev");
    assert!(reason.contains("procly up web"), "{reason}");
}

#[test]
fn the_guard_blocks_a_known_dev_server_command_and_answers_with_the_procly_command() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    for (command, instead) in [
        // The command of a declared Service, or the start of it.
        ("npm run dev", "`procly up web`"),
        ("npm run dev -- --host", "`procly up web`"),
        // A dev command of the whole Repository, run at its root.
        ("yarn start", "`procly up`"),
        ("bash -c 'bun run dev'", "`procly up`"),
        // Nothing declared starts it, the agent picks the Service.
        ("pnpm --filter web dev", "`procly up <service>`"),
        ("bun run dev:web", "`procly up <service>`"),
        ("next dev -p 3001", "`procly up <service>`"),
        ("cd apps/web && PORT=3000 npx vite", "`procly up <service>`"),
        ("cd apps/web && npm start", "`procly up <service>`"),
        ("node ace serve --hmr", "`procly up <service>`"),
        ("docker compose up -d", "`procly up <service>`"),
        ("docker-compose -f compose.yaml up db", "`procly up <service>`"),
    ] {
        let reason = denial(&guard(&procly, &main, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(reason.contains(&format!("Run {instead}")), "{command}: {reason}");
        assert!(
            reason.contains("web, api") || reason.contains("api, web"),
            "{command}: {reason}"
        );
    }
}

#[test]
fn the_guard_answers_a_compose_command_with_the_compose_services_it_starts() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        "[services.db]\ncompose = 'postgres'\n[services.cache]\ncompose = 'redis'\n[services.web]\nrun = 'npm run dev'\n",
    );

    for (command, instead) in [
        ("docker compose up -d postgres", "`procly up db`"),
        ("docker-compose -f compose.yaml up redis", "`procly up cache`"),
        ("docker compose up -d", "`procly up cache && procly up db`"),
        ("docker compose up mailpit", "`procly up <service>`"),
    ] {
        let reason = denial(&guard(&procly, &main, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(reason.contains(&format!("Run {instead}")), "{command}: {reason}");
    }
}

#[test]
fn the_guard_judges_a_compose_file_given_with_an_absolute_path_against_the_root_of_the_worktree() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        "[services.db]\ncompose = 'postgres'\n[services.cache]\ncompose = 'redis'\n",
    );
    let below = main.join("apps/web");
    std::fs::create_dir_all(&below).unwrap();
    let root = main.canonicalize().unwrap();
    let root = root.display();

    // Any absolute path but the compose file of the root, inside the Worktree or not, is not managed by Procly.
    for (dir, file) in [
        (&main, format!("{root}/infra/other.yml")),
        (&below, format!("{root}/infra/other.yml")),
        (&main, format!("{root}/compose.dev.yml")),
        (&main, "/srv/app/compose.yaml".to_owned()),
        (&main, format!("{root}/../compose.yaml")),
    ] {
        let command = format!("docker compose -f {file} up -d");
        let reason = denial(&guard(&procly, dir, &command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains(&format!("The compose file `{file}` is not managed by Procly"))
                && !reason.contains("procly up")
                && !reason.contains("Declared Services"),
            "{command}: {reason}"
        );
    }

    // The compose file of the root, named by its absolute path, is the one Procly drives.
    for (dir, file) in [
        (&main, format!("{root}/compose.yaml")),
        (&below, format!("{root}/compose.yaml")),
        (&main, format!("{root}/apps/../compose.yaml")),
    ] {
        let command = format!("docker compose -f {file} up -d");
        let reason = denial(&guard(&procly, dir, &command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains("Run `procly up cache && procly up db`"),
            "{command}: {reason}"
        );
    }
}

#[test]
fn the_guard_says_a_compose_file_procly_does_not_manage_is_not_and_names_no_service() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        "[services.db]\ncompose = 'postgres'\n[services.cache]\ncompose = 'redis'\n",
    );
    let below = main.join("apps/web");
    std::fs::create_dir_all(&below).unwrap();

    for (dir, command, file) in [
        (&main, "docker compose -f compose.dev.yml up -d", "compose.dev.yml"),
        (
            &main,
            "docker-compose --file infra/compose.yaml up redis",
            "infra/compose.yaml",
        ),
        (&below, "docker compose -f compose.yaml up -d", "compose.yaml"),
        (
            &main,
            "cd apps/web && docker compose -f compose.yaml up -d",
            "compose.yaml",
        ),
    ] {
        let reason = denial(&guard(&procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains(&format!("The compose file `{file}` is not managed by Procly"))
                && !reason.contains("procly up"),
            "{command}: {reason}"
        );
    }

    // The compose file of the root, named or not, from the root or from below it, is the one Procly drives.
    for (dir, command) in [
        (&main, "docker compose -f ./compose.yaml up -d"),
        (&below, "docker compose -f ../../compose.yaml up -d"),
        (&below, "docker compose up -d"),
    ] {
        let reason = denial(&guard(&procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains("Run `procly up cache && procly up db`"),
            "{command}: {reason}"
        );
    }
}

#[test]
fn the_guard_names_the_service_that_runs_in_the_directory_of_a_dev_command() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        "[services.web]\nrun = 'cd apps/web && bun run dev'\n[services.api]\nrun = 'cd apps/api && bun run dev'\n",
    );
    let web = main.join("apps/web");
    let docs = main.join("apps/docs");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::create_dir_all(&docs).unwrap();

    for (dir, command, instead) in [
        (&web, "bun dev", "`procly up web`"),
        (&main, "cd apps/api && bun dev", "`procly up api`"),
        (&web, "cd ../api && bun dev", "`procly up api`"),
        (&docs, "bun dev", "`procly up <service>`"),
    ] {
        let reason = denial(&guard(&procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(reason.contains(&format!("Run {instead}")), "{command}: {reason}");
    }
}

#[test]
fn the_guard_moves_a_dev_command_by_its_directory_option_and_by_an_absolute_cd() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        "[services.web]\nrun = 'cd apps/web && bun run dev'\n[services.api]\nrun = 'cd apps/api && bun run dev'\n\
         [services.dev]\nrun = 'bun run dev'\ncovers = ['web', 'api']\n",
    );
    std::fs::create_dir_all(main.join("apps/web")).unwrap();
    std::fs::create_dir_all(main.join("apps/api")).unwrap();
    let absolute = format!("cd {}/apps/web && bun run dev", main.display());
    // The root as the agent may write it, through another path than the one the Daemon knows, as `/var` for
    // `/private/var`.
    let link = main.with_file_name("link-to-main");
    std::os::unix::fs::symlink(&main, &link).unwrap();
    let through_link = format!("cd {}/apps/web && bun run dev", link.display());

    for (command, instead) in [
        ("bun --cwd apps/web run dev", "`procly up web`"),
        ("bun run --cwd apps/web dev", "`procly up web`"),
        (absolute.as_str(), "`procly up web`"),
        (through_link.as_str(), "`procly up web`"),
        // Moved to apps/web, but web runs `bun` and not `yarn`, so the agent picks the Service.
        ("yarn --cwd apps/web dev", "`procly up <service>`"),
        // Narrowed to one package, so not the Group of the whole Repository.
        ("turbo dev --filter=@acme/web", "`procly up <service>`"),
    ] {
        let reason = denial(&guard(&procly, &main, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains(&format!("Run {instead} instead.")),
            "{command}: {reason}"
        );
        assert!(
            ["web", "api", "dev"].iter().all(|name| reason.contains(name)),
            "{command}: {reason}"
        );
    }
}

/// The reason the Guard gives for `command` run from `dir`, with the command itself left out, so that a command and
/// the same command behind a wrapper can be compared by what the Guard tells the agent to run.
fn instead(procly: &Procly, dir: &Path, command: &str) -> String {
    let reason = denial(&guard(procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
    let quoted = reason.find("` ").map_or(0, |end| end + 2);
    reason[quoted..].to_owned()
}

#[test]
fn the_guard_answers_a_dev_command_behind_a_wrapper_as_it_answers_it_without() {
    // The Group `dev` at the root runs the script its root `package.json` runs, here with turbo, there with bun.
    for (group_run, commands) in [
        (
            "turbo run dev",
            &[
                (
                    "",
                    "cross-env FORCE_COLOR=1 turbo run dev --parallel",
                    "FORCE_COLOR=1 turbo run dev --parallel",
                    "`procly up dev`",
                ),
                (
                    "",
                    "npx cross-env FORCE_COLOR=1 turbo run dev",
                    "FORCE_COLOR=1 turbo run dev",
                    "`procly up dev`",
                ),
                ("apps/web", "dotenv -e .env -- next dev", "next dev", "`procly up web`"),
                (
                    "apps/web",
                    "NODE_EXTRA_CA_CERTS=./ca.pem dotenv -e .env -- next dev --experimental-https",
                    "NODE_EXTRA_CA_CERTS=./ca.pem next dev --experimental-https",
                    "`procly up web`",
                ),
                // A `--` further on belongs to the command behind the wrapper.
                (
                    "apps/web",
                    "dotenv -e .env npm run dev -- --port 3001",
                    "npm run dev -- --port 3001",
                    "`procly up <service>`",
                ),
                (
                    "apps/web",
                    "env-cmd -f .env pnpm dev -- --port 3001",
                    "pnpm dev -- --port 3001",
                    "`procly up <service>`",
                ),
                (
                    "apps/web",
                    "dotenvx run -f .env next dev -- --turbo",
                    "next dev -- --turbo",
                    "`procly up web`",
                ),
                (
                    "apps/web",
                    "dotenvx run --convention nextjs -- next dev",
                    "next dev",
                    "`procly up web`",
                ),
                // The command line `cross-env-shell` hands to a shell, by path and after a `cd`.
                (
                    "apps/web",
                    "./node_modules/.bin/cross-env-shell NODE_ENV=dev \"next dev\"",
                    "next dev",
                    "`procly up web`",
                ),
                (
                    "",
                    "cd apps/web && cross-env-shell NODE_ENV=dev \"next dev\"",
                    "cd apps/web && next dev",
                    "`procly up web`",
                ),
            ][..],
        ),
        (
            "bun run dev",
            &[(
                "",
                "cross-env PORT=3000 bun run dev",
                "PORT=3000 bun run dev",
                "`procly up dev`",
            )][..],
        ),
    ] {
        let (procly, main) = repository_with_a_wrapped_group(group_run);

        for (dir, wrapped, unwrapped, expected) in commands {
            let dir = main.join(dir);
            let without = instead(&procly, &dir, unwrapped);
            assert!(
                without.contains(&format!("Run {expected} instead.")),
                "{unwrapped}: {without}"
            );
            assert_eq!(instead(&procly, &dir, wrapped), without, "{wrapped}");
        }

        // A wrapper in front of a command that starts no dev server hides nothing either.
        for command in [
            "cross-env NODE_ENV=production bun run build",
            "dotenv -e .env -- bun run build",
            "dotenv -e .env npm run build -- next dev",
        ] {
            assert_eq!(denial(&guard(&procly, &main, command)), None, "{command}");
        }
    }
}

/// A repository whose Services `web` and `api` run from `apps/web` and `apps/api`, and whose Group `dev` runs
/// `group_run` and covers both.
fn repository_with_a_wrapped_group(group_run: &str) -> (Procly, PathBuf) {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join("procly.toml"),
        &format!(
            "[services.web]\nrun = 'cd apps/web && next dev'\n[services.api]\nrun = 'cd apps/api && bun run dev'\n\
             [services.dev]\nrun = '{group_run}'\ncovers = ['web', 'api']\n"
        ),
    );
    fs::create_dir_all(main.join("apps/web")).expect("create apps/web");
    fs::create_dir_all(main.join("apps/api")).expect("create apps/api");
    (procly, main)
}

#[test]
fn the_guard_reads_the_value_of_an_option_of_a_wrapper_as_the_wrapper_reads_it() {
    let (procly, main) = repository_with_a_wrapped_group("turbo run dev");
    let web = main.join("apps/web");
    let without = instead(&procly, &web, "next dev");
    assert!(without.contains("Run `procly up web` instead."), "{without}");

    for wrapped in [
        // `--log-level` of `dotenvx run` takes a value.
        "dotenvx run -f .env --log-level error -- next dev",
        "dotenvx run -f .env -l debug -- next dev",
        "dotenvx run -f .env --log-level=error -- next dev",
        // An option whose value is optional takes no word that starts with `-`, and still takes a plain one.
        "dotenv -c -e .env -- next dev",
        "dotenv -c dev -- next dev",
        "dotenvx run --mask -f .env -- next dev",
        "env-cmd -f -e dev -- next dev",
        "env-cmd -e -f .env -- next dev",
    ] {
        assert_eq!(instead(&procly, &web, wrapped), without, "{wrapped}");
    }
}

#[test]
fn the_guard_sends_a_root_dev_command_run_below_the_root_to_the_service_to_pick() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);
    let below = main.join("apps/web");
    std::fs::create_dir_all(&below).unwrap();

    let reason = denial(&guard(&procly, &below, "yarn start")).expect("blocked");

    assert!(reason.contains("Run `procly up <service>`"), "{reason}");
}

#[test]
fn the_guard_names_the_command_it_blocked() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    let reason = denial(&guard(&procly, &main, "cd apps/web && npm run dev")).expect("blocked");

    assert!(reason.starts_with("`npm run dev`"), "{reason}");
}

#[test]
fn the_guard_lets_unrelated_commands_through_without_starting_the_daemon() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    for command in [
        "ls -la",
        "npm test",
        "npm run build",
        "pnpm install",
        "git commit -m 'npm run dev'",
        "echo 'docker compose up'",
        "cat package.json | grep dev",
        "docker compose ps",
        "docker compose run --rm web npm test",
        "cargo test",
        "vite build",
        "curl http://localhost:3000/dev",
        "",
    ] {
        assert_eq!(denial(&guard(&procly, &main, command)), None, "{command}");
    }

    assert!(
        !procly.state_dir().join("procly.sock").exists(),
        "a command the Guard does not know must not start the Daemon"
    );
}

#[test]
fn the_guard_lets_through_what_it_cannot_judge() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    // Another tool, a call without a command, and a input that is not JSON at all.
    let other_tool =
        serde_json::json!({ "tool_name": "Edit", "tool_input": { "command": "npm run dev" }, "cwd": main });
    assert_eq!(denial(&guard_input(&procly, &main, &other_tool)), None);
    let no_command = serde_json::json!({ "tool_name": "Bash", "tool_input": {}, "cwd": main });
    assert_eq!(denial(&guard_input(&procly, &main, &no_command)), None);
    let garbage = guard_input(&procly, &main, &serde_json::json!("not a tool call"));
    assert_eq!(denial(&garbage), None);

    // A directory outside any Repository has no Services for Procly to start, so the command is not blocked.
    let outside = procly.scratch().join("elsewhere");
    fs::create_dir_all(&outside).expect("create the directory");
    assert_eq!(denial(&guard(&procly, &outside, "npm run dev")), None);
}

#[test]
fn the_guard_answers_in_a_repository_that_declares_no_service() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);

    let reason = denial(&guard(&procly, &main, "npm run dev")).expect("blocked");

    assert!(reason.contains("No Service is declared"), "{reason}");
}

#[test]
fn off_makes_the_guard_and_the_rules_block_stand_aside_and_on_restores_them() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);
    let other = git_worktree_add(&main, "app-other");
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let on_rules = read(&main.join("AGENTS.md"));
    assert!(denial(&guard(&procly, &main, "npm run dev")).is_some());

    let off = procly.procly_in(&other, &["off"]);

    assert_success(&off);
    assert!(stdout(&off).starts_with("off"), "{}", stdout(&off));
    // The whole Repository stands aside, from any of its Worktrees, and across a restart of the Daemon.
    procly.stop_daemon();
    assert_eq!(denial(&guard(&procly, &main, "npm run dev")), None);
    assert_eq!(denial(&guard(&procly, &other, "docker compose up")), None);
    let off_rules = read(&main.join("AGENTS.md"));
    assert!(rules_block(&off_rules).contains("Procly is off"), "{off_rules}");
    assert!(!rules_block(&off_rules).contains("procly up <service>"), "{off_rules}");
    assert!(off_rules.starts_with("# App\n\nBuild with make.\n"), "{off_rules}");
    // Nothing was removed: the Guard stays registered.
    assert_eq!(
        settings(&main)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "procly guard"
    );

    let on = procly.procly_in(&main, &["on"]);

    assert_success(&on);
    assert!(stdout(&on).starts_with("on"), "{}", stdout(&on));
    assert_eq!(read(&main.join("AGENTS.md")), on_rules);
    assert!(denial(&guard(&procly, &other, "npm run dev")).is_some());
}

#[test]
fn off_leaves_a_rules_block_the_developer_edited_and_other_repositories_alone() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);
    let elsewhere = git_repository(procly.scratch(), "elsewhere");
    write(&elsewhere.join("procly.toml"), "[services.site]\nrun = 'npm run dev'\n");
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    assert_success(&procly.procly_in(&elsewhere, &["agent", "install"]));
    let edited = read(&main.join("AGENTS.md")).replace("Never start", "Please avoid starting");
    write(&main.join("AGENTS.md"), &edited);
    let untouched = read(&elsewhere.join("AGENTS.md"));

    let off = procly.procly_in(&main, &["off"]);

    assert_success(&off);
    assert_eq!(read(&main.join("AGENTS.md")), edited);
    assert!(stderr(&off).contains("was edited, left as it is"), "{}", stderr(&off));
    assert_eq!(read(&elsewhere.join("AGENTS.md")), untouched);
    assert_eq!(denial(&guard(&procly, &main, "npm run dev")), None);
    assert!(denial(&guard(&procly, &elsewhere, "npm run dev")).is_some());
}

#[test]
fn the_rules_block_installed_while_off_says_so() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);
    assert_success(&procly.procly_in(&main, &["off"]));

    let install = procly.procly_in(&main, &["agent", "install"]);

    assert_success(&install);
    assert!(rules_block(&read(&main.join("AGENTS.md"))).contains("Procly is off"));
    assert!(stderr(&install).contains("off"), "{}", stderr(&install));
    assert_success(&procly.procly_in(&main, &["on"]));
    assert!(rules_block(&read(&main.join("AGENTS.md"))).contains("`procly up <service>`"));
}

/// The line of the Rules block naming the declared Services, `None` when the block has none.
fn services_line(text: &str) -> Option<&str> {
    rules_block(text)
        .lines()
        .find(|line| line.starts_with("- The services of this repository"))
}

/// A Repository whose `procly.toml` declares Services out of alphabetical order and a Group covering 2 of them.
fn repository_with_a_group(procly: &Procly) -> PathBuf {
    let main = repository_with_instructions(procly);
    write(
        &main.join("procly.toml"),
        "[services.worker]\nrun = 'node worker.js'\n\
         [services.dev]\nrun = 'turbo dev'\ncovers = ['web', 'api']\n\
         [services.web]\nrun = 'npm run dev'\n\
         [services.api]\nrun = 'node api.js'\n",
    );
    main
}

/// The oxfmt of the desktop app, a Markdown formatter, `None` when the dependencies of the app are not installed.
fn oxfmt() -> Option<PathBuf> {
    let oxfmt = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/node_modules/.bin/oxfmt");
    if oxfmt.exists() {
        return Some(oxfmt);
    }
    eprintln!("skipped: oxfmt is not installed, run `bun install` in apps/desktop");
    None
}

#[test]
fn a_rules_block_passes_a_markdown_formatter_and_stays_procly_s_once_formatted() {
    let Some(oxfmt) = oxfmt() else {
        return;
    };
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    let file = main.join("AGENTS.md");
    let check = || {
        std::process::Command::new(&oxfmt)
            .arg("--check")
            .arg(&file)
            .output()
            .expect("oxfmt runs")
    };
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    assert_success(&check());
    assert_success(&procly.procly_in(&main, &["off"]));
    assert_success(&check());
    assert_success(&procly.procly_in(&main, &["on"]));
    let written = read(&file);
    // The layout of 0.5.6, which the formatter changes.
    write(
        &file,
        &written
            .replace(&format!("{RULES_OPEN}\n\n"), &format!("{RULES_OPEN}\n"))
            .replace(&format!("\n\n{RULES_CLOSE}"), &format!("\n{RULES_CLOSE}")),
    );
    assert!(!check().status.success(), "the layout of 0.5.6 fails the check");

    let formatted = std::process::Command::new(&oxfmt)
        .arg(&file)
        .output()
        .expect("oxfmt runs");

    assert_success(&formatted);
    assert_eq!(
        read(&file),
        written,
        "the formatter lays the block out as Procly writes it"
    );
    let install = procly.procly_in(&main, &["agent", "install"]);
    assert!(
        stdout(&install).contains(&format!("rules {} unchanged", file.display())),
        "{}",
        stdout(&install)
    );
}

#[test]
fn the_rules_block_names_the_declared_services_and_groups_in_the_order_of_the_file() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);

    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    assert_eq!(
        services_line(&read(&main.join("AGENTS.md"))),
        Some(
            "- The services of this repository: `worker`, `web`, `api`, and the Group `dev` covering `web` and `api`."
        )
    );
}

#[test]
fn the_rules_block_names_only_what_the_versioned_file_declares_never_the_local_one() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    // A personal file, excluded from git, that declares a Service of its own and widens the Group.
    write(
        &main.join("procly.local.toml"),
        "[services.mine]\nrun = 'node mine.js'\n[services.dev]\ncovers = ['web', 'api', 'mine']\n",
    );
    let versioned = Some(
        "- The services of this repository: `worker`, `web`, `api`, and the Group `dev` covering `web` and `api`.",
    );

    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    assert_eq!(services_line(&read(&main.join("AGENTS.md"))), versioned);

    assert_success(&procly.procly_in(&main, &["off"]));
    assert_success(&procly.procly_in(&main, &["on"]));
    assert_eq!(services_line(&read(&main.join("AGENTS.md"))), versioned);
}

#[test]
fn the_rules_block_of_a_repository_with_no_declared_service_names_none() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);

    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    let text = read(&main.join("AGENTS.md"));
    assert!(rules_block(&text).contains("`procly up <service>`"), "{text}");
    assert_eq!(services_line(&text), None, "{text}");
}

#[test]
fn the_off_rules_block_names_no_service_and_on_names_them_again() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let on_rules = read(&main.join("AGENTS.md"));

    assert_success(&procly.procly_in(&main, &["off"]));

    let off_rules = read(&main.join("AGENTS.md"));
    assert_eq!(
        rules_block(&off_rules),
        "\n\n## Procly (off)\n\nProcly is off for this repository. Start dev servers and containers with their usual \
         commands, and do not run `procly up`.\n\nThe developer turns it back on with `procly on`.\n\n"
    );
    assert_success(&procly.procly_in(&main, &["on"]));
    assert_eq!(read(&main.join("AGENTS.md")), on_rules);
    assert!(services_line(&on_rules).is_some(), "{on_rules}");
}

#[test]
fn the_rules_block_starts_after_a_blank_line_whatever_the_end_of_the_file() {
    for (before, separator) in [
        ("# App\n\nBuild with make.\n", "\n"),
        ("# App\n\nBuild with make.", "\n\n"),
        ("# App\n\nBuild with make.\n\n", ""),
    ] {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), "app");
        write(&main.join("CLAUDE.md"), before);

        assert_success(&procly.procly_in(&main, &["agent", "install"]));

        let text = read(&main.join("CLAUDE.md"));
        assert!(
            text.starts_with(&format!("{before}{separator}{RULES_OPEN}\n")),
            "{before:?} became {text:?}"
        );
        // A second install leaves the file as it is, with no blank line added on each run.
        assert_success(&procly.procly_in(&main, &["agent", "install"]));
        assert_eq!(read(&main.join("CLAUDE.md")), text);
    }
}

#[test]
fn a_rules_block_in_an_empty_or_absent_file_starts_on_its_first_line() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main.join("CLAUDE.md"), "");
    let other = git_worktree_add(&main, "app-other");

    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    assert_success(&procly.procly_in(&other, &["agent", "install"]));

    assert!(read(&main.join("CLAUDE.md")).starts_with(RULES_OPEN));
    assert!(read(&other.join("AGENTS.md")).starts_with(RULES_OPEN));
}

#[test]
fn the_guard_sends_a_compose_command_on_the_declared_compose_file_to_procly_up_and_names_the_setting_otherwise() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    let api = main.join("apps/api");
    std::fs::create_dir_all(&api).unwrap();
    write(&api.join("docker-compose.yml"), "services: {}\n");
    let services = "[services.db]\ncompose = 'postgres'\n[services.cache]\ncompose = 'redis'\n";

    write(&main.join("procly.toml"), services);
    for (dir, command) in [
        (&main, "docker compose -f apps/api/docker-compose.yml up -d"),
        (&main, "cd apps/api && docker compose up -d"),
        (&api, "docker compose up -d"),
    ] {
        let reason = denial(&guard(&procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains("Declare it with `compose_file = \"apps/api/docker-compose.yml\"`")
                && !reason.contains("Declared Services"),
            "{command}: {reason}"
        );
    }

    write(
        &main.join("procly.toml"),
        &format!("[settings]\ncompose_file = 'apps/api/docker-compose.yml'\n{services}"),
    );
    for (dir, command) in [
        (&main, "docker compose -f apps/api/docker-compose.yml up -d"),
        (&main, "cd apps/api && docker compose up -d"),
        (&api, "docker compose up -d"),
    ] {
        let reason = denial(&guard(&procly, dir, command)).unwrap_or_else(|| panic!("{command} went through"));
        assert!(
            reason.contains("Run `procly up cache && procly up db` instead."),
            "{command}: {reason}"
        );
    }
}

/// `git status --porcelain` of `dir`, run as the tests run git, so that only changes git sees are listed.
fn git_status(dir: &Path) -> String {
    let mut command = std::process::Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .expect("git runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("git prints UTF-8")
}

/// A Repository whose team versions an `AGENTS.md` and no Procly file, where one developer declares a Service in
/// `procly.local.toml` alone.
fn repository_used_by_one_developer(procly: &Procly) -> PathBuf {
    let main = git_repository(procly.scratch(), "shared");
    write(&main.join("AGENTS.md"), "# Shared\n\nBuild with make.\n");
    common::git(&main, &["add", "AGENTS.md"]);
    common::git(&main, &["commit", "--quiet", "--message", "agents"]);
    write(
        &main.join("procly.local.toml"),
        "[services.web]\nrun = \"npm run dev\"\n",
    );
    main
}

fn local_settings(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&read(&dir.join(".claude/settings.local.json"))).expect("the settings are JSON")
}

fn exclude_file(main: &Path) -> String {
    read(&main.join(".git/info/exclude"))
}

#[test]
fn a_local_install_writes_the_guard_into_the_personal_settings_and_nothing_git_tracks() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    let agents = read(&main.join("AGENTS.md"));

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--json"]);

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert_eq!(report["local"], true, "{report}");
    assert_eq!(report["rules"], serde_json::Value::Null, "{report}");
    assert_eq!(report["guard"]["outcome"], "written", "{report}");
    assert_eq!(
        local_settings(&main)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "procly guard"
    );
    assert!(!main.join(".claude/settings.json").exists());
    assert_eq!(read(&main.join("AGENTS.md")), agents);
    let exclude = exclude_file(&main);
    assert!(exclude.contains("/.claude/settings.local.json"), "{exclude}");
    assert!(exclude.contains("/procly.local.toml"), "{exclude}");
    assert_eq!(git_status(&main), "", "git sees no change");

    let second = procly.procly_in(&main, &["agent", "install", "--local"]);

    assert_success(&second);
    assert_eq!(
        stdout(&second).trim(),
        format!("guard {} unchanged", main.join(".claude/settings.local.json").display())
    );
    assert_eq!(exclude_file(&main), exclude);
}

#[test]
fn a_local_install_writes_the_rules_block_into_the_file_it_names_and_excludes_it() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--file", "CLAUDE.local.md"]);

    assert_success(&output);
    assert!(rules_block(&read(&main.join("CLAUDE.local.md"))).contains("`procly up <service>`"));
    assert!(
        exclude_file(&main).contains("/CLAUDE.local.md"),
        "{}",
        exclude_file(&main)
    );
    assert_eq!(git_status(&main), "", "git sees no change");

    // A later install that names no file keeps the file excluded.
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));
    assert!(
        exclude_file(&main).contains("/CLAUDE.local.md"),
        "{}",
        exclude_file(&main)
    );
}

#[test]
fn an_install_without_local_leaves_the_guard_in_the_personal_settings() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));
    let personal = read(&main.join(".claude/settings.local.json"));

    let output = procly.procly_in(&main, &["agent", "install", "--json"]);

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert_eq!(report["guard"]["outcome"], "unchanged", "{report}");
    assert!(
        report["guard"]["file"]
            .as_str()
            .is_some_and(|file| file.ends_with(".claude/settings.local.json")),
        "{report}"
    );
    assert!(!main.join(".claude/settings.json").exists());
    assert_eq!(read(&main.join(".claude/settings.local.json")), personal);
    assert!(stderr(&output).contains("the Guard stays in"), "{}", stderr(&output));
}

#[test]
fn an_edited_guard_in_the_personal_settings_is_left_as_it_is() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));
    write(
        &main.join(".claude/settings.local.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash|Edit","hooks":[{"type":"command","command":"procly guard"}]}]}}"#,
    );

    let output = procly.procly_in(&main, &["agent", "install", "--local"]);

    assert_success(&output);
    assert!(stdout(&output).contains("edited"), "{}", stdout(&output));
    assert_eq!(local_settings(&main)["hooks"]["PreToolUse"][0]["matcher"], "Bash|Edit");
}

#[test]
fn eject_takes_out_the_guard_and_the_exclusions_of_a_local_install() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));

    let output = procly.procly_in(&main, &["eject"]);

    assert_success(&output);
    assert!(
        !main.join(".claude/settings.local.json").exists(),
        "{}",
        stdout(&output)
    );
    let exclude = exclude_file(&main);
    assert!(!exclude.contains("procly managed block: local-exclusions"), "{exclude}");
    assert!(!exclude.contains("/.claude/settings.local.json"), "{exclude}");
}

#[test]
fn eject_of_the_repository_takes_out_the_local_exclusions_shared_by_its_worktrees() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    let other = git_worktree_add(&main, "shared-feature");
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));

    assert_success(&procly.procly_in(&other, &["eject"]));
    assert!(
        exclude_file(&main).contains("procly managed block: local-exclusions"),
        "another Worktree still shares the exclude file"
    );

    assert_success(&procly.procly_in(&other, &["eject", "--repository"]));
    assert!(!exclude_file(&main).contains("procly managed block: local-exclusions"));
    assert!(!main.join(".claude/settings.local.json").exists());
}

#[test]
fn a_local_install_keeps_a_guard_the_settings_of_the_repository_already_hold() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let shared = read(&main.join(".claude/settings.json"));

    let output = procly.procly_in(&main, &["agent", "install", "--local"]);

    assert_success(&output);
    assert_eq!(read(&main.join(".claude/settings.json")), shared);
    assert!(!main.join(".claude/settings.local.json").exists());
    assert!(stderr(&output).contains("the Guard stays in"), "{}", stderr(&output));
}

#[test]
fn a_local_install_after_the_shared_settings_were_checked_out_writes_the_personal_settings() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    // The developer gives the settings of the team back, as `git checkout` would: Procly's record of them remains.
    fs::remove_file(main.join(".claude/settings.json")).expect("remove the settings");

    let output = procly.procly_in(&main, &["agent", "install", "--local"]);

    assert_success(&output);
    assert!(!main.join(".claude/settings.json").exists(), "{}", stderr(&output));
    assert_eq!(
        local_settings(&main)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "procly guard"
    );
}

#[test]
fn a_local_install_refuses_an_instruction_file_git_tracks() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    let agents = read(&main.join("AGENTS.md"));

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--file", "AGENTS.md"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    assert!(stderr(&output).contains("is tracked by git"), "{}", stderr(&output));
    assert_eq!(read(&main.join("AGENTS.md")), agents);
}

#[test]
fn a_local_install_leaves_a_gitignore_that_holds_the_exclusions_as_it_is() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    let gitignore =
        "# >>> procly managed block: exclusions >>>\n/.env.procly\n# <<< procly managed block: exclusions <<<\n";
    write(&main.join(".gitignore"), gitignore);
    common::git(&main, &["add", ".gitignore"]);
    common::git(&main, &["commit", "--quiet", "--message", "ignore"]);

    assert_success(&procly.procly_in(&main, &["agent", "install", "--local"]));

    assert_eq!(read(&main.join(".gitignore")), gitignore);
}

/// `procly guard --agent <agent>` reading `input`, run from `dir`.
fn guard_of(procly: &Procly, agent: &str, dir: &Path, input: &serde_json::Value) -> Output {
    let mut child = procly
        .command()
        .current_dir(dir)
        .args(["guard", "--agent", agent])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("procly guard runs");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input.to_string().as_bytes())
        .expect("write the call");
    child.wait_with_output().expect("procly guard ends")
}

/// The answer of the Guard of Cursor to `command` run from `dir`.
fn cursor_answer(procly: &Procly, dir: &Path, command: &str) -> serde_json::Value {
    let output = guard_of(
        procly,
        "cursor",
        dir,
        &serde_json::json!({ "hook_event_name": "beforeShellExecution", "command": command, "cwd": dir }),
    );
    assert_success(&output);
    serde_json::from_str(&stdout(&output)).expect("the Guard of Cursor always answers in JSON")
}

#[test]
fn the_guard_of_cursor_denies_a_dev_command_and_allows_the_rest_in_json() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);

    let denied = cursor_answer(&procly, &main, "npm run dev");
    assert_eq!(denied["permission"], "deny", "{denied}");
    assert!(
        denied["agent_message"]
            .as_str()
            .is_some_and(|text| text.contains("Run `procly up web`")),
        "{denied}"
    );
    assert_eq!(denied["user_message"], denied["agent_message"]);

    assert_eq!(
        cursor_answer(&procly, &main, "ls -la"),
        serde_json::json!({ "permission": "allow" })
    );

    assert_success(&procly.procly_in(&main, &["off"]));
    assert_eq!(
        cursor_answer(&procly, &main, "npm run dev"),
        serde_json::json!({ "permission": "allow" })
    );

    let garbage = guard_of(&procly, "cursor", &main, &serde_json::json!("not a call"));
    assert_success(&garbage);
    assert_eq!(stdout(&garbage).trim(), r#"{"permission":"allow"}"#);
}

#[test]
fn the_guard_of_codex_denies_a_dev_command_as_claude_code_does() {
    let procly = Procly::new();
    let main = repository_with_services(&procly);
    let call = |command: &str| {
        serde_json::json!({
            "session_id": "s",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_use_id": "t",
            "tool_input": { "command": command },
            "cwd": main,
        })
    };

    let reason = denial(&guard_of(&procly, "codex", &main, &call("npm run dev"))).expect("denied");
    assert!(reason.contains("Run `procly up web`"), "{reason}");
    assert_eq!(denial(&guard_of(&procly, "codex", &main, &call("ls"))), None);
}

#[test]
fn an_install_for_codex_and_cursor_writes_their_hooks_files_and_leaves_claude_code_alone() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);

    let output = procly.procly_in(
        &main,
        &["agent", "install", "--agent", "codex", "--agent", "cursor", "--json"],
    );

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert_eq!(report["guard"], serde_json::Value::Null, "{report}");
    let agents: Vec<&str> = report["guards"]
        .as_array()
        .expect("guards is a list")
        .iter()
        .map(|guard| guard["agent"].as_str().expect("an agent"))
        .collect();
    assert_eq!(agents, ["codex", "cursor"]);
    assert!(!main.join(".claude/settings.json").exists());
    let codex: serde_json::Value = serde_json::from_str(&read(&main.join(".codex/hooks.json"))).expect("JSON");
    assert_eq!(codex["hooks"]["PreToolUse"][0]["matcher"], "^Bash$");
    assert_eq!(codex["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "procly guard");
    let cursor: serde_json::Value = serde_json::from_str(&read(&main.join(".cursor/hooks.json"))).expect("JSON");
    assert_eq!(cursor["version"], 1);
    assert_eq!(
        cursor["hooks"]["beforeShellExecution"][0]["command"],
        r#"procly guard --agent cursor || echo '{"permission":"allow"}'"#
    );

    let again = procly.procly_in(&main, &["agent", "install", "--agent", "cursor", "--agent", "codex"]);
    assert_success(&again);
    assert_eq!(stdout(&again).matches("unchanged").count(), 3, "{}", stdout(&again));
}

#[test]
fn an_install_without_an_agent_equips_claude_code_alone() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);

    assert_success(&procly.procly_in(&main, &["agent", "install"]));

    assert!(main.join(".claude/settings.json").exists());
    assert!(!main.join(".codex").exists());
    assert!(!main.join(".cursor").exists());
}

#[test]
fn an_edited_guard_of_cursor_is_left_as_it_is() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "cursor"]));
    write(
        &main.join(".cursor/hooks.json"),
        r#"{"version":1,"hooks":{"beforeShellExecution":[{"command":"procly guard --agent cursor || echo '{\"permission\":\"allow\"}'","timeout":5}]}}"#,
    );

    let output = procly.procly_in(&main, &["agent", "install", "--agent", "cursor"]);

    assert_success(&output);
    assert!(stdout(&output).contains("edited"), "{}", stdout(&output));
}

#[test]
fn a_local_install_for_cursor_excludes_its_hooks_file_and_refuses_one_git_tracks() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    assert_success(&procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]));
    assert!(
        exclude_file(&main).contains("/.cursor/hooks.json"),
        "{}",
        exclude_file(&main)
    );
    assert_eq!(git_status(&main), "", "git sees no change");

    let tracked = git_repository(procly.scratch(), "tracked");
    write(&tracked.join(".cursor/hooks.json"), r#"{"version":1,"hooks":{}}"#);
    common::git(&tracked, &["add", ".cursor/hooks.json"]);
    common::git(&tracked, &["commit", "--quiet", "--message", "cursor"]);

    let refused = procly.procly_in(&tracked, &["agent", "install", "--local", "--agent", "cursor"]);
    assert_eq!(refused.status.code(), Some(125), "{}", stderr(&refused));
    assert_eq!(read(&tracked.join(".cursor/hooks.json")), r#"{"version":1,"hooks":{}}"#);
}

#[test]
fn eject_takes_out_the_guards_of_codex_and_cursor() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(
        &main.join(".cursor/hooks.json"),
        r#"{"version":1,"hooks":{"afterFileEdit":[{"command":"fmt"}]}}"#,
    );
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "codex", "--agent", "cursor"]));

    assert_success(&procly.procly_in(&main, &["eject"]));

    assert!(!main.join(".codex/hooks.json").exists());
    assert_eq!(
        read(&main.join(".cursor/hooks.json")),
        r#"{"version":1,"hooks":{"afterFileEdit":[{"command":"fmt"}]}}"#
    );
}

#[test]
fn the_guard_of_cursor_allows_in_json_when_the_daemon_cannot_answer() {
    let procly = Procly::new();
    // No git Repository here, so the Daemon answers with an error and the Guard must still let the command through.
    let outside = procly.scratch().join("outside");
    fs::create_dir_all(&outside).expect("create the directory");

    assert_eq!(
        cursor_answer(&procly, &outside, "npm run dev"),
        serde_json::json!({ "permission": "allow" })
    );
}

#[test]
fn the_hook_of_cursor_allows_when_procly_is_too_old_to_know_the_agent() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "cursor"]));
    let hooks: serde_json::Value = serde_json::from_str(&read(&main.join(".cursor/hooks.json"))).expect("JSON");
    let command = hooks["hooks"]["beforeShellExecution"][0]["command"]
        .as_str()
        .expect("a command")
        .to_owned();
    // A Procly that rejects `--agent` as clap does, with exit code 2.
    let bin = procly.scratch().join("old-bin");
    write(
        &bin.join("procly"),
        "#!/bin/sh\necho \"error: unexpected argument '--agent' found\" >&2\nexit 2\n",
    );
    fs::set_permissions(bin.join("procly"), std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make the old procly executable");

    let output = std::process::Command::new("/bin/sh")
        .args(["-c", &command])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .current_dir(&main)
        .stdin(Stdio::null())
        .output()
        .expect("sh runs");

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), r#"{"permission":"allow"}"#);
}

#[test]
fn a_local_install_for_codex_excludes_its_hooks_file() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    assert_success(&procly.procly_in(&main, &["agent", "install", "--local", "--agent", "codex"]));

    assert!(
        exclude_file(&main).contains("/.codex/hooks.json"),
        "{}",
        exclude_file(&main)
    );
    assert_eq!(git_status(&main), "", "git sees no change");
}

#[test]
fn a_local_install_leaves_a_guard_of_cursor_the_team_versions_where_it_is() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "cursor"]));
    // The team commits what the plain install wrote, the Rules block included.
    common::git(&main, &["add", ".cursor/hooks.json", "AGENTS.md"]);
    common::git(&main, &["commit", "--quiet", "--message", "cursor guard"]);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]);

    assert_success(&output);
    assert!(stdout(&output).contains("unchanged"), "{}", stdout(&output));
    assert_eq!(git_status(&main), "", "git sees no change");
}

#[test]
fn a_hooks_file_of_the_wrong_shape_stops_the_install_before_anything_is_written() {
    let procly = Procly::new();
    let main = repository_with_instructions(&procly);
    write(&main.join(".cursor/hooks.json"), "[]");

    let output = procly.procly_in(&main, &["agent", "install", "--agent", "claude", "--agent", "cursor"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    assert!(!main.join(".claude/settings.json").exists());
    assert_eq!(read(&main.join(".cursor/hooks.json")), "[]");
}

#[test]
fn a_local_install_for_cursor_writes_a_rule_cursor_always_applies_naming_the_local_services() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor", "--json"]);

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert_eq!(report["cursor_rules"]["outcome"], "written", "{report}");
    let rule = read(&main.join(CURSOR_RULE));
    assert!(
        rule.starts_with("---\n") && rule.contains("\nalwaysApply: true\n---\n"),
        "{rule}"
    );
    let block = rules_block(&rule);
    assert!(block.contains("`procly up <service>`"), "{rule}");
    assert!(
        block.contains("`web`"),
        "the Services of procly.local.toml are named: {rule}"
    );
    let exclude = exclude_file(&main);
    assert!(exclude.contains(&format!("/{CURSOR_RULE}")), "{exclude}");
    assert_eq!(git_status(&main), "", "git sees no change");

    let again = procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]);

    assert_success(&again);
    assert!(
        stdout(&again).contains(&format!("rules {} unchanged", main.join(CURSOR_RULE).display())),
        "{}",
        stdout(&again)
    );
    assert_eq!(read(&main.join(CURSOR_RULE)), rule);
}

#[test]
fn a_local_install_that_leaves_cursor_out_writes_no_cursor_rule() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--json"]);

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert!(report.get("cursor_rules").is_none(), "{report}");
    assert!(!main.join(".cursor").exists());
}

#[test]
fn a_local_install_refuses_a_cursor_rule_git_tracks() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    write(&main.join(CURSOR_RULE), "# The rule of the team\n");
    common::git(&main, &["add", CURSOR_RULE]);
    common::git(&main, &["commit", "--quiet", "--message", "cursor rule"]);
    let before = git_status(&main);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    assert_eq!(read(&main.join(CURSOR_RULE)), "# The rule of the team\n");
    assert_eq!(git_status(&main), before, "nothing was written");
    assert!(!exclude_file(&main).contains(CURSOR_RULE), "{}", exclude_file(&main));
}

#[test]
fn off_and_on_rewrite_the_cursor_rule_and_keep_its_frontmatter() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]));
    let on = read(&main.join(CURSOR_RULE));

    assert_success(&procly.procly_in(&main, &["off"]));

    let off = read(&main.join(CURSOR_RULE));
    assert!(rules_block(&off).contains("## Procly (off)"), "{off}");
    assert!(off.contains("\nalwaysApply: true\n"), "{off}");

    assert_success(&procly.procly_in(&main, &["on"]));

    assert_eq!(
        read(&main.join(CURSOR_RULE)),
        on,
        "the rule names the same Services again"
    );
}

#[test]
fn a_cursor_rule_a_plain_install_writes_names_only_the_versioned_services() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    let output = procly.procly_in(&main, &["agent", "install", "--file", CURSOR_RULE]);

    assert_success(&output);
    // Not excluded from git, so it may be committed: what procly.local.toml declares stays out of it.
    let rule = read(&main.join(CURSOR_RULE));
    assert!(rules_block(&rule).contains("`procly up <service>`"), "{rule}");
    assert!(!rule.contains("`web`"), "{rule}");

    assert_success(&procly.procly_in(&main, &["off"]));
    assert_success(&procly.procly_in(&main, &["on"]));

    assert_eq!(read(&main.join(CURSOR_RULE)), rule);
}

#[test]
fn a_local_install_refuses_a_cursor_rule_cursor_would_not_always_apply() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    let own = "---\ndescription: mine\nalwaysApply: false\n---\n\nUse tabs.\n";
    write(&main.join(CURSOR_RULE), own);

    let output = procly.procly_in(&main, &["agent", "install", "--local", "--agent", "cursor"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    assert!(stderr(&output).contains("alwaysApply: true"), "{}", stderr(&output));
    assert_eq!(read(&main.join(CURSOR_RULE)), own);
    assert!(!main.join(".cursor/hooks.json").exists(), "nothing was written");
}

#[test]
fn a_cursor_rule_named_with_file_too_is_written_once_with_its_metadata() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);

    let output = procly.procly_in(
        &main,
        &[
            "agent",
            "install",
            "--local",
            "--agent",
            "cursor",
            "--file",
            CURSOR_RULE,
            "--json",
        ],
    );

    assert_success(&output);
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the report is JSON");
    assert_eq!(report["rules"], serde_json::Value::Null, "{report}");
    assert_eq!(report["cursor_rules"]["outcome"], "written", "{report}");
    let rule = read(&main.join(CURSOR_RULE));
    assert!(rule.starts_with("---\n"), "{rule}");
    assert_eq!(rule.matches("procly managed block: rules >>>").count(), 1, "{rule}");
}

/// Puts the Rules block `block`, as a release wrote it, into the `AGENTS.md` of the Worktree `dir`, with no record.
fn put_block(dir: &Path, block: &str) {
    write(&dir.join("AGENTS.md"), &format!("# App\n\nBuild with make.\n\n{block}"));
}

/// What a fresh `agent install` writes into the `AGENTS.md` of a Repository made by [`repository_with_a_group`].
fn freshly_installed(procly: &Procly) -> String {
    let fresh = git_repository(procly.scratch(), "fresh");
    let main = repository_with_a_group(procly);
    write(&fresh.join("AGENTS.md"), "# App\n\nBuild with make.\n");
    write(&fresh.join("procly.toml"), &read(&main.join("procly.toml")));
    assert_success(&procly.procly_in(&fresh, &["agent", "install"]));
    read(&fresh.join("AGENTS.md"))
}

#[test]
fn a_rules_block_of_any_release_is_updated_where_procly_never_recorded_it() {
    for (release, block) in RELEASED_RULES {
        let procly = Procly::new();
        let fresh = freshly_installed(&procly);
        let main = procly.scratch().join("app");
        put_block(&main, block);

        let output = procly.procly_in(&main, &["agent", "install"]);

        assert_success(&output);
        assert_eq!(stderr(&output), "", "{release}");
        assert_eq!(read(&main.join("AGENTS.md")), fresh, "{release}");
    }
}

#[test]
fn a_committed_rules_block_is_updated_in_another_worktree_and_after_a_branch_switch() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    let older = RELEASED_RULES[2].1;
    put_block(&main, older);
    common::git(&main, &["add", "."]);
    common::git(&main, &["commit", "--quiet", "--message", "procly"]);
    let other = git_worktree_add(&main, "app-other");
    common::git(&main, &["branch", "older"]);

    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    let updated = read(&main.join("AGENTS.md"));
    assert_ne!(rules_block(&updated), rules_block(older));
    assert_success(&procly.procly_in(&other, &["agent", "install"]));
    assert_eq!(read(&other.join("AGENTS.md")), updated, "another Worktree");
    let third = git_worktree_add(&main, "app-third");
    assert_success(&procly.procly_in(&third, &["agent", "update"]));
    assert_eq!(
        read(&third.join("AGENTS.md")),
        updated,
        "another Worktree, with an update"
    );

    // The record now names the newer block, and the checkout brings the older one back.
    common::git(&main, &["stash", "--quiet", "--include-untracked"]);
    common::git(&main, &["switch", "--quiet", "older"]);
    assert_eq!(rules_block(&read(&main.join("AGENTS.md"))), rules_block(older));
    let again = procly.procly_in(&main, &["agent", "install"]);
    assert_success(&again);
    assert_eq!(stderr(&again), "");
    assert_eq!(read(&main.join("AGENTS.md")), updated, "after a branch switch");
}

#[test]
fn off_and_on_rewrite_the_rules_block_of_a_past_release() {
    for (recorded, (release, block)) in [false, true]
        .into_iter()
        .flat_map(|recorded| RELEASED_RULES.map(|released| (recorded, released)))
    {
        let procly = Procly::new();
        let fresh = freshly_installed(&procly);
        let main = procly.scratch().join("app");
        if recorded {
            assert_success(&procly.procly_in(&main, &["agent", "install"]));
        }
        put_block(&main, block);

        let off = procly.procly_in(&main, &["off"]);

        assert_success(&off);
        assert_eq!(stderr(&off), "", "{release}, recorded: {recorded}");
        let text = read(&main.join("AGENTS.md"));
        assert!(
            rules_block(&text).contains("Procly is off"),
            "{release}, recorded: {recorded}: {text}"
        );
        assert_success(&procly.procly_in(&main, &["on"]));
        assert_eq!(read(&main.join("AGENTS.md")), fresh, "{release}, recorded: {recorded}");
    }
}

/// Every file of the Worktree `dir` but the ones of git, with its content.
fn files_of(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut directories = vec![dir.to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).expect("list the directory") {
            let path = entry.expect("read the entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != ".git") {
                    directories.push(path);
                }
            } else {
                files.insert(path.clone(), fs::read(&path).expect("read the file"));
            }
        }
    }
    files
}

#[test]
fn an_update_rewrites_the_rules_block_of_a_past_release_then_changes_nothing() {
    for (release, block) in RELEASED_RULES {
        let procly = Procly::new();
        let fresh = freshly_installed(&procly);
        let main = procly.scratch().join("app");
        put_block(&main, block);

        let update = procly.procly_in(&main, &["agent", "update"]);

        assert_success(&update);
        let file = main.canonicalize().expect("canonicalize").join("AGENTS.md");
        let outcome = if release == "0.6.0" { "unchanged" } else { "written" };
        assert_eq!(stdout(&update), format!("rules {} {outcome}\n", file.display()));
        assert_eq!(stderr(&update), "", "{release}");
        assert_eq!(read(&file), fresh, "{release}");
        let before = files_of(&main);
        let again = procly.procly_in(&main, &["agent", "update"]);
        assert_success(&again);
        assert_eq!(stdout(&again), format!("rules {} unchanged\n", file.display()));
        assert_eq!(files_of(&main), before, "{release}");
    }
}

/// Makes the Guard of `file` one an earlier Procly wrote and recorded, and gives back the text it has once updated.
fn outdated_guard(procly: &Procly, file: &Path) -> String {
    let current = read(file);
    let mut settings: serde_json::Value = serde_json::from_str(&current).expect("the settings are JSON");
    let hooks = settings["hooks"].as_object_mut().expect("the hooks are an object");
    let group = hooks
        .values_mut()
        .find_map(|groups| groups.get_mut(0))
        .expect("the Guard is registered");
    group["timeout"] = serde_json::json!(5);
    let compact = serde_json::to_string(group).expect("the group is JSON");
    write(
        file,
        &serde_json::to_string_pretty(&settings).expect("the settings are JSON"),
    );
    // The Daemon reads the record once, so the next one reads it changed. An earlier call may have stopped it.
    assert_success(&procly.procly(&["status"]));
    procly.stop_daemon();
    let record = procly.state_dir().join("managed-blocks.json");
    let mut document: serde_json::Value = serde_json::from_str(&read(&record)).expect("the record is JSON");
    let blocks = document["blocks"].as_array_mut().expect("the blocks are a list");
    let block = blocks
        .iter_mut()
        .find(|block| block["block"] == "guard" && block["file"].as_str() == file.to_str())
        .expect("the Guard is recorded");
    block["fingerprint"] = serde_json::json!(fingerprint(&compact));
    write(&record, &document.to_string());
    current
}

/// The fingerprint Procly records for `text`, FNV-1a over 64 bits.
fn fingerprint(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("fnv1a64:{hash:016x}")
}

#[test]
fn an_update_covers_the_agents_an_install_named_without_its_flags() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(
        &main,
        &[
            "agent",
            "install",
            "--agent",
            "codex",
            "--agent",
            "cursor",
            "--file",
            "docs/agents.md",
        ],
    ));
    let guards = [".codex/hooks.json", ".cursor/hooks.json"].map(|name| main.join(name));
    let current = guards.each_ref().map(|file| outdated_guard(&procly, file));
    let named = main.join("docs/agents.md");
    let fresh = read(&named);
    write(&named, RELEASED_RULES[0].1);
    let before: Vec<PathBuf> = files_of(&main).into_keys().collect();

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(
        stdout(&update),
        format!(
            "rules {} written\nguard {} written\nguard {} written\n",
            named.display(),
            guards[0].display(),
            guards[1].display()
        )
    );
    assert_eq!(read(&named), fresh);
    for (file, current) in guards.iter().zip(&current) {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&read(file)).expect("JSON"),
            serde_json::from_str::<serde_json::Value>(current).expect("JSON"),
        );
    }
    // Claude Code was left out of the install, and stays out.
    assert_eq!(files_of(&main).into_keys().collect::<Vec<_>>(), before);
}

#[test]
fn an_update_of_a_local_install_writes_nothing_git_tracks() {
    let procly = Procly::new();
    let main = repository_used_by_one_developer(&procly);
    assert_success(&procly.procly_in(
        &main,
        &["agent", "install", "--local", "--agent", "claude", "--agent", "cursor"],
    ));
    let rule = main.join(CURSOR_RULE);
    let current = read(&rule);
    write(
        &rule,
        &current.replace(
            "with each of its ports and, when known, its URL",
            "with its URL and port",
        ),
    );
    let guard = outdated_guard(&procly, &main.join(".claude/settings.local.json"));
    let before: Vec<PathBuf> = files_of(&main).into_keys().collect();

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(read(&rule), current, "{}", stdout(&update));
    assert_eq!(
        local_settings(&main),
        serde_json::from_str::<serde_json::Value>(&guard).expect("JSON")
    );
    assert_eq!(files_of(&main).into_keys().collect::<Vec<_>>(), before);
    assert_eq!(git_status(&main), "");
}

#[test]
fn an_update_puts_back_nothing_the_developer_removed() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "claude", "--agent", "codex"]));
    write(&main.join("AGENTS.md"), "# App\n");
    write(&main.join(".claude/settings.json"), "{}\n");
    let before = files_of(&main);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(
        stdout(&update),
        format!("guard {} unchanged\n", main.join(".codex/hooks.json").display())
    );
    assert_eq!(files_of(&main), before);
}

#[test]
fn an_update_with_nothing_installed_names_the_install_and_writes_nothing() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    let before = files_of(&main);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(stdout(&update), "");
    assert!(
        stderr(&update).contains("`procly agent install`"),
        "{}",
        stderr(&update)
    );
    assert_eq!(files_of(&main), before);
}

#[test]
fn an_update_leaves_an_edited_block_byte_for_byte() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    for (release, block) in RELEASED_RULES {
        put_block(&main, &block.replace("Never start", "Please avoid starting"));
        let before = files_of(&main);

        for command in [
            &["agent", "update"][..],
            &["agent", "install", "--agent", "codex"],
            &["off"],
            &["on"],
        ] {
            let output = procly.procly_in(&main, command);

            assert_success(&output);
            assert!(
                stderr(&output).contains("was edited, left as it is"),
                "{release}, {command:?}: {}",
                stderr(&output)
            );
            assert_eq!(
                files_of(&main)[&main.join("AGENTS.md")],
                before[&main.join("AGENTS.md")],
                "{release}, {command:?}"
            );
        }
    }
}

#[test]
fn an_update_with_a_configuration_that_cannot_be_read_writes_nothing() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    put_block(&main, RELEASED_RULES[2].1);
    write(&main.join("procly.toml"), "[services.web]\nrunn = 'npm run dev'\n");
    let before = files_of(&main);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_eq!(update.status.code(), Some(125), "{}", stderr(&update));
    assert!(stderr(&update).contains("runn"), "{}", stderr(&update));
    assert_eq!(files_of(&main), before);
}

#[test]
fn an_update_with_a_hooks_file_of_the_wrong_shape_writes_nothing() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    put_block(&main, RELEASED_RULES[2].1);
    write(
        &main.join(".codex/hooks.json"),
        "// Not JSON, and it names `procly guard`.",
    );
    let before = files_of(&main);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_eq!(update.status.code(), Some(125), "{}", stderr(&update));
    assert!(stderr(&update).contains("hooks.json"), "{}", stderr(&update));
    assert_eq!(files_of(&main), before);

    // One that names no Guard is the business of the developer.
    write(&main.join(".codex/hooks.json"), "// Mine, with a comment.");
    let update = procly.procly_in(&main, &["agent", "update"]);
    assert_success(&update);
    assert_eq!(
        stdout(&update),
        format!("rules {} written\n", main.join("AGENTS.md").display())
    );
}

#[test]
fn an_update_takes_none_of_the_flags_of_the_install() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);

    for flag in ["--local", "--agent=codex", "--file=AGENTS.md", "AGENTS.md"] {
        let update = procly.procly_in(&main, &["agent", "update", flag]);
        assert_eq!(update.status.code(), Some(2), "{flag}: {}", stderr(&update));
    }
}

#[test]
fn an_update_while_off_writes_the_block_that_says_so() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["off"]));
    put_block(&main, RELEASED_RULES[2].1);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert!(rules_block(&read(&main.join("AGENTS.md"))).contains("Procly is off"));
    assert!(stderr(&update).contains("`procly on`"), "{}", stderr(&update));
}

#[test]
fn an_update_prints_one_json_document() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install", "--agent", "cursor"]));
    put_block(&main, RELEASED_RULES[2].1);

    let update = procly.procly_in(&main, &["agent", "update", "--json"]);

    assert_eq!(
        common::json_succeeded(&update),
        serde_json::json!({
            "schema_version": 1,
            "off": false,
            "rules": [{ "file": main.join("AGENTS.md"), "outcome": "written" }],
            "guards": [{
                "agent": "cursor",
                "file": main.join(".cursor/hooks.json"),
                "outcome": "unchanged",
            }],
        })
    );
}

#[test]
fn an_update_writes_a_linked_instruction_file_once_and_leaves_the_other_worktrees_alone() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    let other = git_worktree_add(&main, "app-other");
    // Recorded there too, so that only the Worktree it belongs to leaves it out.
    assert_success(&procly.procly_in(&other, &["agent", "install", "--file", "AGENTS.md"]));
    put_block(&main, RELEASED_RULES[2].1);
    put_block(&other, RELEASED_RULES[2].1);
    std::os::unix::fs::symlink("AGENTS.md", main.join("CLAUDE.md")).expect("link the file");
    let elsewhere = files_of(&other);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(
        stdout(&update),
        format!("rules {} written\n", main.join("AGENTS.md").display())
    );
    assert!(main.join("CLAUDE.md").is_symlink());
    assert_eq!(files_of(&other), elsewhere);
}

#[test]
fn an_update_refused_by_an_older_daemon_names_the_command_that_restarts_it() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    put_block(&main, RELEASED_RULES[2].1);
    let before = files_of(&main);
    let socket = procly.state_dir().join("procly.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind the socket of an older Daemon");
    let daemon = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the command connects");
        let mut line = String::new();
        std::io::BufReader::new(&stream)
            .read_line(&mut line)
            .expect("read the request");
        let request: serde_json::Value = serde_json::from_str(&line).expect("the request is JSON");
        // What the Daemon of 0.6.0 answers.
        let answer = serde_json::json!({
            "version": request["version"],
            "response": "error",
            "message": "malformed message: unknown variant `agent_update`, expected one of `run`, `wait`",
        });
        writeln!(stream, "{answer}").expect("answer");
    });

    let update = procly.procly_in(&main, &["agent", "update"]);

    daemon.join().expect("the older Daemon answers");
    assert_eq!(update.status.code(), Some(125), "{}", stderr(&update));
    assert!(stderr(&update).contains("`procly daemon stop`"), "{}", stderr(&update));
    assert!(!stderr(&update).contains("malformed"), "{}", stderr(&update));
    assert_eq!(files_of(&main), before);
}

#[test]
fn a_recorded_file_that_became_a_link_is_written_through_and_never_out_of_the_worktree() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    assert_success(&procly.procly_in(&main, &["agent", "install", "--file", "NOTES.md"]));
    fs::rename(main.join("AGENTS.md"), main.join("CLAUDE.md")).expect("rename the file");
    std::os::unix::fs::symlink("CLAUDE.md", main.join("AGENTS.md")).expect("link the file");
    let outside = procly.scratch().join("outside.md");
    fs::rename(main.join("NOTES.md"), &outside).expect("move the file out");
    std::os::unix::fs::symlink(&outside, main.join("NOTES.md")).expect("link the file");
    let elsewhere = read(&outside);
    write(&main.join("procly.toml"), "[services.web]\nrun = 'npm run dev'\n");

    for command in [&["agent", "update"][..], &["off"], &["on"]] {
        let output = procly.procly_in(&main, command);

        assert_success(&output);
        assert!(
            stdout(&output).contains(&format!("rules {} written\n", main.join("CLAUDE.md").display())),
            "{command:?}: {}",
            stdout(&output)
        );
        assert!(main.join("AGENTS.md").is_symlink(), "{command:?}");
        assert!(main.join("NOTES.md").is_symlink(), "{command:?}");
        assert_eq!(read(&outside), elsewhere, "{command:?}");
    }
    assert_eq!(
        services_line(&read(&main.join("CLAUDE.md"))),
        Some("- The services of this repository: `web`.")
    );
}

#[test]
fn an_update_reads_nothing_of_the_other_worktrees_and_passes_over_a_file_that_is_no_text() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    let other = git_worktree_add(&main, "app-other");
    assert_success(&procly.procly_in(&other, &["agent", "install", "--file", "notes.md"]));
    fs::write(other.join("notes.md"), b"\xff\xfe").expect("write the file");
    fs::write(main.join("CLAUDE.md"), b"\xff\xfe").expect("write the file");
    put_block(&main, RELEASED_RULES[2].1);

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(
        stdout(&update),
        format!("rules {} written\n", main.join("AGENTS.md").display())
    );
}

#[test]
fn an_update_lists_a_guard_behind_a_link_once() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    assert_success(&procly.procly_in(&main, &["agent", "install"]));
    std::os::unix::fs::symlink("settings.json", main.join(".claude/settings.local.json")).expect("link the file");

    let update = procly.procly_in(&main, &["agent", "update"]);

    assert_success(&update);
    assert_eq!(stdout(&update).matches("guard ").count(), 1, "{}", stdout(&update));
}

#[test]
fn an_edited_block_is_not_said_to_tell_that_the_repository_is_off() {
    let procly = Procly::new();
    let main = repository_with_a_group(&procly);
    put_block(
        &main,
        &RELEASED_RULES[3].1.replace("Never start", "Please avoid starting"),
    );
    assert_success(&procly.procly_in(&main, &["off"]));

    for command in [["agent", "update"], ["agent", "install"]] {
        let output = procly.procly_in(&main, &command);

        assert_success(&output);
        assert!(stderr(&output).contains("was edited"), "{}", stderr(&output));
        assert!(
            !stderr(&output).contains("the Rules block says so"),
            "{}",
            stderr(&output)
        );
    }
}
