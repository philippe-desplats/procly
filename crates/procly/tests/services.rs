mod common;

use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use common::{Procly, assert_success, eventually, free_port, git_repository, listens, stdout, test_server};

/// Writes `content` to `name` at the root of the Worktree `dir`.
fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).expect("write the config file");
}

/// A `procly.toml` declaring one Service `web` that runs the test server on `port`.
fn web_on(port: u16) -> String {
    format!(
        "[services.web]\nrun = \"{} --port {port}\"\nports = {{ http = {port} }}\n",
        test_server().display()
    )
}

#[test]
fn up_starts_a_declared_service_waits_for_health_and_prints_its_state_url_and_port() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_on(port));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
    // Healthy means listening already, without any retry on our side.
    assert!(listens(port), "the service listens once up returns");
}

/// A `procly.toml` declaring `web`, which appends a line to `starts` each time a process starts.
fn counted_web_on(port: u16, starts: &Path) -> String {
    format!(
        "[services.web]\nrun = 'echo start >> {}; exec {} --port {port}'\nports = {{ http = {port} }}\n",
        starts.display(),
        test_server().display()
    )
}

fn start_count(starts: &Path) -> usize {
    std::fs::read_to_string(starts).map_or(0, |starts| starts.lines().count())
}

#[test]
fn a_second_up_answers_reused_without_starting_a_process() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let starts = procly.scratch().join("starts");
    write(&main, "procly.toml", &counted_web_on(port, &starts));

    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web reused http://localhost:{port} port {port}\n")
    );
    assert_eq!(start_count(&starts), 1);
}

#[test]
fn concurrent_ups_start_the_service_once() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let starts = procly.scratch().join("starts");
    write(&main, "procly.toml", &counted_web_on(port, &starts));

    let ups: Vec<_> = (0..4)
        .map(|_| {
            procly
                .command()
                .current_dir(&main)
                .args(["up", "web"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("procly up starts")
        })
        .collect();
    let mut outcomes: Vec<String> = ups
        .into_iter()
        .map(|up| {
            let output = up.wait_with_output().expect("procly up ends");
            assert_success(&output);
            stdout(&output).split(' ').nth(1).expect("an outcome").to_owned()
        })
        .collect();
    outcomes.sort();

    assert_eq!(outcomes, ["reused", "reused", "reused", "started"]);
    assert_eq!(start_count(&starts), 1);
}

#[test]
fn the_versioned_config_overrides_the_user_settings() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    std::fs::write(
        procly.config_dir().join("config.toml"),
        "[settings]\nhealth_timeout = '1h'\n",
    )
    .unwrap();
    let versioned = deaf_web_on(free_port(), &starts, "[settings]\nhealth_timeout = '1s'\n");
    write(&main, "procly.toml", &versioned);

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", common::stderr(&output));
    assert!(
        common::stderr(&output).contains("within 1s"),
        "{}",
        common::stderr(&output)
    );
}

#[test]
fn the_local_config_overrides_the_versioned_one_key_by_key() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    // The versioned file runs the server on the right port but declares a wrong one, the local file fixes it.
    let versioned = format!(
        "[services.web]\nrun = '{} --port {port}'\nports = {{ http = 2 }}\n",
        test_server().display()
    );
    write(&main, "procly.toml", &versioned);
    write(
        &main,
        "procly.local.toml",
        &format!("[services.web.ports]\nhttp = {port}\n"),
    );

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
}

#[test]
fn the_user_settings_hold_settings_only() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &web_on(free_port()));
    std::fs::write(
        procly.config_dir().join("config.toml"),
        "[services.mine]\nrun = 'true'\n",
    )
    .unwrap();

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(
        common::stderr(&output).contains("holds only [settings]"),
        "{}",
        common::stderr(&output)
    );
}

/// A `procly.toml` declaring `web`, which records its pid in `starts` and never listens on `port`.
fn deaf_web_on(port: u16, starts: &Path, extra: &str) -> String {
    format!(
        "[services.web]\nrun = 'echo $$ >> {}; exec sleep 60'\nports = {{ http = {port} }}\n{extra}",
        starts.display()
    )
}

fn pids(starts: &Path) -> Vec<nix::unistd::Pid> {
    std::fs::read_to_string(starts)
        .unwrap_or_default()
        .lines()
        .map(|pid| nix::unistd::Pid::from_raw(pid.parse().expect("a pid")))
        .collect()
}

