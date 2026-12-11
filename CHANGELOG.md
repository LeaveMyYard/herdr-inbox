# Changelog

## Unreleased

- **Fix (core delivery): an answer reaches a herdr-app terminal that stays `working`**. A Claude Code
  session whose turn ended "✻ Waiting for 3 background agents to finish" reports `working` for as long
  as they run, has no hook to come, and takes typed input. Its answer sat at `busy: the agent is
  working` for hours: each pass stopped the busy grace's clock (`pending_since`), which then read as 0 s
  waited, so the grace never ran out. A working terminal's busy waits (the grace, the hook's wait, the
  wait for idle after a busy miss) now leave their clock running, and past the grace a working terminal
  is typed into as a pane is, with `hc send --if working`: a turn that ended or a dialog that came after
  the last look types nothing (`waiting: the terminal left working before the send`, no attempt). Until
  now a working terminal was sent `--if idle`, which refused. A terminal the decision saw at rest and
  that started a turn by the send is still sent `--if idle`. The grace and the strand rule share the
  clock: the grace counts from the first busy pass, or from when a terminal could not be read (it is
  typed `--if working` as soon as it reads `working` past that time), never from a refused send or
  `busy: the agent is error`. A bad read after a busy wait carries the grace's clock on, capped at the
  grace, so reads that fail now and then never hold the answer back, and it still strands only after
  about 5 minutes of its own; any other wait with no end in sight after a busy wait starts its clock
  afresh. A working terminal never strands. docs/DESIGN.md, "Core
  delivery".
- **Fix: a live hook holds a working session's answer only for the busy grace** (Python and Rust). A
  working session whose delivery hook fired in the last 10 minutes waited for that hook with no other
  bound, though a session waiting on background agents makes no tool call and ends no turn: the answer
  waited until the hook's stamp was 10 minutes old. The hook's wait now runs on the busy grace's clock
  (20 s from the first busy moment), then the answer is typed as any busy answer past the grace. An
  answer the hook carried in that time is never typed again: the hook claims before it sends, a
  hook-sent row is never claimed for typing, and typing looks in the transcript first. The decision
  table (`decisions.json`) is captured again for the new lookup. docs/DESIGN.md, "Hook delivery to busy
  Claude sessions".
## 0.11.0

- **Subagents ask their parent, not the operator**. The inbox is for top-level sessions only:
  deep subagents' questions were full of their own jargon, and their parent usually knows the
  answer or can ask in the operator's terms. The SubagentStart rules now tell a subagent to put its
  question in its report or send it with SendMessage and keep working, and to answer or escalate
  what its own subagents ask. The SessionStart rules tell the top-level session to answer
  subagents' questions or ask the operator in its own words, and no longer to pass ask_operator on.
  A new PreToolUse hook refuses `ask_operator` and `alert_operator` from any payload with an
  `agent_id`, with the same rule as the reason; top-level calls are untouched, and the hook fails
  open, and decides from the payload alone, before the herdr pane gate. The tools' descriptions,
  the operator-questions skill and the manual-install CLAUDE.md block say the same. Launcher
  contract unchanged (2): until the release binary carrying this change is installed, an older
  binary may still inject the old SubagentStart rules and does not refuse the call.
- **The app feed publishes recent answers** (feed `minor` 1). Beside its entries, `feed.json` now has
  `answered`: each question answered in the last 24 hours, newest first, at most 20 per asker, with the
  option labels picked and whether anything was typed, never the typed words. It is fitted after every
  entry, so it never crowds out an open question. `group` rows and these rows carry the `ask_operator`
  call's `tool_use_id` when Claude Code sent it, kept in `question_ext.tool_use_id` (schema revision 3).
  v1 readers are unaffected: no token changes and no entry is added.
- **The inbox overlay takes the mouse**. Its tabs, the Submit tab's answers, Submit answers and Cancel,
  the list's rows, an undelivered answer's choices and the left-out list are clickable, each as its key
  is, with the same arming, grace and refusals. The Submit tab sits apart at the right of the tab bar,
  solid once anything is answered or while it is open, with how many are answered; on it Submit answers is the primary button.
- **The herdr-app inbox overlay (B6)**. The `herdr-inbox` mod now shows the open groups, answers
  single and multi-select questions with notes, drafts and a Submit tab, shows ⚠ answers with
  Retry and Stop showing, acknowledges alerts and goes to the agent. Its model replays the popup's
  transition golden. Every verb carries the token of what was shown, a refused verb sends nothing
  again, and a feed that left rows out never reads as an empty inbox. A crashed uninstall no longer leaves an emptied subfolder.
- **Answers reach agents in a herdr-app terminal** (B3). One worker per machine, keyed on `herdr-core`
  and alive while the core is, delivers through the same claims as in a pane. The hooks and the
  rewake watcher carry the answer once the terminal is proved. Typing is `hc read` for the input box
  and `hc send --if idle` (plain at `done`, where Claude rests), never `--force`, so what the core refuses
  costs no attempt. A terminal
  counts by its foreground process and Claude Code's own record of it, never by its address, and a
  session two live processes run is served to neither. An answer follows a conversation resumed in
  another terminal, and one that no terminal can take shows as not delivered after 5 minutes. The
  receipt now promises an `[inbox]` message. docs/DESIGN.md, "Core delivery".
