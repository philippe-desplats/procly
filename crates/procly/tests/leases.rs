mod common;

use std::net::Ipv4Addr;
use std::path::Path;
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{Procly, assert_success, free_port, git, git_repository, listens, stdout, test_server};
use tokio::net::TcpSocket;

/// Writes `content` to `name` at the root of the Worktree `dir`.
fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).expect("write the config file");
}

/// A `procly.toml` declaring `web`, which runs the test server on its leased `http` port, declared as `port`.
fn web_declaring(port: u16) -> String {
    format!(
        "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {port} }}\n",
        test_server().display()
    )
}

/// The port of the health check `procly up` printed, at the end of the first Lease of its line.
fn port_of(output: &Output) -> u16 {
    assert_success(output);
    let line = stdout(output);
    line.trim_end()
        .split(", ")
        .next()
        .unwrap_or_default()
        .rsplit(' ')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port at the end of {line:?}"))
}

#[test]
fn the_main_worktree_gets_the_declared_port_through_the_command_placeholder() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_declaring(port));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}\n")
    );
    assert_eq!(common::http_get(port, "/"), "ok\n");
}

#[test]
fn a_second_worktree_gets_a_port_from_the_range_and_not_the_declared_one() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    write(&other, "procly.toml", &web_declaring(declared));

    let in_main = port_of(&procly.procly_in(&main, &["up", "web"]));
    let in_other = port_of(&procly.procly_in(&other, &["up", "web"]));

    assert_eq!(in_main, declared);
    assert!((start..=end).contains(&in_other), "{in_other} is outside {start}-{end}");
    assert_eq!(common::http_get(in_other, "/"), "ok\n");
}

#[test]
fn a_port_held_by_a_foreign_process_is_skipped() {
    let procly = Procly::new();
    let (start, _) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    write(&other, "procly.toml", &web_declaring(free_port()));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", start)).expect("hold the first port of the Range");

    let port = port_of(&procly.procly_in(&other, &["up", "web"]));

    assert_ne!(port, start);
    drop(foreign);
}

/// Holds `port` on every address without listening on it, as a process holds a socket it inherited: nothing can bind the
/// port and nothing answers on it.
fn held_silently(port: u16) -> TcpSocket {
    let mut held = None;
    // A process another test is starting may hold a copy of the socket `free_port` looked at the port with.
    common::eventually("the port to be bound and never listened on", || {
        let socket = TcpSocket::new_v4().expect("open a socket");
        held = socket
            .bind((Ipv4Addr::UNSPECIFIED, port).into())
            .is_ok()
            .then_some(socket);
        held.is_some()
    });
    held.expect("the port was just bound")
}

/// How long a request waits at most, in all, for the ports it prefers that are held without answering.
const WAIT: Duration = Duration::from_millis(500);

/// The output of `procly args` in `dir`, and how long it took.
fn timed(procly: &Procly, dir: &Path, args: &[&str]) -> (Output, Duration) {
    let began = Instant::now();
    let output = procly.procly_in(dir, args);
    (output, began.elapsed())
}

/// The value of `PORT` in what `procly env` printed.
fn env_port(output: &Output) -> u16 {
    assert_success(output);
    let text = stdout(output);
    text.lines()
        .find_map(|line| line.strip_prefix("export PORT='")?.strip_suffix('\'')?.parse().ok())
        .unwrap_or_else(|| panic!("no PORT in {text}"))
}

/// `count` Services `s0`, `s1` and so on, each on its declared port of `declared` and reading the Lease of every other
/// one in its Derived variables.
fn services_reading_each_other(declared: &[u16]) -> String {
    let peers = |of: usize| -> Vec<String> {
        (0..declared.len())
            .filter(|peer| *peer != of)
            .map(|peer| format!("{{services.s{peer}.ports.http}}"))
            .collect()
    };
    let services: Vec<String> = declared
        .iter()
        .enumerate()
        .map(|(n, port)| {
            format!(
                "[services.s{n}]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {port} }}\nenv = {{ PEERS_{n} = \"{}\" }}\n",
                test_server().display(),
                peers(n).join(" ")
            )
        })
        .collect();
    services.join("\n")
}

// A port released in time is the unit test `a_declared_port_released_without_ever_answering_is_the_lease` of `lease.rs`:
// from here, nothing tells when the Daemon first looks at the port.
#[test]
fn a_declared_port_held_without_answering_for_good_is_left_for_the_range() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    let held = held_silently(declared);

    let port = port_of(&procly.procly_in(&main, &["up", "web"]));

    drop(held);
    assert!((start..=end).contains(&port), "{port} is outside {start}-{end}");
}

/// How long `up` then `restart` of 5 Services reading each other take, on declared ports that are free or `silent`.
fn up_then_restart(silent: bool) -> (Duration, Duration) {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared: Vec<u16> = (0..5).map(|_| free_port()).collect();
    write(&main, "procly.toml", &services_reading_each_other(&declared));
    let held: Vec<TcpSocket> = declared
        .iter()
        .filter(|_| silent)
        .map(|&port| held_silently(port))
        .collect();

    let (up, up_took) = timed(&procly, &main, &["up"]);
    // Every Lease looks for its declared port again once its Service is stopped.
    assert_success(&procly.procly_in(&main, &["down"]));
    let (restart, restart_took) = timed(&procly, &main, &["restart", "s0"]);
    let env = procly.procly_in(&main, &["env", "s0"]);

    drop(held);
    assert_success(&up);
    assert_success(&restart);
    let leased = env_port(&env);
    assert_eq!((start..=end).contains(&leased), silent, "{leased} in {start}-{end}");
    (up_took, restart_took)
}

#[test]
fn up_and_restart_do_not_wait_again_for_the_silent_ports_of_each_service_they_grant_leases_of() {
    // At the same time, so that the load of the machine slows both down alike.
    let (silent, free) = std::thread::scope(|scope| {
        let free = scope.spawn(|| up_then_restart(false));
        (
            up_then_restart(true),
            free.join().expect("the Services start on free ports"),
        )
    });

    // With a wait for each grant, `up` waits 25 s at least and `restart` 8 s.
    let told = format!("up and restart took {silent:?} on silent ports and {free:?} on free ones");
    assert!(silent.0 < 2 * free.0 + 16 * WAIT, "{told}");
    assert!(silent.1 < 2 * free.1 + 8 * WAIT, "{told}");
}