#[test]
fn up_exits_124_and_stops_the_service_when_health_never_comes() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    let health = "[services.web.health]\ntimeout = '1s'\n";
    write(&main, "procly.toml", &deaf_web_on(free_port(), &starts, health));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", common::stderr(&output));
    assert_eq!(stdout(&output), "");
    assert!(
        common::stderr(&output).contains("web did not become healthy within 1s"),
        "stderr: {}",
        common::stderr(&output)
    );
    common::wait_until_gone(pids(&starts)[0]);

    // The stopped Service is not reused, the next up starts it again.
    let output = procly.procly_in(&main, &["up", "web"]);
    assert_eq!(output.status.code(), Some(124));
    assert_eq!(pids(&starts).len(), 2);
}

#[test]
fn the_health_timeout_defaults_to_the_one_in_the_user_settings() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    std::fs::write(
        procly.config_dir().join("config.toml"),
        "[settings]\nhealth_timeout = '1s'\n",
    )
    .unwrap();
    write(&main, "procly.toml", &deaf_web_on(free_port(), &starts, ""));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", common::stderr(&output));
    assert!(
        common::stderr(&output).contains("within 1s"),
        "stderr: {}",
        common::stderr(&output)
    );
}

#[test]
fn up_exits_3_with_the_recent_output_when_the_service_dies_before_it_is_healthy() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let config = format!("[services.web]\nrun = 'echo cannot bind >&2; exit 7'\nports = {{ http = {port} }}\n");
    write(&main, "procly.toml", &config);

    let start = std::time::Instant::now();
    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert_eq!(
        common::stderr(&output),
        "procly: service web exited with code 7 before it became healthy, its recent output:\ncannot bind\n"
    );
    // Far below the default health timeout of 1 minute.
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "up took {:?}",
        start.elapsed()
    );
}

#[test]
fn an_http_health_check_waits_for_the_configured_status_on_the_configured_path() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let health = "[services.web.health]\npath = '/status/418'\nstatus = 418\ntimeout = '5s'\n";
    write(&main, "procly.toml", &format!("{}{health}", web_on(port)));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
}

#[test]
fn an_http_health_check_expects_200_by_default_and_never_passes_on_another_status() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let health = "[services.web.health]\npath = '/status/503'\ntimeout = '1s'\n";
    write(&main, "procly.toml", &format!("{}{health}", web_on(port)));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", common::stderr(&output));
}

#[test]
fn an_http_health_check_given_a_url_sends_its_path_and_host_to_the_lease() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let health = "[services.web.health]\npath = 'http://app.localhost:3000/host/app.localhost:3000'\ntimeout = '5s'\n";
    write(&main, "procly.toml", &format!("{}{health}", web_on(port)));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
}

#[test]
fn an_http_health_check_given_a_url_of_another_host_never_passes() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let health = "[services.web.health]\npath = 'http://other.localhost/host/app.localhost'\ntimeout = '1s'\n";
    write(&main, "procly.toml", &format!("{}{health}", web_on(port)));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", common::stderr(&output));
}

#[test]
fn a_health_url_that_is_not_http_is_refused_before_anything_starts() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let health = "[services.web.health]\npath = 'https://app.localhost/health'\n";
    write(&main, "procly.toml", &format!("{}{health}", web_on(port)));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(125));
    let stderr = common::stderr(&output);
    assert!(
        stderr.contains("https://app.localhost/health") && stderr.contains("http://"),
        "{stderr}"
    );
}

