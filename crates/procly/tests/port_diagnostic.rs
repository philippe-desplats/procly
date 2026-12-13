//! `free_port()` hands out no port that is held, and the failure messages of the harness name what held a port a
//! test declared.

mod common;

use std::io::{BufRead as _, BufReader};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use common::port_holders::{Candidate, Lookup, diagnose_with};
use common::{
    Procly, assert_success, eventually, first_free_port, free_port, git_repository, http_get, port_is_free, stdout,
    test_server, unreserved_port,
};

/// A test server started outside any Daemon, holding a port until it is stopped or the guard is dropped.
struct Holder(Child);

impl Holder {
    fn on(port: u16) -> Self {
        let child = Command::new(test_server())
            .args(["--port", &port.to_string()])
            .stdout(Stdio::null())
            .spawn()
            .expect("start the holder");
        let holder = Self(child);
        assert_eq!(http_get(port, "/"), "ok\n");
        holder
    }

    /// A holder of `port`, bound and not listening, as a process that inherited a socket holds it. It neither listens
    /// nor connects, so no connection on the port is left in `TIME_WAIT` once it is stopped.
    fn without_listening(port: u16) -> Self {
        let mut child = Command::new(test_server())
            .args(["--hold", &port.to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the holder");
        let said = child.stdout.take().expect("stdout was piped");
        let holder = Self(child);
        let mut line = String::new();
        BufReader::new(said)
            .read_line(&mut line)
            .expect("read the port of the holder");
        assert_eq!(
            line.trim(),
            format!("holding {port}"),
            "the holder does not hold the port"
        );
        holder
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    /// Stops the process, which this guard started, and waits until it has exited.
    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A `procly.toml` declaring `web` on `port`, which runs the test server on the port of its Lease.
fn web_on(port: u16) -> String {
    format!(
        "[services.web]\nrun = 'exec {}'\nports = {{ http = {port} }}\n",
        test_server().display()
    )
}

fn write_config(dir: &Path, content: &str) {
    std::fs::write(dir.join("procly.toml"), content).expect("write the config file");
}

/// The output of a command that exited with `code` and printed `stderr`.
fn failed(code: i32, stderr: &str) -> Output {
    Output {
        status: ExitStatus::from_raw(code << 8),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// What `procly up` prints on stderr when a Service listens on another port than its Lease.
fn port_mismatch(listens: u16, leased: u16) -> Output {
    failed(
        4,
        &format!(
            "web listens on port {listens} instead of its Lease, port {leased} (Port mismatch), its process tree was stopped\n"
        ),
    )
}

#[test]
fn a_lease_that_missed_the_declared_port_names_the_process_that_held_it() {
    let procly = Procly::new();
    // A Range of its own, so that tests of this binary running in parallel never draw the same Range port.
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let holder = Holder::on(port);
    write_config(&main, &web_on(port));
    let output = procly.procly_in(&main, &["up", "web"]);
    assert_success(&output);

    let failure = common::check_declared_port(
        port,
        &stdout(&output),
        &format!("web started http://localhost:{port} port {port}\n"),
    )
    .expect_err("the Lease is not on the declared port");

    assert!(failure.contains(&format!("pid {}", holder.pid())), "{failure}");
    assert!(
        failure.contains(&format!("procly-test-server --port {port}")),
        "{failure}"
    );
}

#[test]
fn a_lease_that_missed_a_port_whose_holder_has_since_gone_says_nothing_listens_on_it_any_more() {
    let procly = Procly::new();
    // A Range of its own, so that tests of this binary running in parallel never draw the same Range port.
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let mut holder = Holder::on(port);
    write_config(&main, &web_on(port));
    let output = procly.procly_in(&main, &["up", "web"]);
    assert_success(&output);
    holder.stop();

    let failure = common::check_declared_port(
        port,
        &stdout(&output),
        &format!("web started http://localhost:{port} port {port}\n"),
    )
    .expect_err("the Lease is not on the declared port");

    assert!(failure.contains("nothing listens on it any more"), "{failure}");
    assert!(
        failure.contains(&format!("port {port}, handed out by free_port()")),
        "{failure}"
    );
}

#[test]
fn a_matching_report_passes_without_any_lookup() {
    assert_eq!(common::check_declared_port(1, "same", "same"), Ok(()));
}

#[test]
fn the_diagnostic_names_the_lease_of_the_daemon_that_holds_the_port() {
    let procly = Procly::new();
    // A Range of its own, so that tests of this binary running in parallel never draw the same Range port.
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    write_config(&main, &web_on(port));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let failure = common::check_declared_port(port, "a", "b").expect_err("the reports differ");

    assert!(
        failure.contains(&format!(
            "the Lease of the Service web in the Worktree {} holds it",
            main.display()
        )),
        "{failure}"
    );
    assert!(failure.contains("procly-test-server"), "{failure}");
}

#[test]
fn a_port_mismatch_on_a_declared_port_names_the_process_that_holds_it() {
    let port = free_port();
    let holder = Holder::on(port);

    let message = common::failure_message(&port_mismatch(port, 24_000));

    assert!(message.contains("(Port mismatch)"), "{message}");
    assert!(message.contains(&format!("pid {}", holder.pid())), "{message}");
    assert!(
        message.contains(&format!("procly-test-server --port {port}")),
        "{message}"
    );
}

#[test]
fn a_port_mismatch_on_a_port_nothing_listens_on_any_more_says_so() {
    let port = free_port();

    let message = common::failure_message(&port_mismatch(port, 24_000));

    assert!(message.contains("nothing listens on it any more"), "{message}");
}

#[test]
fn a_failure_that_is_not_about_a_port_gets_no_diagnostic() {
    let unrelated = failed(1, "web failed to start\n");
    let not_handed_out = common::failure_message(&port_mismatch(1, 2));

    assert!(!common::failure_message(&unrelated).contains("handed out"));
    assert!(!not_handed_out.contains("handed out"), "{not_handed_out}");
}

/// A lookup that runs `program` with `args` before the arguments of the real one.
fn lookup(program: &str, args: &[&str], timeout: Duration) -> Lookup {
    Lookup {
        candidates: vec![Candidate {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }],
        timeout,
        ..Lookup::default()
    }
}

#[test]
fn a_port_held_by_a_socket_that_does_not_listen_is_not_handed_out() {
    let port = unreserved_port();
    let mut holder = Holder::without_listening(port);

    assert_eq!(
        first_free_port(&test_server(), [port]),
        Err("none of the ports is free".to_owned())
    );

    holder.stop();
    // Waited for, not looked at once. The first look locked the lock file of the port and closed it, and a process
    // another test thread was starting keeps a copy of that file from its fork to its exec, so the lock holds for an
    // instant after the close. A single look was red in 2 of 40 runs at load 23 to 39: the lock refused both times,
    // never the bind, and it was free again within 1 ms. `free_port()` only takes the next port.
    eventually("the released port to be handed out", || {
        match first_free_port(&test_server(), [port]) {
            Err(error) if error == "none of the ports is free" => false,
            handed_out => {
                assert_eq!(handed_out, Ok(port));
                true
            }
        }
    });
}

#[test]
fn a_port_held_on_a_loopback_address_of_either_family_is_not_free() {
    for address in ["127.0.0.1:0", "[::1]:0"] {
        let listener = std::net::TcpListener::bind(address).expect("bind a loopback address");
        let port = listener.local_addr().expect("the listener has an address").port();

        assert_eq!(port_is_free(&test_server(), port), Ok(false), "{address}");
    }
}

#[test]
fn a_helper_that_fails_to_start_is_an_error_that_says_so_not_a_held_port() {
    let error = first_free_port(Path::new("/nonexistent/helper"), 1..=100).expect_err("nothing can check a port");

    assert!(error.contains("/nonexistent/helper was not found"), "{error}");
}

#[test]
fn a_helper_that_ends_any_other_way_is_an_error_not_a_free_or_a_held_port() {
    for (helper, ports) in [("true", 101..=200), ("false", 201..=300)] {
        let error = first_free_port(Path::new(helper), ports).expect_err("the helper checks nothing");

        assert!(error.contains(&format!("{helper} ended with exit status: ")), "{error}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_diagnostic_names_a_holder_that_does_not_listen() {
    let port = unreserved_port();
    let holder = Holder::without_listening(port);

    let message = common::port_holders::diagnose(port);

    assert!(
        message.contains(&format!("pid {} holds *:{port} and does not listen", holder.pid())),
        "{message}"
    );
    assert!(
        message.contains(&format!("procly-test-server --hold {port}")),
        "{message}"
    );
}

/// `lsof` on Linux does not list by port a socket that is bound and does not listen, so there is nobody to name.
#[cfg(target_os = "linux")]
#[test]
fn the_diagnostic_of_a_holder_linux_does_not_list_says_the_port_is_still_held() {
    let port = unreserved_port();
    let _holder = Holder::without_listening(port);

    let message = common::port_holders::diagnose(port);

    assert!(message.contains("but it still cannot be bound"), "{message}");
    assert!(!message.contains("pid "), "{message}");
}

#[test]
fn a_port_still_held_that_nobody_can_be_named_for_is_said_to_be_so() {
    let port = unreserved_port();
    let _holder = Holder::without_listening(port);

    // A lookup that lists nothing, as `lsof` does on Linux.
    let message = diagnose_with(port, &lookup("true", &[], Duration::from_secs(10)));

    assert!(message.contains("nothing listens on it any more"), "{message}");
    assert!(
        message.contains(
            "but it still cannot be bound: a process holds it without listening, or a connection is in TIME_WAIT"
        ),
        "{message}"
    );
    assert!(!message.contains("pid "), "{message}");
}

#[test]
fn a_port_that_can_be_bound_again_is_not_said_to_be_held() {
    let port = unreserved_port();
    let mut holder = Holder::without_listening(port);
    holder.stop();

    let message = diagnose_with(port, &lookup("true", &[], Duration::from_secs(10)));

    assert!(message.contains("nothing listens on it any more"), "{message}");
    assert!(!message.contains("cannot be bound"), "{message}");
}

#[test]
fn a_port_check_that_cannot_run_is_reported_in_the_diagnostic() {
    let message = diagnose_with(
        12_345,
        &Lookup {
            port_check: PathBuf::from("/nonexistent/helper"),
            ..lookup("true", &[], Duration::from_secs(10))
        },
    );

    assert!(
        message.contains(
            "whether it can be bound could not be checked: cannot check port 12345: /nonexistent/helper was not found"
        ),
        "{message}"
    );
}

#[test]
fn the_diagnostic_names_once_each_process_holding_the_port_and_none_connected_to_it() {
    // What `lsof` lists for a port: a client of it, a process holding a connection it accepted, and its listener
    // which holds one too. No process has these ids.
    let listing = "p4000001\ncclient\nf3\nn127.0.0.1:50000->127.0.0.1:12345\nTST=ESTABLISHED\n\
                   p4000002\ncaccepted\nf4\nn127.0.0.1:12345->127.0.0.1:50000\nTST=CLOSE_WAIT\n\
                   p4000003\ncserver\nf5\nn127.0.0.1:12345->127.0.0.1:50001\nTST=ESTABLISHED\n\
                   f6\nn*:12345\nTST=LISTEN\n";
    let script = format!("printf '%s' '{listing}'");

    let message = diagnose_with(12_345, &lookup("sh", &["-c", &script, "sh"], Duration::from_secs(10)));

    assert!(!message.contains("pid 4000001"), "{message}");
    assert!(
        message.contains("pid 4000002 holds 127.0.0.1:12345->127.0.0.1:50000 and does not listen: accepted"),
        "{message}"
    );
    assert!(message.contains("pid 4000003 listens on *:12345: server"), "{message}");
    assert_eq!(message.matches("pid 4000003").count(), 1, "{message}");
}

#[test]
fn a_missing_lookup_tool_is_reported_instead_of_failing() {
    let message = diagnose_with(12_345, &lookup("/nonexistent/lsof", &[], Duration::from_secs(1)));

    assert!(
        message.contains("the holders could not be listed: /nonexistent/lsof was not found"),
        "{message}"
    );
}

#[test]
fn a_stuck_lookup_tool_is_reported_after_its_time_and_does_not_hang() {
    let start = Instant::now();

    // The arguments of the lookup become the positional parameters of the shell, which ignores them.
    let message = diagnose_with(
        12_345,
        &lookup("sh", &["-c", "exec sleep 30", "sh"], Duration::from_millis(300)),
    );

    assert!(
        message.contains("the holders could not be listed: sh did not answer within 300ms"),
        "{message}"
    );
    assert!(start.elapsed() < Duration::from_secs(10), "the lookup was not bounded");
}