- **The herdr-app feed and verbs (B4)**. `herdr-inbox app-feed --ensure` starts one detached writer per
  app home, which publishes the inbox as a file for the mods, proves its start, backs off a writer that
  crashes, and leaves when the app does. `herdr-inbox app <verb> --json` answers, drafts, dismisses,
  retries, hides and acknowledges for a mod: the token check and the write are one transaction, a stale
  token changes nothing, and the verb's own process never types. It starts the same detached sender as
  the popup, on the question's own server, and says `held` when none can go. `tools/app_fixtures/` now holds the contract's generator and validator.
- **`ask_operator` and `alert_operator` work in a herdr-app terminal** (B2). The caller's
  `HC_TERMINAL_ID` is only a claim: the MCP server's own parent must be the only Claude above it, and
  that terminal's foreground process by `hc get`. A refused claim gets `unavailable` from every tool,
  unless herdr itself lists that Claude in the foreground of the pane it names. A session that another
  live process also runs is refused too, so two copies are never one owner. `hc` runs only when a
  core is already up, so a tool call never starts one.
- **Schema revision 2, the first Rust owns** (B2). Two side tables, `question_host` and
  `alert_host`, and `question_ext.retry_count`. All additive: Python stays at revision 1, reads a
  higher stamp as it always has, and never touches them. Going back to `engine` python needs nothing
  done to the database. docs/DESIGN.md, "Schema past the bridge".
- **The herdr-app mod scaffold (B5)**. `scripts/app-install` installs the `herdr-inbox` mod into an
  app home, upgrades it in place, and takes it out with no package at hand, leaving the home as it
  found it. It selects no layout and edits no key or setting. The mod finds the plugin again at
  each start and says the inbox is unavailable until the Rust `app` commands exist. `scripts/app-check`
  runs `herdr-app check` in a private home, and a new App workflow runs the Node tests.
- **The `engine` file and the launcher's CLI (P5-I)**. `engine` at the plugin root says which code
  runs, in one line. herdr's actions and startup now go through `scripts/launch cli`, which runs
  the binary for the commands it has and Python for the rest (`redeliver`, `clean-venvs`, `remote`,
  `verify`). A missing or unfit binary means Python, never a dead inbox. The launcher's contract is
  2. `scripts/install-bin.sh --build` makes a checkout's binary without a release.
- **`inbox apply` on a Rust remote delivers at once**: its detached sender was a stub.
- **A Rust worker or detached sender outlives the pane that started it**: both now lead a session
  of their own, as Python's do. Before, closing that pane ended them.
