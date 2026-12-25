//! What a Daemon stop ended, as the next Daemon reports it until each Service is started again, or the list dismissed or
//! its Worktree released.

mod common;

use std::path::Path;

use common::{Procly, assert_success, free_port, git_repository, git_worktree_add, json_succeeded, stderr, stdout};
use serde_json::{Value, json};

/// A Procly that draws the Leases of the Worktrees other than the main one from a Range no other test uses.
fn with_own_range() -> Procly {
    let procly = Procly::new();
    procly.narrow_range();
    procly
}

/// Declares each of `services` in the Worktree `dir`, a test server on a free port, then the lines of `extra`.
fn declare(dir: &Path, services: &[&str], extra: &str) {
    let server = common::test_server();
    let mut config: Vec<String> = services
        .iter()
        .map(|service| {
            format!(
                "[services.{service}]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {} }}\n",
                server.display(),
                free_port()
            )
        })
        .collect();
    config.push(extra.to_owned());
    std::fs::write(dir.join("procly.toml"), config.concat()).expect("write the config file");
}

fn succeed(procly: &Procly, dir: &Path, args: &[&str]) {
    assert_success(&procly.procly_in(dir, args));
}

fn stop_daemon(procly: &Procly) {
    assert_success(&procly.procly(&["daemon", "stop"]));
}

/// Each Worktree of `status` that carries a list, by the name of its directory, with that list.
fn lists(status: &Value) -> Vec<(String, Value)> {
    status["repositories"]
        .as_array()
        .expect("the Repositories")
        .iter()
        .flat_map(|repository| repository["worktrees"].as_array().expect("the Worktrees"))
        .filter_map(|worktree| {
            let path = Path::new(worktree["path"].as_str().expect("a path"));
            let name = path.file_name().expect("a name").to_string_lossy().into_owned();
            Some((name, worktree.get("ended_by_daemon_stop")?.clone()))
        })
        .collect()
}

/// The list of the Worktree `dir`, `None` when its status carries none.
fn list(procly: &Procly, dir: &Path) -> Option<Value> {
    let status = json_succeeded(&procly.procly_in(dir, &["status", "--json"]));
    lists(&status).pop().map(|(_, list)| list)
}

/// The names of the Services in the list of the Worktree `dir`, empty when its status carries none.
fn ended_services(procly: &Procly, dir: &Path) -> Vec<String> {
    list(procly, dir).map_or_else(Vec::new, |list| {
        list["services"]
            .as_array()
            .expect("the Services")
            .iter()
            .map(|service| service.as_str().expect("a name").to_owned())
            .collect()
    })
}

/// Runs the start command the status of the Worktree `dir` gives as a person pastes it, in a shell that is elsewhere, and
/// expects it to succeed.
fn run_start_command(procly: &Procly, dir: &Path) {
    let list = list(procly, dir).expect("a list");
    let start = list["start_command"].as_str().expect("a command");
    let binary = Path::new(env!("CARGO_BIN_EXE_procly")).parent().expect("a directory");
    let path = format!("{}:{}", binary.display(), std::env::var("PATH").expect("a PATH"));
    let started = std::process::Command::new("/bin/sh")
        .args(["-c", start])
        .current_dir("/")
        .env("PATH", path)
        .env("PROCLY_STATE_DIR", procly.state_dir())
        .env("PROCLY_CONFIG_DIR", procly.config_dir())
        .output()
        .expect("the shell runs");
    assert_success(&started);
}

/// Declares `api` in the Worktree `dir`, and `zed`, a Group that covers it and comes after it by name.
fn declare_covered_api(dir: &Path) {
    let group = format!(
        "[services.zed]\nrun = '{} --port $PORT_API_HTTP'\ncovers = ['api']\n",
        common::test_server().display()
    );
    declare(dir, &["api"], &group);
}

