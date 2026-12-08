//! The PreToolUse hook (Python `hook.pre_tool_use`): the backstop to
//! [`SUBAGENT_RULES`](super::rules::SUBAGENT_RULES). Only a top-level session
//! uses the operator's inbox; a subagent's `ask_operator` or `alert_operator`
//! is refused with [`SUBAGENT_DENIED`], which tells it to ask its parent agent.
//!
//! hooks.json matches the two tools by name; the name is checked again here,
//! so a matcher that reads wider refuses nothing else. Anything else, a
//! top-level session's call included, gets no output: the call goes ahead.
//!
//! It runs before the other hooks' seat gate (herdr pane, proved terminal,
//! nested Claude): the payload alone decides, a subagent is told to ask its
//! parent wherever it runs, and a top-level call costs no `hc` proof.

use std::io::{Read, Write};

use super::output::deny_output;
use super::payload::Payload;
use super::rules::SUBAGENT_DENIED;

/// The inbox tools a subagent may not call, as the server names them.
const INBOX_TOOLS: [&str; 2] = ["ask_operator", "alert_operator"];

/// The herdr-inbox server's `ask_operator` or `alert_operator`, under any
/// server prefix that ends in `herdr-inbox`: `mcp__herdr-inbox__…` (a plain MCP
/// server) or `mcp__plugin_herdr-inbox_herdr-inbox__…` (the plugin's).
fn is_inbox_tool(name: &str) -> bool {
    let Some((server, tool)) = name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.rsplit_once("__"))
    else {
        return false;
    };
    server.ends_with("herdr-inbox") && INBOX_TOOLS.contains(&tool)
}

/// What the hook prints for `payload`: the deny for a subagent's inbox call,
/// otherwise nothing.
pub fn decision(payload: &Payload) -> Option<String> {
    let inbox = payload.tool_name.as_deref().is_some_and(is_inbox_tool);
    (payload.agent_id && inbox).then(|| deny_output(SUBAGENT_DENIED))
}

/// `herdr-inbox hook pre-tool-use`: reads the payload from stdin and prints
/// the deny, if any. Always 0: an unreadable payload lets the call go ahead.
pub fn main() -> i32 {
    let mut raw = String::new();
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        return 0;
    }
    if let Some(text) = Payload::parse(&raw).as_ref().and_then(decision) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}").and_then(|()| out.flush());
    }
    0
}

#[cfg(test)]
mod tests;