#[test]
fn down_stops_the_whole_process_group_of_the_service_and_the_daemon_logs_who_asked() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let sleeper = procly.scratch().join("sleeper.pid");
    // The sleep is a second member of the group, it goes only if the whole group is signalled.
    let config = format!(
        "[services.web]\nrun = 'sleep 60 & echo $! > {}; exec {} --port {port}'\nports = {{ http = {port} }}\n",
        sleeper.display(),
        test_server().display()
    );
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let sleeper = common::read_pid(&sleeper);

    let down = procly
        .command()
        .current_dir(&main)
        .args(["down", "web"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("procly down starts");
    let requester = down.id();
    let output = down.wait_with_output().expect("procly down ends");

    assert_success(&output);
    assert_eq!(stdout(&output), "web stopped\n");
    common::wait_until_gone(sleeper);
    assert!(!listens(port), "the server still listens");
    let log = std::fs::read_to_string(procly.state_dir().join("daemon.log")).expect("read the daemon log");
    let line = log
        .lines()
        .find(|line| line.starts_with("down web "))
        .unwrap_or_else(|| panic!("no down line in the daemon log:\n{log}"));
    assert!(
        line.contains(&format!("requested by pid {requester} "))
            && line.contains(&format!("parent pid {} ", std::process::id())),
        "{line}"
    );
}

#[test]
fn down_without_a_service_stops_every_service_of_the_worktree_only() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    let (web, api) = (free_port(), free_port());
    let config = format!(
        "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\n\
         [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n",
        server = test_server().display()
    );
    write(&main, "procly.toml", &config);
    write(&other, "procly.toml", &config);
    for service in ["web", "api"] {
        assert_success(&procly.procly_in(&main, &["up", service]));
    }
    let output = procly.procly_in(&other, &["up", "web"]);
    assert_success(&output);
    let elsewhere = stdout(&output);
    let elsewhere = elsewhere.trim_end().rsplit(' ').next().expect("a port");

    let output = procly.procly_in(&main, &["down"]);

    assert_success(&output);
    assert_eq!(stdout(&output), "api stopped\nweb stopped\n");
    assert!(!listens(web));
    assert!(!listens(api));
    let output = procly.procly_in(&other, &["up", "web"]);
    assert_eq!(
        stdout(&output),
        format!("web reused http://localhost:{elsewhere} port {elsewhere}\n")
    );

    let output = procly.procly_in(&main, &["down"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "no services running\n");
}

#[test]
fn down_of_a_service_that_is_not_running_says_so_and_of_an_unknown_one_fails_with_125() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &web_on(free_port()));

    let output = procly.procly_in(&main, &["down", "web"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "web not running\n");

    let output = procly.procly_in(&main, &["down", "nope"]);
    assert_eq!(output.status.code(), Some(125));
    assert!(
        common::stderr(&output).contains("no service nope is declared"),
        "{}",
        common::stderr(&output)
    );
}

#[test]
fn up_fails_with_125_for_an_undeclared_service_an_invalid_config_or_outside_a_repository() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &web_on(free_port()));

    let output = procly.procly_in(&main, &["up", "api"]);
    assert_eq!(output.status.code(), Some(125));
    assert!(
        common::stderr(&output).contains("no service api is declared in"),
        "{}",
        common::stderr(&output)
    );

    write(&main, "procly.local.toml", "[services.web]\nrn = 'typo'\n");
    let output = procly.procly_in(&main, &["up", "web"]);
    assert_eq!(output.status.code(), Some(125));
    assert!(
        common::stderr(&output).contains("unknown field `rn`"),
        "{}",
        common::stderr(&output)
    );

    let output = procly.procly(&["up", "web"]);
    assert_eq!(output.status.code(), Some(125));
    assert!(
        common::stderr(&output).contains("is not in a git repository"),
        "{}",
        common::stderr(&output)
    );
}

#[test]
fn up_during_a_down_waits_for_the_stop_and_starts_the_service_again() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let starts = procly.scratch().join("starts");
    // Ignoring SIGTERM, inherited by the exec'd server, keeps the stop going until the SIGKILL 5 seconds later.
    let config = format!(
        "[services.web]\nrun = 'echo start >> {}; trap \"\" TERM; exec {} --port {port}'\nports = {{ http = {port} }}\n",
        starts.display(),
        test_server().display()
    );
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let down = procly
        .command()
        .current_dir(&main)
        .args(["down", "web"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("procly down starts");
    let log = procly.state_dir().join("daemon.log");
    common::eventually("the daemon to log the down", || {
        std::fs::read_to_string(&log).is_ok_and(|log| log.contains("down web "))
    });
    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
    assert_eq!(start_count(&starts), 2);
    assert_success(&down.wait_with_output().expect("procly down ends"));
}

#[test]
fn up_exits_3_when_the_service_is_killed_by_a_signal_or_stopped_before_it_is_healthy() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    let config = format!(
        "[services.killed]\nrun = 'kill -TERM $$'\nports = {{ http = {} }}\n\
         [services.web]\nrun = 'echo $$ >> {}; exec sleep 60'\nports = {{ http = {} }}\n",
        free_port(),
        starts.display(),
        free_port()
    );
    write(&main, "procly.toml", &config);

    let output = procly.procly_in(&main, &["up", "killed"]);
    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert_eq!(
        common::stderr(&output),
        "procly: service killed was killed by signal 15 before it became healthy, it printed nothing\n"
    );

    let up = procly
        .command()
        .current_dir(&main)
        .args(["up", "web"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("procly up starts");
    common::read_pid(&starts);
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    let output = up.wait_with_output().expect("procly up ends");
    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert!(
        common::stderr(&output).contains("web was stopped by procly down before it became healthy"),
        "{}",
        common::stderr(&output)
    );
}

#[test]
fn logs_prints_the_recent_output_of_a_service_of_the_current_worktree() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_on(port));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    common::eventually("the output of web", || {
        stdout(&procly.procly_in(&main, &["logs", "web"])) == format!("listening on {port}\n")
    });
    let unknown = procly.procly_in(&main, &["logs", "api"]);
    assert_eq!(unknown.status.code(), Some(125));
    assert!(
        common::stderr(&unknown).contains("no job or service api"),
        "{}",
        common::stderr(&unknown)
    );
}

