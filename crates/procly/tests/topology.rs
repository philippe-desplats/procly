mod common;

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Procly, assert_success, git, git_repository, git_worktree_add, stdout};
use serde_json::{Value, json};

fn status_json(procly: &Procly, dir: &Path, args: &[&str]) -> Value {
    let output = procly
        .command()
        .current_dir(dir)
        .args([&["status", "--json"], args].concat())
        .output()
        .expect("the procly binary runs");
    assert_success(&output);
    serde_json::from_str(&stdout(&output)).unwrap_or_else(|error| panic!("{error}: {}", stdout(&output)))
}

#[test]
fn two_worktrees_of_one_repository_are_reported_under_it_with_the_main_worktree_identified() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let feature = git_worktree_add(&main, "app-Feature.2");

    let status = status_json(&procly, &feature, &["--all"]);

    assert_eq!(status["schema_version"], 1);
    assert_eq!(
        status["repositories"],
        json!([{
            "git_common_dir": main.join(".git"),
            "worktrees": [
                {
                    "path": main, "slug": "app", "main": true,
                    "branch": "main", "listed": true, "services": [], "jobs": [], "leases": [],
                },
                {
                    "path": feature, "slug": "app_feature_2", "main": false,
                    "branch": "app-Feature.2", "listed": true, "services": [], "jobs": [], "leases": [],
                },
            ],
        }])
    );
}

fn start_in(procly: &Procly, dir: &Path, command: &str) -> (String, String) {
    let output = procly
        .command()
        .current_dir(dir)
        .args(["run", command])
        .output()
        .expect("the procly binary runs");
    assert_success(&output);
    common::started(&output)
}

#[test]
fn the_same_command_in_the_same_worktree_and_directory_returns_the_running_job() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    let (first, outcome) = start_in(&procly, &main, "sleep 30");
    assert_eq!(outcome, "started");
    let (second, outcome) = start_in(&procly, &main, "sleep 30");

    assert_eq!(outcome, "reused");
    assert_eq!(second, first);
    let status = status_json(&procly, &main, &[]);
    let jobs = &status["repositories"][0]["worktrees"][0]["jobs"];
    assert_eq!(jobs.as_array().map(Vec::len), Some(1), "{status}");
    assert_eq!(jobs[0]["state"], "running");
}

#[test]
fn the_same_command_in_another_worktree_or_directory_starts_a_separate_job() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let feature = git_worktree_add(&main, "app-feature");
    let subdir = main.join("crates");
    std::fs::create_dir(&subdir).unwrap();

    let (in_main, _) = start_in(&procly, &main, "sleep 30");
    let (in_feature, outcome) = start_in(&procly, &feature, "sleep 30");
    assert_eq!(outcome, "started");
    let (in_subdir, outcome) = start_in(&procly, &subdir, "sleep 30");
    assert_eq!(outcome, "started");

    assert_ne!(in_feature, in_main);
    assert_ne!(in_subdir, in_main);
    let status = status_json(&procly, &feature, &["--all"]);
    let worktrees = &status["repositories"][0]["worktrees"];
    assert_eq!(worktrees[0]["jobs"][0]["id"], in_main.as_str(), "{status}");
    assert_eq!(worktrees[0]["jobs"][1]["id"], in_subdir.as_str(), "{status}");
    assert_eq!(worktrees[1]["jobs"][0]["id"], in_feature.as_str(), "{status}");
}

#[test]
fn a_job_that_has_ended_is_not_reused() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    let (first, _) = start_in(&procly, &main, "true");
    assert_success(&procly.procly(&["wait", &first]));
    let (second, outcome) = start_in(&procly, &main, "true");

    assert_eq!(outcome, "started");
    assert_ne!(second, first);
}

