# Collecting Orphans

A Worktree removed with `git worktree remove`, or by a worktree tool, leaves behind what Procly held for it. These leftovers are Orphans: something whose Worktree git no longer lists, and that no Pinned branch holds. `procly gc` lists the Orphans of every Repository the Daemon knows, and deletes nothing. `procly gc --apply` deletes them.

```console
$ procly gc
lease web.http port 24081 of /home/me/app-login
logical resource db.dev app__app_login (driver postgres) of /home/me/app-login
logical resource cache.main 2 (driver redis) of /home/me/app-login
output directory /home/me/.local/state/procly/output/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login
setup directory /home/me/.local/state/procly/setup/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login
isolated container cache (compose project app-app_login, service redis) of /home/me/app-login
isolated volume app-app_login_data (compose project app-app_login) of /home/me/app-login
procly: 7 Orphans, `procly gc --apply` deletes them
$ procly gc --apply
deleted lease web.http port 24081 of /home/me/app-login
deleted logical resource db.dev app__app_login (driver postgres) of /home/me/app-login
deleted logical resource cache.main 2 (driver redis) of /home/me/app-login
deleted output directory /home/me/.local/state/procly/output/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login
deleted setup directory /home/me/.local/state/procly/setup/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login
deleted isolated container cache (compose project app-app_login, service redis) of /home/me/app-login
deleted isolated volume app-app_login_data (compose project app-app_login) of /home/me/app-login
$ procly gc
no Orphans
```

## One Repository

`procly gc --repository` limits `gc` to the Repository holding the current directory, from its Main worktree or from any other of its Worktrees, as `procly eject --repository` does. It lists only the Orphans of that Repository, and with `--apply` deletes only those, so that the Orphans other Repositories left stay where they are:

```console
$ cd /home/me/app
$ procly gc --repository
lease web.http port 24081 of /home/me/app-login
logical resource db.dev app__app_login (driver postgres) of /home/me/app-login
procly: 2 Orphans of this Repository, `procly gc --repository --apply` deletes them
$ procly gc --repository --apply
deleted lease web.http port 24081 of /home/me/app-login
deleted logical resource db.dev app__app_login (driver postgres) of /home/me/app-login
$ procly gc --repository
no Orphans in this Repository
```

A Repository other than the current one is neither listed, nor deleted from, nor named on stderr when git cannot list its Worktrees. Outside a git Repository, `gc --repository` fails with 125 and deletes nothing, with or without `--apply`. To collect the Orphans of another Repository, run it from there, or pass its directory as the `cwd` of the `gc` tool of [`procly mcp`](mcp.md). Without the flag, `gc` covers every Repository the Daemon knows.

`procly worktree release` names `procly gc --repository` for a Logical resource it keeps, since it runs in a Worktree of that Repository. The `orphans` check of [`procly doctor`](doctor.md) names `procly gc`, since it counts the Orphans of every Repository.

## What is an Orphan

`gc` collects 6 kinds of Orphans:

- A Lease of a removed Worktree. Deleting it returns its port to the Range at once, instead of after `settings.lease_expiry`, and removes its [Portless alias](configuration.md#portless-aliases) if it has one.
- A Logical resource of a removed Worktree, such as its Postgres database or its Redis database index, listed with its Service, its key in the configuration, its name in the container and its Driver. Deleting it drops it in its container through the `drop` command of its Driver, then frees the index it held when the Driver numbers its resources, so that a new Worktree can be granted that index. A Redis container and its 16 indexes never run out because of removed Worktrees.
- The output directory of a removed Worktree, in the `output` directory of the state directory, which held the output files of its Services. [`procly worktree release`](worktree-release.md) deletes it once nothing of the Worktree runs any more, so it is an Orphan only for a Worktree removed without a release, or whose release found something of it still running.
- The setup directory of a removed Worktree, in the `setup` directory of the state directory, which holds the log of a setup command that failed, see [Preparing a Worktree](worktree-init.md).
- The Isolated container of a removed Worktree, which `procly down` stopped and kept, see [Isolated mode](configuration.md#isolated-mode).
- A volume of that container: a named volume of the compose project of the Worktree that the container mounts.

Each of these directories records the Repository and the Worktree it belongs to. A directory without that record, such as the files written by Procly 0.3 and earlier straight into `output` and `setup`, cannot be placed and is never an Orphan.

Procly records the Logical resources of every Worktree other than the Main worktree in `resources.json` of the state directory, as soon as `procly up` or `procly env` works out their name or index. The resources of the Main worktree never become Orphans, nor the ones of a Shared or Isolated Service, which use the names of the Main worktree. A resource worked out by Procly 0.3 and earlier has no record and is never an Orphan, drop it by hand. A Worktree that still exists records its resources again on its next `procly up`.

The Daemon records every Isolated container it starts or adopts in `isolated.json` of its state directory, with its Repository, its Worktree, its compose project and service, until `gc --apply` removes it. An Isolated container is an Orphan only when Docker lists it stopped under the compose project and service of its record, with the removed Worktree as the working directory compose labelled it with. A container of the same project name created from another directory is never one. Neither is a container whose compose project is also the one of a Worktree that is not an Orphan, such as a Worktree of the same directory name created after the removed one: compose starts the stopped container again for it and keeps the working directory of the removed Worktree as its label. Its volumes are the volumes of its project it mounts that compose named after the project, such as `app-app_login_data`: a volume the compose file gives a `name` of its own, or a bind mount, can be shared and is never an Orphan. `gc` removes the containers and volumes whatever happens to be in them, an explicit `gc --apply` always wins over what would keep them. While Docker does not tell which volumes a container has, `gc --apply` removes neither and keeps its record, so that a later `gc` still finds its volumes.

A Worktree counts as removed only once `git worktree list` no longer lists it. Procly never guesses it from a missing directory:

- A Worktree git still lists is never removed, even one marked prunable because its directory is gone, as on a disk that is not mounted. `git worktree prune` makes git forget it, and its leftovers become Orphans.
- The Leases of a Pinned branch are bound to the branch, not to a Worktree, so that the branch gets the same ports when its Worktree is recreated. They are never Orphans. Nor are the Logical resources of a Worktree that was on a Pinned branch, as long as the `procly.toml` of the Main worktree pins it, or cannot be read, nor the Isolated container of a Worktree that was on a Pinned branch when it started, nor its volumes.
- A Driver that names its resources names them after the Worktree slug, which only depends on the name of the Worktree directory. A named resource of a removed Worktree is never an Orphan while git lists a Worktree whose directory has the same name, such as `/work/a/login` removed and `/work/b/login` created, since that Worktree uses the same resource.
- Nothing of a Worktree where a Service still runs, or where `worktree init` still runs a setup command, is an Orphan until it ends. An Isolated container still running for a removed Worktree is stopped by the next `procly down` in any Worktree of the Repository, it is an Orphan from then on.
- A Repository whose Worktrees git cannot list, because its git directory was moved or deleted, has no Orphans. `gc` says so on stderr, `procly: cannot list the Worktrees of <repository>, nothing of it is an Orphan`, with the error of git.

## Deleting

Procly never deletes on its own inference (ADR 0004): only `procly gc --apply` deletes Orphans, apart from the Isolated containers whose Service declares a [Retention policy](configuration.md#retention-policy) other than `"keep"`, which the Daemon removes on its own once their Worktree is removed. It deletes the Leases first, then the Logical resources, the output directories, the setup directories, the Isolated containers with `docker container rm --force --volumes`, and last their volumes with `docker volume rm`, and prints one `deleted` line per Orphan on stdout. An Orphan it cannot delete is reported on stderr with the reason, and `gc` goes on with the next one:

```console
$ procly gc --apply
deleted lease web.http port 24081 of /home/me/app-login
deleted setup directory /home/me/.local/state/procly/setup/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login
procly: cannot delete output directory /home/me/.local/state/procly/output/app_login-5c2e0d6b8a41f7e3 of /home/me/app-login: cannot remove /home/me/.local/state/procly/output/app_login-5c2e0d6b8a41f7e3: Permission denied (os error 13)
procly: 1 of 3 Orphans could not be deleted
$ echo $?
6
```

`gc --apply` then exits with 6, see [exit codes](exit-codes.md). The Orphans that failed stay Orphans, and the next `gc --apply` tries them again. A volume still in use by another container, or an engine that does not answer, fails this way, and the volume stays an Orphan once its container is removed. A container or a volume already removed by hand counts as deleted.

Removing the last container of a compose project also removes the networks compose created for it, such as `app-app_login_default`, which are not listed as Orphans. A network another container is still attached to is kept, and `gc --apply` reports it in the `warnings` of the report instead of failing, so that it exits with 0.

A Logical resource is dropped in the container its Worktrees shared, which must run: `gc` never starts a container. When the container does not run, the resource is reported as not deleted, and `procly up <service>` in the Main worktree starts it for the next `gc --apply`. The error names the command to run again, `procly gc --repository --apply` when `gc` was limited to the Repository, `procly gc --apply` otherwise. The Driver is read from the Main worktree, and each of its commands may run for `settings.driver_timeout` of the Main worktree. When the Driver has a `ready` command, `gc` runs it first, then `check`: a resource `check` no longer finds counts as dropped, and is only forgotten. When `drop` fails, the error carries what it printed and the command to drop the resource by hand:

```console
$ procly gc --apply
procly: cannot delete logical resource db.dev app__app_login (driver postgres) of /home/me/app-login: the postgres Driver could not drop it: exit status: 1: dropdb: error: database "app__app_login" is being accessed by other users, drop it by hand with `docker compose --project-name app exec -T db sh -c 'dropdb --username "${POSTGRES_USER:-postgres}" --if-exists app__app_login'`
procly: 1 of 1 Orphan could not be deleted
```

The record of a resource is forgotten and its index freed only once `drop` succeeded, so that an index is never granted to a new Worktree while it still holds the data of a removed one.

`gc --apply` holds the container through the check, the drop and the forgetting, as `procly up` does to create resources in it, and works out once more, with the container held, whether the resource is still an Orphan. A Worktree added while `gc --apply` runs, and brought up meanwhile, thus keeps the resources it uses: such a resource is no longer an Orphan, and is neither dropped nor reported.

`procly env`, and the `procly up` of a Service process, are handed their indexes without the container, so `gc --apply` works out once more, after the drop and under the lock that hands the indexes out, whether the resource is still an Orphan before it forgets it and frees its index. A Worktree added again at the same path while its resource is dropped thus keeps its record and its index, and the resource is not reported: its data was the one of the removed Worktree, and its next `procly up` creates it again.

The Daemon log names who asked and every deletion, `gc deleted lease web.http port 24081 of /home/me/app-login, requested by pid 4242 (procly) in /home/me/app, parent pid 4100 (zsh)`, and every failure, so that a deletion can always be traced.

## JSON

With `--json`, `gc` and `gc --apply` print 1 document, see [JSON output](json.md#gc).