/// Declares `api` and `web` in the Worktree `dir`, and `dev`, a Group that covers both.
fn declare_covered_api_and_web(dir: &Path) {
    let group = format!(
        "[services.dev]\nrun = '{server} --port $PORT_WEB_HTTP & exec {server} --port $PORT_API_HTTP'\n\
         covers = ['api', 'web']\n",
        server = common::test_server().display()
    );
    declare(dir, &["api", "web"], &group);
}

/// The state of each Service the status of the Worktree `dir` has a row for, by name.
fn states(procly: &Procly, dir: &Path) -> Vec<(String, String)> {
    let document = json_succeeded(&procly.procly_in(dir, &["status", "--json"]));
    let text = |value: &Value| value.as_str().expect("a text").to_owned();
    let mut states: Vec<_> = document["repositories"][0]["worktrees"][0]["services"]
        .as_array()
        .expect("the rows")
        .iter()
        .map(|row| (text(&row["service"]), text(&row["state"])))
        .collect();
    states.sort();
    states
}

/// Runs the start command of the Worktree `dir`, whose list holds `api` and `web`, and expects both to run on their own.
fn start_api_and_web_again(procly: &Procly, dir: &Path) {
    assert_eq!(ended_services(procly, dir), ["api", "web"]);
    run_start_command(procly, dir);
    let healthy = |name: &str| (name.to_owned(), "healthy".to_owned());
    let running: Vec<_> = states(procly, dir)
        .into_iter()
        .filter(|(_, state)| state == "healthy")
        .collect();
    assert_eq!(running, [healthy("api"), healthy("web")]);
    assert_eq!(list(procly, dir), None);
}

#[test]
fn the_other_services_of_a_listed_group_take_its_place_once_one_it_covers_starts_on_its_own() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api_and_web(&main);
    succeed(&procly, &main, &["up", "dev"]);
    stop_daemon(&procly);
    let ended = list(&procly, &main).expect("a list");
    assert_eq!(
        (&ended["services"], &ended["covered"]),
        (&json!(["dev"]), &json!(["api", "web"]))
    );

    succeed(&procly, &main, &["up", "api"]);
    let ended = list(&procly, &main).expect("a list");
    assert_eq!(
        ended["services"],
        json!(["web"]),
        "web ran in dev and nothing started it since"
    );
    assert_eq!(ended.get("covered"), None);
    stop_daemon(&procly);

    start_api_and_web_again(&procly, &main);
}

#[test]
fn the_other_services_of_a_listed_group_take_its_place_once_a_stop_records_one_it_covers() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api_and_web(&main);

    stop_with_a_start_the_record_missed(&procly, &main, "dev", "api");

    start_api_and_web_again(&procly, &main);
}

#[test]
fn a_group_a_killed_daemon_left_running_is_never_listed_nor_are_the_services_it_covers() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api_and_web(&main);
    succeed(&procly, &main, &["up", "dev"]);
    stop_daemon(&procly);
    let record = procly.state_dir().join("ended.json");
    let recorded = std::fs::read(&record).expect("the stop wrote its record");
    succeed(&procly, &main, &["up", "dev"]);

    // What a Daemon killed in the middle of its stop leaves: the record is written, the Group still runs.
    procly.kill_daemon();
    std::fs::write(&record, recorded).expect("put the record back");

    assert_eq!(states(&procly, &main), [("dev".to_owned(), "healthy".to_owned())]);
    assert_eq!(list(&procly, &main), None);
}

/// Has a stop end `listed`, then starts `started` while the record cannot be written, so that `listed` stays on the list.
fn start_the_record_misses(procly: &Procly, dir: &Path, listed: &str, started: &str) {
    succeed(procly, dir, &["up", listed]);
    stop_daemon(procly);
    // The Daemon reads the record here, and keeps it.
    assert_eq!(ended_services(procly, dir), [listed]);
    let record = procly.state_dir().join("ended.json");
    std::fs::remove_file(&record).expect("remove the record");
    std::fs::create_dir(&record).expect("put a directory in its way");
    succeed(procly, dir, &["up", started]);
    assert_eq!(
        ended_services(procly, dir),
        [listed],
        "the start could not clear the list"
    );
    std::fs::remove_dir(&record).expect("remove the directory");
}

