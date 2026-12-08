//! The hook's stdout (Python `json.dumps` with its defaults: `", "` and
//! `": "` separators, every non-ASCII character escaped), byte for byte.

use crate::pyjson::string as json_string;

/// `{"hookSpecificOutput": {"hookEventName": …, "additionalContext": …}}`.
pub fn hook_output(event_name: &str, context: &str) -> String {
    format!(
        "{{\"hookSpecificOutput\": {{\"hookEventName\": {}, \"additionalContext\": {}}}}}",
        json_string(event_name),
        json_string(context)
    )
}

/// `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny",
/// "permissionDecisionReason": …}}`: the tool call is refused, and the agent reads `reason`.
pub fn deny_output(reason: &str) -> String {
    format!(
        "{{\"hookSpecificOutput\": {{\"hookEventName\": \"PreToolUse\", \"permissionDecision\": \"deny\", \"permissionDecisionReason\": {}}}}}",
        json_string(reason)
    )
}

#[cfg(test)]
mod tests;
