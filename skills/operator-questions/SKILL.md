---
name: operator-questions
description: How to ask the human operator a question without blocking (ask_operator) or flag something for them to check (alert_operator), through herdr-inbox. Use when you need a decision, missing information or a preference from the operator and could keep working meanwhile, when you get an `[inbox]` answer message, after compaction or resume, or when a subagent brings you a question it cannot settle itself.
---

# Asking the operator through the inbox

The operator runs several agents at once. A question asked in chat is easy to miss, and a
question repeated every few turns is noise. The inbox gives each question one place: you file
it once with `ask_operator`, get a receipt (`Q12`), and keep working. The operator answers from
a popup; the answer arrives in your conversation as a message starting with
`[inbox] Q12 answered — …`. Answers the operator submits together arrive in one message:
`[inbox] answered — Q12 <question>: <answer> · Q13 <question>: <answer>`.

## When to use it

- Use it for anything you would otherwise ask the operator in chat **while you can keep
  working**: a choice between approaches, a missing value, a preference, a go/no-go on a
  later step.
- Do **not** use it for blocking or destructive confirmations (deleting data, deploying to
  production, force-pushing, spending money). Those still go through the normal flow: ask in
  chat and wait for an explicit go.
- If nothing useful can happen until the answer arrives, say so in chat once after filing the
  question, then stop instead of polling.

- Prefer `ask_operator` over AskUserQuestion even when you will wait: AskUserQuestion (and any
  approval prompt) stops you at a dialog in your own pane, where you cannot call any tool and the
  operator only sees "needs you" if they look. The inbox shows such a stuck pane as an
  automatic alert, but a question in the inbox is answered sooner.

## Alerts: "please check X"

When the operator should look at something but you do not need an answer ("the prod rollout
is paused at 50%, please check", "CI is red on main for an unrelated reason", "I found
credentials in the repo"), call `alert_operator(title, message, severity)` instead of writing
it into chat:

- `title`: one line naming the thing (≤120 chars); `message`: the detail and where to look.
- `severity`: `info`, `warning` (default) or `urgent`. Use `urgent` sparingly.
- It returns at once with a receipt (`A7`); keep working. The operator sees it in the inbox
  popup and as a notification, and acknowledges it there. Nothing is typed back into your
  pane: `check_answers` lists your acknowledged alerts (`alerts_acknowledged`), and
  `list_my_questions` shows their status.
- Raise one alert per issue; raising the same title again returns the open one. Call
  `withdraw_alert(id)` if it resolves itself.
- An alert is not a question: if you need a decision, use `ask_operator`.

## Writing the question

The operator reads it in a list next to questions from other agents, without your chat
history. Make it self-contained:

- Name the repo, PR, branch, file or environment it is about.
- State what you need decided and what you will do with each answer.
- Put discrete choices in `options`, like AskUserQuestion: plain strings or
  `{"label": "squash", "description": "one commit on main"}`. The operator picks with the
  arrow or number keys, can attach a note to a choice ("Postgres (note: keep the old schema)"),
  or type a free answer instead. Up to 9 options.
- `header` is a short chip above the question (max 12 chars, e.g. "Merge mode").
- An option may carry a `preview` (plain monospace text such as a code snippet or config
  diff); the operator sees it beside the options while that option is highlighted.
- `multi_select: true` when several options may be picked; the answer lists them.
- Several related questions? Pass `questions` (up to 4), each
  `{"question", "header", "options", "multi_select"}`, instead of `question`. Each gets its own
  Q id; the operator answers them in one view and usually submits them together.
- Give a call with several questions a `title`: a short name for the whole call (≤60
  chars), e.g. `"Worker rollout settings"`. The operator's inbox lists calls by this name
  next to calls from other agents. For a single question it is optional (its `header` or
  text stands in).
- Put long supporting detail (log excerpts, the tradeoff) in `context`, not in `question`.
- Set `asked_by` when the session plays one of several roles in the pane, e.g.
  `"reviewer PR 42"`, so the operator knows who is asking.

Good: `question="api#42: merge with a merge commit or squash? The branch carries history from #40."`,
`options=["merge commit", "squash"]`.

Bad: `question="Which one should I use?"`

## After asking

- Do not repeat the question in chat and do not call `ask_operator` again for it. A repeat
  only returns the existing receipt (`already_open`) and bumps a repeat counter the operator
  sees.
- Mention the receipt once if useful ("asked the operator as Q12"), then continue with work
  that does not depend on the answer.
- When an `[inbox]` message with your Q id arrives, act on that answer.
- If you work it out yourself first, call `withdraw_question(id, reason)` so it leaves the
  operator's inbox.

## After compaction, /clear or resume

Call `list_my_questions` before asking anything new: it lists your open and answered
questions. `check_answers` returns answers you have not seen yet (for example ones delivered
before a compaction) and marks them seen.

## Subagents

The inbox is for top-level sessions only. Subagents (any agent whose hooks carry an
`agent_id`: a subagent or a teammate) do not call `ask_operator` or `alert_operator`: their
start rules tell them to ask their parent agent instead, and a PreToolUse hook refuses the
call if they try. Questions climb the
agent tree, and only the top-level session asks the operator. Do not tell a subagent to use
`ask_operator`.

- A subagent's question reaches you in its report or as a message. Answer it yourself when you
  can: you usually know the context it lacks.
- When you are a subagent yourself and cannot answer, escalate it to your own parent the same
  way (report or SendMessage), rephrased so your parent can decide.
- When you are the top-level session and cannot answer, ask the operator through `ask_operator`
  in your own words: self-contained, in the operator's terms rather than the subagent's jargon,
  with the options and your recommendation. Keep working meanwhile.
- When the answer arrives, pass it back to the subagent (SendMessage) if it is still running,
  or act on it yourself.