/// What [`coloured_web`] prints before it listens: a colour, then the clear screen sequence `ESC c`, as printed.
const COLOURED: &str = "\x1b[32mok\x1b[0m\n\x1bc[ info ] starting\n";

/// A Worktree whose Service `web` is up and has printed [`COLOURED`], then the line of the test server.
fn coloured_web(procly: &Procly) -> (std::path::PathBuf, u16) {
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let run = format!(
        r"printf '\033[32mok\033[0m\n\033c[ info ] starting\n'; exec {} --port {port}",
        test_server().display()
    );
    write(
        &main,
        "procly.toml",
        &format!("[services.web]\nrun = '''{run}'''\nports = {{ http = {port} }}\n"),
    );
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    common::eventually("the output of web", || {
        stdout(&procly.procly_in(&main, &["logs", "web"])).contains("listening on")
    });
    (main, port)
}

#[test]
fn logs_read_through_a_pipe_leaves_out_every_escape_sequence_unless_color() {
    let procly = Procly::new();
    let (main, port) = coloured_web(&procly);

    let plain = format!("ok\n[ info ] starting\nlistening on {port}\n");
    assert_eq!(stdout(&procly.procly_in(&main, &["logs", "web"])), plain);
    let document = common::json_document(&procly.procly_in(&main, &["logs", "--json", "web"]));
    assert_eq!(document["output"], plain.as_str());

    let captured = format!("{COLOURED}listening on {port}\n");
    assert_eq!(stdout(&procly.procly_in(&main, &["logs", "--color", "web"])), captured);
    let document = common::json_document(&procly.procly_in(&main, &["logs", "--color", "--json", "web"]));
    assert_eq!(document["output"], captured.as_str());
    // What is captured keeps its sequences, whatever was read from it before.
    let on_disk: Vec<String> = procly
        .output_files()
        .iter()
        .map(|path| std::fs::read_to_string(path).expect("read the output file"))
        .collect();
    assert_eq!(on_disk, [captured]);
}

/// What `procly` with `args` writes on a terminal, run from `dir`.
fn on_a_terminal(procly: &Procly, dir: &Path, args: &[&str]) -> String {
    let command = procly.command();
    let mut builder = portable_pty::CommandBuilder::new(command.get_program());
    builder.args(args);
    builder.cwd(dir);
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => builder.env(name, value),
            None => builder.env_remove(name),
        }
    }
    let terminal = portable_pty::native_pty_system()
        .openpty(portable_pty::PtySize::default())
        .expect("open a pseudo-terminal");
    let mut reader = terminal.master.try_clone_reader().expect("read the terminal");
    let reading = std::thread::spawn(move || {
        let mut written = Vec::new();
        // Linux ends the read of a terminal nothing writes to anymore with an error, what was read is kept.
        let _ = reader.read_to_end(&mut written);
        String::from_utf8_lossy(&written).into_owned()
    });
    let mut child = terminal.slave.spawn_command(builder).expect("procly starts");
    drop(terminal.slave);
    common::eventually("procly to exit", || child.try_wait().expect("its status").is_some());
    // The terminal turns every newline into a carriage return and a newline.
    reading.join().expect("the terminal is read").replace("\r\n", "\n")
}

#[test]
fn logs_on_a_terminal_keeps_the_escape_sequences_except_in_json() {
    let procly = Procly::new();
    let (main, port) = coloured_web(&procly);

    let written = on_a_terminal(&procly, &main, &["logs", "web"]);
    assert_eq!(written, format!("{COLOURED}listening on {port}\n"));

    let written = on_a_terminal(&procly, &main, &["logs", "--json", "web"]);
    let document: serde_json::Value = serde_json::from_str(&written).expect("one JSON document");
    assert_eq!(
        document["output"],
        format!("ok\n[ info ] starting\nlistening on {port}\n")
    );
}

/// The rows of the Services of each Worktree `status` reports from `dir`, with the root of the Worktree.
fn status_services(procly: &Procly, dir: &Path, args: &[&str]) -> Vec<(String, serde_json::Value)> {
    let output = procly.procly_in(dir, &[&["status", "--json"], args].concat());
    assert_success(&output);
    let document = common::json_document(&output);
    document["repositories"]
        .as_array()
        .expect("a list of Repositories")
        .iter()
        .flat_map(|repository| repository["worktrees"].as_array().expect("a list of Worktrees"))
        .map(|worktree| {
            let path = worktree["path"].as_str().expect("the root of the Worktree");
            (path.to_owned(), worktree["services"].clone())
        })
        .collect()
}

