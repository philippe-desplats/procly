//! A tiny HTTP server for the integration tests, so the suite needs no Node or Python toolchain.
//!
//! It listens on `127.0.0.1` at the port given by `--port <PORT>`, or else by the `PORT` environment variable,
//! answers `ok` to every request, with the status `<STATUS>` to a request for `/status/<STATUS>`, `200` to a request
//! for `/host/<HOST>` whose `Host` header is `<HOST>` and `421` when it is not, `400` to a request target that is not
//! a path, and `200` to any other, and exits with code `<CODE>` after answering a request for `/exit/<CODE>`.
//!
//! `--also <PORT>`, which may be repeated, listens on that port too, and before the main one, as a debugger or an HMR
//! socket would. `--after <MS>` waits that many milliseconds once those are listened on, before the main port is.
//!
//! `--close <MS>` says `closing in <MS> ms` on stdout at the first connection to the main port, closes that port that
//! many milliseconds later and stays alive, as the process of a port forward that closes a while after what it
//! forwarded to has stopped.
//!
//! `--then <PROGRAM> [ARGS]...`, which takes the rest of the command line, runs that program once the main port is
//! listened on, as a child sharing its standard streams, keeps answering while it runs, and exits with its code, as a
//! coding agent that listens and runs `procly` does.
//!
//! 2 other modes take the whole command line. `--check <PORT>` serves nothing: it binds `<PORT>` the way the Daemon
//! checks a port before it grants a Lease, and exits with `10` when the port is free and `11` when it is taken. Any
//! other exit code means the check did not run. The harness asks a process of its own, which has one thread and starts
//! nothing, so that no process of another test can inherit the socket. `--hold <PORT>` binds `<PORT>` (`0` takes any)
//! on `0.0.0.0` without listening, says `holding <PORT>` on stdout and stays alive.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use tokio::net::TcpSocket;

/// The exit codes of `--check`, which no crash, usage error or other program such as `true` or `false` gives.
const FREE: u8 = 10;
const TAKEN: u8 = 11;

/// What the command line asks for.
struct Options {
    port: u16,
    also: Vec<u16>,
    after: Duration,
    /// How long after its first connection the server closes its port, staying alive.
    close: Option<Duration>,
    /// The program to run once listening, and its arguments.
    then: Option<(String, Vec<String>)>,
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--check") => return check(args.next()),
        Some("--hold") => return hold(args.next()),
        _ => {}
    }
    let options = match options() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("procly-test-server: {message}");
            return ExitCode::from(2);
        }
    };
    for port in options.also {
        let Some(listener) = listen(port) else {
            return ExitCode::from(2);
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                answer(stream);
            }
        });
    }
    std::thread::sleep(options.after);
    let Some(listener) = listen(options.port) else {
        return ExitCode::from(2);
    };
    if let Some((program, args)) = options.then {
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                answer(stream);
            }
        });
        return match Command::new(&program).args(args).status() {
            Ok(status) => ExitCode::from(status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(1)),
            Err(error) => {
                eprintln!("procly-test-server: cannot run {program}: {error}");
                ExitCode::from(2)
            }
        };
    }

    if let Some(after) = options.close {
        return close_after_first_connection(listener, after);
    }
    for stream in listener.incoming().flatten() {
        if let Some(code) = answer(stream) {
            println!("exiting with {code}");
            return ExitCode::from(code);
        }
    }
    ExitCode::SUCCESS
}

/// Says by its exit code whether the Daemon would find `port` free.
fn check(port: Option<String>) -> ExitCode {
    let port = match port.ok_or_else(|| "--check needs a port".to_owned()) {
        Ok(port) => parse_port(&port),
        Err(message) => Err(message),
    };
    match port
        .and_then(|port| is_free(TcpSocket::new_v4(), port).map_err(|error| format!("cannot create a socket: {error}")))
    {
        Ok(true) => ExitCode::from(FREE),
        Ok(false) => ExitCode::from(TAKEN),
        Err(message) => {
            // On stdout, which is what the harness reads.
            println!("procly-test-server: {message}");
            ExitCode::from(2)
        }
    }
}

/// The bind of `is_free` in the Daemon, IPv4 then IPv6 on the wildcard addresses and without `SO_REUSEADDR`, each
/// socket closed before the next. A socket that cannot be created says nothing about the port, so it is an error: the
/// caller passes the IPv4 one as it was made, which lets a test pass a failure.
fn is_free(v4: std::io::Result<TcpSocket>, port: u16) -> std::io::Result<bool> {
    if v4?.bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).is_err() {
        return Ok(false);
    }
    match TcpSocket::new_v6().and_then(|socket| socket.bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)))) {
        Ok(()) => Ok(true),
        // A host without IPv6 has nothing listening on it.
        Err(error) => Ok(matches!(
            error.raw_os_error(),
            Some(nix::libc::EAFNOSUPPORT | nix::libc::EADDRNOTAVAIL)
        ) || error.kind() == std::io::ErrorKind::Unsupported),
    }
}

