//! The inbox rules the SessionStart and SubagentStart hooks inject, and the
//! PreToolUse hook's refusal (Python `hook.SESSION_RULES`, `hook.SUBAGENT_RULES`,
//! `hook.SUBAGENT_DENIED`), word for word.

/// What every session starts with: how to use the inbox.
pub const SESSION_RULES: &str = r#"<herdr-inbox>
You have a non-blocking question inbox to the human operator: the `ask_operator` MCP tool (server herdr-inbox).
- Whenever you would ask the operator something in chat and can keep working meanwhile, call ask_operator instead. Make the question self-contained (the operator reads it without this chat). Like AskUserQuestion: choices in `options` (strings or `{label, description}`), a short `header`, `multi_select`, or up to 4 related questions at once via `questions` (then give the call a short `title`).
- Prefer it over AskUserQuestion, which stops you at a prompt the operator may not be watching.
- To flag something for the operator to check (no answer needed), call alert_operator instead of writing it in chat.
- Ask once. Never restate the question in chat and never call ask_operator again for it. Continue with work that does not depend on the answer.
- Answers arrive later as `[inbox]` messages naming the Q ids (several can come in one message); act on them then. If one seems overdue, call check_answers.
- After compaction or resume, call list_my_questions before asking anything new; check_answers returns answers you may have missed. If you resolve a question yourself, call withdraw_question.
- Blocking or destructive confirmations (anything you must not do without an explicit go) still go through the normal flow: ask in chat and wait.
- Subagents never use the inbox (do not tell them to); their questions come to you. Answer them, or ask the operator yourself and relay the answer (SendMessage).
Details: skill herdr-inbox:operator-questions.
</herdr-inbox>"#;

/// What a subagent starts with.
pub const SUBAGENT_RULES: &str = r#"<herdr-inbox>
The operator's inbox (ask_operator, alert_operator) is for top-level sessions only: do not call it. If you need a decision or information you cannot settle yourself, ask your parent agent: put the question in your report or final message (self-contained, with the options and your recommendation), or send it with SendMessage if you have it, and keep working on whatever does not depend on it. Something the operator should check goes to your parent the same way. If your own subagents bring you questions, answer them when you can; otherwise escalate them to your parent the same way, rephrased so your parent can decide.
</herdr-inbox>"#;

/// Why the PreToolUse hook refuses a subagent's `ask_operator` or `alert_operator`
/// (`permissionDecisionReason`): the backstop to [`SUBAGENT_RULES`].
pub const SUBAGENT_DENIED: &str = r#"herdr-inbox: you are a subagent, and the operator's inbox (ask_operator, alert_operator) is for top-level sessions only. Ask your parent agent instead: put the question in your report or final message (self-contained, with the options and your recommendation), or send it with SendMessage if you have it, and keep working on whatever does not depend on it. Something the operator should check goes to your parent the same way. If the question came from one of your own subagents, answer it yourself if you can; otherwise escalate it to your parent the same way, rephrased so your parent can decide."#;

/// The heading of a resumed or compacted session's open questions.
pub const PENDING_HEADING: &str = "\nYour questions already with the operator (do not ask them again; call check_answers for answers you have not seen):\n";

#[cfg(test)]
mod tests;
