# Agent instructions (manual install only)

The Claude Code plugin injects these rules into every session through its SessionStart hook,
so you do not need this file when the plugin is installed. If you registered only the MCP
server (`claude mcp add ...`), paste the block below into your `CLAUDE.md`.

```markdown
## Questions for the operator

- Questions for the operator go through the `ask_operator` MCP tool (herdr-inbox), not chat,
  whenever you can keep working meanwhile. Make the question self-contained (the operator
  reads it without this chat) and put choices in `options`.
- Ask once. Never restate the question in chat and never call `ask_operator` again for it.
  Continue with work that does not depend on the answer.
- Answers arrive as `[inbox]` messages naming the Q ids (several answers can come in one
  message); act on them then.
- After compaction or resume, call `list_my_questions` before asking anything new;
  `check_answers` returns answers you may have missed. If you resolve a question yourself,
  call `withdraw_question`.
- Prefer `ask_operator` over AskUserQuestion: AskUserQuestion stops you at a prompt in your own
  pane, which the operator may not be watching.
- To flag something the operator should check or know (no answer needed), call
  `alert_operator(title, message, severity)` instead of writing it into chat; `withdraw_alert`
  if it resolves itself.
- Blocking or destructive confirmations still go through the normal flow: ask in chat and wait.
- Subagents never use the inbox (do not tell them to); their questions come to you. Answer
  them, or ask the operator yourself and relay the answer (SendMessage).
- If you are a subagent, do not call `ask_operator` or `alert_operator`: put your question in
  your report or send it to your parent agent with SendMessage, and keep working.
```

This route has no hooks: no SubagentStart rules and no PreToolUse hook refusing a subagent's
`ask_operator`. The block above is the only thing that keeps subagents out of the inbox.