#[test]
fn each_env_waits_once_in_all_for_the_silent_ports_of_the_services_it_reads_and_shares_its_wait_with_no_other() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared: Vec<u16> = (0..12).map(|_| free_port()).collect();
    write(&main, "procly.toml", &services_reading_each_other(&declared));
    let held: Vec<TcpSocket> = declared.iter().map(|&port| held_silently(port)).collect();

    let envs = [(); 2].map(|()| timed(&procly, &main, &["env", "s0"]));

    drop(held);
    for (env, took) in envs {
        assert_success(&env);
        // A wait for each of the 12 Services makes it 6 s at least.
        assert!(took >= WAIT && took < 10 * WAIT, "env took {took:?}");
    }
}

#[test]
fn a_declared_port_that_answers_is_held_without_a_wait() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", declared)).expect("listen on the declared port");

    // Every one of them waits that long when it takes the port for a silent one, whatever the load of the machine.
    common::eventually("an env that does not wait", || {
        let (env, took) = timed(&procly, &main, &["env", "web"]);
        let leased = env_port(&env);
        assert!((start..=end).contains(&leased), "{leased} is outside {start}-{end}");
        took < WAIT
    });

    drop(foreign);
}

#[test]
fn a_service_started_while_a_request_waits_for_its_declared_port_keeps_the_lease_it_runs_on() {
    let procly = Procly::new();
    let (start, _) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    let held = held_silently(declared);
    // Granted before the Service starts, so that it is known where it will listen.
    assert_eq!(env_port(&procly.procly_in(&main, &["env", "web"])), start);
    let over = AtomicBool::new(false);

    let up = std::thread::scope(|scope| {
        // Requests that wait for the declared port at every moment, some of them since before the Service runs.
        for _ in 0..4 {
            scope.spawn(|| {
                while !over.load(Ordering::Relaxed) {
                    procly.procly_in(&main, &["env", "web"]);
                }
            });
        }
        let up = scope.spawn(|| procly.procly_in(&main, &["up", "web"]));
        // Released as soon as the Daemon counts it as running, while those requests still wait.
        while !procly.procly_in(&main, &["logs", "web"]).status.success() && !up.is_finished() {}
        drop(held);
        let up = up.join();
        // Before any assertion, a thread that never stops would keep the scope open.
        over.store(true, Ordering::Relaxed);
        up.expect("procly runs")
    });

    assert_eq!(port_of(&up), start);
    let env = procly.procly_in(&main, &["env", "web"]);
    assert_eq!(env_port(&env), start, "the Lease moved while its Service runs on it");
}

#[test]
fn a_service_being_started_keeps_the_lease_it_starts_on_when_its_declared_port_frees() {
    let procly = Procly::new();
    let (start, _) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    let gate = procly.scratch().join("gate");
    std::fs::create_dir(&gate).expect("create the gate");
    // The Daemon reads the gate from the environment of the command that starts it.
    let status = procly
        .command()
        .current_dir(&main)
        .env("PROCLY_TEST_START_GATE", &gate)
        .arg("status")
        .output()
        .expect("procly runs");
    assert_success(&status);
    let held = held_silently(declared);

    let (during, up) = std::thread::scope(|scope| {
        let up = scope.spawn(|| procly.procly_in(&main, &["up", "web"]));
        // The Leases of web are granted and its start waits, before it is recorded.
        common::eventually("the start of web to wait at the gate", || {
            gate.join("web.waiting").exists() || up.is_finished()
        });
        assert!(
            gate.join("web.waiting").exists(),
            "the start of web never reached the gate"
        );
        drop(held);
        let during = procly.procly_in(&main, &["env", "web"]);
        std::fs::write(gate.join("web.go"), "").expect("open the gate");
        (during, up.join().expect("procly runs"))
    });

    assert_eq!(
        env_port(&during),
        start,
        "the Lease moved while its Service was being started"
    );
    assert_eq!(port_of(&up), start);
    let after = procly.procly_in(&main, &["env", "web"]);
    assert_eq!(env_port(&after), start, "the Lease moved while its Service runs on it");
}

#[test]
fn the_lease_of_a_service_whose_start_failed_moves_to_its_declared_port_once_it_frees() {
    let procly = Procly::new();
    let (start, _) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(
        &main,
        "procly.toml",
        &format!("[services.web]\nrun = 'exit 3'\nports = {{ http = {declared} }}\n"),
    );
    let held = held_silently(declared);
    let failed = procly.procly_in(&main, &["up", "web"]);
    assert!(!failed.status.success(), "{}", stdout(&failed));
    assert_eq!(env_port(&procly.procly_in(&main, &["env", "web"])), start);

    drop(held);

    assert_eq!(env_port(&procly.procly_in(&main, &["env", "web"])), declared);
}

#[test]
fn leases_stay_the_same_across_restarts_of_the_service_and_of_the_daemon() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let (first, second) = (
        common::git_worktree_add(&main, "app-first"),
        common::git_worktree_add(&main, "app-second"),
    );
    for worktree in [&first, &second] {
        write(worktree, "procly.toml", &web_declaring(free_port()));
    }
    let in_first = port_of(&procly.procly_in(&first, &["up", "web"]));
    let in_second = port_of(&procly.procly_in(&second, &["up", "web"]));

    assert_success(&procly.procly_in(&second, &["down", "web"]));
    assert_eq!(port_of(&procly.procly_in(&second, &["up", "web"])), in_second);

    procly.stop_daemon();
    // The second Worktree asks first, a Daemon that forgot would hand it the port of the first one.
    assert_eq!(port_of(&procly.procly_in(&second, &["up", "web"])), in_second);
    assert_eq!(port_of(&procly.procly_in(&first, &["up", "web"])), in_first);
    let document = std::fs::metadata(procly.state_dir().join("leases.json")).expect("the Leases are stored");
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&document.permissions()) & 0o777,
        0o600
    );
}

#[test]
fn concurrent_ups_from_several_worktrees_never_get_the_same_port() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let worktrees: Vec<_> = (0..4)
        .map(|i| common::git_worktree_add(&main, &format!("app-{i}")))
        .collect();
    for worktree in &worktrees {
        write(worktree, "procly.toml", &web_declaring(free_port()));
    }

    let ups: Vec<_> = worktrees
        .iter()
        .map(|worktree| {
            procly
                .command()
                .current_dir(worktree)
                .args(["up", "web"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("procly up starts")
        })
        .collect();
    let mut ports: Vec<u16> = ups
        .into_iter()
        .map(|up| port_of(&up.wait_with_output().expect("procly up ends")))
        .collect();

    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 4, "{ports:?}");
}

