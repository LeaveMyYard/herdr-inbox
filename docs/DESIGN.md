# herdr-inbox — design (PoC)

## Problem

Coding agents (Claude Code) running in parallel herdr panes ask the operator
questions in chat, keep working, and then repeat the same question every few
turns because nothing tells them it was received. Blocking dialogs
(`AskUserQuestion`) stop the work, which is also not wanted.

Goal: an agent files a question **once**, gets a receipt, keeps working; the
operator sees every open question from every pane in one place, answers it, and
the answer is delivered back into the right agent's conversation.

## Components

```
Claude Code (pane w9:p3) ──stdio──> MCP server  ──┐
Claude Code (pane w9:p4) ──stdio──> MCP server  ──┼──> SQLite inbox.db <── inbox TUI (herdr popup, prefix+i)
                                                   │          │                  │
                                                   └── herdr CLI: pane tokens,    └── herdr agent prompt <pane>
                                                       notifications                  (answer delivery)
```

One Python package, `herdr_inbox`, one CLI entry point `inbox`:

| Command | Purpose |
|---|---|
| `inbox mcp` | MCP stdio server (registered in Claude Code) |
| `inbox tui` | Textual UI, opened as a herdr popup |
| `inbox list [--all]` | print questions |
| `inbox answer <id> <text>` | answer + deliver (scriptable) |
| `inbox dismiss <id>` | close without answering |
| `inbox sync-tokens` | recompute sidebar tokens for every pane (herdr startup hook) |
| `inbox open` | open the popup (herdr `open` action) |
| `inbox hook session-start\|subagent-start\|pre-tool-use` | Claude Code hooks (see Agent onboarding) |

Runtime: Python ≥ 3.11, `uv`; dependencies `mcp` (FastMCP, called `MCPServer` since mcp 2.x) and `textual`.
Storage: stdlib `sqlite3`, WAL mode, at
`${XDG_STATE_HOME:-~/.local/state}/herdr-inbox/inbox.db` (overridable with
`HERDR_INBOX_DB` for tests). Multiple MCP server processes and the TUI share it.

## Identity — who asked

The MCP server is spawned by the Claude process, so it inherits the pane's herdr
environment: `HERDR_ENV`, `HERDR_PANE_ID`, `HERDR_SOCKET_PATH`.
On every `ask_operator` call it resolves, via the `herdr` CLI
(`HERDR_BIN_PATH` or `herdr` on PATH):

- `herdr pane get <pane>` → `tab_id`, `agent_session.value` (Claude session id)
- `herdr tab get <tab>` → tab `label` (the name the operator gave the tab)

Resolve per call, not once at startup: `/clear` changes the session id, and a
pane can be moved. Session fallback when herdr gives none:
`CLAUDE_CODE_SESSION_ID` from the environment.