/// [`start_the_record_misses`], then a stop of the Daemon with both to tell of.
fn stop_with_a_start_the_record_missed(procly: &Procly, dir: &Path, listed: &str, started: &str) {
    start_the_record_misses(procly, dir, listed, started);
    stop_daemon(procly);
}

#[test]
fn a_service_that_runs_does_not_take_the_place_of_the_listed_group_that_covered_it() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api_and_web(&main);
    start_the_record_misses(&procly, &main, "dev", "web");

    succeed(&procly, &main, &["up", "api"]);

    assert_eq!(list(&procly, &main), None, "web already runs, on its own");
}

#[test]
fn the_start_command_succeeds_after_a_stop_ended_a_group_then_another_one_a_service_it_covers() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api(&main);
    succeed(&procly, &main, &["up", "zed"]);
    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["zed"]);

    succeed(&procly, &main, &["up", "api"]);
    assert_eq!(
        list(&procly, &main),
        None,
        "zed cannot start over api, which runs on its own"
    );
    stop_daemon(&procly);

    assert_eq!(ended_services(&procly, &main), ["api"]);
    run_start_command(&procly, &main);
    assert_eq!(list(&procly, &main), None);
}

#[test]
fn a_stop_that_records_a_service_drops_the_listed_group_that_covers_it() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api(&main);

    stop_with_a_start_the_record_missed(&procly, &main, "zed", "api");

    assert_eq!(ended_services(&procly, &main), ["api"]);
    run_start_command(&procly, &main);
}

#[test]
fn a_stop_that_records_a_group_drops_the_listed_services_it_covers() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare_covered_api(&main);

    stop_with_a_start_the_record_missed(&procly, &main, "api", "zed");

    assert_eq!(ended_services(&procly, &main), ["zed"]);
    run_start_command(&procly, &main);
}

#[test]
fn the_next_daemon_reports_exactly_the_services_the_stop_ended_in_each_worktree_with_the_command_that_starts_them() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let fix = git_worktree_add(&main, "app-fix");
    declare(&main, &["web", "worker", "old"], "");
    declare(&fix, &["web"], "");
    succeed(&procly, &main, &["up"]);
    succeed(&procly, &fix, &["up"]);
    // Already stopped when the Daemon stops, so it is not the stop that ended it.
    succeed(&procly, &main, &["down", "old"]);
    assert_eq!(list(&procly, &main), None, "nothing is listed while the Daemon runs");

    stop_daemon(&procly);

    // From outside the Repository, which only the list makes known to a Daemon that ran nothing yet.
    let status = json_succeeded(&procly.procly(&["status", "--all", "--json"]));
    let command = |dir: &Path, ups: &str| format!("(cd {} && {ups})", dir.display());
    assert_eq!(
        lists(&status),
        [
            (
                "app".to_owned(),
                json!({
                    "services": ["web", "worker"],
                    "jobs": [],
                    "start_command": command(&main, "procly up web && procly up worker"),
                })
            ),
            (
                "app-fix".to_owned(),
                json!({
                    "services": ["web"],
                    "jobs": [],
                    "start_command": command(&fix, "procly up web"),
                })
            ),
        ]
    );

    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        text.contains(&format!(
            "    Ended by the last Daemon stop\n      service web\n      service worker\n      start again with {}\n      \
             forget this list with procly status --dismiss-ended\n",
            command(&main, "procly up web && procly up worker")
        )),
        "{text}"
    );
    // Nothing started on its own.
    let rows = &status["repositories"][0]["worktrees"][0]["services"];
    for row in rows.as_array().expect("the rows") {
        assert_eq!(row["state"], "stopped", "{rows}");
    }
    assert_eq!(rows.as_array().map(Vec::len), Some(3), "{rows}");

    // The command does start them, from any directory.
    run_start_command(&procly, &main);
    assert_eq!(list(&procly, &main), None);
    assert_eq!(ended_services(&procly, &fix), ["web"]);
}