#[test]
fn an_unreadable_or_newer_lease_document_fails_up_with_125_naming_it() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &web_declaring(free_port()));
    let document = procly.state_dir().join("leases.json");

    for (content, why) in [
        ("{\"version\": 1, \"leases\": [", "cannot parse"),
        ("{\"version\": 3, \"leases\": []}", "written by a newer procly"),
    ] {
        std::fs::write(&document, content).unwrap();

        let output = procly.procly_in(&main, &["up", "web"]);

        assert_eq!(output.status.code(), Some(125));
        let stderr = common::stderr(&output);
        assert!(stderr.contains("leases.json") && stderr.contains(why), "{stderr}");
    }
}

#[test]
fn each_port_name_gets_its_own_lease_injected_as_port_and_a_per_name_variable() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    let env = procly.scratch().join("env");
    let config = format!(
        "[services.web]\nrun = 'echo \"$PORT $PORT_HTTP $PORT_TEST {{ports.test}}\" > {}; exec {} --port {{ports.http}}'\n\
         ports = {{ http = {}, test = {} }}\nhealth = {{ port = 'http' }}\n",
        env.display(),
        test_server().display(),
        free_port(),
        free_port()
    );
    write(&other, "procly.toml", &config);

    let http = port_of(&procly.procly_in(&other, &["up", "web"]));

    let env = std::fs::read_to_string(&env).expect("the service wrote its environment");
    let values: Vec<u16> = env.split_whitespace().map(|port| port.parse().unwrap()).collect();
    let [port, port_http, port_test, placeholder] = values[..] else {
        panic!("unexpected environment {env:?}")
    };
    assert_eq!((port, port_http), (http, http));
    assert_eq!(placeholder, port_test);
    assert_ne!(port_test, http);
    assert!(
        (start..=end).contains(&port_test),
        "{port_test} is outside {start}-{end}"
    );
}

/// A `procly.toml` declaring `web` with `port` for `http`, whose command listens on `actual` instead.
fn web_listening_elsewhere(port: u16, actual: u16) -> String {
    format!(
        "[services.web]\nrun = '{} --port {actual}'\nports = {{ http = {port} }}\nhealth = {{ timeout = '1s' }}\n",
        test_server().display()
    )
}

#[test]
fn a_service_listening_on_another_port_is_a_port_mismatch_exiting_4() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (port, actual) = (free_port(), free_port());
    write(&main, "procly.toml", &web_listening_elsewhere(port, actual));

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(4), "stderr: {}", common::stderr(&output));
    assert!(
        common::stderr(&output).starts_with(&format!(
            "procly: service web listens on port {actual} instead of its Lease, port {port} (Port mismatch), its \
             process tree was stopped, its recent output:\n"
        )),
        "{}",
        common::stderr(&output)
    );
    assert!(!listens(actual));
    // Seen at the health deadline, from the one reading that decided it.
    let status = procly.procly_in(&main, &["status", "--json"]);
    assert_success(&status);
    let document = common::json_document(&status);
    let end = document["repositories"][0]["worktrees"][0]["services"][0]["end"].clone();
    assert_eq!(end["kind"], "port_mismatch", "{document}");
    assert_eq!(end["unattributed"], serde_json::json!([actual]), "{end}");
}

#[test]
fn a_foreign_process_answering_on_the_lease_is_no_health_when_the_service_listens_elsewhere() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_declaring(port));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", port)).expect("hold the Lease");
    let actual = free_port();
    // The server opens its port only after a while, as a dev server compiling first, while the Foreign one answers.
    let config = format!(
        "[services.web]\nrun = 'sleep 1; exec {} --port {actual}'\nports = {{ http = {port} }}\n\
         health = {{ timeout = '5s' }}\n",
        test_server().display()
    );
    write(&main, "procly.toml", &config);

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(output.status.code(), Some(4), "stderr: {}", common::stderr(&output));
    assert!(
        common::stderr(&output).contains(&format!("listens on port {actual} instead of its Lease, port {port}")),
        "{}",
        common::stderr(&output)
    );
    drop(foreign);
}

/// A `procly.toml` declaring `web` like [`web_declaring`], with `pool` as the Pool of `http`, and `extra` after it.
fn web_with_pool(port: u16, pool: &[u16], extra: &str) -> String {
    let pool: Vec<String> = pool.iter().map(u16::to_string).collect();
    format!(
        "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {{ port = {port}, pool = [{}] }} }}\n{extra}",
        test_server().display(),
        pool.join(", ")
    )
}

/// Adds a Worktree next to the Main worktree on `branch`, created when `create`, and returns it canonicalized.
fn worktree_on(main: &Path, name: &str, branch: &str, create: bool) -> std::path::PathBuf {
    let path = main.parent().expect("the Main worktree has a parent").join(name);
    let path_arg = path.to_string_lossy().into_owned();
    if create {
        git(main, &["worktree", "add", "--quiet", "-b", branch, &path_arg]);
    } else {
        git(main, &["worktree", "add", "--quiet", &path_arg, branch]);
    }
    path.canonicalize().expect("canonicalize the worktree")
}

#[test]
fn a_secondary_worktree_gets_the_first_free_port_of_the_pool_before_the_range() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    let (declared, taken, free) = (free_port(), free_port(), free_port());
    let config = web_with_pool(declared, &[taken, free], "");
    write(&main, "procly.toml", &config);
    write(&other, "procly.toml", &config);
    let foreign = std::net::TcpListener::bind(("127.0.0.1", taken)).expect("hold the first port of the Pool");

    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), declared);
    assert_eq!(port_of(&procly.procly_in(&other, &["up", "web"])), free);
    assert_eq!(common::http_get(free, "/"), "ok\n");
    drop(foreign);
}

#[test]
fn once_the_pool_is_exhausted_a_worktree_gets_a_port_from_the_range() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let (first, second) = (
        common::git_worktree_add(&main, "app-first"),
        common::git_worktree_add(&main, "app-second"),
    );
    let pooled = free_port();
    let config = web_with_pool(free_port(), &[pooled], "");
    write(&first, "procly.toml", &config);
    write(&second, "procly.toml", &config);

    assert_eq!(port_of(&procly.procly_in(&first, &["up", "web"])), pooled);
    let in_second = port_of(&procly.procly_in(&second, &["up", "web"]));

    assert!(
        (start..=end).contains(&in_second),
        "{in_second} is outside {start}-{end}"
    );
}

