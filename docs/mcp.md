# The MCP server

`procly mcp` is a stdio MCP server for agents that prefer MCP to a shell. It exposes the verbs of the Daemon as tools, and each tool returns exactly the document `--json` makes the verb print (ADR 0009). It holds no logic of its own, so behaviour cannot diverge between the CLI and MCP.

Procly never writes into the configuration of an agent. You register the server yourself, with the command your agent gives you:

```console
$ claude mcp add procly -- procly mcp
$ codex mcp add procly -- procly mcp
```

Any other MCP client takes the same command and arguments in its server list:

```json
{ "mcpServers": { "procly": { "command": "procly", "args": ["mcp"] } } }
```

A tool runs its command with the environment of the `procly mcp` process, so the Jobs and Services it starts get that environment and not the one of the shell of your agent. Set what they need in the `env` block of the server entry of your agent.

Started in a git Repository, the server asks the Daemon for its instructions, and starts it on demand for that, like any other command. Elsewhere it starts the Daemon on the first tool call. It ends when the client closes its input. It gives a client no ownership of the Services it starts, see ADR 0010.

## Instructions

The answer to `initialize` carries instructions, which a client such as Claude Code or Codex hands to its model. In a Worktree that declares Services, in `procly.toml` or in `procly.local.toml`, they start with the Rules block: the rule not to start a dev server yourself, the Services of the Worktree and the commands to use. How the tools work comes after. This is how a [local install](agents.md#a-local-install) steers your agents without an instruction file.

They are worked out once, when the server starts, for the directory it starts in. A Service declared later is named by the next session. Outside a git Repository, in a Repository that is [Off](agents.md#procly-off-and-procly-on), in a Worktree that declares no Service or whose configuration cannot be read, and when the Daemon cannot answer, they only say how the tools work.

The rule not to start a dev server comes right after the opening sentence, within the first 512 characters, since a client may keep only the start of the instructions. The whole stays within 4,096 characters, where Claude Code cuts them: a list of Services too long to fit is left out, and the `status` tool lists them.

## Tools

Each tool takes the arguments of its CLI verb, named like them, plus an optional `cwd`, the directory to run in. Without `cwd` a tool runs in the directory `procly mcp` was started from, so one server can serve several Worktrees.

| Tool | CLI verb | Arguments |
| --- | --- | --- |
| `run` | `procly run` | `command`, `timeout`, `cwd` |
| `wait` | `procly wait` | `job`, `cwd` |
| `logs` | `procly logs` | `job_or_service`, `cwd` |
| `up` | `procly up` | `service`, `gitignore`, `cwd` |
| `down` | `procly down` | `service`, `cwd` |
| `env` | `procly env` | `service`, `cwd` |
| `status` | `procly status` | `all`, `cwd` |
| `worktree_init` | `procly worktree init` | `path`, `cwd` |
| `worktree_release` | `procly worktree release` | `path`, `cwd` |
| `gc` | `procly gc` | `apply`, `repository`, `cwd` |
| `doctor` | `procly doctor` | `cwd` |

`init`, `unit`, `guard`, `agent`, `off`, `on`, `eject` and `worktree hooks` have no tool. They write into the Repository or into the session configuration of the person, and an MCP client must not. A call to one of them is refused. `restart` has no tool either: it replays the environment of the last `procly up` of a Service, held by the Daemon for the app, which has no shell of its own (ADR 0014), and an agent starts a Service with `up` from the environment it runs in.

`gc` only lists the Orphans unless it is called with `apply`, which deletes them as `procly gc --apply` does. With `repository`, it is limited to the Orphans of the Repository holding `cwd`, as `procly gc --repository` is, and fails with `exit_code` 125 outside a git Repository. When some Orphan cannot be deleted the tool is an error with `exit_code` 6, and `stdout` holds the report. `doctor` has no `agent` argument, a call carrying one is refused, so the hand-off of the problems to a coding agent stays a command the person runs. It changes nothing and runs nothing, and a check that found a problem is an error with `exit_code` 7 and the document in `stdout`.

`up` returns the document of `procly up --json`, whose `warnings` hold what the Daemon could not tell or could not do for a Service without failing `up`, such as a Service kept after a restart of the Daemon that it cannot tell is what answers on its Lease. A successful call returns no stderr, so `warnings` is where an agent reads them. See [`up`](json.md#up).

`wait` and `logs` return in one response, when the Job has ended for `wait`. A client with a request timeout shorter than the Job should call `wait` on Jobs it expects to be short, or poll `logs`.

A client that cancels a call, with a `notifications/cancelled` for its request, stops the `procly` command that call started, and the server sends no answer for it. Only the client side stops. The Job a `wait` was about keeps running, and a Service an `up` had started keeps running too.

The commands of the server stop with it too. When `procly mcp` ends for any reason, SIGKILL included, each command still running for a call stops at once, on macOS and on Linux. Again only the client side goes away: the Jobs and Services those calls were about keep running, and so does the Daemon.

## What a tool returns

When the verb exits with 0, the tool returns one block of text, the document of `procly <verb> --json`, byte for byte. See [JSON output](json.md).

```console
$ procly status --json
{"schema_version":1, …}
```

When the verb exits with another code, the tool returns an MCP tool error, so that the agent can act on a Port mismatch or a timeout as it would from a shell, see [exit codes](exit-codes.md). The first block of text names the verb, the exit code and the stderr of the verb. The result also carries `structuredContent` with the same facts apart:

```json
{ "exit_code": 124, "stderr": "procly: job 3f9a1c2e timed out after 1s\n", "stdout": "{\"schema_version\":1, …}\n" }
```

`stdout` holds the document the verb printed before it failed, when it printed one. A Job that exits with 3 makes `wait` a tool error with `exit_code` 3 and the document of the Job in `stdout`, the same as the CLI exits with 3 and prints that document.