/// The row `status --json` gives a declared Service that never ran.
fn never_ran(service: &str) -> serde_json::Value {
    serde_json::json!({
        "service": service,
        "port": null,
        "reattached": false,
        "started_at": 0,
        "restartable": false,
        "state": "stopped",
    })
}

#[test]
fn status_lists_each_declared_service_that_never_ran_as_stopped() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let config = format!("{}[services.api]\nrun = \"true\"\n", web_on(port));
    write(&main, "procly.toml", &config);

    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        text.ends_with("\n    service api stopped\n    service web stopped\n    no jobs\n"),
        "{text}"
    );
    let rows = status_services(&procly, &main, &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, serde_json::json!([never_ran("api"), never_ran("web")]));

    // A Service that ran keeps the row of the Daemon, and the others are listed after it.
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        text.ends_with("\n    service web ended: stopped by procly down\n    service api stopped\n    no jobs\n"),
        "{text}"
    );
}

/// `rows` sorted by the root of their Worktree.
fn by_worktree(mut rows: Vec<(String, serde_json::Value)>) -> Vec<(String, serde_json::Value)> {
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn status_of_every_worktree_lists_the_stopped_services_of_each_one() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    write(&main, "procly.toml", "[services.api]\nrun = \"true\"\n");
    write(&other, "procly.toml", "[services.web]\nrun = \"true\"\n");

    let rows = status_services(&procly, &other, &["--all"]);

    let expected = vec![
        (main.display().to_string(), serde_json::json!([never_ran("api")])),
        (other.display().to_string(), serde_json::json!([never_ran("web")])),
    ];
    assert_eq!(by_worktree(rows), by_worktree(expected));
}

#[test]
fn a_worktree_git_no_longer_lists_gets_no_stopped_row() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    write(&main, "procly.toml", "[services.api]\nrun = \"true\"\n");
    assert_success(&procly.procly_in(&other, &["run", "sleep 30"]));
    common::git(&main, &["worktree", "remove", "--force", &other.to_string_lossy()]);
    // The directory is back with a configuration, which the status still does not read.
    std::fs::create_dir_all(&other).expect("recreate the directory of the Worktree");
    write(&other, "procly.toml", "[services.web]\nrun = \"true\"\n");

    let rows = status_services(&procly, &main, &["--all"]);

    let expected = vec![
        (main.display().to_string(), serde_json::json!([never_ran("api")])),
        (other.display().to_string(), serde_json::json!([])),
    ];
    assert_eq!(by_worktree(rows), by_worktree(expected));
}

#[test]
fn status_of_a_worktree_that_declares_no_service_still_says_no_jobs() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", "");

    let text = stdout(&procly.procly_in(&main, &["status"]));

    let lines: Vec<&str> = text.lines().skip(2).collect();
    assert_eq!(lines, ["    no jobs"], "{text}");
}

#[test]
fn status_still_answers_when_the_configuration_cannot_be_read_and_the_daemon_logs_why_once() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", "[services.api]\nrunn = \"true\"\n");
    let logged = |procly: &Procly| {
        procly
            .daemon_log()
            .lines()
            .filter(|line| {
                line.starts_with(&format!(
                    "cannot list the declared Services of {} that never ran: ",
                    main.display()
                ))
            })
            .map(str::to_owned)
            .collect::<Vec<String>>()
    };

    for _ in 0..2 {
        let output = procly.procly_in(&main, &["status"]);
        assert_success(&output);
        assert!(stdout(&output).ends_with("\n    no jobs\n"), "{}", stdout(&output));
        assert_eq!(common::stderr(&output), "");
    }

    let lines = logged(&procly);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("runn"), "{lines:?}");

    // Once it reads, the rows are back, and a later failure is logged again.
    write(&main, "procly.toml", "[services.api]\nrun = \"true\"\n");
    assert_eq!(
        status_services(&procly, &main, &[])[0].1,
        serde_json::json!([never_ran("api")])
    );
    write(&main, "procly.toml", "[services.api]\nrunn = \"true\"\n");
    assert_success(&procly.procly_in(&main, &["status"]));
    assert_eq!(logged(&procly).len(), 2);
}

/// The size of every output file the Daemon holds in the state directory.
fn output_files(procly: &Procly) -> Vec<u64> {
    procly
        .output_files()
        .iter()
        .map(|path| std::fs::metadata(path).expect("stat").len())
        .collect()
}