#[test]
fn a_worktree_of_a_pinned_branch_removed_and_recreated_elsewhere_gets_the_same_leases() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let config = format!("{}[pinned.develop]\n", web_declaring(free_port()));
    let develop = worktree_on(&main, "app-develop", "develop", true);
    write(&develop, "procly.toml", &config);
    let leased = port_of(&procly.procly_in(&develop, &["up", "web"]));
    assert_success(&procly.procly_in(&develop, &["down", "web"]));
    git(&main, &["worktree", "remove", "--force", &develop.to_string_lossy()]);

    // Another Worktree asks in between, it would get the port of a Lease that went with the removed Worktree.
    let other = common::git_worktree_add(&main, "app-other");
    write(&other, "procly.toml", &config);
    assert_ne!(port_of(&procly.procly_in(&other, &["up", "web"])), leased);
    let recreated = worktree_on(&main, "app-develop-again", "develop", false);
    write(&recreated, "procly.toml", &config);

    assert_eq!(port_of(&procly.procly_in(&recreated, &["up", "web"])), leased);
}

#[test]
fn the_explicit_ports_of_a_pinned_branch_are_honoured() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let explicit = free_port();
    let config = format!(
        "{}[pinned.staging.ports]\nweb = {{ http = {explicit} }}\n",
        web_declaring(free_port())
    );
    let staging = worktree_on(&main, "app-staging", "staging", true);
    let other = common::git_worktree_add(&main, "app-other");
    write(&staging, "procly.toml", &config);
    write(&other, "procly.toml", &config);

    assert_ne!(port_of(&procly.procly_in(&other, &["up", "web"])), explicit);
    assert_eq!(port_of(&procly.procly_in(&staging, &["up", "web"])), explicit);
    assert_eq!(common::http_get(explicit, "/"), "ok\n");
}

#[test]
fn an_inactive_lease_expires_after_30_days_and_a_pinned_branch_lease_never_does() {
    let procly = Procly::with_clock();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let config = format!("{}[pinned.develop]\n", web_declaring(free_port()));
    let worktree = |name: &str| {
        let worktree = common::git_worktree_add(&main, name);
        write(&worktree, "procly.toml", &config);
        worktree
    };
    let up_down = |worktree: &Path| {
        let port = port_of(&procly.procly_in(worktree, &["up", "web"]));
        assert_success(&procly.procly_in(worktree, &["down", "web"]));
        port
    };
    let abandoned = worktree("app-abandoned");
    let develop = worktree_on(&main, "app-develop", "develop", true);
    write(&develop, "procly.toml", &config);
    let in_abandoned = up_down(&abandoned);
    let in_develop = up_down(&develop);

    procly.advance_clock(Duration::from_hours(29 * 24));
    let recent = worktree("app-recent");
    let in_recent = up_down(&recent);
    assert!(
        ![in_abandoned, in_develop].contains(&in_recent),
        "{in_recent} was still leased"
    );

    // 30 days since the abandoned Worktree used its Lease, 1 day since the recent one did.
    procly.advance_clock(Duration::from_hours(24));
    assert_eq!(up_down(&worktree("app-new")), in_abandoned);
    let later = up_down(&worktree("app-later"));
    assert!(![in_develop, in_recent].contains(&later), "{later} was still leased");
    assert_eq!(up_down(&develop), in_develop);
}

#[test]
fn a_lease_document_of_version_1_is_read_and_its_ports_kept() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    write(&other, "procly.toml", &web_declaring(free_port()));
    let leased = free_port();
    let document = format!(
        "{{\"version\": 1, \"leases\": [{{\"repository\": {:?}, \"worktree\": {:?}, \"service\": \"web\", \
         \"port_name\": \"http\", \"port\": {leased}}}]}}\n",
        main.join(".git").canonicalize().unwrap(),
        other
    );
    std::fs::write(procly.state_dir().join("leases.json"), document).unwrap();

    assert_eq!(port_of(&procly.procly_in(&other, &["up", "web"])), leased);
}

#[test]
fn a_lease_counts_as_used_until_its_service_ends() {
    let procly = Procly::with_clock();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    // Never stopped for being idle, the clock jumps by days while it runs.
    let config = format!("{}idle = {{ stop = false }}\n", web_declaring(free_port()));
    let worktree = |name: &str| {
        let worktree = common::git_worktree_add(&main, name);
        write(&worktree, "procly.toml", &config);
        worktree
    };
    let long_running = worktree("app-long");
    let leased = port_of(&procly.procly_in(&long_running, &["up", "web"]));

    procly.advance_clock(Duration::from_hours(29 * 24));
    assert_success(&procly.procly_in(&long_running, &["down", "web"]));
    // 31 days since the Lease was granted, 2 days since its Service ended.
    procly.advance_clock(Duration::from_hours(2 * 24));
    let other = worktree("app-other");

    assert_ne!(port_of(&procly.procly_in(&other, &["up", "web"])), leased);
}

/// The day each Lease of the document in the state directory of `procly` was last used on, on the test clock.
fn days_last_used(procly: &Procly) -> Vec<u64> {
    let text = std::fs::read_to_string(procly.state_dir().join("leases.json")).expect("read the Leases");
    let document: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    document["leases"]
        .as_array()
        .expect("the Leases")
        .iter()
        .map(|lease| lease["last_used_ms"].as_u64().expect("a reading of the clock") / (24 * 3600 * 1000))
        .collect()
}

#[test]
fn the_leases_of_a_service_are_dated_by_the_time_its_down_answers() {
    let procly = Procly::with_clock();
    let main = git_repository(procly.scratch(), "app");
    let config = format!("{}idle = {{ stop = false }}\n", web_declaring(free_port()));
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    procly.advance_clock(Duration::from_hours(29 * 24));
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    assert_eq!(days_last_used(&procly), [29]);
}

#[test]
fn the_leases_of_a_service_a_previous_daemon_started_are_dated_by_the_time_its_down_answers() {
    let procly = Procly::with_clock();
    let main = git_repository(procly.scratch(), "app");
    let config = format!("{}idle = {{ stop = false }}\n", web_declaring(free_port()));
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    procly.kill_daemon();

    procly.advance_clock(Duration::from_hours(29 * 24));
    // The first request of the new Daemon, which has granted no Lease yet.
    let down = procly.procly_in(&main, &["down", "web"]);

    assert!(stdout(&down).contains("web"), "{}", stdout(&down));
    assert_eq!(days_last_used(&procly), [29]);
}

