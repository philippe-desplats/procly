//! Topology: the Repository and the Worktree a directory belongs to, discovered through `git` (ADR 0011).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;
use std::marker::PhantomData;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub(crate) use procly_client::protocol::Worktree;

use crate::daemon::listeners::{LOOKUP_TIMEOUT, bounded_output_within};
use crate::spawn;

/// The longest Worktree slug, leaving room for a prefix and a suffix in a 63-byte Postgres identifier.
pub(crate) const SLUG_MAX_LEN: usize = 32;

/// How long a `git` call may run: long enough that a healthy `git` never meets it on a loaded machine.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

thread_local! {
    /// How long the `git` calls of this thread may run.
    static TIMEOUT: Cell<Duration> = const { Cell::new(GIT_TIMEOUT) };
}

/// While it lives, the `git` calls of this thread may run for [`LOOKUP_TIMEOUT`] only, see [`others_waiting`].
pub(crate) struct OthersWaiting {
    before: Duration,
    /// Makes the guard `!Send`: it restores the limit of the thread it is dropped on, which must be the one that made
    /// it.
    _same_thread: PhantomData<*const ()>,
}

/// For the part of a status during which a `git` that hangs would hold up what is told of other Repositories. It holds
/// for the calls made on this thread while the value returned lives.
pub(crate) fn others_waiting() -> OthersWaiting {
    OthersWaiting {
        before: TIMEOUT.replace(LOOKUP_TIMEOUT),
        _same_thread: PhantomData,
    }
}

