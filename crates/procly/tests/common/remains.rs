//! Sweeps the remains of dead test processes: their Daemons, their temporary directories and their Docker objects.
//!
//! A test process removes what it made in `Drop`, which a `SIGKILL` or a Ctrl-C of `cargo test` never runs. Every
//! test process holds an owner lock for its whole life, and the system releases it however the process ends. The
//! remains of a pid are swept only when its owner is dead: nothing holds its owner lock, and no process has that pid.
//! The lock alone would take a test process of a branch older than this sweep for dead, and the pid alone a process
//! that reused it for the owner. A pid that only looks alive keeps its remains, which is the safe way to be wrong.
//!
//! The sweep assumes that every test process using the Docker engine runs on this host, in its pid namespace and with
//! its `/tmp`. A test run in a container that shares the socket of the engine would be taken for dead.
//!
//! A sweep never fails a test: it returns what it removed and what it could not, as lines of text.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::Pid;

/// The prefix of the record a [`super::Procly`] writes in the shared lock directory.
const RECORD: &str = "procly-";
/// The prefix of the owner lock of a test process in the shared lock directory.
const OWNER: &str = "owner-";
/// The prefix of the name of every temporary directory of a [`super::Procly`].
const DIRECTORY: &str = "pcl";

/// Whether a sweep also takes the remains named after the pid of the process that runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnPid {
    /// Before this process made anything, when whatever carries its pid was left by a dead process that had it.
    Swept,
    /// Once this process may have made something, which is alive.
    Kept,
}

/// Takes the owner lock of this test process, once, and holds it until the process exits.
///
/// The wait has no deadline: another process holds that lock only while it sweeps the remains of a dead process of
/// the same pid, which ends.
pub fn hold_owner_lock(directory: &Path) {
    static HELD: OnceLock<File> = OnceLock::new();
    HELD.get_or_init(|| {
        let path = directory.join(format!("{OWNER}{}", std::process::id()));
        let file = File::create(&path).unwrap_or_else(|error| panic!("create {}: {error}", path.display()));
        file.lock()
            .unwrap_or_else(|error| panic!("lock {}: {error}", path.display()));
        file
    });
}

/// The record of the 3 directories of a [`super::Procly`] of this process, in the shared lock directory. Dropping it
/// removes it, which [`super::Procly`] does once its directories are gone.
#[derive(Debug)]
pub struct Record(PathBuf);