#[test]
fn the_output_file_of_a_flooding_service_stays_bounded_and_is_removed_once_it_is_stopped() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    // 256 KiB printed every few milliseconds, tens of megabytes a second, far past the limit within the second watched.
    let chunk = procly.scratch().join("chunk");
    std::fs::write(&chunk, "procly-flood\n".repeat(256 * 1024 / 13)).expect("write the chunk");
    let run = format!(
        "{} --port {port} & while true; do cat {}; sleep 0.005; done",
        test_server().display(),
        chunk.display()
    );
    write(
        &main,
        "procly.toml",
        &format!("[services.web]\nrun = '{run}'\nports = {{ http = {port} }}\n"),
    );
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(1) {
        // The output file, and the previous one keeping the last buffer read before the Daemon emptied it.
        let sizes = output_files(&procly);
        assert!(
            (1..=2).contains(&sizes.len()),
            "{} output files for one Service",
            sizes.len()
        );
        assert!(
            sizes.iter().all(|size| *size < 8 * 1024 * 1024),
            "the output files grew to {sizes:?} bytes"
        );
    }
    // The Service is still writing, so the last line may be cut where its write had got to. Every line before it is
    // whole: the buffer dropped its oldest lines, and emptying the file lost nothing in between.
    let logs = stdout(&procly.procly_in(&main, &["logs", "web"]));
    let (lines, last) = logs.rsplit_once('\n').expect("the logs hold whole lines");
    let cut: Vec<(usize, &str)> = lines
        .lines()
        .enumerate()
        .filter(|(_, line)| *line != "procly-flood")
        .take(3)
        .collect();
    assert!(cut.is_empty(), "lines cut in the logs, by their index: {cut:?}");
    assert!("procly-flood".starts_with(last), "the logs end with {last:?}");

    assert_success(&procly.procly_in(&main, &["down", "web"]));
    assert_eq!(output_files(&procly), Vec::<u64>::new());
}

/// A `procly.toml` declaring one Service `name` that runs the test server on `port`, with the Port name `port_name`.
fn named_port_service(name: &str, port_name: &str, port: u16) -> String {
    format!(
        "[services.{name}]\nrun = \"{} --port {port}\"\nports = {{ {port_name} = {port} }}\n",
        test_server().display()
    )
}

#[test]
fn an_http_health_check_on_a_port_named_https_is_refused_when_the_configuration_loads() {
    for health in ["path = '/health'\n", "status = 204\n"] {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), "app");
        let port = free_port();
        let config = format!(
            "{}[services.web.health]\n{health}",
            named_port_service("web", "https", port)
        );
        write(&main, "procly.toml", &config);

        let output = procly.procly_in(&main, &["up", "web"]);

        assert_eq!(output.status.code(), Some(125), "{health}: {}", common::stderr(&output));
        let stderr = common::stderr(&output);
        assert!(
            stderr.contains(
                "the health check of service web probes its Port https over HTTP, which does not speak TLS: drop \
                 health.path and health.status to keep the TCP check"
            ),
            "{health}: {stderr}"
        );
        assert!(!listens(port), "{health}: nothing started");
    }
}

#[test]
fn a_port_named_https_without_an_http_check_becomes_healthy_on_the_tcp_check() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let config = format!(
        "{}[services.web.health]\ntimeout = '5s'\n",
        named_port_service("web", "https", port)
    );
    write(&main, "procly.toml", &config);

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started https://localhost:{port} port {port}\n")
    );
}

#[test]
fn status_gives_each_running_service_the_url_of_its_lease_with_the_scheme_of_its_port_name() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (secure, plain) = (free_port(), free_port());
    let config = format!(
        "{}{}",
        named_port_service("api", "http", plain),
        named_port_service("web", "https", secure)
    );
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "api"]));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let text = stdout(&procly.procly_in(&main, &["status"]));
    let json = common::json_succeeded(&procly.procly_in(&main, &["status", "--json"]));

    assert!(
        text.contains(&format!(
            "    service api healthy http://localhost:{plain} port {plain}\n"
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "    service web healthy https://localhost:{secure} port {secure}\n"
        )),
        "{text}"
    );
    let services = &json["repositories"][0]["worktrees"][0]["services"];
    assert_eq!(
        services[0]["urls"],
        serde_json::json!({ "http": format!("http://localhost:{plain}") }),
        "{json}"
    );
    assert_eq!(
        services[1]["urls"],
        serde_json::json!({ "https": format!("https://localhost:{secure}") }),
        "{json}"
    );
}