/// Binds `port` without listening, says which port it got and holds it until the process is stopped.
fn hold(port: Option<String>) -> ExitCode {
    let held = port
        .ok_or_else(|| "--hold needs a port".to_owned())
        .and_then(|port| parse_port(&port))
        .and_then(|port| bound(port).map_err(|error| format!("cannot bind port {port}: {error}")));
    match held {
        Ok((_socket, port)) => {
            println!("holding {port}");
            loop {
                std::thread::park();
            }
        }
        Err(message) => {
            eprintln!("procly-test-server: {message}");
            ExitCode::from(2)
        }
    }
}

/// A socket bound to `port` on `0.0.0.0`, and the port it got.
fn bound(port: u16) -> std::io::Result<(TcpSocket, u16)> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
    let port = socket.local_addr()?.port();
    Ok((socket, port))
}

/// Answers on `listener` until `after` has passed since its first connection, then closes it and stays alive, as the
/// process that forwards a port does.
fn close_after_first_connection(listener: TcpListener, after: Duration) -> ExitCode {
    if let Ok((first, _)) = listener.accept() {
        println!("closing in {} ms", after.as_millis());
        answer(first);
    }
    // Polled, so that the port keeps answering until it closes.
    if let Err(error) = listener.set_nonblocking(true) {
        eprintln!("procly-test-server: cannot poll the port: {error}");
        return ExitCode::from(2);
    }
    let started = Instant::now();
    while started.elapsed() < after {
        match listener.accept() {
            // macOS gives the accepted stream the mode of its listener.
            Ok((stream, _)) if stream.set_nonblocking(false).is_ok() => {
                answer(stream);
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    drop(listener);
    loop {
        std::thread::park();
    }
}

/// Listens on `port`, saying so on stdout, or says on stderr why it cannot.
fn listen(port: u16) -> Option<TcpListener> {
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            println!("listening on {port}");
            Some(listener)
        }
        Err(error) => {
            eprintln!("procly-test-server: cannot listen on port {port}: {error}");
            None
        }
    }
}

fn options() -> Result<Options, String> {
    const USAGE: &str = "usage: procly-test-server [--port <PORT>] [--also <PORT>]... [--after <MS>] [--close <MS>] \
                         [--then <PROGRAM> [ARGS]...]";
    let number = |flag: &str, value: Option<String>| -> Result<String, String> {
        value.ok_or_else(|| format!("{flag} needs a value, {USAGE}"))
    };
    let milliseconds = |flag: &str, value: Option<String>| -> Result<Duration, String> {
        let ms = number(flag, value)?;
        ms.parse()
            .map(Duration::from_millis)
            .map_err(|_| format!("invalid delay {ms:?}"))
    };
    let mut port = None;
    let mut also = Vec::new();
    let mut after = Duration::ZERO;
    let mut close = None;
    let mut then = None;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--then" => {
                let program = number("--then", args.next())?;
                then = Some((program, args.by_ref().collect()));
            }
            "--port" => port = Some(number("--port", args.next())?),
            "--also" => also.push(parse_port(&number("--also", args.next())?)?),
            "--after" => after = milliseconds("--after", args.next())?,
            "--close" => close = Some(milliseconds("--close", args.next())?),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let port = match port {
        Some(port) => port,
        None => std::env::var("PORT").map_err(|_| "no port given, pass --port <PORT> or set PORT".to_owned())?,
    };
    Ok(Options {
        port: parse_port(&port)?,
        also,
        after,
        close,
        then,
    })
}

fn parse_port(port: &str) -> Result<u16, String> {
    port.parse().map_err(|_| format!("invalid port {port:?}"))
}

/// Answers one request, and returns the exit code it asked for, if any.
fn answer(mut stream: TcpStream) -> Option<u8> {
    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let exit_code = path.strip_prefix("/exit/").and_then(|code| code.parse().ok());
    let status = if !path.starts_with('/') {
        "400 Bad Request".to_owned()
    } else if let Some(expected) = path.strip_prefix("/host/") {
        if host(&mut reader).as_deref() == Some(expected) {
            "200 OK".to_owned()
        } else {
            "421 Misdirected Request".to_owned()
        }
    } else {
        match path
            .strip_prefix("/status/")
            .and_then(|status| status.parse::<u16>().ok())
        {
            Some(status) => format!("{status} Status"),
            None => "200 OK".to_owned(),
        }
    };
    let response = format!("HTTP/1.1 {status}\r\nContent-Length: 3\r\nConnection: close\r\n\r\nok\n");
    let _ = stream.write_all(response.as_bytes());
    exit_code
}

/// The value of the `Host` header among the headers left in `reader`.
fn host(reader: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 && !line.trim().is_empty() {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            return Some(value.trim().to_owned());
        }
        line.clear();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_that_cannot_be_created_is_an_error_not_a_taken_port() {
        let failed = Err(std::io::Error::other("no descriptor left"));

        let error = is_free(failed, 1).expect_err("nothing was checked");

        assert_eq!(error.to_string(), "no descriptor left");
    }
}