A `claude` nested inside the pane's agent (e.g. `claude -p` run from its Bash
tool) inherits `HERDR_PANE_ID` but is not that agent. It is recognised from the
process tree: walking up from the server or hook, the nearest `claude` is our
own; a second `claude` further up means nested (verified on a real nested run).
"`claude`" is `proc.is_claude`, shared with herdr-panorama: a process named `claude`, a
versioned binary (`~/.local/share/claude/versions/<v>`, whose command name is the version) or
node running the package's entry script (`…/@anthropic-ai/claude-code/cli.js` or `cli.mjs`;
the `npx` launcher above it, which names only the package, is not Claude). An unreadable tree counts as not nested. A nested session is treated like one
outside herdr. (Comparing `CLAUDE_CODE_SESSION_ID` with the pane's session was
rejected: the MCP server's environment is fixed at spawn, so it would misfire
after `/clear`, and the SessionStart hook races herdr's own session report.)

Outside herdr (no `HERDR_PANE_ID`) or nested, nobody watches the inbox, so
nothing is filed: `ask_operator` returns `{"status": "unavailable"}` telling the agent to
ask in chat, the hooks print nothing, and no herdr call is made. The plugin is
installed at user scope, so this covers plain terminals, IDEs and `claude -p`.

Subagents do not ask the operator at all (2026-12-08): their questions go to their parent
agent, and only a top-level session calls `ask_operator` (see Agent onboarding). The optional
`asked_by` argument carries the session's own description of its role (e.g. "reviewer PR 42").

## Data model

`questions`:
`id` (int, shown as `Q<id>`), `created_at`, `pane_id`, `tab_id`, `tab_label`,
`session_id`, `cwd`, `asked_by`, `question`, `options` (JSON list or null),
`context`, `norm` (normalized question text), `status`
(`open` | `answered` | `dismissed` | `withdrawn`), `answer`, `answered_at`,
`delivered_at`, `delivery_error`, `acknowledged_at`, `repeat_count`.

### Schema revision

`PRAGMA user_version` holds the schema revision, `store.MIGRATION_REVISION`, as
`REVISION_BASE + revision` (`REVISION_BASE` = -2^31). Bump the revision whenever the schema or
`Store._migrate` changes; the Rust port shares the number. CI enforces the bump:
`test_schema_migrations.py` pins a fingerprint of the schema each revision migrates a fresh
database to (`store.reference_schema()`), so a schema change without a bump fails the suite
instead of leaving every installed database unmigrated. Comment edits do not change it. A step
that only matters for older databases (a data fix) needs a bump by hand.

- **Why the sign bit.** Releases up to 0.10.5 stamped `crc32(schema + Store._migrate source)
  & 0x7FFFFFFF`, always 0 to 2^31-1. A revision is negative, so no legacy crc32 can read as a
  revision, let alone as a higher one.
- **Only the delivery worker and the popup migrate** (`Store(migrate=True)`), and only forward:
  - any stamp that is not a revision (a legacy crc32, or 0 on a fresh or pre-stamp database)
    is migrated forward, idempotently, under `BEGIN IMMEDIATE` with the re-check;
  - a stamp of a higher revision is never lowered and never migrated again.
- **Every other open never migrates and never writes the stamp:** hooks (including hook
  delivery), the asyncRewake watcher, MCP tools, the CLI, export/apply and helper threads.
  On a stamp below this revision (or a legacy one) they check read-only that every table,
  column, index, trigger and the view exist. If anything is missing, the open raises
  `SchemaNotReady`, and the caller does nothing:
  - a hook prints nothing and exits 0 (SessionStart still prints the rules);
  - the watcher keeps watching;
  - an MCP tool starts the worker, retries for about 3 s, then returns
    `{"status": "unavailable"}`;
  - a CLI command starts the worker and exits 1, `sync-tokens` (herdr's startup command)
    exits 0;
  - export/apply start that machine's worker and answer an error that the pulling worker
    backs off on.
- **An older worker hands over, never to nobody (#50).** The worker lock means `ensure()` starts
  nobody while any worker runs, and a worker of an older revision can keep running (its version
  handover failed, or it never sees the update). The handover (`worker_handover.py`):
  - the worker holding the lock writes `worker-<key>.lock.holder` (`<revision> <pid> <start>`,
    `<start>` the process start time, so a reused pid never passes for the holder) and removes it
    when it lets go; a worker without one, 0.10.6 and older, counts as revision 1;
  - a newer worker that cannot get the lock **stands by**: it writes `worker-<key>.lock.standby`
    (`<revision> <pid> <unix seconds> <start>`; a heartbeat more than 10 s old or ahead, or another
    start time, does not count), refreshes it every second and retries the lock every
    0.1 s, for up to 30 minutes; one standby is enough, and a standby leaves once the holder is
    of its revision or newer;
  - the holder hands over at the start of each loop iteration when a live standby (fresh
    heartbeat, process alive) has a higher revision: it releases the lock and the standby takes it
    within 0.1 s, then migrates. An older worker that an older `ensure()` starts meanwhile sees
    the same standby and hands over before its first tick;
  - who starts the standby: the newer release's `ensure()` (its hooks, MCP tools and CLI call it
    on `SchemaNotReady`; MCP tools retry for longer than a tick), when the holder is older and
    nobody stands by. A process that cannot start a worker (the Rust hooks) writes
    `<database>.revision-wanted` (`<revision> <unix seconds>`, never lowered, counted for
    10 minutes; both fields plain ASCII digits, `tests/vectors/revision_wanted.json` pins both
    readers; `revision_wanted.py` and `src/store/revision_wanted.rs`); the holder then starts
    the worker of the install herdr lists now (at most once a minute; also when the holder runs
    from a copy herdr does not list, such as the Claude-cache copy an MCP server or a hook
    started it from), which stands by if it is newer:
    its Rust worker only if that one stands by within 5 s (a release's `bin/herdr-inbox` has no
    worker before P5 and exits), else its Python worker.
  - Never stuck, never a storm: a marker write waits at most 200 ms for the marker's lock (a hook
    never hangs; the next not-ready open writes it), and `ensure()` starts at most one worker per
    revision every 5 s (`worker-<key>.lock.spawned-<revision>`), so a newer worker that crashes at
    start costs one process (and one `worker.log` entry) per 5 s, not one per call.
  - Every Python worker is started as `<python> -I -c <run herdr_inbox.cli> <src> worker`
    (`worker.python_worker_argv`): the package's `src` is an argument, never `PYTHONPATH`, so a
    hook's ensure() (the system python3, no package installed) starts a worker that can import
    it, and nothing leaks into what that worker starts. A worker without package metadata reads
    its version from its checkout's `pyproject.toml`.
  - The release that brings this must be live (old workers handed over by version) before any
    release that bumps `MIGRATION_REVISION`: a 0.10.6 worker does not know the standby. The Rust
    worker (P5) keeps the same records.
- The non-migrating check compares against `reference_schema()`: the schema this code's own
  migration produces in an in-memory database, built once per process (about 2 ms), and only
  on a stale stamp.
- **Pre-bridge processes** (0.10.5 MCP servers still running) re-stamp their crc32 on every
  open. Each such stamp costs the worker one idempotent pass at its next tick. The bridge's
  hooks and tools do not care, because the schema is all there.
- The worker migrates once before it starts its remote thread.
- **A stamp can still go down, harmlessly.** A higher revision overwritten by a pre-bridge
  crc32 is "unknown" again, and a lower-revision worker or popup then migrates forward and
  stamps its own revision. That pass is idempotent and drops nothing. The higher-revision
  worker re-stamps on its next tick. Before P5 Rust never raises the revision beyond what this
  bridge knows (plan §5.4), so the case does not arise in practice.

## MCP tools

All tools are non-blocking and return immediately.

### `ask_operator(question, options?, context?, asked_by?)`
- Dedupe: normalize (lowercase, collapse whitespace, strip punctuation) and look
  for a match from the same `session_id` (fallback: same `pane_id`):
  - open match → increment `repeat_count`, return
    `{"id","status":"already_open"}` with the message "Q12 is already with the
    operator. Do not ask again; keep working."
  - answered match (answered within the last hour) → return the stored answer
    right away. Older answers are not reused: the same words later are
    probably a new instance ("Proceed with the next step?").
  - The lookup and the insert run in one `BEGIN IMMEDIATE` transaction, so
    parallel calls in one turn or two subagents cannot file the same Q twice.
- Otherwise insert, notify, update tokens, return
  `{"id": 12, "status": "open"}` with the message:
  "Recorded as Q12. The operator will answer asynchronously; the answer will
  arrive in this conversation as a message starting with `[inbox] Q12`.
  Continue with work that does not depend on it. Do not repeat the question in
  chat or call ask_operator for it again."
- Tool description must say the same thing, plus: use this instead of asking in
  chat whenever work can continue; keep the question self-contained (the
  operator reads it without the chat history); put choices in `options`.

### `check_answers()`
Answered questions for the current session not yet acknowledged; marks them
acknowledged. Fallback for missed deliveries and after compaction.

### `list_my_questions(include_closed=false)`
The current session's questions with status. Lets an agent recover after
compaction instead of re-asking.

### `withdraw_question(id, reason)`
The agent resolved it itself; status `withdrawn`, removed from the operator's view.

## Answer delivery

**The delivery worker (0.6.1).**
- **Why:** until 0.6.0 each asking session's own MCP server retried deliveries into its own
  pane. A session started before an update keeps its old server, so answers to long-lived
  sessions could go unretried. Live, 2026-10-15: Q49–Q52 were typed at 06:28:18 while the
  agent's background-agents panel had focus. They never landed, and the session's
  pre-0.5.1 server had already marked them seen. Reconcile un-saw them, but nothing retried
  them until the agent called `check_answers` 11 minutes later.
- **Now** (`worker.py`): one herdr-side worker **per herdr server**, a singleton held by an
  exclusive flock on `worker-<hash of the server's socket>.lock` next to the database.
  - Each question records the server it was asked on (`question_ext.herdr_server`, from
    `HERDR_SOCKET_PATH`). A worker handles only its own server's rows; a send for another
    server's row starts that server's worker instead.
  - Rows from before 0.6.1 carry no server. They are handled only when the pane's live
    conversation is the asking session, never on a pane-id match alone, and burn no retry
    caps otherwise.
  - Spawns strip `UV_*` and `VIRTUAL_ENV`, so a worker started from an MCP server never
    makes uv resync that MCP venv for the herdr checkout.
  - It is started detached (`ensure()`) from herdr's `[[startup]]` (`inbox worker
    --ensure`), the popup, `inbox answer` / `redeliver`, and every 0.6.1+ MCP server.
  - Every `TICK` (5 s) it runs `Store.reconcile()` and then `deliver_batch(retry=True)`
    for **all** panes. Claims serialize it with old servers' loops.
  - Session MCP servers keep only ask/check/list/withdraw.
  - It exits after 10 idle minutes, and the next answer starts it again. "Idle" counts
    only the answers it serves: other servers' rows and unmatched pre-0.6.1 rows never keep
    it alive.
- **An old server's lost delivery is requeued:** reconcile now also sends such an answer
  again. It applies when the row carries the pre-0.5.1 signature (`acknowledged_at =
  delivered_at`) and was delivered between `REQUEUE_SETTLE` (20 s, more than the 15 s verify
  window, since Claude Code writes the record a moment after the old server's DB write) and
  an hour ago (`REQUEUE_WINDOW`). Its transcript must actually have been read and must lack
  it. Without a transcript the row is only un-seen, never retyped blind.
- **Look before typing:** whenever the transcript is known, `deliver_batch` checks it
  before **every** typing attempt (0.6.3; before, only rows typed before). This covers a
  late landing and a sender killed mid-verify whose stale claim is being taken over.
  The check matches each answer's **full expected text** (`transcript.landed_exact`): the
  single message, its batch segment `Q<n> <first line>: <answer>` at a segment start, or
  the long-answer reference. If only the reference landed, the row is verified but **not**
  acknowledged, since the agent was only told to call check_answers. The id alone isn't enough, so an id written inside another
  answer ("… · Q28 can wait") can't make a never-typed answer count as landed. Records
  older than the answer are ignored too, since ids restart if `inbox.db` is recreated.
  The expected strings are what herdr actually types (`herdr.clean`: tabs, newlines and
  U+2028 become spaces), and both sides are compared with runs of whitespace collapsed.
  Reconcile uses the same check. A late record marks it
  verified instead of typing a second copy. The "operator in this pane" check is repeated
  right before each prompt. The row then becomes `pending: requeued`, delivered only at
  idle/done. Older rows are only un-seen, as before. `reset_count` (≤ 2) bounds any
  back-and-forth with an old server.
- **One busy try:** an answer typed while busy that isn't seen (`MAX_BUSY_ATTEMPTS` = 1)
  waits for the next idle/done. The popup shows it at once as `⚠ not delivered — agent
  busy; will retry when it is idle`.
- **Panel focus:** before typing, the worker reads the pane's visible lines (read-only).
  If Claude Code's **footer** reads `↑/↓ to select` (the background-agents panel or a
  subagent view has focus), it waits, and the popup says so. The footer is the first
  non-empty line below the input box's last `───` border, so the phrase in ordinary
  output (a diff, this repo's docs) never counts. Send now overrides the wait; the
  transcript check catches a real swallow.
- **The worker is always there when needed:** every non-retry send (the popup's answer,
  Submit, Send now/Retry, `inbox answer`) calls `worker.ensure()`. A worker that idles
  out re-checks for pending answers after releasing its lock and starts a successor if
  one arrived meanwhile. A worker that finds the installed version changed after a tick
  hands over to the new code (`uv run --project <root> inbox worker`). "Changed" means
  the checkout's `pyproject.toml` version differs from the running code's own package
  version. If no successor can be started (no checkout, no uv), the worker keeps serving
  rather than respawning itself in a loop. For this check and for the successor, the
  root of herdr's own install is herdr's current `plugin_root` (`herdr plugin list
  --json`, asked every time, never cached). herdr 0.9.4+ builds every `plugin update`
  in a new directory and leaves running processes their old one, so the worker's own
  checkout never shows an update; a linked checkout is listed at its own path, so there
  nothing changes. "herdr's own install" means this code runs from no checkout, or its
  checkout was the listed root on herdr's first answer to this process (the worker asks
  at start). Any other copy (a dev worktree, a Claude-cache copy) talking to a server
  that lists another checkout keeps its own checkout, as before: it never hands over to
  other code, which could be older. Elsewhere the plugin root is cached.
- **The worker exits when its herdr server is gone.** It is detached, so it holds no
  herdr install lease, and nothing could be delivered anyway. Before every tick it
  asks herdr (`workspace list`); only herdr's own `server_not_running` error counts
  (a missing herdr binary, a timeout or any other error keeps it running; herdr 0.9.3
  gives that code for a missing, stale or non-socket path, while a wedged server times
  out). A gone reading skips the tick; the worker exits once every reading for
  `SERVER_GONE_EXIT` (10 s, at least two) said gone, so a socket path missing for a
  moment (a restart or handoff) does not end it. Before this, workers of exited servers
  looped on that error and grew `worker.log` past 12 MB.
- **Handover to the Rust worker (P0b of the Rust rewrite).** When the checkout has a Rust
  binary, the successor is `<binary> worker` (cwd: the checkout) instead of uv. "Installed"
  means an executable regular file (a symlink to one counts) at
  `<root>/target/release/herdr-inbox` (a linked checkout's `cargo build --release`), else
  `<root>/bin/herdr-inbox` (the release binary). It takes the same `worker-<key>.lock`.
  The handover counts only once some worker holds that lock: a binary that exits without
  it (a hooks-only build with no `worker` yet) falls back to the Python worker at once,
  and one that has not taken it within 5 s is killed first (its whole process group,
  after one last look at the lock). Either way the lock decides who runs, so the two
  are never both live. Without a binary nothing changes.
  **Contract for the Rust worker (P5):** the lock file is
  `dirname(<db path>)/worker-<key>.lock`, where the DB path honours `HERDR_INBOX_DB` and
  `<key>` is `sha1(<server>).hexdigest()[:12]`, `<server>` being `HERDR_SOCKET_PATH`, else
  `${XDG_CONFIG_HOME:-~/.config}/herdr/herdr.sock`. It takes `LOCK_EX|LOCK_NB`, retrying
  for about 200 ms (the handover probes the lock with an instant `LOCK_SH` every 50 ms)
  before it concludes another worker runs, and then exits 0.
- **Notification:** an answer still unseen 5 min after it was answered, or out of idle
  tries, raises one herdr notification per pane, once per answer (`notified_at`):
  - normally "Q49–Q52 not delivered to <tab>", which says the agent can fetch them
    with check_answers;
  - for an agent waiting at a prompt, "waiting: <tab> is at a prompt (Q…)", which
    points at the pane.

  An answer sent where no transcript could be found (unverifiable, most likely landed)
  doesn't notify.
- **Probe 3** (2026-10-15, a disposable haiku session in a tab created and closed for the
  test). The agent was waiting on 3 background subagents ("✻ Waiting for 3 background
  agents to finish"); herdr said `working`.
  - With the prompt focused, typed text landed at once.
  - With the agents panel focused (↓, footer `↑/↓ to select`), typed text left no record
    and the prompt box stayed empty: the text was swallowed.
  - With a subagent's view selected, the text sat unsent in that view's input.
  - After Esc back to the prompt, typing landed again.
  - ← ("for agents") opens a "Background this session?" dialog.

**Verified delivery (0.5.1).** A successful `herdr agent prompt` only means the
keys were written to the pane. In live use (0.4.0) answers typed while the
agent was mid-turn left no trace in its transcript, yet were recorded as
delivered and seen. So:

- When to type (0.5.4), by `herdr agent get` status:
  - **idle / done:** typed now.
  - **blocked** (a prompt or dialog, which swallows typed text): *pending
    delivery*, retried every 10 s by the asking session's MCP loop, for however
    long it takes. The popup says `waiting: agent is at a prompt/dialog`.
  - **working, or anything else:** pending for `BUSY_GRACE` = 20 s, counted
    from `question_ext.pending_since`. That is the first *busy* moment (time
    spent blocked doesn't count), and it is cleared on delivery. After the grace
    the answer is typed anyway, with the transcript check as the safety net. The
    popup says `agent busy — will send in N s`.
  - Misses while busy (typed, not seen) are counted separately
    (`question_ext.busy_attempts`, at most `MAX_BUSY_ATTEMPTS` = 3) and stay
    pending, not failed. After 3 the answer waits for idle (`agent busy — will
    send when it is idle`). Only misses at idle/done count toward
    `MAX_UNVERIFIED_ATTEMPTS` = 2, so an answer always gets its tries at rest
    before it is parked as ⚠.
  - A transcript record that shows up after the 15 s verify window counts as a
    miss, so the next try types a second copy. The caps bound this (the probe
    saw the queued record immediately), so the agent may at worst get the
    answer twice.

  Pending is never a failed attempt. A pending row in the popup offers **Send
  now** (`1`), which skips the grace and the focused-pane wait, but not
  `blocked`.
- Why not idle-only (0.5.1–0.5.3): herdr reports `working` for as long as
  Claude Code waits on a background workflow ("✻ Waiting for 1 dynamic workflow
  to finish"), which can be hours. Claude Code accepts typed input in that state:
  live Q45, typed by a pre-0.5.1 server during the wait, landed as a `user`
  record and was answered within 3 s. The 0.5.3 servers held it as pending the
  whole time, which the operator read as "fails to be uploaded".
- After typing, the session transcript is tail-read from the size it had
  before the prompt (`transcript.py`, lenient parsing like zoetrope's tailer)
  for a record carrying the message: a `user` record with string content
  (typed while idle), or a `queue-operation` `enqueue` / `attachment`
  `queued_command` (queued mid-turn). Found within 15 s → `delivered_at`,
  `verified_at`, and only then `acknowledged_at`. Not found → `delivery_error =
  "not verified: …"`, retried by the loop, but at most 2 typings in all
  (`MAX_UNVERIFIED_ATTEMPTS`): after that it stays a `⚠` entry in the popup and
  unseen for `check_answers`, so a verifier miss can never type the same answer
  every tick. The verifier accepts string content, list content (its `text`
  blocks joined) and a long prompt that Claude Code stored collapsed — checked on
  a throwaway session 2026-10-14: a ~4000-char prompt is recorded as
  `"\n\n<pasted_content id=\"…\">\n[inbox] …"`, full text inside the wrapper, so
  the wrapper is skipped. No transcript known at all (the
  SessionStart hook records `transcript_path` per session; fallback
  `~/.claude/projects/*/<session>.jsonl`) → sent but left unseen for
  `check_answers`, not retried.
- "Seen" therefore means the agent fetched the answer (`check_answers`,
  `list_my_questions`) or the delivery was verified — never just "sent".
- Recovery, on every `Store()` open (`_reconcile_unverified`): candidates are
  (once, flag in `meta`) every answer from the last 7 days marked seen without
  verification, and (always) rows from the last 24 h with the pre-0.5.1
  signature `acknowledged_at = delivered_at` and no `verified_at` — what a
  0.4/0.5.0 MCP server still running in an older session records when it types
  an answer (it would also type 0.5.1's *pending* rows into a busy pane). Each
  candidate is looked up in its session's transcript (`landed_ids`): found →
  `verified_at`; not found or no transcript → `acknowledged_at` cleared so
  `check_answers` returns it. A fetch by `check_answers` sets `acknowledged_at`
  later than `delivered_at`, so it never matches the signature. Each row is
  reset at most twice (`question_ext.reset_count`), so an old server
  re-acknowledging cannot loop; the reset itself never types anything (the row
  stays delivered). `inbox redeliver <ids>` re-queues answers for delivery.
- Hook latency: the SessionStart hook now opens the store on every session start
  to record the transcript path (schema init, plus the reconcile above). It sits
  inside the never-fail `try`, with SQLite `timeout=2`.
- Probe (2026-10-14, disposable Claude in a tab created and closed for the
  test): typing into a *working* pane did land both times — as a
  `queue-operation enqueue` during plain generation and as an `attachment
  queued_command` during a Bash tool call. The 12:53 loss therefore came from a
  UI state herdr reports as `working` that swallows input (a dialog, an agent
  view, a transcript viewer…), which herdr cannot tell apart. Hence
  verification rather than trusting either signal alone.
- Probe 2 (2026-10-14, a disposable haiku session in a tab created and closed
  for the test): during a long foreground Bash computation (`working`),
  `[inbox] Q9103 …` typed at 15:46:44 appeared at once as `queue-operation
  enqueue` + `attachment queued_command` (so verification passes within
  `VERIFY_SECONDS`). It was dequeued and answered when the tool finished at
  15:47:56.
  - A background subagent did not reproduce the long `working`: the main turn
    ended and herdr reported `done`.
  - The workflow wait itself ("Waiting for 1 dynamic workflow") couldn't be
    reproduced on haiku. The live Q45 record above is the evidence that it
    accepts input.


On answer (TUI or `inbox answer`): set status, then if the question has a pane
and the pane's live agent is **the conversation that asked**
(`herdr agent get` → `agent_session.value == session_id`; any live agent when
the question has no session id), run
`herdr agent prompt <pane_id> "[inbox] Q12 answered — <question, truncated to 80 chars>: <answer>"`
without `--wait`. Claude Code queues a prompt submitted while it is working.
After `/clear`, a restart or another agent in the pane the answer is not typed
anywhere (`delivery_error = "conversation changed …"`).

A successful delivery sets `delivered_at` and `acknowledged_at` (typed into the
conversation counts as seen). A failure records `delivery_error`; the answer
stays available through `check_answers` and the compact/resume hook, and the
asking session's own MCP server retries it every 30 s (it is the one process
that lives exactly as long as the conversation). A retry is skipped while the
pane is focused or the agent is `blocked` (the operator may be typing there or
answering the dialog; the prompt would merge with their input). "No live agent"
and "conversation changed" are given up after 10 attempts. The TUI shows
delivery state.

The first delivery, from the popup, has no focus guard: the popup is modal and
usually opened over the very pane whose agent asked, so the operator is typing
in the popup, not the pane, and guarding would turn the main path into a 30 s
wait. A blocked agent is refused by `agent prompt` itself (`agent_blocked`).

PoC limitation: an `agent prompt` that times out after herdr already submitted
it is recorded as failed and retried, so the agent can receive that answer twice.

Everything passed to herdr goes through one sanitizer: line breaks and tabs
become spaces, all other C0/C1 control characters and DEL are dropped, and each
argument is capped at 4000 characters, so agent-written text cannot smuggle
escape or key sequences into a prompt, notification or token.

Known PoC risk: the prompt is typed into the pane, so it would merge with
anything the operator is half-way through typing in that pane.

## Older conversations are never delivery targets

**Live, 2026-10-17.** Session `00000001` continued in `00000002` (10:00:00Z), and
`00000002` asked Q9001, Q9002, Q9003, Q9004, Q9005 and Q9006. herdr later resumed the pane under
the **older** id `00000001`. That conversation has nothing `00000002` said after the fork.
The inbox typed the six answers there (08:00:00Z). The agent replied "Agent Text 2": it
declined them as another session's questions. Then the 0.10.5 reconcile marked them delivered
and verified, because the text was in `00000001`'s transcript. The asking conversation never
got its answers.

An **ancestor** (a session that continued into the asker) is a different conversation, without
the asker's context. 0.10.5's "related sessions" (fixes 1, 2, 4 and 5 below) treated it as the
same conversation. That was the bug.

- **The forward family** (`service.forward_family`): the asking session plus every session it
  continued into, transitively. That is its D6 chain, plus every `continued-in` its transcript
  **ever** wrote (`continued_edges`; a resumed session keeps its record mid-file).
  - **Bounded by the question** (`question_family`, review #53 B1). A past continuation counts
    only if its record is dated **at or after** the question's `created_at`, so the question
    was in the conversation when it moved. Consider a session that was resumed and used on its
    own branch after continuing elsewhere: its later questions never reached that old
    continuation.
  - The current chain always counts. The asker's transcript still ends in that record, so
    nothing was asked after it.
  - An **undated** past record never counts. That is conservative: the worst case is that the
    row stays failed. Every captured record is dated.
  - The bound is the record's own time, not when the new session started: a compaction
    continuation's file begins with history copied from earlier (`00000002`'s first records
    are dated 10-15, its `continued-in` 10-16 10:00).
  - Both times come from the same machine's clock (a remote's rows are delivered by its own
    worker, against its own transcripts). `created_at` is whole seconds, rounded down, so a
    question filed in the same second as the move still counts.

  Nothing else is a delivery target or a place where delivery is verified. Typing, Send now, the
  pre-type "already landed?" check, verification after typing (also the detached
  `inbox verify`), hook verification and the reconcile all use it. The hook and the rewake
  watcher only ever carry answers of their own session and its live predecessors (`family`),
  which is the same direction.
- **What a pane runs** (`store.live_session`): herdr's reported id, followed by the D6 rule,
  **except** when a Claude process (re)started that id **after** its `continued-in` record.
  Then the pane runs that older session itself. Until its first prompt, a resumed old
  transcript still ends in `continued-in`, so D6 alone cannot tell.
  - The inbox's SessionStart hook writes `<state dir>/starts/<session>`, holding the herdr
    pane id, **only for `source == "resume"`**. A resume is the one start that re-runs an id
    that may have continued elsewhere: startup, clear and fork run a fresh id.
  - Compaction is not a resume. The captured `00000002` was created by a compaction at 10-15
    17:00 that fired `SessionStart:compact`, while `00000001`'s `continued-in` record is
    dated 10-16 10:00, written about 17 h later. A compact marker could therefore post-date
    nothing and flip a pane that runs the newer session (review #53 final M1).
  - It is a file, not a column: no schema change, no database lock in the hook, and older
    versions ignore it.
  - **Per pane** (review #53 final L3): a marker counts only for the pane its resume ran in.
    One pane can run OLD's in-process continuation (herdr still reports OLD) while another
    runs OLD resumed. Only the second runs OLD. A moved pane's new id does not match, so it
    falls back to D6 plus the typed-once path below. A caller that knows no pane (a process
    without `HERDR_PANE_ID`) trusts the marker.
  - `live_agent`, the caller's own session, the moved-pane lookup, the rewake watcher's pane
    check and the `inbox answer` own-conversation check all read it.
  - **Window (review #53 L1):** herdr can report the resumed id, idle, before our hook
    process has written the marker (several SessionStart hooks run in parallel). A worker
    pass in that window falls back to the no-marker path below: typed once, recorded as
    typed into an older session, never verified, never typed there again.
  - The worker drops markers older than 30 days, at most hourly (`prune_starts`). A
    resumed session idle for longer than that just falls back the same way.
- **A pane running an older session gets nothing typed**, Send now included. The row shows a
  failure: `older conversation: pane <pane> runs <old>, an older session than the asking
  <asker>; resume <asker> to deliver`. It is retried every pass, never called "agent gone",
  and notified once ("<pane> runs an older conversation"). When the asker runs again, in that
  pane or another one (moved as before), the answer is delivered there exactly once. Ancestor
  transcripts are never evidence, so nothing blocks it.
- **Without the marker** (an older plugin, or a hook that did not run), the inbox types once
  into what looks like the asker. Where the text landed is judged **per question** (a batch
  can mix an OLD asker, for which the reported OLD file counts, with a NEW one, for which it
  does not). If the text lands in the older session's transcript and not
  in the forward family, the row says `older conversation: typed into <old> in pane <pane>, an
  older session than the asking <asker>, which never got it; resume <asker> to deliver`. It is
  not delivered, verified or seen, and it is never typed into that session again (pre-type
  check of the reported session's transcript).
- **`inbox answer` from an older session** is not the asker's own answer. It is delivered to
  the asker like any other answer. In 0.10.5 that was Q159–Q166.
- **Rows already marked by 0.10.5** (Q9001–Q9006 verified from `00000001`'s transcript;
  Q159–Q166 seen from `00000003`'s CLI answers) are not rewritten by this code. Only the
  failed pile is reconciled, and it never verifies from an ancestor any more.

## The failed pile: answers that did arrive (0.10.5)

**Live, 2026-10-17.** The operator reported that many questions answered long ago
showed as failed. 16 answers sat in the popup's ⚠ pile, read from the operator's database and
transcripts, read-only. Most of them had arrived.

- **6 × "not verified" (Q9001–Q9006).** Their questions were filed under session `00000002`,
  which had continued from `00000001` (that transcript ends in `continued-in`). After a
  restart herdr resumed the pane under the **old** id `00000001`, and its transcript still
  ended in `continued-in`. So the inbox followed it to `00000002`, typed the batch, and
  watched `00000002`'s file. The batch landed as the first record of the resumed `00000001`
  file (08:00:00). The agent read it, but the inbox never saw it.
- **Q156, "agent gone: conversation changed in pane w9:p2".** The same thing for
  `00000003 → 00000004`, with herdr resuming `00000003`: typed, landed in the old file.
- **8 × "agent gone: no live agent in pane w9:p1" (Q159–Q166).** The resumed agent
  **answered its own questions** with `inbox answer 159 "…"`, relaying decisions from chat. It
  had the answers, but the inbox tried to deliver them to the asking conversation's pane,
  which was gone.
  - These questions were also filed under the dead pane id: the MCP server's `HERDR_PANE_ID`
    is the pane it started in, and herdr gives a moved pane a new id.
- **Q158:** the operator answered after its conversation (`00000004`) had stopped running
  anywhere. It is truly undelivered.
- **Acknowledged answers kept their old error** (Q77–Q95, Q108, Q155). They were already
  out of the pile, but still read as failures elsewhere.

**Fixes** (1, 2, 4 and 5 counted an older session as the asking conversation. That is
superseded by "Older conversations are never delivery targets" above.)
1. **Verify where the text lands.** After typing, delivery watches the followed
   conversation's transcript **and** the transcript of the session herdr reports for the
   pane (`wait_landed_any`; the detached verify job gets the same list).
2. **Related sessions** (`related_sessions`): a session's continuation chain, plus every known
   session whose transcript **ever** continued into one of those. `continued_targets` scans
   the whole file, cached and incremental, because a resumed old session keeps its record
   mid-file. Only transcripts touched in the last 14 days are scanned. This is used to find
   where an answer went, never for ownership.
3. **Reconcile** (worker; first tick on start, then each answer at most every 5 min).
   - Answers in the pile from the last 7 days that **landed** in a transcript of a related
     session, or of what the asking pane runs now, become delivered and verified. That needs
     our exact text, as before.
   - **Reconcile only** (old rows; review #44 r3): answers the conversation was **given**
     another way become seen. A tool result counts only through the conversation's **own**
     call it answers, paired by `tool_use_id`. Quoted output never counts (a terminal read,
     a log, a PR comment, an `echo`).
     - **Self-answer:** its Bash `tool_use` must **invoke** the CLI as `inbox answer <n>` at
       the start of a command segment (`[path/]inbox`, `$VAR` set to an inbox path earlier
       in the command, `uv run … inbox`, `python -m herdr_inbox.cli`). Segments are split
       quote-aware on `;`, `&&`, `||`, `|` and newlines. A path, a repo name, a grep pattern
       or a comment body never invokes it. Its result must hold our CLI's **success line**
       `Q<n> answered…` at the start of a line, and must not say `Q<n> is not open`.
     - **check_answers / list_my_questions:** a herdr-inbox call whose result holds
       `{"id": n, "answer": "<exact value>"}`. A subagent's call in the same session file
       counts too, matching what the server does (check_answers acknowledges for the whole
       session).
   - **Live** (the pre-type guard) uses **no** "seen another way" evidence. `inbox answer`
     run from the asking conversation marks the row seen itself (5. below), and check_answers
     acknowledges in the database. Only our exact delivered text counts there.
   - The record must come after `answered_at`, with no window before it. Agent text, a
     substring, or a bare mention never counts.
   - The pane's current conversation is read only if it is related to the question's session
     (a reused pane's other conversation never is).
   - Evidence is indexed per transcript incrementally. The cache is keyed on size, mtime and
     inode, and an append is told from a rewrite by the bytes before the indexed offset.
     An unchanged transcript is never read again. Two cases would keep stale evidence: a
     rewrite within the same mtime tick, or a truncate-and-regrow with the same 64 bytes at
     the edge. Transcripts are append-only, so both are theoretical. A cold index of a big transcript costs
     about 1 s, once per process: the worker's first pass, or a popup Send now that checks
     before typing.
   - Seen answers lose any stale error; acknowledging always clears it.
4. **No second delivery.** Before typing, delivery (Send now included) checks every related
   transcript for a landing of our exact text. If found, it records instead of typing. No
   "seen another way" evidence is used here (see 3).
5. **An agent answering its own question** (`inbox answer` run inside the asking conversation,
   or a related one, decided by the process's `CLAUDE_CODE_SESSION_ID`): nothing is typed and
   it is never a failure. It is recorded delivered and verified, but **not seen** (final pass
   #44 H1).
   - The session's subagents inherit that id, and a subagent relaying a decision must not
     hide it from the main thread.
   - check_answers and the compact/resume listing still return it once. In the real
     self-answer case that is a harmless echo of the agent's own text.
   - A diverged resume (X continued into Y, then `claude --resume X` elsewhere while Y still
     runs) also makes X and Y "related". This is rare, needs a manual resume, and is covered
     by the same rule: nothing is acknowledged on the strength of it.
6. **A moved pane.** A caller whose `HERDR_PANE_ID` no longer exists is filed under the one
   pane that runs its conversation now.
7. **Truly gone answers (operator Q167: "Both").**
   - When the popup opens with two or more, they show as **one** ⚠ row: "N answers for agents
     that are gone · d hides them all". `d` hides exactly the answers that row showed;
     check_answers still has them.
   - One that turns gone while the popup is open keeps its own row: nothing joins the open
     summary.
   - After 24 h gone they leave the popup by themselves.

Tests never reach a live herdr: conftest scrubs every `HERDR_*` and points `HERDR_BIN_PATH`
at a path that does not exist, unless the fake is in use (`tests/test_isolation.py`).

## The asking agent's pane moved (0.10.4)

Delivery is keyed by the pane a question was asked from. When that pane id has no agent any
more, or holds another conversation, the answer used to be marked "agent gone" after the
retries, even if the conversation still ran in another pane.
- Live 2026-10-16, Q155: pane `w9:p1` became `w9:p2` when it moved, and the answer was
  never delivered.

Now, before recording "no agent" or "conversation changed", delivery looks the conversation up
among herdr's agents (`agent list`). Continuations are followed on both sides.
- **Exactly one pane runs it:** the question moves there (`pane_id`, `tab_id`), pending
  "moved: the asking agent is now in pane …", and the next pass delivers it.
- **None, or more than one:** never a guess. The old outcome stands.
- **Already marked gone:** the worker re-checks answers marked "agent gone" within the last
  day, still unseen, of its own herdr server, and moves them the same way. It looks at each
  answer at most every `REVIVE_EVERY` (2 min), and calls `agent list` only when one is due.
  - It never revives an answer the operator **hid** (they dealt with it) or dismissed, nor one
    being sent right now (a `sending:` claim, e.g. Send now) (review #42).
- A moved question takes the new tab's id **and label**, so the popup and notifications name
  the tab the agent is in now.

## Claude Code session continuation (0.10.3)

**Live, 2026-10-16** (pane "Project Name 1"). Claude Code continued the
conversation from session `00000003…` into `00000004…` **in the same process**.
- The old transcript ends with
  `{"type":"continued-in","sessionId":"<old>","continuedInSessionId":"<new>"}`, followed by
  bookkeeping records (`last-prompt`, `cost-state`). Nothing in the new file points back.
- herdr later reported the **old** id again, and so does the process env
  (`CLAUDE_CODE_SESSION_ID`). Hooks get the new id in their payload.

That broke four things:
- New questions were filed under the old id, so delivery was verified against the dead transcript.
- Answers to questions filed under the new id were refused as "conversation changed", because
  herdr's id did not match.
- The new session's rewake watcher ended at its first pane check.
- The old session's watcher stayed alive (herdr's old id "matched"), kept stamping
  `watch_seen_at`, and held idle typing back for old-id questions.

**Fix: follow the record.** `transcript.follow(session)` / `chain(session)` read the session's
transcript and move to the session it continued in, repeatedly, without cycles.
- **The continuation rule (D6; the same as herdr-panorama, pinned by the shared table
  `tests/test_bridge_rules.py`).** A `continued-in` record in the MAIN transcript (never a file
  under `subagents/`, never an `isSidechain: true` record) naming another valid session id
  marks the session continued. Only a later `user` or `assistant` record whose timestamp is
  greater than the continued-in's clears it: the old session was resumed (`claude --resume`).
  Bookkeeping (`last-prompt`, `cost-state`, `mode`, `file-history-snapshot`, any type Claude
  Code adds later) never clears it. An undated continued-in takes the time of the last dated
  record before it; with none, any later `user`/`assistant` record clears it. (Before D6
  any record outside a 7-type bookkeeping list cleared it, so real transcripts stopped being
  followed at `file-history-snapshot`.)
- **One session-id validator**, `transcript.session_id_or_none`: a canonical 8-4-4-4-12 hex
  UUID in any case, returned lowercase; anything else is None. Every id that can become part of
  a path goes through it (`find`'s glob, continued-in targets, rewake's lock and owner files,
  `inbox open --session`), so `*`, `?`, `[`, slashes, backslashes, dots and whitespace never
  reach the file system (review #41).
- **Reads are incremental:** a growing transcript is read only where it grew since the last
  look (the whole growth, up to 8 MiB); a cold look reads the last 64 KiB. Both lookup caches
  are bounded (LRU, 256 entries).
- `herdr.live_agent` returns the followed id as `session_id` (herdr's own as
  `reported_session_id`). Delivery's conversation check, the watcher's pane check and the idle
  gate all compare against the live conversation. `resolve_caller` files new questions under it.

**Rows keep the session they were filed under.** That session is part of a remote question's
identity (`qkey`), so rewriting it would make an answer already in a remote outbox be refused
(review #41 High 1). Instead the worker records each continuation (`sessions.continued_in`, every
tick, idempotent), and everything that resolves "this session's rows" takes the session's
**family**: itself plus every recorded session that continued into it.
- That covers ownership (list_my_questions, check_answers, alerts, withdraw).
- It covers the hook and the rewake watcher's candidates, including the read-only fast path
  (a recursive CTE).
- Rows filed under the old id later, by a stale process, are covered without another pass.

**Verification reads the whole chain.** Every check for "did it already land?" looks in every
transcript the conversation lived in: the filed session and each session it continued in.
- That covers delivery's pre-type check, the hook's own pre-send check, the hook-send
  verification and the reconcile pass.
- So an answer that landed in the OLD transcript just before a continuation is found there
  and never sent again (review #41 High 2).

**A stored continuation only nominates.** `family()` includes a predecessor only while its
transcript **still** ends in `continued-in` to this session (cached, incremental read), both in
the store and in the hook's read-only fast path. So nothing derived from `sessions.continued_in`
can be stale (review #41 final pass).

**A resumed old session** (the old id used again after its `continued-in` record) is not
followed: the record no longer ends that transcript, and it leaves the new session's family at
once. Its rows are again its own, and a pane
showing the old conversation gets them. That is the safe direction: at worst an answer waits
as "conversation changed".

The old session's watcher ends at its next pane check: the pane now resolves to the new
session.

## Never type onto a draft; a delivery after other text still counts (0.10.1)

**Live, 2026-10-16 (Q124/Q125, a pre-0.9 session, so the typing path).**
1. The worker typed the batch into a working agent's pane after the busy grace. The input box
   still held the operator's unsent text, so Claude Code appended the batch to it and
   submitted both as one user message: `<draft>[inbox] answered — Q124 …: … · Q125 …: …`.
2. The matcher wanted our header at the start of a record, so it did not count this landing.
3. The answer went back to "retrying when the agent is not busy". The operator pressed
   **Send now**, its pre-check missed the merged record for the same reason, and it typed
   Q124/Q125 a second time.

The focus rule (wait while the operator is in that pane) could not help: the operator had
typed the draft and moved on, so the pane was not focused when the worker typed.

**1. Never type onto unsent text.** Before each typed message, to an agent of any kind (#96),
`herdr.composer_state` reads the pane (`--format ansi`) and finds Claude Code's input box.
That is the lines between the last two `───` borders; the top border may carry a session tag,
as in `───… node ─`. Its first line starts with `❯`.
- `empty`, recognised positively (review #37): the `❯` line is blank, or holds exactly the
  dim placeholder `Try "…"` (one non-dim cell allowed, for a drawn cursor), and the box has
  no other line. Typing proceeds.
- `draft`: anything else. That covers typed text, wrapped or multi-line text, and pasted-text
  or image chips (`[Pasted text #1 +28 lines]`, `[Image #1]`, captured, plain), even if dim.
  The answer stays pending ("the agent's input box holds unsent text") and is retried.
- `unknown`: no box recognised. For an agent herdr reports as `claude`, the answer is not
  typed either ("cannot read the agent's input box").

This applies to Send now as well, which also raises a notification so the operator knows why.
For other kinds (Codex etc.) only a recognised Claude Code `draft` holds the answer, so a
renamed or misreported kind cannot switch the guard off (#96). Their own input boxes have not
been captured, and an unrecognised box must not stall them (review #37 L3): `unknown` is
typed into as before, and nobody is told. The same draft hazard exists in their own boxes.
Accepted (#98): an empty box in vim NORMAL mode reads as `empty` (nothing is lost; text that
does not land is never verified). Accepted (#99): the box read is the last herdr call before
the prompt; herdr has no conditional prompt, so a keystroke in between stays unseen.

**Only the pane's own agent counts** (#97). herdr's `agent.get` target also matches agent
names: a reply whose `pane_id` names another pane is "no agent in the pane".

**When the box stays unreadable**, for example after a Claude Code UI change, Claude panes stall
on typing. Hooks still deliver for 0.9+ sessions. After 60 s of `unknown` for a pane, the
worker raises **one** distinct notification, "<tab>: cannot read the agent's input box", so the
cause is visible. It is re-armed once the box reads again (#37 L2).

**Accepted residual (#37 L4):** a window remains between the read and the keystrokes. Hitting
it takes a second attached herdr client typing into that pane; the popup paths hold the
keyboard, and the worker re-checks focus just before typing. **The read→type
race:** the operator can start typing between the read and the keystrokes. Then our message
is again merged into theirs. Fix 2 below matches that merged record, so it is counted once
and never typed a second time. Fixtures are captured
from Claude Code 2.1.301 (`tests/fixtures/composer`).

**2. Count a delivery that follows other text.** The matcher looks at the record's start and
at every later `[inbox] ` in it. A later start counts only with full evidence:
- after typing (`landed_since`/`inbox verify`), the exact typed message from there;
- for the pre-type check and the reconcile (`landed_kinds`), our header naming the id plus
  that question's exact answer line or message.

Our header alone, or a `Q<n>` mention, never counts. With this, the incident's first landing
is verified, and Send now's pre-check records it instead of typing it again.

## Hook delivery to busy Claude sessions (0.9.0)

Typing into a pane is behind most delivery failures: a busy agent queues the text or loses it
to a focused panel or dialog, and the transcript check then has to catch the miss. Claude
Code can take text into a running conversation **without keystrokes**: a hook's
`additionalContext`. So delivery becomes per agent. Claude Code sessions running this plugin
version get answers through their own hooks while they work. Typing stays for idle agents, for
Claude sessions started before the update, and for other agents (Codex etc.).

**Probed on Claude Code 2.1.301 (project1, headless haiku, 2026-10-16).** A
`PostToolBatch` hook's and a `Stop` hook's `hookSpecificOutput.additionalContext` both reach
the model; the Stop one continues the turn (as "Stop hook feedback", not an error). The
transcript records each as

```json
{"type": "attachment", "attachment": {"type": "hook_additional_context",
  "content": ["[inbox] Q7 answered — …"], "hookEvent": "PostToolBatch", …}}
```

(plus a `hook_success` record whose `stdout` holds the raw JSON, which the matcher ignores).
The model sees it as `<system-reminder>PostToolBatch hook additional context: [inbox] Q7 …`.

**Events.**
- `PostToolBatch`: once per batch of tool calls, before the next model request. That is the
  point where a `PostToolUse` context would also land (next to the tool results). PostToolUse
  fires once per tool, concurrently for parallel calls, so it would start the hook several
  times for one model request. So the inbox registers PostToolBatch only.
- `Stop`: at turn end, `hookSpecificOutput.additionalContext` (non-error feedback). Claude
  continues and acts on the answer instead of going idle. Claude Code's
  8-continuation cap and `stop_hook_active` stay in force. Each answer is delivered once,
  so this cannot loop.
- Hooks firing inside a subagent or teammate (`agent_id` in the input) deliver nothing: the
  answer must reach the session that asked.

**The hook** (`hook.deliver`, stdlib only like the other hooks, always exit 0):
0. Liveness: stamp `sessions.hook_seen_at`, at most once a minute. The check is a read-only
   connection; a writable one opens only when the stamp is over 60 s old (0.10.0).
   (`sessions.hook_delivery`, a capability flag from 0.9.0's first head, is neither read nor
   written any more; the column stays because columns are never dropped.)
1. Fast path, read-only with a 0.2 s timeout: any answered, undelivered, unacknowledged
   question of this `session_id` that is not at the miss cap and whose agent is not gone (the
   same filter as `hook_candidates`)? Usually not: exit. Nothing else is written per batch.
2. Claim each with the usual CAS (`sending:<time>:<token>`). A row the worker is typing or
   verifying is skipped.
3. Already in the transcript (a late typed landing)? Record it verified, as `deliver_batch`
   does, and skip it.
4. Record the claimed batch as **hook-sent**: `delivered_at` set, `question_ext.hook_sent_at`
   set, not acknowledged. Only then print the context. Text and batching are the same as
   typing (`delivery_messages`: one message per firing; the rest stay for the next firing),
   so the transcript matcher and `header_ids` keep working.
5. Remember the session's transcript path.

**Verification** (the delivery worker, every tick). For a hook-sent row not yet verified, the
worker looks in its session transcript, where the matcher now also reads
`hook_additional_context` content. If found, the row is verified and acknowledged; for a
long-answer reference it is verified but left unacknowledged, as with typing. If it is not
found within `HOOK_VERIFY_SECONDS` (45 s), the row goes back to pending, as a
compare-and-set on the `hook_sent_at` that was judged, so a stale read never wipes a newer
send (review L1). Each worker verifies only its own herdr server's rows. The row goes
(`hook: not seen in the conversation`) and `hook_misses` is counted. After `MAX_HOOK_MISSES`
(2) the hook leaves that answer to typing.

**The worker no longer types into a working session whose delivery hook is live.** It
applies when herdr reports `working` and the session's `hook_seen_at` is less than
`HOOK_LIVE` (10 min) old. That is liveness, not capability (review M1). A session started
with 0.9.0 whose hooks stop firing still gets 0.8's busy rules: the plugin updated or
disabled mid-session (its hook commands point at the old root and fail silently), no
`PostToolBatch` in that Claude Code, or herdr misreporting an idle session as working. So
does a turn whose tool call outlasts `HOOK_LIVE`. The row stays pending
(`busy: delivered at the agent's next tool call or turn end`) for the busy grace, on the
grace's own clock (`pending_since`, from the first busy moment); past it the answer falls
through to 0.8's busy rules and is typed, as any busy answer past the grace.
`idle`/`done` still type (no hook fires in an idle session). `unknown` keeps 0.8's rules. The
operator's "Send now" still types.

*The bound (fix, 2026-12-11).* Until then the hook's wait had no bound but `HOOK_LIVE`. A session
waiting on background agents ("✻ Waiting for 3 background agents to finish", probe 3) reports
`working` with no tool call and no turn end to come, so its answer waited until the hook's stamp
was 10 minutes old (live: about 2 minutes, by when the hook last fired). Bounding the wait by the
grace keeps one copy: the hook claims before it sends and skips a row the worker holds, a hook-sent
row has `delivered_at` and is never claimed for typing, and typing looks in the transcript first, so
an answer the hook carried during the grace is never typed again ("Once and only once" below). A turn
whose tool call outlasts the grace is typed into: Claude Code queues the text until the tool ends
(probe 2), when the hook would have carried it anyway.

**Idle sessions (next: asyncRewake, review L3).** Waking an idle session to take its answer
keystroke-free must use the same liveness gate as the busy rule. The worker leaves an idle
session to its watcher only while that watcher is provably alive (it holds a per-session
lock) and the session's hook is live; otherwise it types as before. Both paths claim before
acting and check the transcript first, so a race between them stays once-only.

**Once and only once.** Hook, typing and `check_answers` meet on the same row:
- Each sender holds the CAS claim until it records. A hook-sent row has `delivered_at` set,
  so neither `claim_delivery` nor the hook's fast path picks it up again.
- `check_answers` acknowledges whatever it returns; the hook skips acknowledged rows.
- The only path to a second delivery is the 45 s verification reset. It happens only when
  the transcript does not show the first one, the same rule as typing.

## Waking idle Claude sessions without typing (0.10.0)

0.9.0 covered working sessions. This covers idle ones: a Claude Code session at rest gets
its answer without a keystroke, through an **asyncRewake** hook. A command hook marked
`asyncRewake: true` runs in the background; when it exits 2, Claude Code shows its output
to the session as a system reminder and **starts a turn**, even when the session is idle.
After this, typing remains only for other agents (Codex etc.), Claude sessions started
before the update, sessions whose hooks stopped firing, and "Send now".

**The watcher** (`rewake.py`; `Stop` hook `rewake-watch`, `asyncRewake: true`, timeout
43200 s):
- Every turn end arms one watcher for its session. It polls the database read-only every 2 s
  for an answer of this session that is neither delivered nor seen.
- It acts only while herdr reports the pane's agent `idle` or `done` *with this session*.
  It looks at the pane every 45 s even with nothing pending, so a watch that a `/clear` or
  `/resume` left behind ends within a minute (review #30 M1). If herdr names no session for
  the pane, it never wakes; after 3 minutes of that the watch ends (M1b).
  - `working`: the 0.9.0 PostToolBatch/Stop hooks carry the answer.
  - `blocked`: never disturbed.
  - The pane now holds another conversation: the watch ends.
- To deliver, it takes the same path as `hook.deliver`: CAS claim, transcript check for a
  late landing, record hook-sent. Then it prints the `[inbox] …` text and exits with a
  private code (3), which the `hooks.json` wrapper maps to 2. Nothing else can exit 2: the
  interpreter's own errors are 1, and the wrapper turns everything but 3 into 0.
- **One per session, never leaked:**
  - Each new watcher writes its token to `rewake/<session>.owner`; an older one that sees
    another token exits within a second.
  - It also exits when its Claude process is gone (the nearest `claude` above it, checked
    each poll), and just under the hook timeout (about 12 h).
  - While alive it holds `rewake/<session>.lock` (flock).
  - Live on project1: exactly one watcher across several turns, and none after `/exit`.

**Cost per idle session (review #30 L3).** One sleeping `python3 -I` process (plus its `sh`
wrapper) for as long as the session is idle, up to about 12 h. Measured: 26 MB RSS, of which
about 12 MB is private (the rest is shared libraries). It does a read-only SQLite look every
2 s, one herdr call every 45 s, and at most one write a minute. With ten idle agents that is
about 120 MB private memory and five database looks a second, all read-only.

**Waking the pane the operator is looking at (review #30 L1, intended).** Unlike typing, the
watcher does not wait while the operator has the pane focused. A wake is keystroke-free, so
nothing merges into what the operator is composing. They see the agent take the answer and
start a turn, which is what they asked for by answering.

**The worker's idle rule.** An idle session is left to its watcher (pending, "idle: the
session's own hook wakes it with the answer") only while both hold. These are the watcher's
own evidence, kept apart from the working gate (review #30 M1):
- the watcher is provably alive: it holds the lock;
- its own stamp `sessions.watch_seen_at` is less than `HOOK_LIVE` old; the waiting watcher
  writes it at most once a minute.

The WORKING gate reads only `hook_seen_at`, which only PostToolBatch/Stop firings write, so a
live watcher never keeps a working session on hook delivery when those hooks have gone
silent. The watcher's own deliveries do not stamp `hook_seen_at` either.

This is the same liveness gate as the busy rule. Otherwise, after a plugin update the old
root's hooks no longer start and no watcher holds the lock; or past the watcher's max age;
or with answers the hooks missed twice: the worker types as before.

**Once only.** The watcher, the PostToolBatch/Stop hooks, typing and `check_answers` all go
through the same claim and transcript checks, and a hook-sent row is verified (or re-pended
after 45 s) by the worker exactly as in 0.9.0.

**The transcript.** The woken text lands as a `user` record with
`origin.kind = "task-notification"`. Its content wraps our text (captured on Claude Code
2.1.301):

```
<task-notification>
<summary>Stop hook feedback</summary>
</task-notification>
<system-reminder>
Stop hook blocking error from command "Stop": [inbox] Q1 answered — …: amber

</system-reminder>
```

The matcher finds our own `[inbox] ` header anywhere inside a task-notification record and
takes it up to the end of its paragraph (review #30 L2). It does not rely on Claude Code's
label wording, so a reworded wrapper still verifies; `header_ids` and the segment checks work
unchanged. The "blocking error" label is Claude Code's wording
for any asyncRewake output. It is cosmetic: no error is shown to the operator.

**Consent caveat.** Claude Code tells the model that a woken message is an automated system
notification, **not user input**, and that it must not be treated as the user's approval or
consent. In plain words: an answer delivered this way reaches the agent, and the agent acts
on it as information. Live: it asked which word to write, got "zebra" this way, and wrote it.
But an agent may refuse to treat it as the operator's **go-ahead** for something risky
("deploy to prod? → yes"). That matches the existing rule: blocking or destructive
confirmations are asked in chat, not through the inbox. Hook `additionalContext` (0.9.0) is
also a system reminder, so the same holds for answers delivered to busy sessions. Typed
answers (other agents, "Send now") still arrive as user messages.

## Rust hooks and the release path: P2 as built (2026-10-18)

The Claude Code hooks and the rewake watcher run as `herdr-inbox hook <event>` (Rust), started
through `scripts/launch`. The launcher runs the newest binary whose `contract` matches (since P5-I
only when the `engine` file says rust); with none it runs the Python hooks (`hooks/run.py`), and with no Python it prints the static rules. herdr's build
step `scripts/install-bin.sh` installs the verified release binary named in `release.toml`.
`.github/workflows/release.yml` builds, publishes and writes `release.toml`. The plan is
herdr-panorama `docs/plans/rust-rewrite.md`, P2.

Exit tests, run on isolated herdr servers (official release binaries, checksum-verified; own HOME,
XDG dirs and socket; no `HERDR_*` of the caller). No release existed yet, so a release-shaped bundle
stood in for one:
- `scripts/package-release.sh` packed a local `cargo build --release` of main;
- `tools/release_manifest.py` wrote `release.toml` for it, on a scratch branch;
- a stand-in `curl` first on the server's PATH served only the fixed HTTPS release URL from that bundle.

The bundle held a gnu build under the `x86_64-unknown-linux-musl` asset name. That is the one
difference from a real release, and the release workflow's dry run already builds and checks the
real musl and darwin binaries.

| Check | herdr 0.9.4 | herdr 0.9.5 |
|---|---|---|
| Fresh `herdr plugin install` | passed: one download of the fixed URL, sha256 checked (the logged `curl` call carried `--proto =https --proto-redir =https`; the stand-in served the file and did not itself enforce HTTPS); `bin/herdr-inbox` and the recorded copy in `$XDG_STATE_HOME/herdr-inbox/bin` match the built binary byte for byte | passed |
| `herdr plugin update` to a newer commit | passed: `plugin list --json` names a new `plugin_root` and the new commit; the binary is fetched into the new root. The previous root was still on disk right after the update, while the server ran (herdr removes old installs later: after a later install or update, or at server start, once nothing uses them; not observed in this run) | passed |
| `min_herdr_version = "0.9.4"`, then update | accepted | accepted |
| Claude plugin, fresh install in a scratch `CLAUDE_CONFIG_DIR` | passed: the SessionStart hook, run as Claude Code runs it, runs the herdr-recorded binary (exit 0, the rules) | (the same Claude side) |
| Claude plugin only, no herdr install | passed: the hooks run Python; `launch mcp` fetches the release into `$CLAUDE_PLUGIN_DATA/bin` in the background, and the next hook runs it | |
| Skew: the Claude plugin newer than every binary (another contract) | passed: the hooks run the Python hooks, and the rules still go out | |

Still open: #74. A local-folder Claude marketplace may copy `target/` into the plugin cache, and
the exit test's marketplace was a fresh clone. Also open: #72 (pruning recorded binaries) and #73
(a time bound on the contract probe).

## The switch to Rust: P5-I as built

One file decides what runs: `engine` at the plugin root, one word. `rust` runs the binary for the
worker, the MCP server, the hooks and the CLI commands the binary has. Anything else, or no file,
runs Python for all of them and nothing looks for a binary. Going back to Python is that one line.
The popup is the `uv run` pane until P6-E, whatever the file says.

Everything goes through `scripts/launch`, so that line is the whole switch:

| Who | Runs | When the binary cannot |
|---|---|---|
| herdr actions and startup (`herdr-plugin.toml`) | `sh scripts/launch cli <args>` | `uv run ... inbox <args>` |
| Claude Code's MCP server (`plugin.json`) | `sh scripts/launch mcp` | `uv run ... inbox mcp` |
| Claude Code's hooks (`hooks.json`) | `sh scripts/launch hook <event>` | the Python hooks, then the static rules |
| Python's own `worker.ensure` (the popup, Python MCP servers and hooks) | `scripts/launch which`, then `<binary> worker` | the Python worker, also when that binary has gone since |
| A worker after an update, or for a newer revision (both languages) | the new root's binary, if that root's `engine` says rust | that root's Python worker |

**Commands.** `scripts/launch cli` gives the binary only what it has: `list`, `answer`, `dismiss`,
`deliver`, `open`, `sync-tokens`, `radar-sidebar`, `export`, `apply` and `worker`. Everything else
goes to Python, so nothing is lost: `redeliver`, `clean-venvs`, `remote` and `verify` until they
are ported, and any later Python command. The `inbox` entry point of the venv (`uv run inbox ...`,
also what herdr-panorama calls) is Python and stays a complete CLI until P8. It shares the
database and the delivery claims with the binary, so either may run at any time.

**Finding the binary.** First match wins, and it must print the launcher's contract: a git
checkout's `target/release`; the install's `bin/`; then the newest in `$CLAUDE_PLUGIN_DATA/bin` and
`$XDG_STATE_HOME/herdr-inbox/bin`. The contract is 2 from here on, because a contract 1 binary has
the hooks only and answers `mcp` by printing its version, which would be a dead MCP server. A
missing binary, one of another contract and one that does not run all mean Python, silently. The
one failure the launcher cannot catch is a binary that passes the contract and then crashes; that
is what the `engine` line is for.

**Getting the binary there.** herdr's build step `scripts/install-bin.sh` fetches the release
`release.toml` names. There is no release yet, so a fresh install runs Python until one exists,
with `engine` saying rust. A checkout goes live without a release by
`sh scripts/install-bin.sh --build`: it builds this commit into `bin/` and records a copy under
`$XDG_STATE_HOME/herdr-inbox/bin` for the Claude Code side.

**Why Python's `ensure` asks the launcher.** The popup and old sessions stay on Python, and any of
them may be the one to start a worker. If each started its own language, whoever came first would
hold the lock and the switch would not stick.

**Why a worker reads the root's `engine`.** `rust_worker_binary` once took any binary under a root,
so a rollback that left `target/release` in place would have followed that binary straight back
into Rust at the next update. It does not ask the contract, as the launcher does, so a stale
`target/release` goes before a good `bin/`: one with no `worker` exits and Python takes over.

**Why `engine` gates the hooks too.** One word has to mean all of it. A rollback that left the
hooks on the binary would leave Rust code that never had its week of soak (G1) typing into
sessions. It is not about workers: a Rust hook cannot start one. It writes `revision-wanted` when
the schema is not ready, and that is all.

**Sessions.** A worker must outlive the pane that started it, and a detached sender the popup that
started it. Closing a herdr pane ends every process in that pane's session, and an MCP server shares
the session of the Claude Code in its pane. Python gets this from `start_new_session=True`. Rust
forbids `unsafe`, so no `pre_exec`, and a group leader cannot call `setsid`: `ensure` and the sender
therefore spawn this binary outside any group, and `worker` and `deliver` call `setsid` as their
first act (`enter_own_session`). Successors keep `process_group(0)`, which `watch` needs for its
group kill: they start from a worker, which has no terminal to leave, so they have none either.

**Who brings a dead worker back.** Worker starts are unchanged from Python: an MCP server at start
and on a not-ready schema, every answer (popup, CLI, remote `apply`) and herdr's startup. A tool call
on a ready schema does not, and neither do hooks. That is deliberate: every answer starts one, and
`check_answers` hands an agent its answer without any worker. A worker that dies later with an
answer pending (a crash, a `kill`) waits for the next of those starts, as in Python.

**With no herdr server.** The worker needs a herdr server to deliver through: with none it exits
after `SERVER_GONE_EXIT` (10 s), in both languages, so nothing is left running. An agent outside a
herdr pane and outside a proved core terminal gets `unavailable` from `ask_operator`. On a machine
where only herdr-app runs, the core worker delivers (see "Core delivery").

**What it does not do.** Neither language's worker watches `engine` while it runs, and two workers
of one revision never hand over. A running worker keeps running until it exits, so the switch
needs one worker restart in either direction, as does an update that keeps the version. A Rust MCP
server already running stays Rust until its session ends. It starts no worker against `engine`: Rust's
`ensure` reads the file of the install its binary sits in. A recorded copy, which sits in no install,
has no file to read and starts as before.

**A Claude Code directory marketplace** reads the plugin from its folder, so `CLAUDE_PLUGIN_ROOT` is
the checkout and `claude plugin update` has nothing to do: a pull reaches every new session. Only a
GitHub marketplace copies the plugin, and that copy changes with the version number.

Exit tests, on an isolated herdr 0.9.5 server (own HOME, XDG dirs, socket and `CLAUDE_CONFIG_DIR`, no
`HERDR_*` of the caller), all in one private PID namespace. A stand-in session in each pane reported
itself as a claude agent, drew the composer, wrote what was typed into its transcript, and ran a real
MCP server as an ordinary child, in the pane's session and on its terminal as Claude Code does. As in
P2, a local remote and a stand-in `curl` served a release-shaped bundle with a gnu build under the
musl name.

| Check | Result |
|---|---|
| Fresh install, `engine` rust, no release | installs; Python worker and CLI; no binary fetched or built |
| Update from the Python install to a release | binary fetched; the Python worker hands over to `bin/herdr-inbox worker`, no kill |
| Update, Rust to Rust | the worker moves to the new root's binary, with no terminal |
| Update to a root with `engine` python, binary on disk | the Rust worker hands over to that root's Python worker |
| Linked checkout at one version: pull, `install-bin.sh --build` | the Python worker stays and `worker --ensure` does not displace it; one restart gives the Rust worker |
| Python MCP server of 80e0e70 and a Rust MCP server, Rust worker | answers from the Rust and Python CLIs each typed once and verified, both ways round |
| A worker a pane's Rust MCP server started; `herdr pane close`; an answer held by a draft | worker alive, its own session leader; the answer delivered once when the draft clears |
| `worker --ensure` run in a pane, then that pane closed | worker alive |
| `redeliver`, `clean-venvs`, `remote`, `verify` through the launcher | reach Python |
| `engine` to python, worker restarted, an answer pending over it | Python worker; the answer delivered once; Python lists every row Rust wrote; `integrity_check` ok |
| A Rust MCP server still running after that | still files questions; the Python worker delivers |
| The same server, no worker, a not-ready schema | starts no worker; with `engine` rust it does (the control) |
| No herdr server | the Rust worker exits by itself in 10 s; `ask_operator` says `unavailable` |

Not run: a real `claude` session (no credentials in the rig), a real release, macOS, and herdr 0.9.4
itself.

## Schema past the bridge: revision 2 (B2)

Revision 2 is the first bump Rust owns. Python stays at revision 1, the bridge's, and its captured
fixtures (`schema.json`, `migrate.json`) stay as they are. What comes on top is one hand-written
file, `tests/fixtures/migrate-rust.json`, which `src/store/owned.rs` applies after Python's
statements and which `tests/test_core_rows.py` applies to build the database an old Python meets.

| Addition | For |
|---|---|
| `question_host(id, host, terminal, machine)` | Where a question from outside a herdr pane was asked. A pane question has no row. |
| `alert_host(id, host, terminal, machine)` | The same for an agent's alert. The blocked scan stays herdr-only, so a `blocked` alert never has one. |
| `question_ext.retry_count` | How many `app retry` verbs ran on the row. B4 writes it, in the verb's transaction, and the row's token covers it, so a replayed `retry` is refused. Nothing writes it yet. It is NULL until then, which B4 reads as 0, so the first retry changes a token only by the count. |

**A core row keeps every old reader out, twice.** `pane_id` is NULL, so no reader can take `t3` for a
herdr pane. `herdr_server` is `herdr-core`, which is no socket, so it is another server's row to
every worker: `served`, `reconcile_failed`, `revive_moved` and `hook_unverified` skip it in both
languages, and `deliver` claims nothing and writes nothing. Without that second word an answer
from the popup would get `no pane` written as a failed attempt. The rows also stay out of
`stuck_answers`, the `❓N` counts and the pane tokens, which ask for a pane. From B3 one worker's
server is that word (see "Core delivery"), and its listing is the only one that names these rows.

**Moving to revision 2.** The first Rust process of revision 2 finds revision 1 and is not ready:
a hook does nothing and writes `revision-wanted`, an MCP tool answers "being upgraded", and the
holding worker hands over to a revision 2 worker, which migrates. That is the #50 handover,
exercised for real for the first time. A TUI hook is idle only for that window.

**Rollback to `engine` python, exactly.** One line, and one worker restart, as ever (see "The switch
to Rust"). The database is left as it is:

- The stamp stays 2. Python's migrating open leaves a stamp at or above its own alone, so nothing is
  lowered or dropped, and a later move forward migrates nothing.
- Python never reads or writes the side tables or `retry_count`. Their rows stay, as they are.
- **New core questions and alerts stop.** A Python MCP server in a core terminal has no pane and
  answers `unavailable`. A Rust MCP server that outlived the rollback keeps filing them, and the
  rows below apply to those too.
- **Open core questions stay open and visible.** The popup lists them as `no pane`, and the operator
  can answer or dismiss them. Nothing notifies, and they count towards no pane's `❓N`.
- **An answered core question is held, not sent.** Python types nothing, claims nothing and records
  no outcome: no error, no attempt, not marked gone. After 60 s it shows as an unattempted ⚠ row. Its
  session can fetch the answer with `check_answers`, from either language's MCP server. The popup's
  Retry does nothing to it. The one side effect: `deliver` asks for a worker for that "server", under
  the usual spawn limit. With a `herdr` binary it finds no server and exits after `SERVER_GONE_EXIT`.
  A Python worker with no `herdr` binary at all stays up and ticks as that "server": it changes no
  core row, since its listing asks for a pane and the blocked scan gets nothing from herdr.
- **A Rust core worker leaves by itself.** It reads its install's `engine` file on every check of its
  core and counts `python` as its core gone, so it exits within about 15 s, with nothing started after
  it. Until then it may finish what it holds, under the same claims. A rewake watcher already running
  is a Rust process too and can still wake its session once, under its claim. New hooks are Python's.
- Back on Rust, these rows are as they were.

## Schema revision 3: the `ask_operator` call's `tool_use_id`

Revision 3 adds one column, `question_ext.tool_use_id`, in `tests/fixtures/migrate-rust.json` like
revision 2. The Rust MCP server reads `_meta["claudecode/toolUseId"]` of an `ask_operator` call (Claude
Code sends it with every MCP tool call), keeps it only when it is 1 to 128 ASCII letters, digits, `_` or
`-`, and writes it on each question that call files, in the filing transaction. A repeat files nothing
and keeps the first call's id. Another host, the Python server and every older row leave it NULL. The
app feed publishes it on `group` and `answered` rows (`app-feed-v1.md`, minor 1), so a chat view can put
an inbox row in place of the `tool_use` block that asked.

Moving to revision 3 is the move to revision 2 again: the first revision 3 process finds revision 2
not ready, a hook writes `revision-wanted`, an MCP tool answers "being upgraded", the app feed publishes
`ok: false`, and the holding worker hands over to one that migrates. The feed writer only reads and
writes no `revision-wanted`, so its `ok: false` lasts until a hook or an MCP call of the new binary
starts the handover: at once while agents are working, and while none is, there is nothing new to show. A rollback leaves the column as it
is: Python and a revision 2 binary never read it.

## The host seam: agents in a herdr-core terminal (B2)

`src/host/` says who is asking. `Host` has two implementations, asked in order: `Core`, then `Tui`,
which is `mcp::caller::resolve` as it was. Every tool goes through it. B3 adds delivery to the same
seam.

**`HC_TERMINAL_ID` is a claim.** It is an environment variable: anyone can set it, and a child
inherits it. With none set, `hc` is never run and nothing has changed. With one set, the claim is
proved on every tool call (`host::core::proof`), and every step must hold:

1. The address is a local `tN`. Another machine's is refused before anything is read.
2. This process's direct parent is a Claude, and the only Claude above it. `scripts/launch` `exec`s
   the binary, so nothing sits between a real server and its Claude. Anything else is refused:
   an agent's tool, or a harness the kit does not recognise (`is_claude` knows `node` only with its
   entry script at `argv[1]` or `argv[2]`), which `claude_process` alone would walk past.
3. The core's socket accepts a connection (see below).
4. `hc get --json tN` answers for exactly that address, `state: live`, with a foreground process.
5. That foreground pid is this Claude, and its `comm` and argv match the process table. Argv is
   compared by words, because `ps` has no argument boundaries.
6. A session is known, no other live process runs it (see below), and the start token read before
   the reads still holds after them.

`hc ls` is not read: `get` has said what it would, for that exact address, and `ls` also lists other
machines' terminals, so an unreachable machine could fail every proof.

Panorama's gate (`session-linking.md` §2) starts from a terminal and looks for its process, so it
reads `HC_TERMINAL_ID` from `/proc/P/environ`. Here the caller starts from itself. Being the direct
child of the foreground process is the stronger proof, so no other process's environment is read.
The residual is Panorama's too: a second herdr-core with the same `tN` and a colliding pid, name
and argv.

**A refused claim is never a guess at another identity.** A core gives its own environment to every
terminal, so a Claude there can carry a pane's `HERDR_PANE_ID` and `HERDR_SOCKET_PATH`. The pane path
would take that pane's agent and session on those variables alone, file under them, and let
`check_answers` read and mark seen another agent's answer. So with a claim present the pane path runs
only if herdr itself lists this process's Claude in that pane's foreground (`pane.process_info`,
`host::core::pane`). A core child cannot pass that: its Claude is in no pane. Otherwise every tool
answers `unavailable`, whatever the reason, a forgery or a slow `hc` or the terminal's first second.
The reason goes to the server's stderr. A proved terminal goes before a pane.

**One session, one live process.** The proof says which process and terminal is calling, but ownership
is the session. Claude Code lets `claude --resume <id>` start on a session still running elsewhere, with
no warning, and both records then name the same id. Two proved agents would be one owner: one takes
the other's answer and marks it seen, gets `already_open` for the other's question, and withdraws
it. Which copy is asking cannot be told, and they have diverged, so neither is served until one ends
(`host::core::twins`). There is no tie-break, so two copies starting together refuse alike; a call
made before the other's record exists gets through, and the next one refuses.

Every other `<config>/sessions/<pid>.json` is read on each call. A record counts only if it is
`interactive`, names this session or the one it lives in now, and its `procStart` matches the live
process. So a record left by a dead process or a reused pid refuses nothing, and neither does a daemon's.
A file that cannot be read counts only while a live Claude owns that pid: it is mid-rewrite, and that
call gets "call again". An ordinary resume is untouched, because the old process is gone. Filtering core
rows by terminal would be wrong: a conversation resumed after its terminal closed must keep its answers.
So the seat records where a question was asked, and is not its owner: B3 must not assume they agree.

**Three receipts.** All have `status: unavailable`, and none writes anything.

| Refusal | The receipt says |
|---|---|
| May pass in a moment: `hc` slow, gone or still sampling, the foreground away, a record mid-rewrite, the process replaced | questions and answers are kept; call again in a few seconds |
| Another live process runs this session | they are kept; calling again will not help while both run; close one copy, ask in chat until then |
| Stays for this process: nested, not the Claude's own child, no Claude, a bad or remote address, no session | it could not be confirmed as the terminal's top-level agent; ask in chat |

"Ask in chat" after one slow read could make an agent drop an answered question. A forged claim reads as "not its foreground process", so it is told to
retry too, and that receipt ends with asking in chat if it stays unavailable. The pane path's
`unavailable` text, "not in herdr", is not used here: it would be untrue in a core terminal.

**What that changes for the TUI.** Nothing without `HC_TERMINAL_ID`. With it, a process that used to
be taken at its `HERDR_PANE_ID` now has to pass that proof. A herdr TUI started inside a core terminal
passes while herdr answers. It gets `unavailable` where it used to work when herdr gives no list
(mid-exec or mid-restore: a retry passes), when the pane moved (herdr gave it a new id: the moved-pane
search is not tried), or when its server does not have `pane.process_info`.

**`hc` never starts a core.** Every `hc` command starts one if none runs, `get` and `server status`
included, and no option stops that. That core would keep the caller's environment, which is the
precondition above. So `hc` runs only when the core's socket already accepts a connection:
`$HC_SOCKET`, else `<runtime>/herdr-core/<session>.sock`, where the runtime directory is
`$XDG_RUNTIME_DIR`, else `/run/user/<uid>`, and the session is `$HC_SESSION`, else `default`. A real
terminal's agent has a running core by definition. Between that check and the read a core can die
and `hc` restart it, so `HERDR_*` and `HC_TERMINAL_ID` are also removed from the child.

That is part of hc's rule, not all of it. `HC_RUNTIME` and a socket setting in hc's config exist (seen
in the binary, not run) and are not read here, because what they mean is not known. A core placed by
either, and any core off Linux with no `XDG_RUNTIME_DIR`, reads as no core: `hc` does not run and the
caller gets `unavailable`. That fails safe, and it means such a setup has no core asking until the
rule here learns it. The `/run/user/<uid>` fallback has only a unit test: it is the operator's real
path, so no rig goes there.

**The session.** herdr says which session a pane runs. Nothing says so for a core terminal, and
`CLAUDE_CODE_SESSION_ID` stays as it was at start, so after `/clear` it is stale. So the session
comes from Claude Code's own record of the proved process (`<config>/sessions/<pid>.json`, the same
checks as Panorama's), then through `live_session`. Only when no such file exists does
`CLAUDE_CODE_SESSION_ID` stand in. A file that exists and fails any check refuses: it may be a
mid-rewrite or another kind of process. No session means refused. The fallback can only mislabel a
session after `/clear` where the record is absent, and B3's forward-family rule then refuses to type.

**What a core row gets.** `pane_id`, `tab_id` and `tab_label` NULL, `herdr_server` `herdr-core`, a
`question_host` or `alert_host` row, in the filing transaction. No notification and no marks: the
app has its own (plan §3.2). Everything keyed on the session works as it does for a pane:
`check_answers`, `list_my_questions`, withdrawing, and repeats. That is why a session must have one
live process here.

Exit test, on an isolated `hc` 0.1.18 server (own HOME, XDG dirs and `HC_SESSION`). A stand-in `claude`
in a real terminal ran the real `herdr-inbox mcp` as its child:

| Check | Result |
|---|---|
| The terminal's foreground, a tool call 4 s after it started | `ask_operator` `open`; a row with no pane, `herdr-core`, its `tN` |
| A call within about a second of the terminal starting | `unavailable`: hc reports `foreground: null` until it has sampled |
| `HC_TERMINAL_ID` naming another live terminal | `unavailable`: "not its foreground process"; nothing filed |
| A stand-in under a stand-in, the outer one the foreground | `unavailable`: "a nested Claude"; nothing filed |
| No core running, a stray claim and pane variables, real `hc` on `PATH` | `unavailable`: "no core is running"; no socket appeared, no core started |

Run with a real interactive `claude` 2.1.319 in real `hc` 0.1.18 terminals, through `sh
scripts/launch mcp`, with a local stand-in for the Messages API, so the spawn, the record, the
transcripts, `/clear`, `/resume` and the Bash tool were Claude Code's own:

- The server is Claude's direct child, and `CLAUDE_CODE_SESSION_ID` reaches it. `hc`'s foreground matches
  by pid, `comm` and argv, and `procStart` equals the kit's token.
- After `/clear` a question files under the new session; so does an in-process `/resume`.
- `hc`'s foreground stayed Claude during a real Bash tool, whose child has its own process group. A call
  during a background Bash tool was `open`.
- A real herdr 0.9.5 TUI inside a core terminal kept its pane, and a core child carrying that pane's
  variables did not get it.

**What refuses, for good.** All of it fails closed. Claude and its server must be as `hc run claude`
or a typed `claude` leaves them.

| Launch | Result |
|---|---|
| `CLAUDE_CODE_SHELL_PREFIX` naming a script that does not `exec` | "could not confirm": Claude Code puts the prefix before MCP servers too, so the server's parent is the script. One that `exec`s passes |
| `sh -c "claude ...; true"`, or any wrapper that stays | "call again" every time: `hc`'s foreground is the wrapper |
| `uv run claude` | "call again" every time: `uv` leads the group |
| `node cli-wrapper.cjs` | "call again" every time: node leads the group |
| An absolute path to the npm package's `bin/claude.exe` | "could not confirm": `comm` and `argv[0]` are `claude.exe`, which the kit's `is_claude` does not know. Through the `claude` symlink, as npm and nvm place it, it passes |

Not run: the operator's real core and app, macOS with a real `hc`, a subagent's tool call, a real
`continued-in` record.

**Go-live checks, before core terminals are relied on.** Live pull happens only after B3, and the
operator runs these then, in the real app. Start `claude --debug=mcp --debug-file <file>`: the server's
stderr lands there, as `MCP server "<name>" Server stderr: herdr-inbox: core terminal: <reason>`. Claude
Code also keeps it under `~/.cache/claude-cli-nodejs/<project>/mcp-logs-<name>/`. Both seen on 2.1.319.

1. `ask_operator` from a real session in a real herdr-app terminal returns `open`, and the row is
   this conversation's, with the id `/status` shows:

   ```sh
   sqlite3 -readonly ~/.local/state/herdr-inbox/inbox.db \
     "SELECT q.id, q.session_id, h.terminal FROM questions q
      JOIN question_host h ON h.id = q.id ORDER BY q.id DESC LIMIT 5"
   ```

   If it says `unavailable`, the reason in that log names the step. If `CLAUDE_CODE_SHELL_PREFIX` is set,
   its script must `exec`.
2. On macOS, if used: where the core's socket is, with no `XDG_RUNTIME_DIR`.
3. With an answer waiting at rest: that the terminal shows `done` (`hc ls`) and the rewake watcher wakes
   the session.
4. A question answered, its row read as in step 1 with `delivered_at`, `verified_at`.

## Core delivery (B3)

An answer reaches an agent in a core terminal through the same three channels as in a pane, under the
same claims and the same forward-family rule: its hook while it works, the rewake watcher while it
rests, typing as the last resort. `delivery::terminal` is the core side, and `delivery::run::seat`
says which side a row is on, so `inbox_core::deliver::decide` is the one decision for both.

**The worker.** One per machine, keyed on `herdr-core`, lock `worker-0fd11ed85d43.lock`. That word
reaches it through `HERDR_SOCKET_PATH`, as any server does through `spawn_env`, and `process::serve`
reads `server == CORE_SERVER`: there is no other flag to forget, and Python's `deliver` asking for
that worker starts the right one under `engine` rust. Its duties ask herdr nothing: no blocked scan,
markers, notices, remote machines or moved panes. Those stay with the herdr workers. It stays up while the core's socket
answers and ignores idleness, and exits `SERVER_GONE_EXIT` after a proven absence (the socket missing
or refusing, or no place known). Started by `deliver`, a core terminal's MCP server, and `worker
--ensure` when a core is up. Only `undelivered_core` lists core rows, so no herdr worker takes one. Rows
of another machine have no listing and stay untouched.

**Who is in a terminal.** `hc get` says the foreground process, which must match the process table by
pid, name and argv, and be a Claude with none above it. Claude Code's own record of that exact process
says the conversation.

| What a look finds | Meaning | Effect |
|---|---|---|
| `hc` says no such terminal, or `state` not `live` | Gone | `no live agent in pane t3`: a counted try, 10 and it is agent gone |
| A foreground that is no Claude and has none above it | The Claude left | The same |
| `hc` slow or down, no core, a foreground not sampled, a tool or a nested Claude in front, no record, a bad record, the pid just reused | Nothing can be said | `waiting: cannot read the agent's terminal (<why>)`: pending, no try counted |
| Another live process runs that session (`twins`) | Neither copy is served until one ends | The same, `another live process runs this session`. The hooks of both carry nothing, and a watcher waits |
| A Claude with a record | Here | The decision runs |

**The record is not followed.** A pane's reported session can lag, so a pane follows continuations. The
record is rewritten on every session change, and following it would take a resumed older conversation
for the newer one it continued into, then type that one's answer there. So `session` and
`reported_session` are both the record. A stale record can only hold an answer back. This is stricter
than the filing side, which still goes through `live_session`.

**More than one config directory.** Records and transcripts live under the `CLAUDE_CONFIG_DIR` of the
Claude that wrote them, and one worker serves every terminal. No schema change is needed, and no process's
environment is read: `sessions.transcript_path` already says it, as `<config>/projects/<slug>/<id>.jsonl`.
Filing a core question writes that path, and so does the SessionStart hook. A look takes the directories
of the answers in hand, and a session found in one of them has its transcript written down too. A row
whose session has no path yet reads as `no record` and waits. Checked on a real Claude under a second
directory, with `deliver` and the worker under the first.

**Typing.** The input box is the composer parser over `hc read`. Then one more look, which must find the
same process and conversation, the box read again, then `hc send --json --if idle <t> -- <text>` (at `working`,
past the busy grace, `--if working`; at `done`, with no `--if`: see below), with `HC_SOCKET` set to the socket
just tried, so that `hc` cannot find another core by its own rule. `--if <word>` makes `hc` type only if the
status is still exactly that word.

**A person typing at that moment is not covered, at any status.** A pane has the focus rule. A core has no viewer to
ask, and `hc send`'s pause is no stand-in: it waits for a person to stop, then pastes after their text and
presses Enter (the reviewer's run: `yyyyPLAIN-ATT`, submitted as one message). `--if idle` does not
change that. So a first keystroke between the last `hc read` and the paste submits it with the answer. The
window is the few ms between those two `hc` runs plus `hc`'s own start. Once text is in the box the read
sees it. Closing the window needs a conditional send in `hc` itself.

| `hc send` | Row |
|---|---|
| exit 0 | Typed, verified in the transcript as in a pane. `started: false` is no failure |
| Stopped by the 30 s bound, or any way `hc` may have got there | Counts as typed. Only the transcript decides, so the guard against typing twice rests on that transcript being flushed: a turn that ends within about 90 ms of the text (only a stub model does) can miss it |
| 9 `blocked` | `blocked: the agent is at a prompt or dialog`, no attempt |
| 10 `status_mismatch` (only with `--if`) | `waiting: the terminal reports <status>, and hc types only at idle`, no attempt; after `--if working`, `waiting: the terminal left working before the send` |
| 3 `not_found`, 11 `finished` | `no live agent in pane t3`: a counted try |
| No core, no `hc` | `waiting: cannot read the agent's terminal`, no attempt |
| Anything else | `hc send failed: <message>`, a failed attempt |

**Force.** `Mode.force` is cleared for a core seat in `deliver_seat`, so the grace, the watcher and the
hook waits all hold, and `Hc::send` has no argument that could say it. A Retry of any popup on a core
row is one more attempt under the normal rules.

**What differs from a pane.**

- **Past the grace.** A working terminal is typed into, as a pane is: `hc send --if working`, so a turn
  that ended or a dialog that came after the last look types nothing. Until 2026-12-11 it was `--if idle`,
  which refused, on the view that a working terminal has its Stop hook to come. Live, a session whose turn
  ended "✻ Waiting for 3 background agents to finish" reported `working` for as long as they ran, with no
  hook to come and an empty box that takes typed input (probe 3, the Q45 note): its answer waited for
  hours. A refused send costs no attempt.

  **The grace's clock.** The grace counts from `pending_since`, the clock the strand rule shares. A pass
  that left a working terminal waiting stopped that clock, and a stopped clock reads as 0 s waited, so the
  grace never ran out: the row sat at `busy: the agent is working` with `pending_since` NULL and no try,
  forever. A working terminal's busy wait (`busy: the agent is working`, the hook's wait, or the wait for
  idle after a busy miss) now leaves the clock running. The two share the clock, never its time beyond
  the grace. The grace counts only on a clock a working grace or an unreadable terminal left (the row's
  reason before the pass is a working terminal's `busy:` one, or `waiting: cannot read …`): after a
  refused send or `busy: the agent is error` the grace starts at the first working pass, from the first
  busy moment as everywhere else, so the hook keeps its grace and nothing is typed into the working agent
  at once. A bad read right after a working terminal's busy wait carries that clock on, capped at the
  grace (`cap_waiting`): a grace that ran out stays run out, so reads that fail now and then never hold
  the answer back (review round 2: each bad read used to restart the clock and each good pass the grace,
  and the answer waited forever), and the strand rule waits `STRAND_AFTER` less at most the grace of its
  own. The cost: a carried grace and an unreadable spell begun at rest leave the same row, so time spent
  unreadable counts as grace time once the terminal reads `working`, and the answer is then typed
  `--if working` at once, which a turn end or a dialog still refuses. Any other wait with no end in sight
  right after a working terminal's busy wait starts the clock afresh. `busy: the agent is error` is
  the exception on both sides: its grace and the refusals after it are one wait with no end, on one clock.
  The send is `--if working` only when the decision's look saw `working` and gave it the grace: a terminal
  seen at rest that started a turn by the last look is sent `--if idle`, which `hc` refuses.
- **`done`.** Claude Code 2.1.319 reports `done` after a finished turn, until the next one. `idle` is
  a fresh session or an interrupted turn, and a turn interrupted before any output puts the prompt back
  in the box, which reads as a draft. `hc send --if` knows `idle` and `working` only. So at `done` the
  send is plain, after the same reads (operator's decision on #146), at `working` it is `--if working`,
  and at every other status `--if idle`. Never `--force`, and `hc` still refuses `blocked`. The watcher takes `done` as at rest and
  carries the answer with no typing, which is the usual case. Typing at `done` is what comes when there
  is no live watcher: past `WATCH_MAX_SECONDS`, or a watcher that died or never started.

  **Two races stay.** A turn can start between the look and the paste: with no `--if`, nothing stops the
  text, and it queues in Claude. It still counts as typed once, and the landing check decides. And the
  short draft race below, now also at `done`.
- **Stranded answers.** Nothing may wait unseen with no end. A row refused (`error`, no status) or
  unreadable on every pass for 5 minutes (`STRAND_AFTER`) becomes `not delivered: <reason>`, a failed
  attempt: ⚠ in the popup and the feed, with `auto_retry` false, and out of the worker's listing, so it
  costs no more `hc` runs. Its hook, its watcher, `check_answers` and Retry can still bring it. A working
  terminal is typed into past the grace, and a draft or a dialog has a person to clear them: those stay
  pending, with their reason showing. The clock is `pending_since`: the first such pass starts it, a working
  terminal's busy wait keeps it for its grace (above), and any other pass stops it. The first such pass
  after a working terminal's busy wait starts it afresh, or for a bad read caps it at the grace. So a bad
  read after a long working stretch strands nothing before about 5 minutes of its own. A twin waits off the clock: a person ends one copy, as with a draft. A Retry stops the clock too.
- **The dim placeholder.** `hc read` has no colours, so `Try "..."` cannot be told from typed text: it
  counts as a draft, and nothing is typed until it goes. A wrong "draft" holds an answer back. The
  other way would type onto someone's words.
- **Moved conversations.** A conversation resumed in another terminal keeps its answer. When a row's
  terminal has gone or runs something else, the pass looks through `hc ls` for the one terminal that a look
  proves runs its forward family, and the row moves there: `question_host.terminal` changes, tries start
  again, and it is typed under the same rules. With two such terminals it stays. The core worker does the
  same for gone rows, every `REVIVE_EVERY`. A gone core row also stays a candidate of its session's hooks
  and watcher, unlike a pane's, because "gone" says only that its terminal went. Nothing moves a core row into a pane:
  no worker would serve it there. A hook of that session still carries it.
- **No notices.** The app's feed has what the worker's herdr notifications carry. So nothing raises one
  for a core row, and a popup's or sender's `notify` for one goes to herdr or nowhere.
- **Two cores.** A row stores no core identity. With a second `HC_SESSION` on a machine, a worker can
  count `no live agent` against an agent of the other core. Safe for typing, wrong for gone, and the
  move and hook routes above still bring the answer.
- **Claims and long passes.** `SEND_TIMEOUT` plus the verify wait is under a claim's life for one message.
  Two messages of a pass (answers over `MAX_ARG`) with a stalled `hc` can outlast the second row's claim, and
  nothing checks a claim before typing. The landing check of whoever took it over is what is left.

**Hooks and the watcher.** The first gate is `host::core::hook`: `HC_TERMINAL_ID` proved as for the MCP
server, except that a hook's Claude is its nearest above a shell or two (`prove_hook`), and that a hook
that can carry answers obeys `twins`. A proved terminal goes before a pane's variables. A refused claim
is a pane only if herdr lists this Claude in that pane's foreground. What cannot be proved now carries
nothing. A resume marker
holds the terminal for the pane. The watcher reads `Seen` as a pane's agent, so a terminal that cannot
be read waits, and its watch ends only by the rule for an unknown session.

**No test reaches a core.** Typing is real keystrokes. `.cargo/config.toml` gives every process `cargo
test` starts an `HC_SOCKET` nobody listens on, and it goes before every default. `tests/conftest.py`
does the same. A unit test's `Cli::on_path` has no socket at all. A test that clears its environment
loses that guard, so each names a socket of its own. `tests/no_real_core.rs` fails if any of that goes,
scans `tests/` for a bare `env_clear`, and runs `deliver` with a default socket that answers and an
`hc` on `PATH`. The guard reaches `cargo run` too, and no build: the binary is the same with or without it.

The core rows of the delivery decision table are `tests/fixtures/decisions-core.json`, written by hand
because no Python ever made them, and replayed over the real pass and store.

Exit test, on an isolated `hc` 0.1.18 server in a mount and pid namespace with `/run/user` hidden. A
stand-in Claude in a real terminal drew an input box, reported 7501 statuses and ran the real `herdr-inbox
mcp` as its child, with the real worker, `answer`, hooks and watcher around it:

| Check | Result |
|---|---|
| Asked, answered, at `idle` | The MCP server started the core worker; `[inbox] Q1 ...` typed once, verified, seen, still once after more ticks |
| A draft in the box | `pending`, nothing typed; box cleared, typed once |
| `blocked` | `pending`, nothing typed; at `idle`, typed once |
| `done`, no watcher | Plain `hc send`, typed once, verified |
| `done`, the Stop hook first | Gate passed; carried once, verified, nothing typed |
| `done` with a live `rewake-watch` | The worker left it to the watcher; exit 3 with the `[inbox]` text, verified, nothing typed |
| The record names an older session | `older conversation: ...`, nothing typed into it; back on the asker, typed once |
| The core killed by pid | The core worker exited; a TERM alone is not that, because a holder starts a new core and the worker stays with it |

The review of #146 ran the real client: Claude Code 2.1.319 with a stub model on loopback, a fake key
and no login. On that rig, after its fixes:

| Check | Result |
|---|---|
| Twins: t1 alive, `--resume` in t2, a turn in t2, then the answer | Held, nothing woken, `another live process`; t2 exits, t1's own watcher wakes t1, verified, once |
| Asked in t1, `/exit`, resumed in t2, answered | The row moved to t2, typed once at `idle`, verified |
| Answered with no copy alive, marked gone at 45 s, resumed later | Carried by the Stop hook of the next turn, verified, once |
| `done`, the watcher killed | Plain `hc send`, typed once, verified; a draft at `done` held it |
| A second `CLAUDE_CONFIG_DIR`, worker and `deliver` under the first | Read in the second, typed once, verified |
| A real herdr 0.9.5 server and its worker beside the core worker | Separate locks; core row delivered once; a pane row tried by the herdr worker only |
| `engine` python, live | Core lock free within 18 s; Python `deliver` left the row as it was; back on rust, hook carried it once |
| 6 rounds of 4 Rust and 2 Python `deliver`s on one row (stand-in) | Typed once each, no attempt counted |

Not run: a real model's timing, the operator's real app and core.

**Known gap, older than this seam.** With no `HC_TERMINAL_ID` nothing here runs, so `HERDR_PANE_ID` is
still taken at its word. A core that holds a pane's variables runs `hc exec claude ...` with that
variable and no claim, and the question files under that pane and its agent's session. The same goes
for any process that inherits those variables, and it is the same before this seam. The real fix is
that the pane path proves its pane for every caller, with the check `host::core::pane` makes. That
changes the TUI path, so it is a follow-up.

The pane path also shares the session-ownership gap: two panes on one session, or a pane and a core
terminal, are one owner to `check_answers` and `withdraw_question`, as on `main`. Only a core caller is
refused, so a TUI copy is served beside a refused core copy. The same follow-up should take the check
`host::core::twins` makes.

## Deep links: opening the popup on a target (0.6.0)

The integration API for other plugins (e.g. herdr-panorama). It is
`inbox open [--question Qn | --group G | --pane P | --session S]`, run as
`uv run --project <plugin_root> inbox open …`; `herdr plugin list --json` gives
`plugin_root`. `herdr plugin pane open` cannot pass arguments to the pane
command, so `deeplink.py` hands the target over through the state dir:

- **Write:** `open-request.json` = `{kind, value, created_at, nonce}`, via a temp
  file and `os.replace` (atomic). The newest request wins, and the popup is then
  opened as by the `open` action.
- **Consume:** on start, the popup renames the file to a unique name (atomic, so
  two popups starting together cannot both take it), reads it and deletes it.
  It honours the request only if it is ≤ `REQUEST_TTL` = 5 s old. Garbage or
  stale requests are dropped.
- **Resolve:**
  - a question → its group, opened on that tab;
  - a group → that group;
  - a pane or a session → its oldest open group.

  A target that is gone means the list plus a notice ("Q12 is no longer open").
- **Which popup:** `herdr.open_popup` always opens `leavemyyard.herdr-inbox`,
  with `--cwd` set to the inbox's own checkout (found from the package's
  location, or else `plugin_root` from `herdr plugin list`). It never uses
  `HERDR_PLUGIN_ID`/`HERDR_PLUGIN_ROOT`, because when another plugin's action
  runs `inbox open`, those name the caller.
- **Handshake:** `inbox open` passes the request's nonce to the popup it opens
  (`--env INBOX_OPEN_NONCE=…`). A popup takes only the request carrying its
  nonce, so a popup opened by hand never takes someone's pending request.
- **Already open:** a running popup holds an exclusive flock on `popup.lock` in
  the state dir. `inbox open` checks it and, if held, exits 3 with "already
  open" and writes nothing.
- **Safety:** a deep link is an event from outside, and a popup takes all
  keyboard input. So a deep-linked popup starts **held**: every Enter, digit
  and toggle is refused through `_armed`, the same gate as `ARM_SECONDS`. The
  hold ends only on Tab/→, the keys that also release the empty popup's
  arrivals, and only once `RELEASE_GRACE` = 0.5 s has passed since the popup
  appeared. ↑/↓/j/k don't release it, because a shell's history (↑, Enter)
  under a popup that just appeared would. The releasing key does nothing else.
  A hint line says so. After that the views arm as usual.
- **`--no-hold` (0.6.2, the caller decides):** `inbox open … --no-hold` writes
  `"hold": false` into the request. Only an explicit `false` lifts the hold, so
  a request without it (or with garbage there) stays held. Such a popup opens
  like a normal one (`ARM_SECONDS`, then Enter works). Callers pass it only when
  an explicit operator key or click opened the inbox. There is no config and no
  caller list: the operator chose the plain flag. The view is opened as a choice (`direct` is
  false), so Esc returns to the list. The README requires callers to run
  `inbox open` only on an explicit operator action. Nothing changes for a popup
  without a request.

## Responsiveness (0.6.3)

Operator report: "sometimes sending inbox messages blocks all inputs and everything just
lags". This was measured on an isolated herdr (own HOME/XDG/socket/DB under `.scratch`), with
a stand-in agent reported idle, so sends really type. Before = main @ d56f785, after = this
change:

| | before | after |
|---|---|---|
| popup: Enter on a lone question → popup closed (send lands at once) | 386 ms | 82 ms |
| same, the answer never lands (15 s transcript check) | **15 373 ms** | 82 ms |
| `ask_operator` round trip (stdio MCP server), p50 / max | 23 / 121 ms | 17 / 56 ms |
| `ask_operator` while another process holds the tab-label lock | **4 030 ms** | 17 ms |
| herdr API latency for another pane during a send, p95 | 2.0–2.2 ms | 1.9–2.3 ms |

- **Popup:** it records the answer in a thread (one DB write) and hands delivery to a
  detached `inbox deliver <ids> [--force]`, which outlives the popup; claims serialize it.
  That sender keeps the worker's rule and never types into the pane the operator is in;
  only `--force` (Send now) skips it.
  - The exception is the pane the popup returns to: the operator came from it and will
    type there next. Its answers are typed in the popup's thread before it closes, while
    the popup still holds the keyboard (~0.3–0.6 s: `herdr agent prompt` ≈ 300 ms). Only
    the transcript check is handed off, to a detached `inbox verify` that records the
    outcome under the same claims.
  - Send now on an answer another process is delivering says "already being delivered".
  - Queued background jobs are drained (≤ 1 s) when the popup or an MCP server exits.
  The popup then closes or returns to the list at once, and Esc waits only for that record
  step. Before, the popup waited for the whole delivery, including the 15 s verify window.
  - Herdr calls leave the UI thread: tab-label lookups refresh in a background thread
    (the popup shows the last known label meanwhile), "go to agent" focuses from a
    thread, and markers after a dismiss go to the background queue.
- **Agent side:** the MCP server calls `service.enable_background()`. Tab-label updates
  (a lock that can wait 10 s) and herdr notifications run on one background thread
  after the tool has answered. A failing job (even a `BaseException`) is logged and the
  thread carries on. Jobs still queued when a short-lived server exits (`claude -p`) are
  lost; they are cosmetic, and the next change or `sync-tokens` fixes the labels.
- **No stranded answers:** the popup's record step ensures the delivery worker before
  spawning the sender. A popup killed in between leaves the answer to the worker.
- **First calls on a fresh MCP server** (cycle review: 0.8–1.4 s). Each tool call, and each
  background tab-label job, opened a `Store` that re-ran the schema script and the reconcile
  pass. Those are write transactions, so several connections in one process, plus the
  freshly spawned worker, waited on SQLite's busy handler for up to ~1 s.
  - The database is now stamped, so a reopen does no schema work. The migration runs under
    `BEGIN IMMEDIATE`, checks the stamp again once it holds the lock, and stamps in the
    same transaction. Several processes opening an old database together serialize, and
    only the first one migrates.
  - Since the P0b bridge the stamp is an integer revision, not a hash (see "Schema
    revision" below).
  - Tool calls and background jobs open with `maintenance=False` and skip reconcile; the
    worker reconciles every tick.
  - Bench, `ask_operator` ms, before → after:
    - six calls on one server: 179, 952, 997, 61, 35, 31 → 83/95 (DB creation), then 7–27;
    - first two calls on five fresh servers: up to 342 and 537 → at most 25.
- **herdr:** a send never stalled herdr for other panes. `herdr agent prompt` itself
  takes ~300 ms for one message, and only that call waits on it.
- **`INBOX_TRACE=<file>`** (off by default) appends one JSON line per step to `<file>`:
  every herdr call, the popup's handlers, `ask_operator`, delivery phases and lock waits,
  each with its milliseconds and thread. Use it to investigate any future lag. The popup logs
  every key pressed, so a trace holds what was typed into it: treat the file accordingly. In
  the Rust binary a key is its debug text, a popup retry logs as `popup.submit` and a group
  dismissal as `popup.dismiss`, and `thread` is the Rust thread's name.

**Answers that can't be delivered (0.6.3).**
- A row whose "no agent" / "conversation changed" retries ran out is marked
  `agent_gone_at` once. The worker never polls it again and sends one notification ("the
  agent in <tab> is gone — the answer is kept; a new session can fetch it with
  check_answers"). The answer stays unseen for `check_answers`.
- Hiding a row only takes it out of the popup: a hidden pending answer is still delivered.
- Pre-0.6.1 rows with no server recorded are checked at most every 60 s, and called gone
  after 10 misses. Before, a gone pane's `agent get` failed on every 5 s tick.
- In the popup:
  - a gone row reads `⚠ Q77 agent closed — answer kept for check_answers`, and `d` hides
    it at once (no confirmation: nothing is lost);
  - pending rows read `⏳ Q75 answered · waiting to deliver: …`, so nobody tries to
    answer them again;
  - hidden rows are not listed.

## Alerts (0.8.0)

The operator saw tabs at herdr's "needs you" with no question in the inbox. Cause: the agent
sat at a blocking prompt (permission dialog, AskUserQuestion, plan approval) where it cannot
call any tool, so it could not have asked. Two additions:

- **`alert_operator(title, message?, severity, asked_by?)`**: a "please check X" with no answer
  expected. Table `alerts` (side table; `questions` keeps its columns): `kind` `agent` |
  `blocked`, `severity` `info` | `warning` | `urgent`, `status` `open` | `acked` | `withdrawn` |
  `cleared`. Open alerts count in `Store.open_counts` (badge, `$inbox_q`, radar). Ids show as
  `A<n>`. One notification on raise. An open alert with the same title from the same session
  is returned instead of a second one.
- **Blocked agents** (`alerts.scan_blocked`, every worker tick): one `herdr agent list`. herdr
  documents `blocked` as "recognized an approval or question UI". A pane blocked for
  `BLOCKED_AFTER` (15 s, so a quickly answered permission prompt never alerts) gets a
  `kind='blocked'` alert. When each pane's prompt was first seen lives in `blocked_panes`
  (per herdr server), so a worker restart or hand-over does not restart the 15 s clock. It is
  `cleared` only after `CLEAR_AFTER` (10 s) and two ticks of
  another status, so a flickering detection within one prompt neither clears nor re-notifies;
  an agent gone from the list clears at once. Dedupe and dismissals are scoped by
  `herdr_server` (pane ids repeat across servers). Nothing is ever typed into such a pane;
  `herdr agent prompt` refuses blocked agents anyway (`agent_blocked`).
- **The worker no longer idles out in normal use.** It stays alive while herdr reports any
  agent (it watches their blocked state), so with agents running it always runs: one per
  herdr server. Its cost per tick: one `herdr agent list`, one `tab get` per newly blocked
  pane, plus the existing delivery tick. `WORKER_IDLE_EXIT` now applies only to a herdr with
  no agents and nothing pending.

**Acknowledgement is not typed back** (decided default). Typing into an agent costs a turn and
can land at a prompt; the agent does not need it to continue. `check_answers` returns
acknowledged alerts once (`reported_at`), `list_my_questions` shows their status.

**Popup: alerts never change what a habitual key does to a question** (reviews M1, H1). An
operator types "1 Enter 1 Enter", "1 g", "Enter Enter" without looking; with an alert in the
way, those keys could acknowledge it unread or, for a blocked agent, focus its pane and hand
the next key to its approval prompt (where the highlighted choice is usually "Yes"). So:

- Alerts are listed first (local, then remote, most severe first) but **unnumbered**: digits
  address question rows only, numbered exactly as before 0.8; alerts are reached with ↑/↓.
- The initial cursor is on the focused pane's question group, else at rest. The only question
  still opens directly; after answering, the popup closes when no question is left (open
  alerts keep it open only after an alert action).
- The `AlertView` has no numbered options and no Enter action: `d` acknowledges (dismisses a
  blocked alert, which holds until that prompt ends), `g` goes to the pane, Esc goes back.
- **`g` to a waiting agent must be deliberate:** for an alert (list row or view) `g` acts only
  `ALERT_GO_GRACE` (0.5 s) after the previous key of any kind (a g too: a held, auto-repeating or double-tapped g
  never passes) and the last view change; for a
  question, the popup asks herdr for the pane's live status first and applies the same rule
  when it is `blocked` (covers an agent alert or question whose agent has since hit a prompt).
- `d` on an alert row in the list acknowledges without a confirmation: nothing is lost. Closed alert rows
become inert placeholders like every other row.

**Remote.** `inbox export` carries `alerts` (open ones and those closed in the last hour,
≤200, whole on every pull; the change-feed cursor is for questions only). The mirror table
`remote_alerts` is replaced per pull, except that an alert with a queued `ack_alert` stays
acknowledged. Acknowledging enqueues `ack_alert` in `remote_outbox` with the alert's `akey`
(`sha256(db_id|alert|id|created_at|title)`); `inbox apply` checks `db_id` and `akey`, records the
`request_id` in the same transaction, and rejects a closed alert with its status. Alert ids and
question ids are separate namespaces: the outbox FIFO keys on `(is_alert, id)`.

## herdr surface

- **Notification** on each new question:
  `herdr notification show "Q12 · <tab label>" --body "<question>" --sound request`.
- **Pane token** `inbox_q` = `"?N"` (N open questions) or cleared, via
  `herdr pane report-metadata <pane> --source herdr-inbox --token inbox_q=...`,
  updated on every state change. Tokens do not survive a herdr restart, so the
  plugin's `[[startup]]` runs `inbox sync-tokens`.
- **herdr-radar sidebar (0.5.2, on demand).** herdr-radar owns the agent rows
  (a marker-fenced block in herdr's `config.toml`) and has no slot for other
  plugins' tokens; the long-term path is radar's proposed `extra_tokens`
  setting ([hhdebb/herdr-radar#57](https://github.com/hhdebb/herdr-radar/issues/57)).
  Until then `inbox radar-sidebar` / the `radar-sidebar` action (`radar.py`)
  adds `{ token = "$inbox_q", fg = <the row's $title_blocked fg>, bold = true }`
  after `$title_unknown` in every agent row holding radar's `$title_*` tokens
  (`rows` and every `rows_by_agent` entry). Only when the operator runs it (the
  operator chose this over automatic edits): never from `sync-tokens`, the
  startup command or the popup. Safety: edits only between radar's sidebar
  markers (everything else byte for byte: raw bytes in and out, CRLF kept);
  the file must parse before and after; refuses a block holding `[[…]]` tables
  or multi-line strings (not walked); never a row past herdr's 16-token limit
  (radar#40 — one bad row makes herdr reject the whole file), counting every
  top-level cell (inline tables, bare `"$x"`, bare built-ins like
  `"state_icon"`); atomic write (temp file + `os.replace`, into a symlink's
  target so the link stays) with the original bytes as `config.toml.inbox-bak`,
  skipped if the file changed while editing; `herdr server reload-config` only
  after a change; steps aside once radar's own plugin config has an
  `extra_tokens` entry naming `$inbox_q`; `--remove` takes our cells out and is
  never blocked by that. Radar rewrites the block on its configure action; the popup does
  a read-only check in a worker and shows one hint line. Test fixtures are
  radar's own output (`tests/fixtures/radar/generate.js` runs its
  `sidebarBlock` for light/dark, glyph variants and `rows_by_agent` vendors).
- **Tab label prefix** `❓N ` (herdr has no per-tab tokens): on every change the
  pane's current tab (`pane list`) is re-read with `tab get`; the base label is
  the current label with our marks stripped, repeatedly (never stored, so an
  operator rename in the meantime is adopted), and `tab rename` runs only when
  the label differs from `❓<open count in the tab> <base>` (or `<base>` at 0).
  - Each tab the inbox decorates is recorded with every mark applied to it
    (`tab_decor`, cleared once the tab is restored); only those marks, plus the
    default `❓`, are stripped, and repeatedly. Changing the mark can never
    stack prefixes, and an operator label such as `Q4 roadmap` on a tab we
    never decorated is never touched.
  - The setting has one source that herdr-side and Claude-spawned processes
    both read: `tab_prefix` / `prefix_unnamed_tabs` in `config.toml` in the
    plugin config dir (`$HERDR_PLUGIN_CONFIG_DIR`, else
    `herdr plugin config-dir leavemyyard.herdr-inbox`), re-read on each use.
  - Count → `tab get` → `tab rename` runs under a cross-process `flock` on
    `inbox.db.markers.lock` (10 s, then the update is skipped and the next
    change or sync fixes it), with the counts read inside it: concurrent
    processes cannot leave a stale count. The SQLite write lock is never held
    across a herdr call, so a slow or wedged herdr cannot block questions,
    drafts or answers. `sync-tokens` takes the lock per tab; pane tokens are
    updated outside any lock (per pane, idempotent). MCP tools retry on "database
    is locked" with backoff (3 s busy timeout per attempt) and then return a
    "busy, call again" result; the popup shows a notice instead of exiting. A
    marker failure (token, tab label, lock) is logged and never fails the ask or
    answer that triggered it, so a retry never re-files a question.
  - Tabs labelled by position (all digits) are skipped by default: a rename
    would freeze the number.
  - `sync-tokens` reconciles every tab (`workspace list` → `tab list
    --workspace`); `sync-tokens --remove-prefixes` strips them all (before
    uninstalling).
  - Known limitation: herdr has no compare-and-set rename, so an operator
    rename landing in the few milliseconds between our `tab get` and
    `tab rename` is overwritten (the base it had is kept).
  - Questions store the base label.
- **Popup** `inbox` (placement `popup`, 85% × 80%) running `inbox tui`, plus an
  `open` action; the operator binds `prefix+i` to it in their config.

`herdr-plugin.toml` lives at the repo root, id `leavemyyard.herdr-inbox`,
`min_herdr_version = "0.9.0"`, platforms linux and macos. Actions and startup run from the
plugin dir as `sh scripts/launch cli ...` ("The switch to Rust"); the popup command is
`uv run` and resolves the project from `$HERDR_PLUGIN_ROOT`, since a pane's cwd is not
documented to be the plugin dir.

## Questions, groups and drafts (v0.2)

- `ask_operator` mirrors AskUserQuestion where it helps: `options` are strings
  or `{label, description}` (≤ 9), `header` is a ≤ 12-char chip,
  `multi_select` allows several picks. `questions` (≤ 4, AskUserQuestion's
  limit) files related questions in one call: each item is deduped on its own
  and gets its own Q id; the new ones share a `group_id` (the first one's id).
  A single question is a group of one; its receipt keeps the old shape.
- Options may carry a `preview` (monospace text shown beside the list).
  `questions.options` keeps plain label strings (a 0.1.x popup `escape()`s
  them); the full objects are in `question_ext.options_json`.
- When it is the only open question, an answer is sent at once. Otherwise it is
  a draft (`draft_json`: choices, notes per choice, free text) until Submit on
  the popup's Submit tab, which answers only drafted questions:
  `answer` is the one-line text (`Postgres (note: …)`, picks joined by `, `),
  `answer_json` the structure. `inbox answer` is draft + submit in one step.
- Delivery is batched per pane: one `[inbox]` message per pane with all its
  submitted answers, subject to the same session check, retry focus/blocked
  guard and retry cap as before. A batch over herdr's 4000-char argument cap is
  split into several messages, never truncated; a single answer too long for
  any message is sent as a reference ("call check_answers") and stays
  unacknowledged. Picks containing `,`, `"`, parentheses or `·` are quoted.
- The retry also picks up answered rows that were never attempted (the
  answering process died in between) once they are 60 s old.
- **Upgrade safety**: the 0.2 fields (`header`, `multi_select`, `answer_json`,
  `group_id`, drafts) live in a side table `question_ext`, read through the
  `questions_v<N>` view (versioned; older views are never dropped, because processes of the previous release keep querying theirs until their sessions restart). The `questions` table keeps exactly the 0.1.x columns,
  because 0.1.x builds its `Question` from `SELECT *`: sessions still running
  0.1.x keep working against a database 0.2 has opened. `from_row` now ignores
  columns it does not know, so later versions can add columns safely.

## TUI

A **group** is one `ask_operator` call (1–4 questions). The popup works per
group: it lists groups, and inside a group shows that group's questions as
tabs with its own Submit tab.

- **Opening.** Exactly one open group (and no ⚠ entry): straight into that
  group; Esc (or Cancel on its Submit tab) closes the popup. Otherwise the
  **group list**; nothing open: "No open questions" (any key closes; arrivals
  are announced as "N new question groups — press Tab/→ to view").
- **Group names (0.5).** `ask_operator(title=…)` names the whole call (≤60
  chars, sanitised like everything else; strongly requested when asking several
  questions). Stored once per group in the side table `question_groups`
  (joined into the read view as `group_title`; `questions` keeps the 0.1.x
  column set). Older read views stay in place for 0.4 processes. Untitled calls (older sessions, single questions) fall back to
  the first question's header, else its first line (`service.group_name`).
- **Group list**, under a title row ("Open questions · 3 groups · 1 not
  delivered"), rendered like Claude Code's option list (multiline rows):
  `❯ 1. Worker rollout settings · 4 questions · 1 drafted · 4m`, with a dim
  second line `<tab label> · <asked_by> · <header chips>`. Inside a group the
  name sits above the tabs (a lone untitled question shows its header chip
  instead). ⚠ undelivered
  answers are their own entries (`⚠ Q12 not delivered · <tab> · <error>`,
  question → answer), opening a Retry / Stop-showing view. Order: groups from
  the focused pane first, then oldest first; ⚠ entries after them. ↑/↓/j/k move,
  1–9 jump, Enter opens, `d` dismisses the whole group (confirm with `y`), `g`
  goes to its agent's pane, Esc closes. The focused pane comes from
  `HERDR_PLUGIN_CONTEXT_JSON.focused_pane_id`, then `INBOX_FOCUS_PANE` (set by
  `inbox open`), then `pane list`.
- **Inside a group**: tabs only for that group's open questions (a dim
  `│ <tab label>` first) plus its Submit tab. A lone question sends on Enter —
  only ever after the operator opened it (or the popup opened straight into
  it). Several: answering drafts (persisted) and moves to the next tab; Submit
  ("Review your answers", "You have not answered all questions" when some are
  blank, "Ready to submit your answers?" → Submit answers / Cancel) sends that
  group's answered questions, batched per pane; unanswered ones stay open.
  After a send, back to the list at once (the cursor stays on that group; a
  group sent in full is an inert "sending…" row); the popup closes once the
  last send has finished with nothing left. Esc goes back to the list without
  sending. `d` dismisses the current question (confirm with `y`), `g` goes to
  the agent.
- **Question view** (unchanged): header chip, question in bold, numbered
  options with a `❯` cursor, description dimmed, "Notes:" under an option, then
  "Type something." (Claude Code's Other: the answer in single-select, added to
  the picks in multi-select) and, in single-select, "Chat about this" (focuses
  the asking agent's pane; the question stays open). Multi-select ends with a
  Submit/Next row. Previews sit to the right ("No preview available").
- **Colours follow Claude Code's theme roles** (read from the 2.1.299 bundle):
  `suggestion` for the `❯` pointer, the focused option/row and "Notes:";
  `success` for chosen answers (Claude Code's `figures.tick` ✔ after a picked
  option and on tabs, `[✔]` multi-select boxes, the
  Review list's `→ answer`, "N drafted"); `warning` only for warnings (⚠ not
  delivered, "You have not answered all questions", closed placeholders, the
  dismiss confirmation). Dark and light values are Claude Code's own
  (`CC_COLORS`).
- **No background event changes what the next key does.**
  - List rows: arrivals are appended at the end, so the cursor's target and
    every digit keep naming the same rows; a row whose group ended stays in
    place as an inert "✕ … withdrawn/answered/dismissed" placeholder (Enter,
    digits to it, `g`, `d` do nothing) until the operator moves the cursor.
    The list cursor is a target (an entry id), never an index; if its entry is
    gone when the list reappears it rests on nothing. The list does not wrap
    around (↓ on the last row stays put), so an arrival is never where a
    wrapping key lands, and a row that arrived in the background ignores Enter
    and digits for 1 s (`ROW_ARM_SECONDS`; an arrow may move onto it).
  - Nothing is ever added to an open group. A question that closes while
    shown becomes an inert "Q<n> was closed" placeholder tab, dropped once the
    operator switches tabs; other tabs coming and going never rebuild the
    current view (typed text, picks, notes survive). The Submit tab's cursor is
    a target (`("item", qid)` / `"submit"` / `"cancel"`) with an inert rest.
  - Every view (list, question, Submit, ⚠) ignores Enter and digits for 0.4 s
    after it appears, however it was reached; for 0.5 s after a view change
    the operator did not cause, every key is dropped.
  - The send mode (a lone question sends on Enter) is fixed when the group is
    opened.
  - The 0.3 `+N new` marker is gone: its job — keep arrivals out of the tab
    cycle — is done by the list itself, since arrivals are list rows and never
    tabs.
- Every delivery first claims the row with a compare-and-set
  (`delivery_error = 'sending:<time>:<token>'`, taken over after 60 s if its
  process died) before writing any outcome; outcomes are written only while the
  claim is still ours, a retry that backs off gives the claim back, and a claim
  is refused once the agent fetched the answer with `check_answers`. Stranded
  claims and never-claimed answers show as ⚠ entries after 60 s.
- The highlighted row is always scrolled into view. Sends run in a background
  worker; closing the popup waits for an in-flight send.

## Agent onboarding

Every Claude Code session learns the inbox by default, without a hand-edited
CLAUDE.md, the way the superpowers plugin does it: the repo is also a Claude
Code plugin.

- `.claude-plugin/plugin.json` declares the plugin `herdr-inbox` and bundles
  the MCP server inline (`uv run --project ${CLAUDE_PLUGIN_ROOT} inbox mcp`).
  Inline rather than a root `.mcp.json`, because a root `.mcp.json` is also
  Claude Code's project-scope MCP file for anyone working in this repo.
- From a GitHub marketplace, Claude Code installs the plugin as a copy (a directory marketplace reads
  its folder instead) in
  `~/.claude/plugins/cache/herdr-inbox/herdr-inbox/<version>/`, git-ignored
  files included, and a copied `.venv` has no interpreter. The MCP server
  therefore runs `uv run --frozen --no-dev --project ${CLAUDE_PLUGIN_ROOT}` with
  `UV_PROJECT_ENVIRONMENT=${CLAUDE_PLUGIN_DATA}/venv-<version>` (the server's
  `env`), so the environment lives in the plugin's persistent data dir and the
  copy is only read. One venv **per version** (0.5.3): the data dir is kept
  across updates while sessions started earlier keep the old root, so two
  versions sharing one venv would re-sync it under each other.
  `tests/test_plugin_copy.py` builds such a copy (broken `.venv` included) and
  runs the commands exactly as the manifests declare them.
- **Hooks never exit non-zero and never run uv (0.5.3).** Claude Code gives exit
  code 2 a meaning of its own. For SessionStart and SubagentStart it cannot
  block, but the run is a hook error: a "hook error" notice is shown, Claude
  doesn't see it, and the hook's `additionalContext` (the inbox rules) is lost.
  Other non-zero codes are non-blocking errors too. `uv run` exits 2 on its own
  failures: in a sibling plugin's review, 9 of 48 concurrent runs did so with two
  versions sharing one venv. The hooks are therefore exec-form
  `sh -c 'sh "$1" "$2" "$3" 2>/dev/null; exit 0' herdr-inbox-hook
  ${CLAUDE_PLUGIN_ROOT}/hooks/run-hook.sh ${CLAUDE_PLUGIN_ROOT}/hooks/run.py <event>`,
  and `run-hook.sh` runs `python3 -I run.py <event>` (see the next point). `hooks/run.py` imports the
  package from `src/`; the hook's import chain is stdlib only. `-I` keeps out
  user site, PYTHONPATH and the cwd. Only a python3 older than 3.11 hands over to
  `uv run` (with the version's venv), forwarding output only on success.
  `tests/test_hook_launch.py` covers a fake failing `uv`, a failing `python3`,
  bad arguments, the old-Python fallback and two versions' hooks running
  concurrently. The fallback runs uv in its own process group and kills the
  whole group on timeout, so a grandchild holding stdout cannot outlive it.
- **The interpreter is resolved once (P0b).** `python3` is often a version
  manager's shim: pyenv's is a bash script that cost 60-75 ms on every
  PostToolBatch and Stop here. `hooks/run-hook.sh` asks `python3` once for
  `sys.executable`, caches it in `${CLAUDE_PLUGIN_DATA}/python-interpreter` and
  runs it directly afterwards (one file read on the hot path). Only a 3.11+
  interpreter is cached: pyenv chooses per directory, and a project pinned to an
  older Python must not send every later session to the uv fallback. A cached
  path that is not absolute, not named `python*`, or no longer an executable
  file is re-resolved, so an uninstalled interpreter heals itself. No data dir,
  an unwritable one, or a broken `python3` all end in plain `python3 -I run.py`.
  The resolution reads no stdin and prints nothing; run.py's exit status passes
  through (`exec`), so rewake's 3 still maps to 2. `tests/test_hook_interp.py`.
- **The rules come out first.** The SessionStart hook builds its context and
  prints it before anything that writes. The compact/resume pending-question
  lookup is a read-only connection with a 0.2 s timeout; if it fails, the hook
  prints the rules alone. Recording the transcript path comes after the output,
  in its own `try` with a 0.5 s timeout. It is an optimisation: verification
  falls back to the projects-dir glob. With the DB exclusively locked, the rules
  still print in ~0.2 s plus interpreter start.
- **What a per-version venv does not cover.** A plugin installed from a
  local-path marketplace (as here) is loaded in place and not pinned by
  `version`, so `${CLAUDE_PLUGIN_ROOT}` is the live checkout. A `git pull`
  changes the source under MCP servers that are already running, and a module
  they import lazily (e.g. `transcript`) loads the new code into an old process.
  Restart Claude sessions after pulling.
- **Old venvs are cleaned up.** The first thing `inbox mcp` does, before any
  heavy import, is take a shared `flock` on `<its venv>/.inbox-in-use`. It holds
  that lock for its lifetime and refreshes the file's mtime. If the venv is
  already gone by then, the server exits rather than run from a deleted tree.
  Claude Code does **not** restart a stdio MCP server that exits: per its MCP
  docs, only remote servers are reconnected automatically. The inbox tools then
  stay unavailable in that session until the operator reconnects the server
  (`/mcp` → Reconnect, after which uv rebuilds the venv) or starts a new
  session, and the stderr line says so. The race needs an old-version server
  starting at the same moment as a newer one's cleanup, against a venv whose
  lock file has been untouched for an hour.
  On start, a background thread (`venvs.py`) then removes a direct child of
  `${CLAUDE_PLUGIN_DATA}` named `venv-<numeric v>` only when all of these hold:
  - v is older than the running version;
  - neither the dir nor its lock file has changed for an hour;
  - the thread can take an exclusive non-blocking flock on the lock file.

  Removal first renames the venv to a unique `.removing-…` name, so concurrent
  cleanups can't both act, and then deletes it. Leftover `.removing-*` dirs
  older than an hour are swept. Venvs without a lock file (the pre-0.5.3 shared
  `venv`, and any from a version older than the lock) are never removed
  automatically, because an mtime says nothing about use; `inbox clean-venvs`
  removes them on request. The kernel answers "in use", so path spelling and
  `ps` don't matter. One assumption remains: a filesystem that only pretends
  to support flock (some FUSE mounts) would defeat it, whereas one that rejects
  flock fails safe.
- `.claude-plugin/marketplace.json` is a local single-plugin marketplace
  (`source: "./"`): `claude plugin marketplace add <repo>` +
  `claude plugin install herdr-inbox@herdr-inbox`.
- `hooks/hooks.json`:
  - `SessionStart`, matcher `startup|resume|clear|compact|fork`, runs
    `inbox hook session-start`, which prints
    `{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": …}}`.
    The text is short (under 250 words; it lands in every session): use
    `ask_operator` for anything you would otherwise ask in chat while you can
    keep working; ask once; never restate it; answers arrive as
    `[inbox] Q<n> answered`; after compaction/resume call `list_my_questions`
    first; blocking/destructive confirmations keep the normal flow; subagents'
    questions come back to it, to answer or to ask the operator in its own words;
    details in the skill. On `compact` and
    `resume` it appends the session's pending questions (`Q12 (open): …`, and
    answered-but-unseen ones), matched by session id only: `--resume` keeps
    the session id (checked with a real `claude -p --resume` run).
  - `SubagentStart` runs `inbox hook subagent-start`: one paragraph for
    subagents. Since 2026-12-08 it says the inbox is for top-level sessions
    only: ask the parent agent (in the report or with SendMessage), keep
    working, and answer or escalate what its own subagents ask. Deep
    subagents' questions were full of their own jargon and overloaded the
    operator; a parent usually knows the answer, and when it does not it can
    put the question in the operator's terms. The hooks reference documents
    `additionalContext` for SubagentStart. It does not say SessionStart fires
    for subagents, and the sub-agents page says a subagent starts with a fresh
    context (own prompt, CLAUDE.md, git status), so SessionStart context is not
    assumed to reach them.
  - `PreToolUse`, matcher `mcp__.*herdr-inbox__(ask|alert)_operator` (the
    plugin's server is `plugin_herdr-inbox_herdr-inbox`, a plain one
    `herdr-inbox`), runs `inbox hook pre-tool-use`: the backstop. A payload
    with a truthy `agent_id` whose `tool_name` is one of the two tools (checked
    again in the hook) gets `permissionDecision: "deny"` with the escalation
    rule as `permissionDecisionReason`; anything else prints nothing, so a
    top-level session's call goes ahead. It fails open like every hook. It
    runs before the other hooks' seat gate (herdr pane, proved terminal,
    nested Claude): the payload alone decides, so a subagent gets the same
    answer wherever it runs, and a top-level call costs no `hc` proof. No
    contract change: a binary of the same contract without this event prints
    nothing for it (the call goes ahead), and a binary with it under an older
    hooks.json is never asked.
  - The transition: the rules text comes from whichever binary `scripts/launch`
    picks, not from the plugin. Until the release binary carrying this change
    is installed, a contract-2 binary from before it still injects the old
    SubagentStart rules ("call `ask_operator` once…") and ignores
    `pre-tool-use`, so subagents may still be told to use the inbox and nothing
    refuses them. Accepted rather than a contract bump (which would run Python
    until a matching release exists).
  - The manual install (`docs/agent-instructions.md`) has no hooks: its
    CLAUDE.md block is the only thing that keeps subagents out of the inbox.
  - Both are fast (no mcp/textual import; ~40 ms through `uv run`) and never
    fail the session: any error means exit 0 with no output. Outside herdr
    they print nothing.
- `skills/operator-questions/SKILL.md` holds the fuller guidance (phrasing a
  self-contained question, options, `asked_by`, withdrawing); the hook text
  points to it as `herdr-inbox:operator-questions`.

`docs/agent-instructions.md` keeps the equivalent CLAUDE.md snippet for the
manual route (`claude mcp add` without the plugin).

## Rust port decisions (operator, 2026-11-05)

- **`check_answers` keeps Python's behaviour.** It returns an answer whose delivery is in flight
  and leaves that claim in place, and a claim refuses an answer the agent already fetched. A
  claimed answer is not refused here. The typing that holds the claim may still land the
  answer, so an in-flight answer can reach the agent twice, rather than not at all.
- **`verify <job>` is ported before the popup switch (P6-E), not as part of P5-I.** Until then the Rust
  popup's own-pane sends use Python's fallback for a check that cannot start: the claim goes
  stale and the worker looks at the transcript before it types anything again. The switch of
  the worker, MCP and CLI (P5-I) does not need it: the Python popup starts its check as
  `python -m herdr_inbox.cli verify`, not through the manifest. Three ledger rows wait for it, in
  phase P6: `test_m1_inbox_verify_records_the_outcome_with_the_claim`,
  `test_a_failing_verify_spawn_does_not_break_the_send`, and `test_the_cli_never_migrates`, whose
  loop over the CLI's commands includes `verify`.

## Out of scope for the PoC

Subagent attribution (planned: a `PreToolUse` hook on `ask_operator` that reads
the hook payload's `agent_id`), zoetrope node highlighting, blocking questions,
remote/mobile answering, multi-machine sync.