/// How long a Service whose health check probes no port must stay alive before it is healthy.
const ALIVE_BEFORE_HEALTHY: Duration = Duration::from_secs(2);

/// A `procly.toml` declaring one Service `worker` without ports, which runs `run`.
fn worker_running(run: &str) -> String {
    format!("[services.worker]\nrun = '{run}'\n")
}

#[test]
fn a_service_without_ports_that_exits_within_2_s_makes_up_exit_3_with_its_last_line() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    // What a dev server on a fixed port that another Worktree holds already does.
    write(
        &main,
        "procly.toml",
        &worker_running("sleep 0.2; echo Port 1420 is already in use >&2; exit 1"),
    );

    let output = procly.procly_in(&main, &["up", "worker"]);

    assert_eq!(
        output.status.code(),
        Some(3),
        "stdout: {} stderr: {}",
        stdout(&output),
        common::stderr(&output)
    );
    assert_eq!(stdout(&output), "");
    assert_eq!(
        common::stderr(&output),
        "procly: service worker exited with code 1 before it became healthy, its recent output:\n\
         Port 1420 is already in use\n"
    );

    let output = procly.procly_in(&main, &["up", "worker", "--json"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert_eq!(
        common::json_document(&output),
        serde_json::json!({
            "schema_version": 1,
            "result": "unhealthy",
            "service": "worker",
            "needed_by": null,
            "end": { "kind": "exited", "code": 1 },
            "output": "Port 1420 is already in use\n",
        })
    );
}

/// A test server started outside any Daemon, holding `port` until it is dropped.
struct Outsider(Child);

impl Outsider {
    fn on(port: u16) -> Self {
        let child = Command::new(test_server())
            .args(["--port", &port.to_string()])
            .stdout(Stdio::null())
            .spawn()
            .expect("the test server starts");
        eventually("the outsider to listen", || listens(port));
        Self(child)
    }
}

impl Drop for Outsider {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The port `env` exports under `variable`.
fn exported(env: &str, variable: &str) -> u16 {
    env.lines()
        .find_map(|line| {
            line.strip_prefix(&format!("export {variable}='"))?
                .strip_suffix('\'')?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| panic!("no {variable} in {env}"))
}

/// A Worktree other than the Main worktree of a new Repository, holding `config`, with the Lease `web` is told under
/// `variable` granted.
fn worktree_with_a_lease_named(procly: &Procly, config: &str, variable: &str) -> (std::path::PathBuf, u16) {
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let feature = common::git_worktree_add(&main, "app-feature");
    write(&feature, "procly.toml", config);
    let env = stdout(&procly.procly_in(&feature, &["env", "web"]));
    (feature, exported(&env, variable))
}

/// [`worktree_with_a_lease_named`] for a `web` with one Port name.
fn worktree_with_a_lease(procly: &Procly, config: &str) -> (std::path::PathBuf, u16) {
    worktree_with_a_lease_named(procly, config, "PORT")
}

fn web_on_its_lease() -> String {
    format!(
        "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {} }}\n",
        test_server().display(),
        free_port()
    )
}

#[test]
fn up_of_a_service_whose_port_is_held_by_another_process_names_it() {
    let procly = Procly::new();
    let (feature, port) = worktree_with_a_lease(&procly, &web_on_its_lease());
    let outsider = Outsider::on(port);

    let output = procly.procly_in(&feature, &["up", "web"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    let named = format!(
        "port {port} of its Lease is held by process {pid} procly-test-server, which Procly did not start, stop it \
         with `kill {pid}`",
        pid = outsider.0.id()
    );
    let stderr = common::stderr(&output);
    assert!(stderr.ends_with(&format!("\nprocly: warning: {named}\n")), "{stderr}");

    let output = procly.procly_in(&feature, &["up", "web", "--json"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert_eq!(common::json_document(&output)["warnings"], serde_json::json!([named]));
}

#[test]
fn up_of_a_service_whose_port_is_held_by_a_service_of_procly_names_that_service() {
    let procly = Procly::new();
    let (feature, port) = worktree_with_a_lease(&procly, &web_on_its_lease());
    let squatter = format!(
        "{}[services.squatter]\nrun = '{} --port {port}'\n",
        std::fs::read_to_string(feature.join("procly.toml")).expect("read the configuration"),
        test_server().display()
    );
    write(&feature, "procly.toml", &squatter);
    assert_success(&procly.procly_in(&feature, &["up", "squatter"]));
    eventually("the squatter to listen", || listens(port));

    let output = procly.procly_in(&feature, &["up", "web"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    let stderr = common::stderr(&output);
    let worktree = feature.display();
    assert!(
        stderr.contains(&format!("port {port} of its Lease is held by process ")),
        "{stderr}"
    );
    assert!(
        stderr.ends_with(&format!(
            ", which service squatter of {worktree} runs, stop it with `cd {worktree} && procly down squatter`\n"
        )),
        "{stderr}"
    );
}

#[test]
fn up_of_a_service_that_failed_says_nothing_of_what_holds_a_lease_declared_foreign() {
    let procly = Procly::new();
    let config = format!(
        "[services.web]\nrun = 'exit 1'\nports = {{ http = {}, test = {{ port = {}, foreign = true }} }}\n\
         health = {{ port = 'http' }}\n",
        free_port(),
        free_port()
    );
    let (feature, _) = worktree_with_a_lease_named(&procly, &config, "PORT_HTTP");
    let env = stdout(&procly.procly_in(&feature, &["env", "web"]));
    let test = exported(&env, "PORT_TEST");
    let _suite = Outsider::on(test);

    let output = procly.procly_in(&feature, &["up", "web"]);

    assert_eq!(output.status.code(), Some(3), "stderr: {}", common::stderr(&output));
    assert!(
        !common::stderr(&output).contains("procly: warning:"),
        "{}",
        common::stderr(&output)
    );
}

#[test]
fn a_service_without_ports_that_keeps_running_is_started_once_it_has_stayed_alive_for_2_s() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &worker_running("exec sleep 600"));
    // The Daemon runs already, so that its start, which takes over a second on a loaded machine, is not timed.
    assert_success(&procly.procly_in(&main, &["status"]));

    let start = Instant::now();
    let output = procly.procly_in(&main, &["up", "worker"]);
    let took = start.elapsed();

    assert_success(&output);
    assert_eq!(stdout(&output), "worker started\n");
    assert!(took >= ALIVE_BEFORE_HEALTHY, "up answered after {took:?}");
    assert!(
        took < Duration::from_secs(30),
        "up took {took:?}, the health timeout is 1 minute"
    );
}

/// When the file at `path` was last modified.
fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or_else(|error| panic!("cannot read when {} was modified: {error}", path.display()))
}

#[test]
fn a_service_that_needs_one_without_ports_starts_only_once_that_one_has_stayed_alive_for_2_s() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let (asked, worker_ran, web_ran) = (
        procly.scratch().join("asked"),
        procly.scratch().join("worker"),
        procly.scratch().join("web"),
    );
    let config = format!(
        "[services.web]\nrun = 'touch {web_ran}; exec {server} --port {port}'\nports = {{ http = {port} }}\n\
         needs = ['worker']\n\
         [services.worker]\nrun = 'touch {worker_ran}; exec sleep 600'\n",
        web_ran = web_ran.display(),
        worker_ran = worker_ran.display(),
        server = test_server().display()
    );
    write(&main, "procly.toml", &config);
    // The Daemon runs already, so that its start, which takes over a second on a loaded machine, is not timed.
    assert_success(&procly.procly_in(&main, &["status"]));
    // Dated by the file system, as the marks of the 2 Services are, before the worker can start.
    std::fs::write(&asked, "").expect("write the mark of the request");

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(common::stderr(&output), "worker started (needed by web)\n");
    let (asked, worker_ran, web_ran) = (modified(&asked), modified(&worker_ran), modified(&web_ran));
    assert!(worker_ran < web_ran, "web started before the worker it needs");
    let waited = web_ran.duration_since(asked).expect("web started after up was asked");
    assert!(
        waited >= ALIVE_BEFORE_HEALTHY,
        "web started {waited:?} after up was asked, before the worker had stayed alive for 2 s"
    );
}

#[test]
fn a_service_with_a_port_is_not_delayed_by_the_2_s_a_service_without_ports_waits() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_on(port));
    // The Daemon runs already, so that its start, which takes over a second on a loaded machine, is not timed.
    assert_success(&procly.procly_in(&main, &["status"]));

    // The fastest of 3 runs, so that one slowed by the load of the machine does not decide. A wait of 2 s would
    // delay each of them.
    let fastest = (0..3)
        .map(|_| {
            let start = Instant::now();
            let output = procly.procly_in(&main, &["up", "web"]);
            let took = start.elapsed();
            assert_success(&output);
            assert_eq!(
                stdout(&output),
                format!("web started http://localhost:{port} port {port}\n")
            );
            assert_success(&procly.procly_in(&main, &["down", "web"]));
            took
        })
        .min()
        .expect("3 runs");

    assert!(
        fastest < ALIVE_BEFORE_HEALTHY,
        "the fastest up of a Service with a port took {fastest:?}"
    );
}