#[test]
fn the_main_worktree_on_a_pinned_branch_keeps_its_declared_port_on_any_branch() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(
        &main,
        "procly.toml",
        &format!("{}[pinned.develop]\n", web_declaring(declared)),
    );
    git(&main, &["checkout", "--quiet", "-b", "develop"]);
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), declared);
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    git(&main, &["checkout", "--quiet", "-b", "feature"]);

    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), declared);
}

/// A `procly.toml` declaring `api` on port `api` and `admin` on port `admin`, each running the test server on its
/// leased `http` port.
fn api_and_admin_declaring(api: u16, admin: u16) -> String {
    let server = test_server();
    format!(
        "[services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\n\
         [services.admin]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {admin} }}\n",
        server = server.display()
    )
}

#[test]
fn crossed_leases_of_stopped_services_each_follow_their_new_declaration_in_either_order() {
    for order in [["admin", "api"], ["api", "admin"]] {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), "app");
        let (first, second) = (free_port(), free_port());
        write(&main, "procly.toml", &api_and_admin_declaring(first, second));
        assert_eq!(port_of(&procly.procly_in(&main, &["up", "api"])), first);
        assert_eq!(port_of(&procly.procly_in(&main, &["up", "admin"])), second);
        assert_success(&procly.procly_in(&main, &["down"]));

        // The declared ports were swapped by mistake, and are swapped back while nothing runs.
        write(&main, "procly.toml", &api_and_admin_declaring(second, first));

        for service in order {
            let expected = if service == "api" { second } else { first };
            assert_eq!(
                port_of(&procly.procly_in(&main, &["up", service])),
                expected,
                "{service} brought up in the order {order:?}"
            );
            assert_eq!(common::http_get(expected, "/"), "ok\n");
        }
        let log = procly.daemon_log();
        assert!(
            log.contains("yielded its port")
                && log.contains(&format!("port {}", order_first_port(order, first, second))),
            "the Daemon logs the Lease that yielded its port: {log}"
        );
    }
}

/// The port the Service brought up first in `order` takes from the stale Lease of the other one.
fn order_first_port(order: [&str; 2], admin: u16, api: u16) -> u16 {
    if order[0] == "admin" { admin } else { api }
}

#[test]
fn procly_env_moves_the_lease_of_a_stopped_service_to_its_new_declared_port() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (old, new) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(old));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    write(&main, "procly.toml", &web_declaring(new));

    let env = procly.procly_in(&main, &["env", "web"]);

    assert_success(&env);
    assert!(
        stdout(&env).contains(&format!("PORT='{new}'")),
        "env carries the new declared port: {}",
        stdout(&env)
    );
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), new);
}

#[test]
fn a_new_declared_port_held_by_a_process_fails_up_naming_it_and_keeps_the_lease_until_it_is_freed() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (old, new) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(old));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    write(&main, "procly.toml", &web_declaring(new));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", new)).expect("hold the new declared port");

    let refused = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(refused.status.code(), Some(125), "{}", common::stderr(&refused));
    let message = common::stderr(&refused);
    assert!(message.contains(&format!("declared port {new}")), "{message}");
    assert!(
        message.contains(&format!("process {}", std::process::id())),
        "{message}"
    );
    let stop = message
        .find(&format!("{} {}", "kill", std::process::id()))
        .unwrap_or_else(|| panic!("the command that stops the process: {message}"));
    // Releasing the Leases of the Main worktree stops nothing outside Procly, so it comes first.
    let release = message
        .find("procly worktree release")
        .unwrap_or_else(|| panic!("the release of the Main worktree: {message}"));
    assert!(release < stop, "{message}");
    // A process listening on the port never frees it by itself.
    assert!(!message.contains("frees itself"), "{message}");
    assert!(message.contains(&format!("port {old}")), "{message}");
    // The refusal survives a restart of the Daemon, the declaration it was granted under is stored with the Lease.
    procly.stop_daemon();
    assert_eq!(procly.procly_in(&main, &["up", "web"]).status.code(), Some(125));

    drop(foreign);
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), new);
}

#[test]
fn a_declared_port_taken_at_the_first_grant_stays_a_fallback_across_restarts_of_the_daemon() {
    let procly = Procly::new();
    let (start, end) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let declared = free_port();
    write(&main, "procly.toml", &web_declaring(declared));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", declared)).expect("hold the declared port");
    let fallback = port_of(&procly.procly_in(&main, &["up", "web"]));
    assert!((start..=end).contains(&fallback), "{fallback} is outside {start}-{end}");
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    procly.stop_daemon();

    // The declaration did not change, so the Lease is not refused, it stays where the first grant put it.
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), fallback);
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), fallback);
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    // Once the declared port is free, the next start takes it back.
    drop(foreign);
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), declared);
}

#[test]
fn a_fallback_lease_written_by_0_5_0_keeps_its_port_while_the_declared_port_is_held_across_restarts() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (declared, fallback) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(declared));
    // As procly 0.5.0 stored a Lease of the Main worktree that fell back from its declared port: no `declared`. Used
    // a moment ago, so that it does not expire.
    let used = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_millis();
    let document = format!(
        "{{\"version\": 2, \"leases\": [{{\"repository\": {:?}, \"worktree\": {:?}, \"service\": \"web\", \
         \"port_name\": \"http\", \"port\": {fallback}, \"last_used_ms\": {used}}}]}}\n",
        main.join(".git").canonicalize().unwrap(),
        main.canonicalize().unwrap()
    );
    std::fs::write(procly.state_dir().join("leases.json"), document).unwrap();
    let foreign = std::net::TcpListener::bind(("127.0.0.1", declared)).expect("hold the declared port");

    for _ in 0..2 {
        assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), fallback);
        assert_success(&procly.procly_in(&main, &["down", "web"]));
    }
    procly.stop_daemon();
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), fallback);
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    drop(foreign);
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), declared);
}

#[test]
fn restart_refuses_a_new_declared_port_that_is_held_before_it_stops_the_service() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (old, new) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(old));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    write(&main, "procly.toml", &web_declaring(new));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", new)).expect("hold the new declared port");

    let refused = procly.procly_in(&main, &["restart", "web"]);

    assert_eq!(refused.status.code(), Some(125), "{}", common::stderr(&refused));
    assert!(
        common::stderr(&refused).contains(&format!("the declared port {new} of Port name http of service web")),
        "{}",
        common::stderr(&refused)
    );
    // Nothing was stopped, the Service still answers on its Lease.
    assert_eq!(common::http_get(old, "/"), "ok\n");
    let status = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        status.contains(&format!("service web healthy http://localhost:{old} port {old}")),
        "{status}"
    );
    drop(foreign);
}