impl Record {
    pub fn write(directory: &Path, directories: [&Path; 3]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = directory.join(format!(
            "{RECORD}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let text = directories.map(|path| format!("{}\n", path.display())).concat();
        std::fs::write(&path, text).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
        Self(path)
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether the remains of a pid may be swept, with the owner lock that keeps another sweeper off them meanwhile.
enum Owner {
    /// Its owner may still run.
    Alive,
    /// Its owner is gone. The lock is `None` for this process itself, which holds its own lock already.
    Dead(Option<File>),
}

/// The owner of `pid`.
fn owner(directory: &Path, pid: i32, own: OwnPid) -> Owner {
    if u32::try_from(pid).is_ok_and(|pid| pid == std::process::id()) {
        return match own {
            OwnPid::Swept => Owner::Dead(None),
            OwnPid::Kept => Owner::Alive,
        };
    }
    let Ok(file) = File::create(directory.join(format!("{OWNER}{pid}"))) else {
        return Owner::Alive;
    };
    match file.try_lock() {
        Ok(()) if kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH) => Owner::Dead(Some(file)),
        Ok(()) | Err(TryLockError::WouldBlock | TryLockError::Error(_)) => Owner::Alive,
    }
}

/// The pid at the start of `name` after `prefix`, the digits up to the next `-`.
fn pid_after(name: &str, prefix: &str) -> Option<i32> {
    let (digits, _) = name.strip_prefix(prefix)?.split_once('-')?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The pid of the test process whose Docker object is named `name`, `None` for a name no test gives.
///
/// The tests name their Compose projects `pcl-<pid>-<n>`, `pcl-sub-<pid>-<n>`, `pcl-iso-<pid>-<n>`,
/// `pcl-iso-sub-<pid>-<n>` and `pcd-<pid>-<n>`, and everything else they create after a project.
pub fn owner_pid(name: &str) -> Option<i32> {
    ["pcl-iso-sub-", "pcl-iso-", "pcl-sub-", "pcl-", "pcd-"]
        .into_iter()
        .find_map(|prefix| pid_after(name, prefix))
}

/// What a file of the shared lock directory is to the sweep.
enum Entry {
    /// The owner lock of a pid.
    Owner(i32),
    /// A record of a pid.
    Record(i32),
}

impl Entry {
    fn of(name: &str) -> Option<Self> {
        if let Some(pid) = name.strip_prefix(OWNER) {
            return pid.parse().ok().map(Self::Owner);
        }
        pid_after(name, RECORD).map(Self::Record)
    }
}

/// Runs `command`, and returns its stdout, or why it failed on one line.
fn run(command: &mut Command) -> Result<String, String> {
    let shown = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(OsStr::to_string_lossy)
        .collect::<Vec<_>>()
        .join(" ");
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{shown} did not run: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{shown} failed: {}", stderr.trim().replace('\n', " ")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Stops the Daemons of the records of dead owners in `directory`, removes their directories and their records, and
/// removes the owner locks of dead owners.
pub fn sweep_records(directory: &Path, own: OwnPid) -> Vec<String> {
    let mut report = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return report;
    };
    let mut records: BTreeMap<i32, Vec<PathBuf>> = BTreeMap::new();
    for entry in entries.flatten() {
        match entry.file_name().to_str().and_then(Entry::of) {
            Some(Entry::Owner(pid)) => {
                records.entry(pid).or_default();
            }
            Some(Entry::Record(pid)) => records.entry(pid).or_default().push(entry.path()),
            None => {}
        }
    }
    for (pid, records) in records {
        let Owner::Dead(lock) = owner(directory, pid, own) else {
            continue;
        };
        let mut all_swept = true;
        for record in records {
            all_swept &= sweep_record(&record, &mut report);
        }
        if lock.is_some() && all_swept {
            // Removed while it is held: a process that reused the pid and waits for it is alive, which the pid
            // check tells any later sweeper.
            let _ = std::fs::remove_file(directory.join(format!("{OWNER}{pid}")));
        }
    }
    report
}

/// The 3 directories `text` records, `None` unless each is an absolute path to a temporary directory of a
/// [`super::Procly`], so that a damaged record never leads to removing anything else.
fn recorded(text: &str) -> Option<[&Path; 3]> {
    let directories: Vec<&Path> = text.lines().map(Path::new).collect();
    let directories: [&Path; 3] = directories.try_into().ok()?;
    directories
        .iter()
        .all(|path| {
            path.is_absolute()
                && path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.starts_with(DIRECTORY))
        })
        .then_some(directories)
}

/// Stops the Daemon of `record` and removes its directories and itself, telling `report`. Whether all of it went.
fn sweep_record(record: &Path, report: &mut Vec<String>) -> bool {
    let text = match std::fs::read_to_string(record) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            report.push(format!("{} was swept already", record.display()));
            return true;
        }
        Err(error) => {
            report.push(format!("could not read {}: {error}", record.display()));
            return false;
        }
    };
    let Some(directories) = recorded(&text) else {
        report.push(format!(
            "{} does not record 3 temporary directories of a test, left as it is",
            record.display()
        ));
        return false;
    };
    let [state, config, _] = directories;
    if state.exists()
        && let Err(error) = run(super::procly_binary(state, config, None).args(["daemon", "stop"]))
    {
        report.push(format!("the Daemon of {} did not stop: {error}", state.display()));
        return false;
    }
    let mut removed = true;
    for directory in directories {
        match std::fs::remove_dir_all(directory) {
            Ok(()) => report.push(format!("removed {}", directory.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                report.push(format!("{} was gone already", directory.display()));
            }
            Err(error) => {
                report.push(format!("could not remove {}: {error}", directory.display()));
                removed = false;
            }
        }
    }
    if removed {
        let _ = std::fs::remove_file(record);
    }
    removed
}

/// Removes the containers, then the networks, then the volumes that `docker` lists under the name of a dead owner,
/// containers with their anonymous volumes, one at a time so that each is told apart.
pub fn sweep_docker(directory: &Path, docker: &OsStr, own: OwnPid) -> Vec<String> {
    let mut report = Vec::new();
    let kinds: [(&[&str], &[&str]); 3] = [
        (
            &["ps", "--all", "--format", "{{.Names}}"],
            &["rm", "--force", "--volumes"],
        ),
        (&["network", "ls", "--format", "{{.Name}}"], &["network", "rm"]),
        (&["volume", "ls", "--format", "{{.Name}}"], &["volume", "rm"]),
    ];
    let mut listings = Vec::new();
    for (list, remove) in kinds {
        match run(Command::new(docker).args(list)) {
            Ok(names) => {
                let names: Vec<String> = names.lines().map(str::trim).map(str::to_owned).collect();
                listings.push((remove, names));
            }
            Err(error) => report.push(error),
        }
    }
    let pids: std::collections::BTreeSet<i32> = listings
        .iter()
        .flat_map(|(_, names)| names.iter().filter_map(|name| owner_pid(name)))
        .collect();
    for pid in pids {
        let Owner::Dead(_lock) = owner(directory, pid, own) else {
            continue;
        };
        for (remove, names) in &listings {
            for name in names.iter().filter(|name| owner_pid(name) == Some(pid)) {
                match run(Command::new(docker).args(*remove).arg(name)) {
                    Ok(_) => report.push(format!("removed {name}")),
                    Err(error) => report.push(error),
                }
            }
        }
    }
    report
}

/// Prints on stderr what a sweep did, so that a run shows it without failing a test.
pub fn print_report(report: &[String]) {
    for line in report {
        eprintln!("remains of a dead test process: {line}");
    }
}
