//! `herdr-inbox hook pre-tool-use`: a subagent's `ask_operator` or
//! `alert_operator` is refused with the escalation rule; a top-level session's
//! call, and anything unreadable, goes ahead (Python tests/test_hook.py
//! `test_pre_tool_use_*`).

use herdr_inbox::hook::rules::SUBAGENT_DENIED;
use serde_json::json;

use crate::run::World;

const ASK: &str = "mcp__plugin_herdr-inbox_herdr-inbox__ask_operator";
const ALERT: &str = "mcp__herdr-inbox__alert_operator";

#[test]
fn a_subagents_inbox_call_is_denied_with_the_escalation_rule() {
    let w = World::new();
    for tool in [ASK, ALERT] {
        let r = w.hook(
            "pre-tool-use",
            &w.payload(json!({"agent_id": "a1", "agent_type": "Explore", "tool_name": tool})),
        );
        assert_eq!(r.code, 0);
        assert!(r.stdout.ends_with('\n') && r.stdout.matches('\n').count() == 1);
        let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
        assert_eq!(
            v,
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": SUBAGENT_DENIED,
            }})
        );
    }
}

#[test]
fn a_top_level_call_or_a_bad_payload_goes_ahead_silently() {
    let w = World::new();
    let silent = |raw: &str, pane: Option<&str>| {
        let r = w.hook_in("pre-tool-use", raw, pane);
        assert_eq!((r.code, r.stdout.as_str()), (0, ""), "{raw}");
    };
    // the top-level session: no agent_id
    silent(&w.payload(json!({"tool_name": ASK})), Some("w1:p1"));
    // a subagent's other tools
    silent(
        &w.payload(json!({"agent_id": "a1", "tool_name": "mcp__plugin_herdr-inbox_herdr-inbox__check_answers"})),
        Some("w1:p1"),
    );
    // fail open: not JSON, not an object, empty
    for raw in ["{not json", "[]", ""] {
        silent(raw, Some("w1:p1"));
    }
    // outside a herdr pane a top-level call still goes ahead untouched
    silent(&w.payload(json!({"tool_name": ASK})), None);
}

#[test]
fn the_payload_alone_decides_outside_a_herdr_pane_too() {
    // before the seat gate: a subagent is sent to its parent wherever it runs
    let w = World::new();
    let r = w.hook_in(
        "pre-tool-use",
        &w.payload(json!({"agent_id": "a1", "tool_name": ALERT})),
        None,
    );
    assert_eq!(r.code, 0);
    let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
}