#[test]
fn concurrent_runs_of_one_command_share_one_job() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    let runs: Vec<_> = (0..6)
        .map(|_| {
            procly
                .command()
                .current_dir(&main)
                .args(["run", "sleep 30"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut outcomes: Vec<(String, String)> = runs
        .into_iter()
        .map(|run| {
            let output = run.wait_with_output().unwrap();
            assert_success(&output);
            common::started(&output)
        })
        .collect();

    outcomes.sort_by(|a, b| b.1.cmp(&a.1));
    assert_eq!(
        outcomes.iter().filter(|(_, outcome)| outcome == "started").count(),
        1,
        "{outcomes:?}"
    );
    assert!(outcomes.iter().all(|(job, _)| *job == outcomes[0].0), "{outcomes:?}");
}

#[test]
fn a_job_outside_any_repository_is_deduplicated_by_its_directory_and_command() {
    let procly = Procly::new();

    let (first, _) = start_in(&procly, procly.scratch(), "sleep 30");
    let (second, outcome) = start_in(&procly, procly.scratch(), "sleep 30");

    assert_eq!((second.as_str(), outcome.as_str()), (first.as_str(), "reused"));
    let status = status_json(&procly, procly.scratch(), &[]);
    assert_eq!(status["repositories"], json!([]));
    assert_eq!(status["jobs_outside_repositories"][0]["id"], first.as_str());
}

#[test]
fn status_prints_compact_text_by_default_even_when_piped() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let feature = git_worktree_add(&main, "app-feature");
    let (job, _) = start_in(&procly, &feature, "sleep 30");

    // `output()` pipes stdout, so the command sees no terminal.
    let output = procly.command().current_dir(&feature).arg("status").output().unwrap();

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!(
            "repository {}\n  worktree app_feature {} on app-feature\n    job {job} running: sleep 30\n",
            main.join(".git").display(),
            feature.display()
        )
    );
}

#[test]
fn a_detached_head_reports_no_branch_whether_or_not_every_worktree_is_asked_for() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let feature = git_worktree_add(&main, "app-feature");
    git(&feature, &["checkout", "--quiet", "--detach"]);

    for args in [&[][..], &["--all"][..]] {
        let status = status_json(&procly, &feature, args);
        let detached = &status["repositories"][0]["worktrees"]
            .as_array()
            .expect("the worktrees are a list")
            .iter()
            .find(|worktree| worktree["path"] == feature.to_str().unwrap())
            .expect("the detached worktree is reported")
            .clone();
        assert!(detached.get("branch").is_none(), "{args:?}: {detached}");
        assert_eq!(detached["listed"], true, "{args:?}");
    }
}

#[test]
fn a_worktree_git_no_longer_lists_is_marked_removed_and_not_listed() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let feature = git_worktree_add(&main, "app-feature");
    start_in(&procly, &feature, "sleep 30");
    git(&main, &["worktree", "remove", "--force", &feature.to_string_lossy()]);

    let status = status_json(&procly, &main, &["--all"]);
    let worktrees = status["repositories"][0]["worktrees"].as_array().unwrap();
    let removed = worktrees
        .iter()
        .find(|worktree| worktree["path"] == feature.to_str().unwrap())
        .unwrap_or_else(|| panic!("the removed worktree is still reported: {status}"));
    assert_eq!(removed["listed"], false, "{removed}");
    assert!(removed.get("branch").is_none(), "{removed}");
    let kept = worktrees
        .iter()
        .find(|worktree| worktree["path"] == main.to_str().unwrap());
    assert_eq!(kept.map(|worktree| &worktree["listed"]), Some(&json!(true)));

    let output = procly
        .command()
        .current_dir(&main)
        .args(["status", "--all"])
        .output()
        .unwrap();
    assert_success(&output);
    assert!(
        stdout(&output).contains(&format!("  worktree app_feature {} (removed)\n", feature.display())),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains(&format!("  worktree app (main) {} on main\n", main.display())));
}

#[test]
fn a_job_starts_even_where_git_fails_to_resolve_the_topology() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    // Inside the git directory, git knows the Repository but finds no Worktree to report.
    let (job, outcome) = start_in(&procly, &main.join(".git"), "echo inside");

    assert_eq!(outcome, "started");
    assert_eq!(stdout(&procly.procly(&["wait", &job])), "inside\n");
}

/// A `git` in `bin` that never answers a call naming the text written in `hung`, answers after 6 s one naming the text
/// written in `slow`, as a healthy git of a loaded machine does, and is the real one otherwise. Returns the `PATH` that
/// finds it first.
fn fake_git(bin: &Path, hung: &Path, slow: &Path) -> OsString {
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join("git"))
        .find(|git| git.is_file())
        .expect("git is on the PATH");
    let script = format!(
        "#!/bin/sh\nif [ -f '{hung}' ]; then\n  case \"$*\" in *\"$(cat '{hung}')\"*) exec sleep 120 ;; esac\nfi\n\
         if [ -f '{slow}' ]; then\n  case \"$*\" in *\"$(cat '{slow}')\"*) sleep 6 ;; esac\nfi\n\
         exec '{real}' \"$@\"\n",
        hung = hung.display(),
        slow = slow.display(),
        real = real.display(),
    );
    std::fs::create_dir(bin).expect("create the directory of the fake git");
    std::fs::write(bin.join("git"), script).expect("write the fake git");
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    std::env::join_paths(
        std::iter::once(bin.to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
    )
    .expect("join the PATH")
}

/// Runs `procly` from `dir` with `path` as its `PATH`, and returns what it printed once it succeeded. The first such
/// command starts the Daemon, which keeps that `PATH`.
fn procly_with_path(procly: &Procly, dir: &Path, path: &OsStr, args: &[&str]) -> String {
    let output = procly
        .command()
        .current_dir(dir)
        .env("PATH", path)
        .args(args)
        .output()
        .expect("the procly binary runs");
    assert_success(&output);
    stdout(&output)
}