#[test]
fn a_service_leaves_the_list_once_started_and_the_others_stay_across_another_daemon_stop() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare(&main, &["api", "web", "worker"], "");
    succeed(&procly, &main, &["up"]);
    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["api", "web", "worker"]);

    succeed(&procly, &main, &["up", "web"]);
    assert_eq!(ended_services(&procly, &main), ["api", "worker"]);
    // Stopped on purpose since, it does not come back.
    succeed(&procly, &main, &["down", "web"]);
    assert_eq!(ended_services(&procly, &main), ["api", "worker"]);

    // Nobody started these again, so the Daemon after the next one still tells.
    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["api", "worker"]);

    // Started then ended by a stop once more, it is back.
    succeed(&procly, &main, &["up", "api"]);
    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["api", "worker"]);
    succeed(&procly, &main, &["up"]);
    assert_eq!(list(&procly, &main), None);
}

#[test]
fn the_record_is_written_before_the_services_are_ended() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    // It ignores the stop signal, so it is still there for the whole stop timeout.
    let config = "[services.stubborn]\nrun = 'trap \"\" TERM; echo $$ > pid; exec sleep 60'\n";
    std::fs::write(main.join("procly.toml"), config).expect("write the config file");
    succeed(&procly, &main, &["up"]);
    let service = common::read_pid(&main.join("pid"));
    let mut stop = procly
        .command()
        .args(["daemon", "stop"])
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the procly binary runs");

    common::eventually("the record", || {
        std::fs::read_to_string(procly.state_dir().join("ended.json")).is_ok_and(|record| record.contains("stubborn"))
    });
    assert!(
        common::is_alive(service),
        "the Service was ended before it was recorded"
    );

    assert!(stop.wait().expect("the stop ends").success());
    assert!(!common::is_alive(service));
}

#[test]
fn a_service_that_ended_on_its_own_before_the_daemon_stopped_is_not_listed() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    // It runs until its file goes, then exits with code 0.
    let config = "[services.brief]\nrun = 'while [ -e running ]; do sleep 0.1; done'\n[services.brief.restart]\n\
                  attempts = 0\n[services.other]\nrun = 'exec sleep 60'\n";
    std::fs::write(main.join("procly.toml"), config).expect("write the config file");
    std::fs::write(main.join("running"), "").expect("write the file it runs for");
    succeed(&procly, &main, &["up"]);
    std::fs::remove_file(main.join("running")).expect("remove the file it runs for");
    common::eventually("brief to end", || {
        stdout(&procly.procly_in(&main, &["status"])).contains("service brief ended: ")
    });

    stop_daemon(&procly);

    assert_eq!(ended_services(&procly, &main), ["other"]);
}

#[test]
fn a_service_a_down_is_stopping_when_the_daemon_stops_is_not_listed() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    // It ignores the stop signal, so the `down` waits for the stop timeout and the Daemon stops meanwhile.
    let config =
        "[services.stubborn]\nrun = 'trap \"\" TERM; exec sleep 60'\n[services.other]\nrun = 'exec sleep 60'\n";
    std::fs::write(main.join("procly.toml"), config).expect("write the config file");
    succeed(&procly, &main, &["up"]);
    let mut down = procly
        .command()
        .current_dir(&main)
        .args(["down", "stubborn"])
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the procly binary runs");
    common::eventually("the down to reach the Daemon", || {
        procly.daemon_log().contains("down stubborn of ")
    });

    stop_daemon(&procly);

    down.wait().expect("the down ends");
    assert_eq!(ended_services(&procly, &main), ["other"]);
}

#[test]
fn a_group_is_listed_under_its_own_name_and_its_start_takes_the_services_it_covers_off_the_list() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let group = format!(
        "[services.dev]\nrun = '{} --port $PORT_WEB_HTTP'\ncovers = ['web']\n",
        common::test_server().display()
    );
    declare(&main, &["web"], &group);
    succeed(&procly, &main, &["up", "web"]);
    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["web"]);

    succeed(&procly, &main, &["up", "dev"]);
    assert_eq!(list(&procly, &main), None, "web runs again, through dev");

    stop_daemon(&procly);
    assert_eq!(ended_services(&procly, &main), ["dev"]);
}

