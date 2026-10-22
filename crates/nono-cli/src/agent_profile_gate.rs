//! D-14 shared agent-profile predicate core (Phase 126.1).
//!
//! Path-included by BOTH the `nono` binary (`main.rs`) and the `nono-agentd`
//! daemon (`agent_daemon/mod.rs`) so the client and the server refuse agent
//! profiles through ONE implementation. Deliberately tiny and dependency-free
//! beyond `serde_json`: the daemon binary cannot see the `profile` module.

/// Does `policy_json`'s `profiles[name]` carry an `agent` block?
///
/// Fail-closed: an unparseable policy, or a `profiles` entry that is present
/// but not an object, counts as declaring an agent so the caller refuses.
pub(crate) fn policy_profile_declares_agent(policy_json: &str, name: &str) -> bool {
    let policy: serde_json::Value = match serde_json::from_str(policy_json) {
        Ok(v) => v,
        Err(_) => return true,
    };
    match policy.get("profiles").and_then(|p| p.get(name)) {
        None => false,
        Some(serde_json::Value::Object(map)) => map.contains_key("agent"),
        Some(_) => true,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn agent_launch_refuses_policy_profile_with_agent_block() {
        let json = r#"{"profiles":{"plain":{},"liam":{"agent":{"agent_id":"liam"}}}}"#;
        assert!(policy_profile_declares_agent(json, "liam"));
        assert!(!policy_profile_declares_agent(json, "plain"));
        assert!(!policy_profile_declares_agent(json, "absent"));
    }

    #[test]
    fn agent_launch_refuses_unparseable_or_malformed_policy() {
        assert!(policy_profile_declares_agent("not json", "x"));
        assert!(policy_profile_declares_agent(
            r#"{"profiles":{"x":3}}"#,
            "x"
        ));
    }
}