#[test]
fn a_git_that_hangs_in_one_repository_leaves_the_status_of_the_others_and_names_the_worktree_it_could_not_read() {
    let procly = Procly::new();
    let stuck = git_repository(procly.scratch(), "stuck");
    let fine = git_repository(procly.scratch(), "fine");
    let (bin, hung) = (procly.scratch().join("bin"), procly.scratch().join("hung"));
    let path = fake_git(&bin, &hung, &procly.scratch().join("slow"));
    for repository in [&stuck, &fine] {
        procly_with_path(&procly, repository, &path, &["run", "sleep 30"]);
    }
    std::fs::write(&hung, stuck.as_os_str().as_encoded_bytes()).expect("make git hang");

    let began = Instant::now();
    let status = status_json(&procly, procly.scratch(), &["--all"]);
    let took = began.elapsed();

    // git is given 5 s where the other Repositories wait for it, and the fake one would take 120.
    assert!(took < Duration::from_secs(20), "{took:?}");
    let worktree_of = |root: &Path| {
        status["repositories"]
            .as_array()
            .expect("the repositories are a list")
            .iter()
            .flat_map(|repository| repository["worktrees"].as_array().expect("the worktrees are a list"))
            .find(|worktree| worktree["path"] == root.to_str().expect("a UTF-8 path"))
            .unwrap_or_else(|| panic!("{} is reported: {status}", root.display()))
            .clone()
    };
    let unread = worktree_of(&stuck);
    assert_eq!(unread["git_unreadable"], "git did not answer within 5 s");
    assert_eq!(unread["listed"], true, "what git did not tell is not told as removed");
    assert_eq!(unread["jobs"][0]["state"], "running");
    let read = worktree_of(&fine);
    assert_eq!(read["branch"], "main");
    assert_eq!(read.get("git_unreadable"), None);

    let text = stdout(&procly.procly(&["status", "--all"]));
    assert!(
        text.contains(&format!(
            "  worktree stuck (main) {}\n    git did not answer within 5 s\n",
            stuck.display()
        )),
        "{text}"
    );

    // Without `--all`, no other Repository waits for the branch of the asker's own Worktree, which is waited for 30 s.
    std::fs::write(&hung, format!("{} branch", stuck.display())).expect("make git branch hang");
    let here = status_json(&procly, &stuck, &[]);
    let worktree = &here["repositories"][0]["worktrees"][0];
    assert_eq!(worktree["git_unreadable"], "git did not answer within 30 s", "{here}");
    assert_eq!(worktree.get("branch"), None);
}

#[test]
fn a_git_that_takes_more_than_5_s_fails_no_command_and_is_waited_for_on_the_askers_own_worktree() {
    let procly = Procly::new();
    let repository = git_repository(procly.scratch(), "slow");
    let slow = procly.scratch().join("slow-git");
    let path = fake_git(&procly.scratch().join("bin"), &procly.scratch().join("hung"), &slow);
    procly_with_path(&procly, &repository, &path, &["run", "sleep 60"]);
    std::fs::write(&slow, repository.as_os_str().as_encoded_bytes()).expect("make git slow");

    procly_with_path(&procly, &repository, &path, &["down"]);
    let here = status_json(&procly, &repository, &[]);

    let worktree = &here["repositories"][0]["worktrees"][0];
    assert_eq!(worktree["branch"], "main", "{here}");
    assert_eq!(worktree.get("git_unreadable"), None);
}

#[test]
fn a_git_that_hangs_while_the_status_reads_where_a_service_is_reached_holds_up_no_other_repository_for_long() {
    let procly = Procly::new();
    let stuck = git_repository(procly.scratch(), "stuck");
    let linked = git_worktree_add(&stuck, "develop");
    let fine = git_repository(procly.scratch(), "fine");
    // A Repository with a Pinned branch needs the branch of a linked Worktree to tell which Leases its Services hold.
    let config = "[services.web]\nrun = 'exec sleep 60'\n[pinned.develop]\n";
    std::fs::write(linked.join("procly.toml"), config).expect("write procly.toml");
    let hung = procly.scratch().join("hung");
    let path = fake_git(&procly.scratch().join("bin"), &hung, &procly.scratch().join("slow"));
    procly_with_path(&procly, &linked, &path, &["up", "web"]);
    std::fs::write(&hung, format!("{} branch", linked.display())).expect("make git branch hang");

    let began = Instant::now();
    let status = status_json(&procly, &fine, &[]);
    let took = began.elapsed();

    assert!(took < Duration::from_secs(20), "{took:?}");
    assert_eq!(status["repositories"][0]["worktrees"][0]["branch"], "main", "{status}");
}
