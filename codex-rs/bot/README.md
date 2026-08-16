# codex-bot

Grok Bot-style work structure for Codex: ONE always-on **dispatcher window**,
invisible background **workers**, and a local **inbox** with **ticks**.

The product shape is deliberately "one conversation":

- `codex bot` opens the dispatcher window — the same durable thread every
  launch. Memory, jobs, and routines attach to that one thread; the user never
  opens a second Codex session and never manages a list of agents.
- The dispatcher answers quickly in-thread. Heavy, multi-step work is handed
  to background workers by enqueueing it on the bus; the chat never blocks.
- While the window is open, an embedded ticker (in the launcher process,
  outside the session sandbox) drains the inbox every few seconds, so work the
  model enqueues in-thread starts within seconds without approval prompts.
  The bot directory is added to the session's writable sandbox roots for
  exactly this purpose.
- When the user returns, the launcher injects a short status update into the
  thread about jobs that finished while they were away — they just get the
  result, in the same conversation.

This crate reuses the existing unattended primitives instead of inventing new
ones:

- Workers are plain `codex exec --json` processes (approvals `never`,
  sandboxed) supervised by a hidden `codex bot worker` process.
- Follow-ups are delivered with `codex exec resume <thread_id>`, so a
  follow-up to a running job goes to **that** worker's thread, never a new one.
- The thread id is captured from the `thread.started` event of the JSONL
  stream and persisted in the job record.
- The dispatcher window itself is the standard interactive UI resumed onto a
  pinned thread id; a briefing seeded as the thread's first message teaches
  the model to dispatch instead of doing heavy work inline.

## Commands

| Command | What it does |
| --- | --- |
| `codex bot` / `codex bot chat` | Open the always-on dispatcher window (one durable thread, reopened every launch). |
| `codex bot chat --new` | Start a fresh dispatcher thread; jobs and routines are kept. |
| `codex bot dispatch "<prompt>"` | Queue + start a detached worker right now; returns immediately with a job id. |
| `codex bot dispatch --follow-up <JOB_ID> "<prompt>"` | Route another prompt to the job's existing thread. If the job is mid-turn, the follow-up waits in the inbox. |
| `codex bot enqueue "<prompt>"` | Queue only; the next tick (embedded or scheduled) starts it. |
| `codex bot tick` | Reap dead workers, enqueue due routines, drain the inbox (up to `--max-parallel` workers). |
| `codex bot tick --dry-run` | Report what would happen without touching anything. |
| `codex bot list` | Jobs and queued inbox entries. |
| `codex bot show <JOB_ID>` | Full job record (JSON), including the last agent message. |

`dispatch`/`enqueue` accept `-C/--cd`, `-s/--sandbox`, `-m/--model` and the
global `-c key=value` config overrides; these are stored on the job and passed
through to every `codex exec` turn.

Concurrent dispatchers are safe: inbox entries are claimed by an atomic
rename before a worker is spawned, and non-dry ticks serialize on
`state/tick.lock`, so the embedded ticker, a scheduled tick, and a manual
`dispatch` can never start the same job twice.

## On-disk layout

```
$CODEX_HOME/bot/               (override with --bot-dir)
  inbox/<entry-id>.json        pending requests (new jobs / follow-ups)
  jobs/<job-id>/job.json       job record: status, pid, thread_id, turns, ...
  jobs/<job-id>/events.jsonl   full JSONL stream from codex exec --json
  jobs/<job-id>/turn-<n>.prompt.txt   prompt delivered on turn <n>
  jobs/<job-id>/last-message.txt      final agent message of the latest turn
  jobs/<job-id>/worker.log     worker supervisor + exec stderr
  routines.toml                recurring routines (see below)
  state/dispatcher.json        durable dispatcher thread id + last visit time
  state/routines.json          last-enqueued timestamps per routine
  state/tick.lock              serializes concurrent non-dry ticks
```

Write ownership is simple on purpose: the dispatcher creates `job.json` once
before spawning the worker, the worker owns the record while alive, and `tick`
only touches it again when the worker process is gone (reaping).

## Routines

```toml
# $CODEX_HOME/bot/routines.toml
[[routines]]
name = "morning-report"
prompt = "Summarize overnight CI failures and open PR reviews."
every = "1h"                  # 30s / 15m / 2h / 1d
cwd = "/path/to/repo"         # optional; defaults to the tick's cwd
sandbox = "workspace-write"   # optional
enabled = true                # optional
```

`codex bot tick` enqueues a job for every enabled routine whose interval has
elapsed. Drive the tick from Windows Task Scheduler or cron:

```powershell
schtasks /Create /SC MINUTE /MO 5 /TN "codex-bot-tick" /TR "codex bot tick"
```

```cron
*/5 * * * * codex bot tick
```

## Approvals and safety

Workers cannot answer approval prompts, so they run the exec defaults:
approval policy `never` plus a sandbox (default `workspace-write`). Genuinely
dangerous actions — deleting outside the workspace, spending money, escalated
commands — fail instead of silently running. Escalation is an explicit,
per-job decision: `codex bot dispatch --sandbox danger-full-access "..."`.

Prefer MCP servers / connectors (`codex mcp add ...`) when a service exposes
one; workers inherit the same MCP configuration as any other Codex session.

## Job lifecycle

```
enqueue/dispatch          tick / dispatch                worker (detached)
  inbox entry     ──►  create job.json (starting) ──►  status: running (+pid)
                        spawn `codex bot worker`        run `codex exec --json`
                                                        capture thread.started
                                                        status: succeeded/failed
follow-up entry   ──►  parent mid-turn? wait in inbox
                        parent done?  spawn worker ──►  `codex exec resume <thread_id>`
```

A `running` job whose pid is gone, or a `starting` job whose worker never
reported in, is marked `failed` by the next tick.
