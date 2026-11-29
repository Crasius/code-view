//! Claude Code's requests in a Read only session: each is answered at once under its own id.

use serde_json::json;

use super::Asks;

#[test]
fn permission_requests_are_denied() {
    let mut asks = Asks;
    let ask = json!({"type": "control_request", "request_id": "r7", "request": {"subtype": "can_use_tool", "tool_name": "Write"}});
    let replies = asks.read(&ask).expect("a request is answered").send;
    assert_eq!(replies[0]["response"]["request_id"], "r7");
    assert_eq!(replies[0]["response"]["response"]["behavior"], "deny");
}

#[test]
fn a_line_that_is_no_request_is_left_to_the_stream() {
    let mut asks = Asks;
    let text = json!({"type": "assistant", "message": {"id": "m1", "content": []}});
    assert!(asks.read(&text).is_none());
}