- **Fix (Rust worker): a database error part way through a pass no longer loses notifications**
  (#132). The blocked-agent scan, the outbox flush and expiry sweep and a remote pull now hand
  back what they committed alongside the error, so an alert or a settled outbox row is still
  notified. A failed pull's backoff counts from the failure, as in Python.
- **Fix (Rust worker): a panic in a tick no longer ends the worker** (#132). It ends that tick,
  which counts as failed. A worker that cannot start logs to `worker.log`, not over the popup.
- **Fix: concurrent migrating opens of a fresh database could fail with "database is locked"**.
  On a rollback-journal file the switch to WAL asks for the write lock while holding a read
  lock, and SQLite answers busy at once there instead of waiting out the busy timeout. The
  worker's and the popup's migration (Python and Rust) now retry the switch until their busy
  timeout has passed.
- **`INBOX_TRACE=<file>` in the Rust binary**. The worker, the MCP server, the CLI and the popup
  append the step timings Python's `trace.py` writes, every herdr call included. A few popup
  steps and the `key` and `thread` values differ (docs/DESIGN.md, Responsiveness).
- **Fix: a Claude draft holds an answer whatever agent kind herdr reports** (#96). The input box
  was read only for herdr's kind `claude`, so a renamed or misreported kind typed onto the
  operator's unsent text. It is now read for every kind; a recognised Claude Code draft holds
  the answer for any kind, and an unreadable box still holds only `claude` agents.
- **Fix: only the pane's own agent counts** (#97). herdr's `agent.get` target also matches agent
  names; a reply naming another pane is now "no agent in the pane" (delivery, the worker, the
  rewake watcher and the popup).
- **Recorded binaries are pruned** (#72). An install (herdr's build step) and the MCP launch's
  fetch keep the newest three recorded `herdr-inbox-<version>` binaries of each contract, in
  `$XDG_STATE_HOME/herdr-inbox/bin` and `$CLAUDE_PLUGIN_DATA/bin`, and remove older ones.
- **Fix: a Claude plugin cache copy no longer runs a copied `target/` build** (#74). The launcher
  runs `<root>/target/release/herdr-inbox` only in a git checkout.
- **Hardening of the worker handover** (#50, review of #75). A revision-wanted marker write waits at
  most 200 ms for its lock (a hook never hangs). `ensure()` starts at most one worker per revision
  every 5 s, so a newer worker that crashes at start can no longer cost one process and one
  `worker.log` entry per hook or tool call. The standby record carries its process's start time,
  and a heartbeat dated in the future does not count.
- **Fix: an older worker could keep a newer release "not ready"** (#50). Only the worker and the
  popup migrate the database, and `ensure()` starts nobody while a worker holds the lock. A
  worker of an older revision (its handover failed) kept it, so after a schema change the newer
  hooks delivered nothing and its MCP tools answered "unavailable" until the popup was opened.
  Now a newer worker stands by and the older one hands the lock over to it (never to nobody);
  the newer release's hooks, tools and CLI start that standby, and a Rust hook asks for it
  through a `revision-wanted` marker. Needed before the first `MIGRATION_REVISION` bump, in an
  earlier release than that bump.
- **Fix: a locked inbox DB held the session rules ~0.9 s on macOS** (#45). The hook's DB
  lookups (pending questions at SessionStart, and the delivery hook's liveness stamp and
  answer check) used sqlite's busy timeout, which adds up the sleeps it asked for, not the
  time they took. On macOS runners a 0.2 s timeout cost ~0.9 s. They now retry on a busy or
  locked DB until a 0.2 s wall-clock deadline.

## 0.10.6

Bridge release for the Rust rewrite (herdr-panorama `docs/plans/rust-rewrite.md`, P0b). The
inbox now follows the same session rules as herdr-panorama. Its database stamp, worker handover
and hooks are ready to be shared with a Rust worker.

- **Fix: answers went to an older conversation and were called delivered** (#53).
  - Live: Q9001–Q9006. herdr resumed a pane under an **older** session id, one that had
    continued into the asking session. The inbox typed the answers there. That agent did not
    have the asker's context and ignored them, and 0.10.5's reconcile marked them verified.
  - Answers now go only to the asking session or a session it continued into. They are
    verified only there.
  - A pane running an older session gets nothing typed, even with Send now. The popup shows
    it as ⚠ `older conversation: pane <pane> runs <old>, an older session than the asking
    <asker>; resume <asker> to deliver`, with one notification. It is retried, never "agent
    gone". When the asker runs again, in that pane or another, the answer is delivered there
    once.
  - The SessionStart hook records each resume and its pane (`<state dir>/starts/`), so a
    resumed older id is recognised before anything is typed. Without a marker (an older hook),
    the inbox types once; an answer that lands only in the older session is recorded as `older
    conversation: typed into <old> …`, never as delivered, and is never typed there again.
  - `inbox answer` run from an older session no longer counts as the asker's own answer.
- **Fix: question refs lose one `Q` before the number, not every leading `q`** (#57).
  `inbox open --question qnap:Q12` now finds the remote machine `qnap` (it looked for `nap`),
  and `QQ12` is refused instead of read as Q12 by `answer`, `dismiss`, `redeliver` and
  `deliver`.
- **Database stamp: an integer migration revision** (#48).
  - `PRAGMA user_version` is now `-2^31 + MIGRATION_REVISION` (revision 1). Before, it was a
    crc32 of the schema and the `_migrate` source, so any edit to `_migrate` re-migrated.
  - Every old stamp is non-negative, so it reads as "unknown" and is migrated forward once,
    idempotently. No column is added or dropped. A higher revision is never lowered or migrated
    again.
  - Only the delivery worker and the popup migrate; `Store()` no longer migrates by default.
    Hooks, MCP tools and CLI commands no longer take the write lock for schema work. On a stale
    stamp they check, read-only, that the whole schema exists (about 0.4 ms).
  - If the schema is not all there (a fresh install before the worker's first tick, or a newer
    schema needed):
    - hooks exit 0 and deliver nothing; the rewake watcher keeps waiting;
    - MCP tools start the worker and retry for about 3 s, then return
      `{"status": "unavailable"}` saying the inbox is being upgraded;
    - CLI commands start the worker and exit 1 with "run this again in a few seconds", except
      `sync-tokens` (herdr's startup command), which exits 0;
    - a remote's export/apply answers "not ready", and the pull backs off.
  - The worker migrates before it starts its remote thread.
  - Processes still running 0.10.5 code (MCP servers, hooks, `inbox answer`) keep
    re-stamping their crc32. The new worker's re-migration is a no-op, and new hooks and tools
    go ahead without writing. Nothing is lost.
- **Continuation rule (D6), the same as herdr-panorama's** (#47).
  - A `continued-in` record counts only in the main transcript, when it names a valid session
    id other than the file's own and is not `isSidechain`. Subagent transcripts never count.
  - Only a later `user` or `assistant` record (timestamp after the continued-in's) ends it.
    Bookkeeping records (`file-history-snapshot`, `last-prompt`, `cost-state`, any unknown
    type) no longer do. So a resumed old session (`claude --resume`) is live again at its
    first new prompt or reply, not at the first snapshot.
  - An undated continued-in takes the time of the last dated record before it.
  - A transcript that grew by more than 64 KiB since the last look is read on from where the
    last read stopped (up to 8 MiB), not only its last 64 KiB, so the mark survives a burst of
    bookkeeping.
- **One session-id validator** (#47): a canonical UUID in any case, used in lowercase. It
  replaces five separate checks.
  - Uppercase ids work: a continued-in naming one is followed, `inbox open --session` matches
    in any case, and follow/chain return the id in lowercase.
  - A non-UUID id never reaches the file system. The transcript search no longer globs for it;
    such a session is still found through the path its SessionStart hook recorded.
    `inbox open --session <non-UUID>` exits with the usage error. A hook payload whose
    `session_id` is not a UUID starts no rewake watcher.
- **`is_claude`, the same as herdr-panorama's** (#47): a process is Claude when it is named
  `claude`, or when it is node running `@anthropic-ai/claude-code/cli.js` (or `cli.mjs`).
  - Versioned installs (`~/.local/share/claude/versions/<v>`) and node installs are
    recognised: a nested `claude -p` under one is seen as nested, and a hook finds its owning
    Claude instead of falling back to the grandparent.
  - An `npx @anthropic-ai/claude-code` launcher no longer reads as a second Claude above the
    real one.
  - Cost: one `/proc/<pid>/cmdline` read per non-claude ancestor on Linux. On macOS a walk
    makes two `ps` calls in all instead of one or two per ancestor.
- **Worker handover can go to a Rust worker** (#49). On an update the worker first tries
  `<root>/target/release/herdr-inbox worker`, then `<root>/bin/herdr-inbox worker`.
  - The handover counts only once that worker holds the worker lock. A binary that exits
    without it falls back to the Python successor at once; one that has not taken it within
    5 s is killed, then Python starts.
  - Without a binary nothing changes. The current stub binary (#46) takes no lock, so Python
    takes over as before.
- **The worker finds herdr's current install, and exits with its server** (#49).
  - herdr's own install looks up its plugin root through `herdr plugin list` at every check,
    uncached, so a long-running worker sees an update that herdr 0.9.4+ installs into a new
    directory. A dev worktree or any other copy keeps its own checkout.
  - The worker exits after its herdr server has been gone (herdr's `server_not_running`) for
    10 s. Any other error keeps it running. Workers of dead herdr servers no longer loop on
    that error and fill `worker.log`. Cost: two herdr calls per 5 s tick.
- **Faster hooks** (#49). `hooks/run-hook.sh` caches the resolved Python interpreter in
  `$CLAUDE_PLUGIN_DATA/python-interpreter` and skips the pyenv shim: about 100 ms → 37 ms per
  hook on the dev machine.
  - The cached interpreter is used in every project, whatever pyenv would pick there. Only
    Python 3.11+ is cached; an older one, or an unwritable data dir, runs the resolved
    interpreter directly for that call. A cached path that is gone or invalid is resolved
    again. With no plugin data dir or a broken `python3`, the hook runs `python3` as before.
- Rust workspace skeleton, its CI workflows and a test ledger for the port (#46). The
  Python plugin does not use them. Tests: popup screen goldens (#52); the stdio MCP test no
  longer leaves two delivery workers running per suite run (#54).
- **Updating: restart the worker.** A running 0.10.5 worker keeps its code until it hands over
  or is stopped, and it hands over only when its own checkout is updated in place (a `git
  pull`). After `herdr plugin update` on herdr 0.9.4+, which installs into a new directory, it
  never sees the update. Stop it with `pkill -f 'inbox(\.cli)? worker'` (it runs as `python -m
  herdr_inbox.cli worker` or `uv run … inbox worker`); the next answer sent from the popup, or
  the next herdr start, starts the new one. The Claude Code side is a separate install: the new
  hooks (including the resume markers of #53) and MCP server reach Claude sessions only after
  `claude plugin marketplace update herdr-inbox` and `claude plugin update
  herdr-inbox@herdr-inbox`, and then only in sessions started afterwards. Until then sessions
  keep their old MCP server and hook command; both keep working.

## 0.10.5

- **Fix: answers that did arrive were shown as failed.** Live, 16 rows in the ⚠ pile; most had
  reached the agent. When herdr resumes an agent under its **older** session id, a typed answer
  lands in that older conversation's transcript. The inbox now watches it, so the answer
  verifies.
- On start, and then every few minutes, the inbox re-checks the failed pile:
  - an answer found in any transcript of the conversation (its continuations, and older
    sessions resumed since) counts as delivered;
  - one the agent was given another way counts as seen. Only two things count: the result of its
    own check_answers / list_my_questions call, or its own successful `inbox answer` run. Its
    own text never counts.
  - Seen answers never show an error.
- **Never twice:** before typing, including Send now, the inbox checks all those transcripts for
  our delivered text, so an answer that already arrived is not typed again.
- `inbox answer` run by the asking agent itself (or its subagent) types nothing and never shows as
  failed. The main thread still gets the answer from check_answers.
- A question asked from a pane that has since moved is filed under the pane it runs in now.
- **Answers for agents that are gone (your choice "Both"):** two or more show as one ⚠ row,
  `d` hides them all (check_answers still has them), and they leave the popup by themselves
  after 24 h.
- Tests can no longer reach a live herdr when run from inside a herdr pane.

## 0.10.4

- **Fix: an answer whose agent's pane moved was lost to "agent gone".**
  - Live: Q155, after `w9:p1` became `w9:p2`.
  - When the asking pane has no agent or another conversation, the inbox now finds the one
    pane that runs the asking conversation (continuations followed) and delivers there.
  - Answers marked gone in the last day are re-checked the same way. If no pane, or more than
    one, runs the conversation, nothing changes.

## 0.10.3

- **Fix: Claude Code session continuation.**
  - Claude Code can continue a conversation under a new session id in the same process: the
    old transcript ends with a `continued-in` record, and herdr may keep reporting the old id.
  - The inbox now follows that record. New questions are filed under the live session, and
    answers are typed and verified there; they are no longer refused as "conversation changed"
    or checked against the dead transcript.
  - Questions and alerts filed under the old id belong to the new session as well. They
    keep their filed id, so remote answers already on their way still apply.
  - Checks for an answer that already landed look in every transcript of the conversation,
    so nothing is delivered twice across the switch.
  - A continuation id is used only if it is a UUID: it becomes part of a file path.
  - The old session's background watcher ends, and the new one's is no longer ended by
    mistake.

## herdr-inbox-ui 0.2.0

- **herdr-inbox-ui 0.2.0: answers on every path, quieter, without `[inbox]`.** An answer is
  now a compact block, `✓ Operator answered Q12 — <question>` in green with the answer under
  it, instead of a bordered box. It is drawn for typed and pasted answers and for an idle
  session's asyncRewake wake (whose row Claude Code labels only "Stop hook feedback"; the mod
  pairs it with the wake's text, only when the row is first drawn within 5 s of the wake, else
  leaves it plain). A `PostToolBatch` hook delivery, which Claude Code does not
  draw at all, gets a dim transcript line; a `Stop` hook delivery, drawn by Claude Code itself,
  gets the toast. Every path toasts. The fixtures are captures from Claude Code 2.1.301, which
  also showed that a pasted answer's closing tag carries the paste id
  (`</pasted_content id=…>`); the answer no longer ends with it.

## 0.10.2

- If a Claude agent's input box stays unreadable for a minute, the inbox shows one
  notification saying so ("cannot read the agent's input box"), instead of only the generic
  "not delivered" after 5 minutes. A Claude Code UI change would cause this.
- A draft that starts with an empty line (Shift+Enter) is covered by a test.
- DESIGN: other agents' input boxes are not checked.

## 0.10.1

- **Fix: an answer could be typed onto your unsent text in a Claude agent's input box,
  submitted with it, and then delivered twice.**
  - Live 2026-10-16: a pre-0.9 session received Q124/Q125 appended to a draft; the check did
    not see the merged message, and Send now typed them again.
  - Now the inbox reads Claude Code's input box before typing. If it holds text, or can't be
    read, the answer waits ("the agent's input box holds unsent text"). This includes Send now,
    which also shows a notification.
  - A delivery that lands after other text in one message now counts as delivered, when our
    full message, or that question's exact answer line, follows. A mere `Q<n>` mention still
    does not.
  - Other agents are typed into as before.

## herdr-inbox-ui 0.1.0

- **New optional plugin `herdr-inbox-ui`** (`plugins/herdr-inbox-ui`, same marketplace:
  `claude plugin install herdr-inbox-ui@herdr-inbox`). A Claude Code mod (early-access mods API,
  2.1.301+) that draws `ask_operator` and `alert_operator` calls as cards (severity colours),
  the check/list/withdraw tools as one line (unfolding a folded run of inbox calls that asks or
  alerts), and `[inbox]` answers, single, batch or inside a
  `<pasted_content>` wrapper, as a green block with each Q id and answer; it toasts when an
  answer arrives. ctrl+o shows the raw text; what the model reads is unchanged. The core
  plugin does not depend on it. CI validates and tests it.

## 0.10.0

- **Idle Claude Code sessions are woken with their answers, without typing.** A `Stop` hook
  with `asyncRewake` arms one watcher per session at each turn end. When an answer for that
  session arrives and herdr shows the agent idle or done, the watcher claims the answer,
  records it and exits with the `[inbox] …` text. Claude Code then starts a turn with it.
- **One watcher per session:**
  - A newer watcher supersedes the older one.
  - A watcher exits with its Claude process, after about 12 h, or when the pane changes
    conversation. It checks that every 45 s even with nothing pending, so `/clear` and
    `/resume` leave no watcher behind. It never wakes a working or blocked agent, or a pane
    that herdr names no session for.
  - While alive it holds a per-session lock and stamps its own `watch_seen_at`. The delivery
    worker leaves an idle session to it only while both hold. Otherwise the worker types, as
    before. The working rule still reads only the PostToolBatch/Stop stamp, so a live watcher
    never holds a working session's answers.
  - Cost: one small background process per idle session (about 12 MB private memory), with a
    read-only database look every 2 s.
- The transcript matcher reads the woken `task-notification` record (captured on Claude Code
  2.1.301).
- Typing now remains only for other agents, pre-update sessions, sessions whose hooks stopped
  firing, and "Send now".
- **Consent:** Claude Code marks hook-delivered answers as automated notifications, not user
  input. Agents act on them, but may not take one as your go-ahead for something risky. Keep
  asking for those in chat (README, "Delivery").
- The delivery hook's once-a-minute liveness check now reads through a read-only connection,
  and opens a writable one only when the stamp is stale. `sessions.hook_delivery` is no longer
  written; the column stays, unused.
- **Restart Claude Code sessions** to pick up the new hook.

## 0.9.0

- **Answers reach a busy Claude Code session without typing.**
  - New `PostToolBatch` and `Stop` hooks hand a session its waiting answers as hook
    `additionalContext`, with the same `[inbox] Q7 answered — …` text. The answer lands at
    the agent's next tool batch, or at turn end, where Claude continues with it.
  - Claude Code records the context in the transcript as a `hook_additional_context`
    attachment. The delivery check reads those records, so the answer is acknowledged once it
    shows there.
  - If it does not show within 45 s, the answer goes back to pending. After two such misses
    it is typed as before.
  - Each answer is claimed (CAS) and recorded before the hook prints it, so the hook, typing
    and `check_answers` deliver it only once.
- The delivery worker no longer types into a **working** Claude session whose delivery hook
  fired in the last 10 minutes. It waits for the hook instead: no busy grace and no busy
  typing. A session whose hooks stop firing (plugin updated or disabled mid-session) falls
  back to 0.8's busy rules. Idle and done
  sessions, sessions started before this update, and other agents are typed into as before.
  "Send now" still types.
- **Cost:** a session with no waiting answer pays one read-only query per model step, plus
  a liveness write at most once a minute. The hook takes about 40 ms there, python start
  included.
- **Restart Claude Code sessions** to pick up the new hooks. Sessions already running keep
  0.8 delivery.

## 0.8.0

- **Alerts: "please check X" without a question.** A new MCP tool
  `alert_operator(title, message?, severity=info|warning|urgent, asked_by?)` returns at once
  with a receipt (`A7`). The alert raises one herdr notification, counts in the pane's ❓N badge
  and `$inbox_q` (so in the radar sidebar too), and heads the popup list (`⚑ A7 · urgent · …`,
  most severe first, unnumbered) until the operator acknowledges it with `d`; `g` goes to the
  agent. Alerts never change what habitual keys do to questions: digits still number only the
  questions, the cursor starts on the focused pane's question, the only question still opens
  directly, and an alert view has no Enter or digit action. Nothing is typed back into the agent's pane: `check_answers` reports
  acknowledged alerts once (`alerts_acknowledged`) and `list_my_questions` lists them. The
  agent can `withdraw_alert(id)`. The same title raised twice returns the open one.
- **Agents stuck at a prompt become alerts.** An agent herdr reports as `blocked` (it shows an
  approval, AskUserQuestion or plan prompt — herdr's "needs you") cannot call any tool, so it
  never asked. The delivery worker now checks `herdr agent list` every tick: an agent blocked
  for 15 s gets an automatic alert "`<tab>` is waiting for you" (`⏸`, one notification), and
  the alert clears itself once the status has changed for 10 s (two ticks), so a flickering
  detection does not re-notify. Only a deliberate `g` (0.5 s after any other key) goes to such
  a pane, also from a question whose agent herdr reports blocked. The inbox never types into
  such a pane.
- The delivery worker now stays alive while herdr reports any agent (it watches their blocked
  state); before, it exited after 10 idle minutes.
- Remote machines: alerts travel in `inbox export` (open ones, plus those closed in the last
  hour) and show here as `project1:A3`; acknowledging one goes through `inbox apply`
  (`ack_alert`) with a request id, like answers. An older remote sends no alerts and is left
  alone.
- The SessionStart rules and the operator-questions skill tell agents to use `alert_operator`
  for "please check X" and to prefer `ask_operator` over AskUserQuestion.
- **Fix: `[E2E TEST]`-style brackets vanished from the popup.** `rich.markup.escape` leaves a
  tag that starts with an upper-case letter alone and Textual's markup then swallowed it, so a
  question titled `[E2E TEST] …` showed without its prefix. Every `[` is escaped now.

## 0.7.0

- **Remote herdr machines** (docs/REMOTE.md).
  - Questions from agents on saved herdr SSH machines appear in this machine's popup as
    `project1:Q12`. You answer them here, and the remote's own inbox delivers them there.
  - This machine's delivery worker pulls each enabled machine every `remote_sync_seconds`
    (default 5) over key-only ssh. It runs the remote's own `inbox export` and sends your
    answers, dismissals and Send now through `inbox apply`, with request ids so retries are
    safe. All data travels as JSON on stdin and stdout.
  - Each new remote question raises a notification here.
  - Offline machines are shown, never wait on, and answers to them queue for up to 12 h.
  - Deep links accept `--question project1:Q12`.
- `inbox remote install|upgrade <machine> [--ref]` installs or upgrades both plugins on a remote
  over ssh.
- **Note:** after this update the delivery worker pulls every machine `herdr machine list` shows as
  enabled, every 5 s (machines in parallel, each call capped at 10 s). For a machine without the inbox
  installed, the pull fails quietly and backs off (5 s up to 60 s).

## 0.6.3

- **Fix: the popup and agents no longer wait for deliveries, tab labels or herdr.** The popup
  records an answer and hands delivery to a detached `inbox deliver`, then closes at once. On
  an isolated herdr, closing went from up to 15.4 s (an answer that does not land) to 82 ms.
  `ask_operator` runs tab-label updates and notifications in the background: with the label
  lock busy, a call went from 4 s to 17 ms. Tab-label lookups and "go to agent" left the UI
  thread.
- `INBOX_TRACE=<file>` logs step timings (herdr calls, popup handlers, tools, delivery).
- The first `ask_operator` calls on a new session no longer take up to ~1 s. A reopened database
  skips schema work (it is stamped), and tool calls leave the reconcile pass to the worker.
- Answers whose agent is gone are marked once, notified once and no longer polled. The popup
  labels them "agent closed — answer kept for check_answers", and `d` hides them. Pending
  answers say they are already answered and waiting to be delivered. Hiding an answer only
  takes it out of the popup; its delivery continues.
- Before every typing attempt, delivery checks the transcript (when known) for the answer, so a
  sender killed mid-verify can't cause a second copy.

## 0.6.2

- `inbox open … --no-hold` opens a deep-linked popup like a normal one: 0.4 s arming, then Enter
  works, with no Tab/→ hold. The caller decides, and passes it only when an explicit operator
  key or click opened the inbox (herdr-panorama's `a`, say). Without the flag the popup stays
  held as before.

## 0.6.1

- **Fix: answers to long-lived sessions could go undelivered with nobody retrying.** Retries
  used to live in the asking session's own MCP server, so a session started before an update
  kept old (or no) retry logic.
  - One herdr-side **delivery worker** (`inbox worker`, a singleton) now retries, verifies and
    applies the busy/idle policy for every pane. It starts with herdr, from the popup, the CLI
    and new MCP servers.
  - An answer an old server typed and called seen, but which never landed, is sent again.
- An answer typed while the agent is busy and not seen waits for the next idle moment. The
  popup shows it at once as ⚠ "not delivered — agent busy".
- The worker never types while Claude Code's background-agents panel has focus: text typed then
  never reaches the conversation (tested on a throwaway session).
- Answers still undelivered after 5 minutes, or out of tries, raise one herdr notification: the
  agent can fetch them with `check_answers`.

## 0.6.0

- **Deep links:** `inbox open --question Qn | --group G | --pane P | --session S` opens the popup
  straight on that question or group, so other plugins can link into the inbox (`herdr plugin list
  --json` gives `plugin_root` for `uv run --project`). The target is handed over as a one-shot
  request in the state dir (atomic, newest wins, honoured within 5 s). If it is gone, the popup
  shows the list with a notice. README: "Opening the inbox from another plugin".

## 0.5.4

- **Fix: answers to an agent that stays "working" were held indefinitely.** herdr reports
  `working` for as long as Claude Code waits on a background workflow (hours), but Claude Code
  accepts typed input then. A busy agent now gets its answer after a 20 s grace, and the
  transcript check (at most 2 tries) confirms it landed. An agent at a prompt or dialog
  (`blocked`) still waits, since typed text would be swallowed.
- The popup says why an answer waits and when it goes (`⏳ Q45 agent busy — will send in 15 s`,
  `waiting: agent is at a prompt/dialog`), and a pending answer offers **Send now**.

## 0.5.3

- **Hooks can no longer fail the session start.** The SessionStart and SubagentStart hooks went
  through `uv run`, which exits 2 when uv itself fails, e.g. two plugin versions sharing one
  venv right after an update. Claude Code then shows a hook error and drops the inbox rules from
  the session. The hooks now run stdlib-only with `python3 -I hooks/run.py`, behind an `sh`
  wrapper that always exits 0. A python3 older than 3.11 falls back to uv.
- The MCP server's venv is per version (`${CLAUDE_PLUGIN_DATA}/venv-<version>`), so sessions on
  the old and new versions never re-sync each other's environment.
  On start, the MCP server removes older versions' venvs that no server holds a lock on.
  `inbox clean-venvs` also removes venvs from before 0.5.3, which carry no lock; it runs only
  when asked.
- A busy or locked inbox DB no longer drops the session's inbox rules. The rules are printed
  first; the pending-question list (compact/resume) and the transcript record give up after a
  fraction of a second.

## 0.5.2

- **herdr-radar sidebar, on demand:** `inbox radar-sidebar` and the herdr action *Inbox: show ?N in
  herdr-radar's sidebar* add the `$inbox_q` cell to every agent row of herdr-radar's managed
  sidebar block (radar has no slot for other plugins' tokens yet; hhdebb/herdr-radar#57). It edits
  only inside radar's markers, never past herdr's 16-token row limit, only if the file parses
  before and after, atomically with a backup, and steps aside once radar carries `$inbox_q` in
  `extra_tokens`. `--remove` takes it out again. Nothing runs it automatically; the popup shows a
  one-line hint when radar's rows lack the token (`radar_sidebar_hint = false` hides it).

## 0.5.1

- **Fix: answers could be lost when the asking agent was busy.** `herdr agent prompt` succeeding
  only means the keys reached the pane; in live use answers typed while the agent was mid-turn
  never reached the conversation, yet were marked delivered and seen. Now:
  - an answer is typed only when herdr reports the agent `idle`/`done`; while it works the answer
    is *pending delivery* (shown as `⏳` in the popup) and the asking session's retry loop (every
    10 s) delivers it at the next idle;
  - a delivery counts only once the text shows up in the session's transcript (a `user` record
    with string or text-block content, including a collapsed long paste, or a queued
    `queue-operation`/`queued_command`) within 15 s; otherwise it is typed once more, then left
    as ⚠ in the popup and unseen for `check_answers` (never typed every tick);
  - "seen" means the agent fetched the answer (`check_answers`/`list_my_questions`) or the
    delivery was verified, never just "sent"; the receipt and the SessionStart text point to
    `check_answers` as the fallback.
- Recovery: answers marked seen without verification (from the last 7 days on upgrade, and
  continuously from older 0.4/0.5.0 servers still running) are checked against the session
  transcript; only the ones not found there become unseen, so `check_answers` returns them
  (at most twice per answer). `inbox redeliver <ids>` delivers answers again.
- The SessionStart hook records the session's transcript path for verification.
- The popup shows each asking tab's current name (resolved from herdr, ❓ prefix stripped, cached
  for 5 s) instead of the label captured at ask time, which for an unnamed tab was just its number.

## 0.5.0

- `ask_operator` takes a `title`: a short name for the whole call (≤60 chars), strongly
  requested when asking several questions. The group list shows it as each row's main line
  (`❯ 1. Worker rollout settings · 4 questions · 1 drafted · 4m`), with the tab label, `asked_by`
  and header chips on the dim second line; inside a group it sits above the tabs. Untitled calls
  fall back to the single question's header, else its first line.
- Stored per group in a new side table (`question_groups`); the `questions` table is unchanged.
- Read views are versioned and never dropped, so sessions still on 0.4 keep working against a
  database 0.5 has opened (until they restart).
- The group list scrolls to keep the cursor's row visible; an untitled single question's
  notification shows its header and its text.

## 0.4.0

- Submit is per group (one `ask_operator` call). With exactly one open group the popup opens
  straight into it; with several it opens on a group list styled like Claude Code's option list
  (`❯ 1. Billing API · planner · 3 questions · 4m`, headers on a second line), with ⚠ undelivered
  answers as their own entries. Inside a group: its tabs and its own Submit; Esc returns to the
  list. `d` on the list dismisses a whole group (`y` confirms).
- Colours follow Claude Code's theme roles: `suggestion` for the cursor and focus, `success` for
  chosen answers (Review list, ✓), `warning` only for warnings.
- All 0.3 safety rules carry over to the list: arrivals are appended without moving the cursor's
  target, ended rows are inert placeholders until the operator moves, every view arms 0.4 s after
  it appears. The `+N new` marker is gone (arrivals are list rows). The list never wraps around,
  and a row that just arrived ignores Enter and digits for 1 s.

## 0.3.0

- The popup opens straight into Claude-Code-style tabs, one per open question (no list screen).
  Questions from the focused pane come first; one open question sends on Enter, several are
  drafted and sent from a Submit tab.
- No background event changes what the next key does: the current view is never swapped for
  another question, arrivals wait behind a `+N new` marker, and views arm 0.4 s after they appear.
- `g` goes to the asking agent's pane; `d` dismisses one question after a `y` confirmation.
- Delivery claims on every path, so a popup retry and the MCP retry loop never both send.
- `herdr-plugin.toml` gains a `[[build]]` step and runs with `--frozen --no-dev`; MIT license;
  CI; README rewritten for public release.

## 0.2.1

- The highlighted option is always scrolled into view.
- Sends run in a background worker; closing the popup waits for an in-flight send.
- Marker (token / tab label / lock) failures never fail `ask_operator` or an answer.

## 0.2.0

- AskUserQuestion-style answering: `options` as strings or `{label, description, preview}`,
  `header`, `multi_select`, notes, and `questions` for up to 4 grouped questions with drafts.
- `❓N` tab-label prefix with one shared config file, recorded marks (never stacks), and
  `sync-tokens --remove-prefixes` for uninstalling.
- Batched delivery, one message per pane; 0.1.x-compatible database schema.

## 0.1.1

- The Claude plugin runs from its installed copy with the environment in `${CLAUDE_PLUGIN_DATA}`.

## 0.1.0

- Initial proof of concept: SQLite inbox, MCP server (`ask_operator`, `check_answers`,
  `list_my_questions`, `withdraw_question`), Textual popup, herdr plugin manifest, Claude Code plugin
  with SessionStart/SubagentStart hooks and the `operator-questions` skill.