#[test]
fn a_running_service_keeps_its_lease_and_status_and_doctor_say_it_differs_from_the_declaration() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (old, new) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(old));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    write(&main, "procly.toml", &web_declaring(new));

    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    let env = procly.procly_in(&main, &["env", "web"]);
    assert!(stdout(&env).contains(&format!("PORT='{old}'")), "{}", stdout(&env));

    let status = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        status.contains(&format!(
            "Lease web.http port {old} differs from its declared port {new}"
        )),
        "{status}"
    );
    let doctor = procly.procly_in(&main, &["doctor"]);
    let checks = stdout(&doctor);
    assert!(
        checks.contains(&format!(
            "lease web.http port {old} of {} differs from its declared port {new}",
            main.canonicalize().expect("canonical Main worktree").display()
        )),
        "{checks}"
    );

    assert_success(&procly.procly_in(&main, &["down", "web"]));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), new);
    let status = stdout(&procly.procly_in(&main, &["status"]));
    assert!(!status.contains("differs from its declared port"), "{status}");
}

/// A `procly.toml` declaring `web` with 2 Port names, `http` and `admin`, each listened on by a test server.
fn web_with_2_ports(http: u16, admin: u16) -> String {
    let server = test_server();
    format!(
        "[services.web]\nrun = '{server} --port {{ports.http}} & exec {server} --port {{ports.admin}}'\n\
         ports = {{ http = {http}, admin = {admin} }}\nhealth = {{ port = 'http' }}\n",
        server = server.display()
    )
}

#[test]
fn restart_of_a_service_whose_2_port_names_were_swapped_while_it_ran_moves_both_leases() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (first, second) = (free_port(), free_port());
    write(&main, "procly.toml", &web_with_2_ports(first, second));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    // Swapped while it runs, each port is held by its own tree.
    write(&main, "procly.toml", &web_with_2_ports(second, first));

    let restarted = procly.procly_in(&main, &["restart", "web"]);

    assert_success(&restarted);
    assert_eq!(
        stdout(&restarted),
        format!("web restarted http://localhost:{second} port {second}, admin port {first}\n")
    );
}

#[test]
fn a_new_declared_port_left_in_time_wait_fails_up_saying_a_released_port_frees_itself_within_a_minute() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (old, new) = (free_port(), free_port());
    write(&main, "procly.toml", &web_declaring(old));
    assert_eq!(port_of(&procly.procly_in(&main, &["up", "web"])), old);
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    write(&main, "procly.toml", &web_declaring(new));
    // Nothing listens on it any more, the port is held by a socket that does not answer.
    leave_in_time_wait(new);

    let refused = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(refused.status.code(), Some(125), "{}", common::stderr(&refused));
    let message = common::stderr(&refused);
    assert!(message.contains(&format!("declared port {new}")), "{message}");
    let frees = message
        .find("a port a Service released a moment ago frees itself within a minute, and `procly up` can be run again")
        .unwrap_or_else(|| panic!("the port frees itself: {message}"));
    let find = message
        .find("Otherwise something holds it without answering: release the Leases of the Main worktree")
        .unwrap_or_else(|| panic!("how to find a live holder: {message}"));
    assert!(frees < find, "{message}");
    assert!(message.contains(&format!("`lsof -nP -iTCP:{new}`")), "{message}");
}

/// The address of the network interface the host routes to the outside through, when it has one. Connecting a UDP
/// socket sends nothing, it only picks the route.
fn interface_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("192.0.2.1", 9)).ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// The link-local address of the loopback, `fe80::1%lo0`, which every macOS has and which never leaves the machine.
#[cfg(target_os = "macos")]
fn loopback_link_local(port: u16) -> Option<std::net::SocketAddr> {
    let output = std::process::Command::new("/sbin/ifconfig").arg("lo0").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|line| line.contains("fe80::1%lo0"))?;
    let scope = line.split("scopeid 0x").nth(1)?.split_whitespace().next()?;
    let scope = u32::from_str_radix(scope, 16).ok()?;
    Some(std::net::SocketAddrV6::new(std::net::Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1), port, 0, scope).into())
}

/// Every address a Foreign process may listen on `port` at: the wildcard and the loopback, IPv4 and IPv6, an address
/// of a network interface, and on macOS the link-local address of the loopback. An address this host lacks is left out.
fn listening_addresses(port: u16) -> Vec<std::net::SocketAddr> {
    let mut addresses: Vec<std::net::SocketAddr> = vec![
        ("0.0.0.0", port).into_socket_addr(),
        ("127.0.0.1", port).into_socket_addr(),
        ("::", port).into_socket_addr(),
        ("::1", port).into_socket_addr(),
    ];
    addresses.extend(interface_address().map(|address| std::net::SocketAddr::new(address, port)));
    #[cfg(target_os = "macos")]
    addresses.extend(loopback_link_local(port));
    addresses
}

/// Parses an address the tests name with a literal.
trait IntoSocketAddr {
    fn into_socket_addr(self) -> std::net::SocketAddr;
}

impl IntoSocketAddr for (&str, u16) {
    fn into_socket_addr(self) -> std::net::SocketAddr {
        std::net::SocketAddr::new(self.0.parse().expect("an IP address literal"), self.1)
    }
}

/// Leaves `port` in `TIME_WAIT` on the loopback: the side that closes first keeps it once the listener is gone.
fn leave_in_time_wait(port: u16) {
    use std::io::Read as _;

    let listener = std::net::TcpListener::bind(("127.0.0.1", port)).expect("listen on the port");
    let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to it");
    let (served, _) = listener.accept().expect("accept the connection");
    drop(served);
    client
        .read_to_end(&mut Vec::new())
        .expect("read until the server closes");
}

#[test]
fn a_declared_port_a_process_listens_on_at_any_address_is_held_at_the_first_grant_of_the_main_worktree() {
    for mut address in listening_addresses(0) {
        let procly = Procly::new();
        let (start, end) = procly.narrow_range();
        let main = git_repository(procly.scratch(), "app");
        let declared = free_port();
        // The scope of a link-local address stays with it.
        address.set_port(declared);
        let Ok(foreign) = std::net::TcpListener::bind(address) else {
            eprintln!("cannot listen on {address} here, case left out");
            continue;
        };
        write(&main, "procly.toml", &web_declaring(declared));

        let leased = port_of(&procly.procly_in(&main, &["up", "web"]));

        assert!(
            (start..=end).contains(&leased),
            "a listener on {address} holds the declared port {declared}, the Lease went to {leased}"
        );
        drop(foreign);
    }
}

