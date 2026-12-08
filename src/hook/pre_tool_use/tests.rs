use super::*;

fn payload(raw: &str) -> Payload {
    Payload::parse(raw).unwrap()
}

#[test]
fn a_subagents_inbox_call_is_denied_with_the_escalation_rule() {
    for tool in [
        "mcp__plugin_herdr-inbox_herdr-inbox__ask_operator",
        "mcp__plugin_herdr-inbox_herdr-inbox__alert_operator",
        "mcp__herdr-inbox__ask_operator",
        "mcp__herdr-inbox__alert_operator",
    ] {
        let raw = format!(r#"{{"agent_id":"a1","agent_type":"Explore","tool_name":"{tool}"}}"#);
        let out = decision(&payload(&raw)).expect(tool);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let hook = &v["hookSpecificOutput"];
        assert_eq!(hook["hookEventName"], "PreToolUse");
        assert_eq!(hook["permissionDecision"], "deny");
        assert_eq!(hook["permissionDecisionReason"], SUBAGENT_DENIED);
    }
    assert!(SUBAGENT_DENIED.contains("parent agent") && SUBAGENT_DENIED.contains("SendMessage"));
}

#[test]
fn a_top_level_call_and_every_other_tool_go_ahead() {
    for raw in [
        // top level: no agent_id, or a falsy one
        r#"{"tool_name":"mcp__plugin_herdr-inbox_herdr-inbox__ask_operator"}"#,
        r#"{"agent_id":"","tool_name":"mcp__herdr-inbox__ask_operator"}"#,
        r#"{"agent_id":null,"tool_name":"mcp__herdr-inbox__alert_operator"}"#,
        // a subagent's other tools, the inbox's own included
        r#"{"agent_id":"a1","tool_name":"mcp__plugin_herdr-inbox_herdr-inbox__check_answers"}"#,
        r#"{"agent_id":"a1","tool_name":"mcp__plugin_herdr-inbox_herdr-inbox__withdraw_question"}"#,
        r#"{"agent_id":"a1","tool_name":"mcp__other__ask_operator"}"#,
        r#"{"agent_id":"a1","tool_name":"ask_operator"}"#,
        r#"{"agent_id":"a1","tool_name":"Bash"}"#,
        r#"{"agent_id":"a1"}"#,
        r#"{"agent_id":"a1","tool_name":7}"#,
        "[]",
        "",
    ] {
        assert_eq!(decision(&payload(raw)), None, "{raw}");
    }
}