impl Drop for OthersWaiting {
    fn drop(&mut self) {
        TIMEOUT.set(self.before);
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum TopologyError {
    #[error("cannot run git in {dir}")]
    Spawn {
        dir: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("git {args} failed in {dir}: {stderr}")]
    Git { dir: PathBuf, args: String, stderr: String },
    #[error("git {args} did not answer within {} s in {dir}", timeout.as_secs())]
    TimedOut {
        dir: PathBuf,
        args: String,
        timeout: Duration,
    },
    #[error("git {args} printed nothing in {dir}")]
    EmptyOutput { dir: PathBuf, args: String },
    #[error("{dir} is not in a git repository")]
    NotARepository { dir: PathBuf },
    #[error("{dir} is not in a Worktree, it is a git directory or a bare Repository")]
    NotInWorktree { dir: PathBuf },
    #[error("{dir} has no Main worktree, and a Compose service in Shared mode runs from it")]
    NoMainWorktree { dir: PathBuf },
    #[error("cannot resolve {path}")]
    Canonicalize {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl TopologyError {
    /// Why `git` told nothing, as the status says it of a Worktree, when it was stopped for not answering.
    pub(crate) fn unanswered(&self) -> Option<String> {
        match self {
            Self::TimedOut { timeout, .. } => Some(format!("git did not answer within {} s", timeout.as_secs())),
            _ => None,
        }
    }
}

/// Where a directory sits: the Repository, identified by its common git directory, and the Worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Topology {
    pub(crate) git_common_dir: PathBuf,
    pub(crate) worktree: Worktree,
}

impl Topology {
    /// The Topology of the Main worktree of the Repository, where a Shared container runs from and holds its Leases.
    pub(crate) fn main(&self) -> Result<Self, TopologyError> {
        if self.worktree.main {
            return Ok(self.clone());
        }
        let worktree = worktrees(&self.git_common_dir)?
            .into_iter()
            .find(|worktree| worktree.main)
            .ok_or_else(|| TopologyError::NoMainWorktree {
                dir: self.git_common_dir.clone(),
            })?;
        Ok(Self {
            git_common_dir: self.git_common_dir.clone(),
            worktree,
        })
    }
}

/// The Topology of a directory, or `None` when it is not inside a git Repository.
///
/// A directory inside a Repository but in no Worktree, a git directory or a bare Repository, is an error:
/// [`TopologyError::NotInWorktree`].
pub(crate) fn resolve(dir: &Path) -> Result<Option<Topology>, TopologyError> {
    let Some((git_common_dir, toplevel)) = common_dir_and_toplevel(dir)? else {
        return Ok(None);
    };
    let worktree = worktrees(&git_common_dir)?
        .into_iter()
        .find(|worktree| worktree.path == toplevel)
        // Only a Worktree added after the list was read is missing from it, and the Main worktree is listed first.
        .unwrap_or_else(|| Worktree {
            slug: slug_of(&toplevel),
            path: toplevel,
            main: false,
        });
    Ok(Some(Topology {
        git_common_dir,
        worktree,
    }))
}

/// The common git directory identifying the Repository of `dir`, as [`resolve`] tells it, without listing its
/// Worktrees: `None` when `dir` is not inside a git Repository, and [`TopologyError::NotInWorktree`] when it is in no
/// Worktree.
pub(crate) fn git_common_dir(dir: &Path) -> Result<Option<PathBuf>, TopologyError> {
    Ok(common_dir_and_toplevel(dir)?.map(|(git_common_dir, _)| git_common_dir))
}

/// The common git directory of `dir` and the root of the Worktree holding it, both canonical, `None` when `dir` is not
/// inside a git Repository.
fn common_dir_and_toplevel(dir: &Path) -> Result<Option<(PathBuf, PathBuf)>, TopologyError> {
    let options = ["--show-cdup", "--path-format=absolute", "--git-common-dir"];
    let output = match rev_parse(dir, &options) {
        Ok(output) => output,
        Err(TopologyError::NotARepository { .. }) => return Ok(None),
        Err(error) => return Err(error),
    };
    let (cdup, git_common_dir) =
        split_cdup(&output).ok_or_else(|| TopologyError::NotInWorktree { dir: dir.to_owned() })?;
    let git_common_dir = canonicalize(Path::new(OsStr::from_bytes(git_common_dir)))?;
    let toplevel = canonicalize(&dir.join(OsStr::from_bytes(cdup)))?;
    Ok(Some((git_common_dir, toplevel)))
}

/// The `--show-cdup` value and the common directory in the output of
/// `git rev-parse --show-cdup --path-format=absolute --git-common-dir`, `None` when its first line is no `--show-cdup`
/// value.
///
/// `git rev-parse` has no NUL-separated output, so a path holding a line break is only told apart from the next one
/// when its position is known. `--show-cdup` comes first, and what it prints holds only `../` segments, an empty line
/// at the root of the Worktree, so the first line break ends it whatever the paths hold. Everything after it is the
/// common directory, whole. Inside a `.git` directory and in a bare Repository `--show-cdup` prints no line at all, and
/// the first line is then the start of an absolute path, which never matches.
fn split_cdup(output: &[u8]) -> Option<(&[u8], &[u8])> {
    let line_break = output.iter().position(|byte| *byte == b'\n')?;
    let (cdup, git_common_dir) = (&output[..line_break], &output[line_break + 1..]);
    is_cdup(cdup).then_some((cdup, git_common_dir))
}

/// Whether `line` is what `git rev-parse --show-cdup` prints: `../` segments only, none at the root of a Worktree.
fn is_cdup(line: &[u8]) -> bool {
    line.len().is_multiple_of(3) && line.chunks(3).all(|segment| segment == b"../")
}

/// What `git rev-parse <options>` prints in `dir`, never empty.
fn rev_parse(dir: &Path, options: &[&str]) -> Result<Vec<u8>, TopologyError> {
    let args: Vec<&str> = ["rev-parse"].into_iter().chain(options.iter().copied()).collect();
    let output = git(dir, &args)?;
    if output.is_empty() {
        return Err(TopologyError::EmptyOutput {
            dir: dir.to_owned(),
            args: args.join(" "),
        });
    }
    Ok(output)
}

/// The git directory private to the Worktree rooted at `worktree`: `.git/worktrees/<name>` for a linked Worktree,
/// removed by git with the Worktree, and the `.git` directory itself for the Main worktree.
pub(crate) fn git_dir(worktree: &Path) -> Result<PathBuf, TopologyError> {
    let output = rev_parse(worktree, &["--path-format=absolute", "--git-dir"])?;
    canonicalize(Path::new(OsStr::from_bytes(&output)))
}

/// The branch checked out in the Worktree rooted at `worktree`, `None` on a detached `HEAD`.
pub(crate) fn branch(worktree: &Path) -> Result<Option<String>, TopologyError> {
    let output = git(worktree, &["branch", "--show-current"])?;
    Ok((!output.is_empty()).then(|| String::from_utf8_lossy(&output).into_owned()))
}

/// Whether git ignores `file` in the Worktree rooted at `worktree`, by a `.gitignore` or an exclude file, so that it
/// is never committed. A tracked file is not ignored, whatever the patterns say, and a file git cannot tell about
/// counts as not ignored.
pub(crate) fn ignored(worktree: &Path, file: &Path) -> bool {
    let Some(file) = file.to_str() else {
        return false;
    };
    git(worktree, &["check-ignore", "--quiet", "--", file]).is_ok()
}

/// The files git tracks in the Worktree rooted at `worktree` that `pathspec` matches, relative to that root, as
/// `git ls-files` lists them, each once and in byte order. An ignored or untracked file is never listed. A directory
/// outside any Repository tracks none.
pub(crate) fn tracked(worktree: &Path, pathspec: &str) -> Result<Vec<PathBuf>, TopologyError> {
    let output = match git(worktree, &["ls-files", "-z", "--", pathspec]) {
        Ok(output) => output,
        Err(TopologyError::NotARepository { .. }) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    // A path in a merge conflict is listed once per stage of the index.
    let paths: BTreeSet<&[u8]> = output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect();
    Ok(paths
        .into_iter()
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

/// Every Worktree of a Repository, in the order of `git worktree list`.
///
/// The first entry of a bare Repository is the bare directory itself, which is no Worktree and is skipped, so no
/// Worktree of a bare Repository is the Main worktree.
pub(crate) fn worktrees(git_common_dir: &Path) -> Result<Vec<Worktree>, TopologyError> {
    Ok(worktrees_on_branches(git_common_dir)?
        .into_iter()
        .map(|(worktree, _)| worktree)
        .collect())
}

/// [`worktrees`], each with the branch checked out in it as the same `git worktree list` call reports it: `None` on a
/// detached `HEAD`.
pub(crate) fn worktrees_on_branches(git_common_dir: &Path) -> Result<Vec<(Worktree, Option<String>)>, TopologyError> {
    let listed = parse_worktree_list(&git(git_common_dir, &["worktree", "list", "--porcelain", "-z"])?);
    let main = listed.first().map(|entry| entry.path.clone());
    Ok(listed
        .into_iter()
        .filter(|entry| !entry.bare && !entry.prunable)
        .map(|entry| {
            let is_main = main.as_ref() == Some(&entry.path);
            // git records the path as given to `worktree add`, which may go through a symlink.
            let path = std::fs::canonicalize(&entry.path).unwrap_or(entry.path);
            let worktree = Worktree {
                slug: slug_of(&path),
                path,
                main: is_main,
            };
            (worktree, entry.branch)
        })
        .collect())
}

/// The root of every Worktree `git worktree list` lists for a Repository, the prunable ones included, so that a
/// Worktree on a disk that is not mounted still counts as one. Each root is given both as git records it and resolved
/// through symlinks, the parent alone when the Worktree directory is gone, so that it matches a root Procly recorded
/// canonicalized.
pub(crate) fn listed_roots(git_common_dir: &Path) -> Result<BTreeSet<PathBuf>, TopologyError> {
    let listed = parse_worktree_list(&git(git_common_dir, &["worktree", "list", "--porcelain", "-z"])?);
    Ok(listed
        .into_iter()
        .filter(|entry| !entry.bare)
        .flat_map(|entry| {
            let resolved = std::fs::canonicalize(&entry.path).ok().or_else(|| {
                let parent = std::fs::canonicalize(entry.path.parent()?).ok()?;
                Some(parent.join(entry.path.file_name()?))
            });
            [Some(entry.path), resolved].into_iter().flatten()
        })
        .collect())
}

/// Runs `git` in `dir`, ignoring the `GIT_*` variables the Daemon inherited from whichever command started it,
/// with messages in English so that a directory outside any Repository is recognized. A `git` that has not ended
/// after [`GIT_TIMEOUT`], or less while [`others_waiting`], is stopped, so that a file system that hangs never holds up
/// the Daemon for ever.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, TopologyError> {
    let mut command = spawn::command("git");
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    let timeout = TIMEOUT.get();
    let output = bounded_output_within(&mut command, timeout)
        .map_err(|source| TopologyError::Spawn {
            dir: dir.to_owned(),
            source,
        })?
        .ok_or_else(|| TopologyError::TimedOut {
            dir: dir.to_owned(),
            args: args.join(" "),
            timeout,
        })?;
    if output.status.success() {
        let mut stdout = output.stdout;
        if stdout.last() == Some(&b'\n') {
            stdout.pop();
        }
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.contains("not a git repository") {
        Err(TopologyError::NotARepository { dir: dir.to_owned() })
    } else {
        Err(TopologyError::Git {
            dir: dir.to_owned(),
            args: args.join(" "),
            stderr,
        })
    }
}

pub(crate) fn canonicalize(path: &Path) -> Result<PathBuf, TopologyError> {
    std::fs::canonicalize(path).map_err(|source| TopologyError::Canonicalize {
        path: path.to_owned(),
        source,
    })
}

/// The Worktree slug of the Worktree at `worktree`, from the name of its directory alone.
pub(crate) fn slug_of(worktree: &Path) -> String {
    slug(&worktree.file_name().unwrap_or_default().to_string_lossy())
}

/// The Worktree slug of a Worktree directory name: lowercase ASCII letters and digits, any other run of
/// characters folded into one `_`, so it embeds unquoted in database, cookie and compose project names.
pub(crate) fn slug(dir_name: &str) -> String {
    let mut slug = String::new();
    for c in dir_name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('_') {
            slug.push('_');
        }
    }
    // Only ASCII is pushed, so any byte index is a character boundary.
    slug.truncate(SLUG_MAX_LEN);
    let slug = slug.trim_end_matches('_');
    if slug.is_empty() {
        "worktree".to_owned()
    } else {
        slug.to_owned()
    }
}

/// One entry of `git worktree list --porcelain -z`.
#[derive(Debug, PartialEq, Eq)]
struct ListedWorktree {
    path: PathBuf,
    /// The entry of a bare Repository, which is no Worktree.
    bare: bool,
    /// A Worktree whose directory is gone, waiting for `git worktree prune`.
    prunable: bool,
    /// The short name of the branch checked out, `None` on a detached `HEAD`.
    branch: Option<String>,
}

/// Parses NUL-separated attribute lines, with an empty field closing each entry, so any path survives.
fn parse_worktree_list(output: &[u8]) -> Vec<ListedWorktree> {
    let mut listed = Vec::new();
    let mut current: Option<ListedWorktree> = None;
    for field in output.split(|&byte| byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            listed.extend(current.take());
            current = Some(ListedWorktree {
                path: PathBuf::from(OsStr::from_bytes(path)),
                bare: false,
                prunable: false,
                branch: None,
            });
        } else if let Some(entry) = current.as_mut() {
            if field == b"bare" {
                entry.bare = true;
            } else if field.starts_with(b"prunable") {
                entry.prunable = true;
            } else if let Some(name) = field.strip_prefix(b"branch refs/heads/") {
                entry.branch = Some(String::from_utf8_lossy(name).into_owned());
            }
        }
    }
    listed.extend(current);
    listed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_call_is_given_30_s_and_5_s_only_while_other_repositories_wait() {
        assert_eq!(TIMEOUT.get(), Duration::from_secs(30));
        {
            let _others_waiting = others_waiting();
            assert_eq!(TIMEOUT.get(), Duration::from_secs(5));
        }
        // A thread of the blocking pool goes on to serve other requests after a status.
        assert_eq!(TIMEOUT.get(), Duration::from_secs(30));
    }

    /// Does not compile once [`OthersWaiting`] is `Send`: 2 implementations then give `item`, and the call below no
    /// longer says which. Held across an `.await`, the guard would restore the limit on another thread.
    const _: () = {
        trait NotSend<Marker> {
            fn item() {}
        }
        impl<T: ?Sized> NotSend<()> for T {}
        impl<T: ?Sized + Send> NotSend<u8> for T {}
        let _ = <OthersWaiting as NotSend<_>>::item;
    };

    #[test]
    fn the_worktree_list_keeps_every_entry_in_order_with_its_flags() {
        let output = b"worktree /src/app.git\0bare\0\0\
                       worktree /src/app main\0HEAD f181\0branch refs/heads/main\0\0\
                       worktree /src/gone\0HEAD f181\0detached\0prunable gitdir file points to non-existent location\0\0";
        let listed = |path: &str, bare, prunable, branch: Option<&str>| ListedWorktree {
            path: PathBuf::from(path),
            bare,
            prunable,
            branch: branch.map(str::to_owned),
        };
        assert_eq!(
            parse_worktree_list(output),
            [
                listed("/src/app.git", true, false, None),
                listed("/src/app main", false, false, Some("main")),
                listed("/src/gone", false, true, None),
            ]
        );
    }

    #[test]
    fn the_worktree_list_gives_the_short_name_of_a_branch_with_slashes_and_none_on_a_detached_head() {
        let output = b"worktree /src/login\0HEAD f181\0branch refs/heads/feature/login\0\0\
                       worktree /src/detached\0HEAD f181\0detached\0\0";
        let branches: Vec<Option<String>> = parse_worktree_list(output)
            .into_iter()
            .map(|entry| entry.branch)
            .collect();
        assert_eq!(branches, [Some("feature/login".to_owned()), None]);
    }

    #[test]
    fn a_worktree_whose_directory_name_holds_a_line_break_is_resolved_whole() {
        for name in ["a\nb", "\na", "a\n", "a\n\nb"] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path().join(name);
            std::fs::create_dir(&root).unwrap();
            git(&root, &["init", "--quiet"]).unwrap();
            let root = std::fs::canonicalize(&root).unwrap();

            let topology = resolve(&root)
                .unwrap()
                .unwrap_or_else(|| panic!("{name:?} is a Worktree"));

            assert_eq!(topology.worktree.path, root, "the root of {name:?}");
            assert_eq!(
                topology.git_common_dir,
                root.join(".git"),
                "the git directory of {name:?}"
            );
            assert!(topology.worktree.main, "{name:?} is the Main worktree");
        }
    }

    /// A Repository in a new directory `name` of `scratch`, `git init` or `git init --bare` run in it, whatever `name` holds.
    fn repository_named(scratch: &Path, name: &str, bare: bool) -> PathBuf {
        let root = scratch.join(name);
        std::fs::create_dir(&root).unwrap();
        let args: &[&str] = if bare {
            &["init", "--quiet", "--bare"]
        } else {
            &["init", "--quiet"]
        };
        git(&root, args).unwrap();
        std::fs::canonicalize(&root).unwrap()
    }

    #[test]
    fn a_subdirectory_of_a_worktree_whose_directory_name_holds_a_line_break_resolves_to_the_worktree_root() {
        for name in ["a\nb", "\na", "a\n", "a\n\nb"] {
            let scratch = tempfile::tempdir().unwrap();
            let root = repository_named(scratch.path(), name, false);
            let deep = root.join("x").join("y");
            std::fs::create_dir_all(&deep).unwrap();

            for dir in [&root, &root.join("x"), &deep] {
                let topology = resolve(dir)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{dir:?} is in a Worktree"));

                assert_eq!(topology.worktree.path, root, "the root seen from {dir:?}");
                assert_eq!(
                    topology.git_common_dir,
                    root.join(".git"),
                    "the git directory seen from {dir:?}"
                );
            }
        }
    }

    #[test]
    fn a_git_directory_and_a_bare_repository_are_not_in_a_worktree_whatever_their_directory_name_holds() {
        for name in ["a\nb", "\na", "a\n", "a\n\nb", "ab"] {
            let scratch = tempfile::tempdir().unwrap();
            let worktree = repository_named(scratch.path(), name, false);
            let bare = repository_named(scratch.path(), &format!("{name}.git"), true);

            for dir in [worktree.join(".git"), bare] {
                let error = match resolve(&dir) {
                    Ok(topology) => panic!("{dir:?} is in no Worktree, got {topology:?}"),
                    Err(error) => error,
                };

                assert!(
                    matches!(error, TopologyError::NotInWorktree { .. }),
                    "{dir:?}: expected NotInWorktree, got {error}"
                );
            }
        }
    }

    #[test]
    fn a_linked_worktree_whose_directory_name_holds_a_line_break_resolves_to_its_own_root_and_the_main_common_directory()
     {
        for name in ["a\nb", "\na", "a\n", "a\n\nb"] {
            let scratch = tempfile::tempdir().unwrap();
            let main = repository_named(scratch.path(), "main", false);
            git(
                &main,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.com",
                    "commit",
                    "--quiet",
                    "--allow-empty",
                    "-m",
                    "root",
                ],
            )
            .unwrap();
            let linked = scratch.path().join(name);
            git(
                &main,
                &["worktree", "add", "--quiet", "--detach", linked.to_str().unwrap()],
            )
            .unwrap();
            let linked = std::fs::canonicalize(&linked).unwrap();
            let deep = linked.join("x").join("y");
            std::fs::create_dir_all(&deep).unwrap();

            for dir in [&linked, &deep] {
                let topology = resolve(dir)
                    .unwrap()
                    .unwrap_or_else(|| panic!("{dir:?} is in a Worktree"));

                assert_eq!(topology.worktree.path, linked, "the root seen from {dir:?}");
                assert_eq!(
                    topology.git_common_dir,
                    main.join(".git"),
                    "the common directory seen from {dir:?}"
                );
                assert!(!topology.worktree.main, "{dir:?} is a linked Worktree");
            }
        }
    }

    #[test]
    fn the_output_of_rev_parse_is_split_after_a_first_line_that_is_a_cdup_value() {
        type Split = Option<(&'static [u8], &'static [u8])>;
        let cases: &[(&[u8], Split)] = &[
            (b"\n/repo/.git", Some((b"", b"/repo/.git"))),
            (b"../\n/repo/.git", Some((b"../", b"/repo/.git"))),
            (b"../../\n/repo/.git", Some((b"../../", b"/repo/.git"))),
            (b"..\n/repo/.git", None),
            (b"../..\n/repo/.git", None),
            (b"../.\n/repo/.git", None),
            (b"...\n/repo/.git", None),
            (b"../abc\n/repo/.git", None),
            (b"/repo/.git\n/repo/.git", None),
            (b"/repo/.git", None),
            (b"", None),
            (b"../", None),
            (b"\n", Some((b"", b""))),
            (b"\n/repo/a\nb/.git", Some((b"", b"/repo/a\nb/.git"))),
            (b"../\n/repo/\n.git\n", Some((b"../", b"/repo/\n.git\n"))),
            (b"a\n/\n../\n/repo/.git", None),
        ];
        let lossy = |split: Split| {
            split.map(|(cdup, git_common_dir)| {
                (
                    String::from_utf8_lossy(cdup).into_owned(),
                    String::from_utf8_lossy(git_common_dir).into_owned(),
                )
            })
        };
        for &(output, expected) in cases {
            let actual = split_cdup(output);
            assert!(
                actual == expected,
                "{:?}: expected {:?}, got {:?}",
                String::from_utf8_lossy(output),
                lossy(expected),
                lossy(actual)
            );
        }
    }

    #[test]
    fn a_directory_reached_through_a_symlink_resolves_to_the_worktree_it_leads_into() {
        let scratch = tempfile::tempdir().unwrap();
        let root = repository_named(scratch.path(), "repo", false);
        let deep = root.join("x").join("y");
        std::fs::create_dir_all(&deep).unwrap();
        let outside = scratch.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let link = outside.join("link");
        std::os::unix::fs::symlink(&deep, &link).unwrap();

        let topology = resolve(&link)
            .unwrap()
            .unwrap_or_else(|| panic!("{link:?} leads into a Worktree"));

        assert_eq!(topology.worktree.path, root, "the root seen through {link:?}");
        assert_eq!(
            topology.git_common_dir,
            root.join(".git"),
            "the common directory seen through {link:?}"
        );
        assert!(topology.worktree.main, "{link:?} leads into the Main worktree");
    }

    #[test]
    fn a_slug_keeps_lowercase_letters_and_digits() {
        assert_eq!(slug("app2"), "app2");
    }

    #[test]
    fn a_slug_lowercases_and_folds_every_other_run_into_one_underscore() {
        assert_eq!(slug("Feature X--Login.v2"), "feature_x_login_v2");
        assert_eq!(slug("café-crème"), "caf_cr_me");
    }

    #[test]
    fn a_slug_has_no_leading_or_trailing_separator() {
        assert_eq!(slug("--fix-123--"), "fix_123");
    }

    #[test]
    fn a_slug_is_never_empty() {
        assert_eq!(slug(""), "worktree");
        assert_eq!(slug("..."), "worktree");
    }

    #[test]
    fn a_slug_is_cut_to_32_bytes_without_a_trailing_separator() {
        assert_eq!(
            slug("a-very-long-worktree-name-for-a-feature-branch"),
            "a_very_long_worktree_name_for_a"
        );
        assert_eq!(slug(&"x".repeat(40)), "x".repeat(32));
    }
}