#[test]
fn the_explicit_port_of_a_pinned_branch_is_held_by_a_listener_at_any_address_and_by_time_wait() {
    let mut cases: Vec<Option<std::net::SocketAddr>> = listening_addresses(0).into_iter().map(Some).collect();
    // `None` stands for a port left in TIME_WAIT, which the strict probe counts as held.
    cases.push(None);
    for case in cases {
        let procly = Procly::new();
        let (start, end) = procly.narrow_range();
        let main = git_repository(procly.scratch(), "app");
        let explicit = free_port();
        let config = format!(
            "{}[pinned.staging.ports]\nweb = {{ http = {explicit} }}\n",
            web_declaring(free_port())
        );
        let staging = worktree_on(&main, "app-staging", "staging", true);
        write(&staging, "procly.toml", &config);
        let mut foreign = None;
        if let Some(mut address) = case {
            address.set_port(explicit);
            let Ok(listener) = std::net::TcpListener::bind(address) else {
                eprintln!("cannot listen on {address} here, case left out");
                continue;
            };
            foreign = Some(listener);
        } else {
            leave_in_time_wait(explicit);
        }

        let leased = port_of(&procly.procly_in(&staging, &["up", "web"]));

        assert!(
            (start..=end).contains(&leased),
            "{case:?} holds the explicit port {explicit}, the Lease went to {leased}"
        );
        drop(foreign);
    }
}

/// A `procly.toml` declaring `web` on the Port names `http` and `debug`, and `api`, which has a Port name of its own.
fn web_and_api_declaring(http: u16, debug: u16, api: u16) -> String {
    format!(
        "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {http}, debug = {debug} }}\nhealth = {{ port = \"http\" }}\n\n\
         [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n",
        server = test_server().display()
    )
}

/// The Worktree `worktree` as `procly status --json` run in it reports it.
fn status_of(procly: &Procly, worktree: &Path) -> serde_json::Value {
    let output = procly.procly_in(worktree, &["status", "--json"]);
    assert_success(&output);
    let document: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the status is JSON");
    document["repositories"][0]["worktrees"]
        .as_array()
        .expect("the status lists Worktrees")
        .iter()
        .find(|status| status["path"].as_str() == worktree.to_str())
        .unwrap_or_else(|| panic!("no Worktree {} in {document}", worktree.display()))
        .clone()
}

/// The Lease of the Port name `port_name` of the Service `service` on `port`, as the status lists it.
fn lease(service: &str, port_name: &str, port: u16) -> serde_json::Value {
    serde_json::json!({ "service": service, "port_name": port_name, "port": port })
}

#[test]
fn the_status_lists_every_lease_of_a_worktree_a_service_that_never_ran_included() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let (http, debug) = (free_port(), free_port());
    write(&main, "procly.toml", &web_and_api_declaring(http, debug, free_port()));
    assert_success(&procly.procly_in(&main, &["env", "web"]));

    let status = status_of(&procly, &main);

    // `api` was never asked anything, so it holds no Lease.
    assert_eq!(
        status["leases"],
        serde_json::json!([lease("web", "debug", debug), lease("web", "http", http)]),
        "{status}"
    );
    let web = status["services"]
        .as_array()
        .expect("the status lists Services")
        .iter()
        .find(|service| service["service"] == "web")
        .expect("web is declared");
    assert_eq!(web["port"], serde_json::Value::Null, "{status}");
}

#[test]
fn the_status_keeps_the_leases_of_a_service_that_was_stopped() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let (http, debug) = (free_port(), free_port());
    write(&main, "procly.toml", &web_and_api_declaring(http, debug, free_port()));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    let status = status_of(&procly, &main);

    assert_eq!(
        status["leases"],
        serde_json::json!([lease("web", "debug", debug), lease("web", "http", http)]),
        "{status}"
    );
}

#[test]
fn the_status_lists_only_the_leases_each_worktree_holds() {
    let procly = Procly::new();
    let (start, _) = procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let other = common::git_worktree_add(&main, "app-other");
    let http = free_port();
    write(&main, "procly.toml", &web_declaring(http));
    write(&other, "procly.toml", &web_declaring(http));
    assert_success(&procly.procly_in(&main, &["env", "web"]));
    let empty = status_of(&procly, &other);

    // A Worktree without a Lease says it holds none, which tells it from a Daemon that reports no Lease at all.
    assert_eq!(empty["leases"], serde_json::json!([]), "{empty}");

    let in_other = env_port(&procly.procly_in(&other, &["env", "web"]));

    assert!(in_other >= start, "{in_other} is a port of the Range");
    let (main_status, other_status) = (status_of(&procly, &main), status_of(&procly, &other));
    assert_eq!(
        main_status["leases"],
        serde_json::json!([lease("web", "http", http)]),
        "{main_status}"
    );
    assert_eq!(
        other_status["leases"],
        serde_json::json!([lease("web", "http", in_other)]),
        "{other_status}"
    );

    assert_success(&procly.procly_in(&other, &["worktree", "release"]));
    let released = status_of(&procly, &other);

    assert_eq!(released["leases"], serde_json::json!([]), "{released}");
}