#[test]
fn an_interrupted_job_is_listed_with_its_command_until_the_list_is_dismissed() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let nested = main.join("packages");
    std::fs::create_dir(&nested).expect("create a directory");
    let ended = procly.procly_in(&main, &["run", "true"]);
    succeed(&procly, &main, &["wait", &common::started(&ended).0]);
    let running = common::started(&procly.procly_in(&nested, &["run", "sleep 60"])).0;
    // It has no Worktree to be listed under.
    procly.run(&["sleep 61"]);
    stop_daemon(&procly);

    let status = json_succeeded(&procly.procly_in(&main, &["status", "--all", "--json"]));
    assert_eq!(
        lists(&status),
        [(
            "app".to_owned(),
            json!({"services": [], "jobs": [{"id": running, "command": "sleep 60", "cwd": nested}]})
        )]
    );
    assert!(!status.to_string().contains("sleep 61"), "{status}");
    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        text.contains(&format!(
            "    Ended by the last Daemon stop\n      job {running} interrupted in packages: sleep 60\n      \
             forget this list with procly status --dismiss-ended\n"
        )),
        "{text}"
    );

    // The same command again is another Job, the one that never finished stays told.
    succeed(&procly, &nested, &["run", "sleep 60"]);
    assert!(list(&procly, &main).is_some());

    succeed(&procly, &main, &["status", "--dismiss-ended"]);
    assert_eq!(list(&procly, &main), None);
}

#[test]
fn a_dismiss_prints_the_status_without_the_list_of_the_current_worktree_only_and_lasts() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let fix = git_worktree_add(&main, "app-fix");
    declare(&main, &["web"], "");
    declare(&fix, &["web"], "");
    succeed(&procly, &main, &["up"]);
    succeed(&procly, &fix, &["up"]);
    stop_daemon(&procly);

    let dismissed = json_succeeded(&procly.procly_in(&main, &["status", "--dismiss-ended", "--json"]));

    assert_eq!(dismissed["repositories"][0]["worktrees"][0]["path"], json!(main));
    assert_eq!(lists(&dismissed), []);
    assert_eq!(ended_services(&procly, &fix), ["web"]);
    // Dismissing what is no longer there is no failure.
    succeed(&procly, &main, &["status", "--dismiss-ended"]);

    stop_daemon(&procly);
    assert_eq!(list(&procly, &main), None, "the dismiss outlives the Daemon");
    assert_eq!(ended_services(&procly, &fix), ["web"]);

    let all = procly.procly_in(&main, &["status", "--dismiss-ended", "--all"]);
    assert_eq!(all.status.code(), Some(2), "{}", stderr(&all));
    assert_eq!(ended_services(&procly, &fix), ["web"]);
}

#[test]
fn a_worktree_release_clears_the_list_of_its_worktree_and_its_dry_run_does_not() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let fix = git_worktree_add(&main, "app-fix");
    declare(&main, &["web"], "");
    declare(&fix, &["web"], "");
    succeed(&procly, &main, &["up"]);
    succeed(&procly, &fix, &["up"]);
    stop_daemon(&procly);

    succeed(&procly, &fix, &["worktree", "release", "--dry-run"]);
    assert_eq!(ended_services(&procly, &fix), ["web"]);

    succeed(&procly, &fix, &["worktree", "release"]);
    assert_eq!(list(&procly, &fix), None);
    assert_eq!(ended_services(&procly, &main), ["web"]);
}

#[test]
fn a_worktree_whose_directory_is_gone_is_not_brought_back_by_its_list() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let fix = git_worktree_add(&main, "app-fix");
    declare(&fix, &["web"], "");
    succeed(&procly, &fix, &["up"]);
    stop_daemon(&procly);
    common::git(&main, &["worktree", "remove", "--force", &fix.to_string_lossy()]);

    let status = json_succeeded(&procly.procly_in(&main, &["status", "--all", "--json"]));

    assert_eq!(lists(&status), []);
    assert_eq!(
        status["repositories"][0]["worktrees"].as_array().map(Vec::len),
        Some(1),
        "{status}"
    );
}