#[test]
fn the_status_lists_the_lease_of_a_pinned_branch_in_the_worktree_on_that_branch_of_that_repository() {
    let procly = Procly::new();
    procly.narrow_range();
    let repository = |name: &str| {
        let parent = procly.scratch().join(format!("{name}-parent"));
        std::fs::create_dir(&parent).expect("create the parent of the repository");
        let main = git_repository(&parent, name);
        let config = format!("{}[pinned.develop]\n", web_declaring(free_port()));
        let develop = worktree_on(&main, &format!("{name}-develop"), "develop", true);
        write(&develop, "procly.toml", &config);
        let port = env_port(&procly.procly_in(&develop, &["env", "web"]));
        (main, develop, config, port)
    };
    let (main, develop, config, port) = repository("app");
    let (_, other_develop, _, other_port) = repository("other");

    let status = status_of(&procly, &develop);
    let other_status = status_of(&procly, &other_develop);

    assert_eq!(
        status["leases"],
        serde_json::json!([lease("web", "http", port)]),
        "{status}"
    );
    assert_eq!(
        other_status["leases"],
        serde_json::json!([lease("web", "http", other_port)]),
        "{other_status}"
    );

    // A Worktree on another branch holds nothing of `develop`, nor does the Main worktree, even once it is on it.
    let elsewhere = common::git_worktree_add(&main, "app-elsewhere");
    let elsewhere_status = status_of(&procly, &elsewhere);
    assert_eq!(elsewhere_status["leases"], serde_json::json!([]), "{elsewhere_status}");
    git(&main, &["worktree", "remove", "--force", &develop.to_string_lossy()]);
    git(&main, &["checkout", "--quiet", "develop"]);
    write(&main, "procly.toml", &config);
    let main_status = status_of(&procly, &main);
    assert_eq!(main_status["leases"], serde_json::json!([]), "{main_status}");
}

/// The first Repository of the status read in `worktree`.
fn repository_of(procly: &Procly, worktree: &Path) -> serde_json::Value {
    let output = procly.procly_in(worktree, &["status", "--json"]);
    assert_success(&output);
    let document: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("the status is JSON");
    document["repositories"][0].clone()
}

#[test]
fn a_repository_lists_the_leases_of_its_own_pinned_branches_and_no_other_lease() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let config = format!("{}[pinned.develop]\n", web_declaring(free_port()));
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["env", "web"]));
    // A Repository without a Lease of a Pinned branch leaves the key out.
    let before = repository_of(&procly, &main);
    assert_eq!(before.get("pinned_leases"), None, "{before}");

    let develop = worktree_on(&main, "app-develop", "develop", true);
    write(&develop, "procly.toml", &config);
    let port = env_port(&procly.procly_in(&develop, &["env", "web"]));
    let parent = procly.scratch().join("other-parent");
    std::fs::create_dir(&parent).expect("create the parent of the repository");
    let other = git_repository(&parent, "other");

    // Listed while a Worktree has the branch checked out too, and only in the Repository that pins it.
    let pinned = repository_of(&procly, &main);
    assert_eq!(
        pinned["pinned_leases"],
        serde_json::json!([lease("web", "http", port)]),
        "{pinned}"
    );
    let elsewhere = repository_of(&procly, &other);
    assert_eq!(elsewhere.get("pinned_leases"), None, "{elsewhere}");
}

#[test]
fn the_status_answers_without_the_leases_when_their_document_cannot_be_read() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    write(&main, "procly.toml", &web_declaring(free_port()));
    std::fs::write(procly.state_dir().join("leases.json"), "{\"version\": 2, \"leases\": [")
        .expect("write a broken document");

    let status = status_of(&procly, &main);

    assert_eq!(status.get("leases"), None, "{status}");
    assert_eq!(status["services"][0]["service"], "web", "{status}");
}

/// The Lease `procly env <service>` prints in `dir` under `variable`.
fn leased_as(procly: &Procly, dir: &Path, service: &str, variable: &str) -> u16 {
    let env = stdout(&procly.procly_in(dir, &["env", service]));
    env.lines()
        .find_map(|line| {
            line.strip_prefix(&format!("export {variable}='"))?
                .strip_suffix('\'')?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| panic!("no {variable} in {env}"))
}

#[test]
fn a_service_left_running_by_a_worktree_switched_to_a_pinned_branch_is_reported_where_it_listens() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let feature = worktree_on(&main, "app-feature", "feature", true);
    write(
        &feature,
        "procly.toml",
        &format!("{}[pinned.develop]\n", web_declaring(free_port())),
    );
    let started_on = port_of(&procly.procly_in(&feature, &["up", "web"]));
    git(&feature, &["switch", "--quiet", "--create", "develop"]);
    let branch_lease = leased_as(&procly, &feature, "web", "PORT");
    assert_ne!(
        branch_lease, started_on,
        "the Worktree now reads the Lease of the branch"
    );

    let output = procly.procly_in(&feature, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web reused http://localhost:{started_on} port {started_on}\n")
    );
}

#[test]
fn a_service_covered_by_a_group_left_running_on_a_switched_worktree_is_reported_where_it_listens() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let feature = worktree_on(&main, "app-feature", "feature", true);
    write(
        &feature,
        "procly.toml",
        &format!(
            "{}[services.dev]\ncovers = ['web']\nrun = '{} --port $PORT_WEB_HTTP'\n[pinned.develop]\n",
            web_declaring(free_port()),
            test_server().display()
        ),
    );
    assert_success(&procly.procly_in(&feature, &["up", "dev"]));
    let started_on = leased_as(&procly, &feature, "web", "PORT");
    git(&feature, &["switch", "--quiet", "--create", "develop"]);
    assert_ne!(leased_as(&procly, &feature, "web", "PORT"), started_on);

    let covered = procly.procly_in(&feature, &["up", "web"]);
    let group = procly.procly_in(&feature, &["up", "dev"]);

    assert_success(&covered);
    assert_eq!(
        stdout(&covered),
        format!("web reused (via dev) http://localhost:{started_on} port {started_on}\n")
    );
    assert_success(&group);
    assert_eq!(
        stdout(&group),
        format!("dev reused\nweb reused (via dev) http://localhost:{started_on} port {started_on}\n")
    );
    let document = common::json_succeeded(&procly.procly_in(&feature, &["up", "web", "--json"]));
    let web = &document["services"][0];
    assert_eq!(web["port"], started_on, "{document}");
    assert_eq!(web["url"], format!("http://localhost:{started_on}"), "{document}");
}

#[test]
fn a_port_name_declared_since_a_service_started_is_not_reported_until_it_starts_again() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write(&main, "procly.toml", &web_declaring(port));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let declared = format!(
        "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {port}, https = {} }}\n\
         health = {{ port = 'http' }}\n",
        test_server().display(),
        free_port()
    );
    write(&main, "procly.toml", &declared);

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web reused http://localhost:{port} port {port}\n")
    );
}

#[test]
fn a_lease_declared_foreign_has_no_url_in_what_up_prints() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (port, secure) = (free_port(), free_port());
    write(
        &main,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{} --port {{ports.http}}'\n\
             ports = {{ http = {port}, https = {{ port = {secure}, foreign = true }} }}\nhealth = {{ port = 'http' }}\n",
            test_server().display()
        ),
    );

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{port} port {port}, https port {secure}\n")
    );
}