#[test]
fn a_daemon_that_was_killed_records_nothing_and_a_service_it_left_running_is_never_listed() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    declare(&main, &["web"], "");
    succeed(&procly, &main, &["up"]);
    stop_daemon(&procly);
    let record = procly.state_dir().join("ended.json");
    let recorded = std::fs::read(&record).expect("the stop wrote its record");
    succeed(&procly, &main, &["up"]);

    // What a Daemon killed in the middle of its stop leaves: the record is written, the Service still runs.
    procly.kill_daemon();
    assert!(
        !std::fs::read_to_string(&record).expect("the record").contains("web"),
        "a crash writes no record"
    );
    std::fs::write(&record, recorded).expect("put the record back");

    let status = json_succeeded(&procly.procly_in(&main, &["status", "--json"]));
    let row = &status["repositories"][0]["worktrees"][0]["services"][0];
    assert_eq!((&row["state"], &row["reattached"]), (&json!("healthy"), &json!(true)));
    assert_eq!(lists(&status), []);
}

#[test]
fn the_doctor_prompt_names_the_ended_services_of_every_worktree_after_the_problems_until_none_is_left() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let fix = git_worktree_add(&main, "app-fix");
    declare(&main, &["web"], "");
    declare(&fix, &["web", "worker"], "");
    succeed(&procly, &main, &["up"]);
    succeed(&procly, &fix, &["up"]);
    stop_daemon(&procly);
    // There is only a prompt when a check fails.
    let prompt = || {
        std::fs::write(procly.state_dir().join("off.json"), "{").expect("write a broken document");
        let output = procly.procly_in(&main, &["doctor", "--json"]);
        let document = common::json_document(&output);
        document["prompt"].as_str().expect("a prompt").to_owned()
    };
    succeed(&procly, &main, &["status"]);

    let (main_dir, fix_dir) = (main.display(), fix.display());
    let told = prompt();
    assert!(
        told.ends_with(&format!(
            "\nThe last Daemon stop ended the Services below, and nothing started them again. This is no problem to \
             fix: start again only the ones your own work needs, each with the command after it, and tell the \
             developer about the others.\n\
             - web of {main_dir}: (cd {main_dir} && procly up web)\n\
             - web of {fix_dir}: (cd {fix_dir} && procly up web)\n\
             - worker of {fix_dir}: (cd {fix_dir} && procly up worker)\n"
        )),
        "{told}"
    );

    succeed(&procly, &main, &["status", "--dismiss-ended"]);
    succeed(&procly, &fix, &["status", "--dismiss-ended"]);
    let told = prompt();
    assert!(!told.contains("The last Daemon stop"), "{told}");
}

#[test]
fn a_record_that_cannot_be_read_costs_the_list_and_never_the_status() {
    let procly = with_own_range();
    let main = git_repository(procly.scratch(), "app");
    let record = procly.state_dir().join("ended.json");
    std::fs::write(&record, "{").expect("write a broken record");
    declare(&main, &["web"], "");

    assert_eq!(list(&procly, &main), None);
    succeed(&procly, &main, &["up"]);

    let dismissed = procly.procly_in(&main, &["status", "--dismiss-ended"]);
    assert_eq!(dismissed.status.code(), Some(125));
    assert!(
        stderr(&dismissed).contains("ended.json, fix or remove it"),
        "{}",
        stderr(&dismissed)
    );
    let checked = stdout(&procly.procly_in(&main, &["doctor"]));
    assert!(
        checked.contains("failed  state_documents: cannot parse ") && checked.contains("ended.json"),
        "{checked}"
    );
    // The stop writes nothing over it either, and is no less a stop.
    stop_daemon(&procly);
    assert_eq!(std::fs::read_to_string(&record).expect("the record"), "{");
}
