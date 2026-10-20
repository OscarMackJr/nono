//! Shared replay-cache policy for the Unix and Windows supervisor dispatchers.
//!
//! The two dispatchers live behind a cfg-aliased `exec_strategy` module, so a
//! constant private to one of them cannot be shared. Keeping the cap and the
//! replay decision here (always compiled) makes both platforms bounded
//! identically and fail closed on overflow: a full cache DENIES new ids, it
//! never accepts them unchecked.

use std::collections::HashSet;

/// Maximum number of request ids remembered for replay detection.
pub(crate) const MAX_TRACKED_REQUEST_IDS: usize = 4096;

/// Denial text for a full cache.
///
/// Accepted ceiling (WR-05): the cache is never pruned. Request ids are chosen
/// by the sandboxed peer, not by the supervisor, so they are not unpredictable
/// and an evicted id could be re-presented by anyone holding a captured valid
/// request; time- or size-based eviction would therefore reopen exactly the
/// replay window this cache closes. The cache stays fail-closed: after
/// `MAX_TRACKED_REQUEST_IDS` accepted requests in one session every new id is
/// denied. Only requests that pass the session-token check are recorded
/// (Windows), so an unauthenticated peer cannot consume slots.
pub(crate) const CACHE_FULL_REASON: &str = "Request replay cache is full (session request limit of 4096 reached); refusing request. Replay protection cannot evict, so restart the session to continue";

/// Decide whether `id` may proceed, recording it when it may.
///
/// Returns `Err(reason)` for a replayed id or when the cache is full. A full
/// cache never inserts.
pub(crate) fn check_and_record(seen: &mut HashSet<String>, id: &str) -> Result<(), &'static str> {
    if seen.contains(id) {
        return Err("Duplicate request_id rejected (replay detected)");
    }
    if seen.len() >= MAX_TRACKED_REQUEST_IDS {
        return Err(CACHE_FULL_REASON);
    }
    seen.insert(id.to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfg_test_regions::scan_production;

    #[test]
    fn duplicate_denied() {
        let mut seen = HashSet::new();
        assert!(check_and_record(&mut seen, "a").is_ok());
        assert_eq!(
            check_and_record(&mut seen, "a"),
            Err("Duplicate request_id rejected (replay detected)")
        );
    }

    #[test]
    fn cap_denies_new_without_insert() {
        let mut seen = HashSet::new();
        for i in 0..MAX_TRACKED_REQUEST_IDS {
            assert!(check_and_record(&mut seen, &format!("id-{i}")).is_ok());
        }
        assert_eq!(seen.len(), MAX_TRACKED_REQUEST_IDS);
        assert_eq!(
            check_and_record(&mut seen, "brand-new"),
            Err(CACHE_FULL_REASON)
        );
        assert!(
            CACHE_FULL_REASON.contains("limit of 4096") && CACHE_FULL_REASON.contains("restart"),
            "the denial must say what the ceiling is and how to recover: {CACHE_FULL_REASON}"
        );
        assert_eq!(seen.len(), MAX_TRACKED_REQUEST_IDS, "bound must hold");
        assert!(!seen.contains("brand-new"));
        assert_eq!(
            check_and_record(&mut seen, "id-0"),
            Err("Duplicate request_id rejected (replay detected)")
        );
    }

    #[test]
    fn dispatchers_use_shared_helper() {
        let sources = [
            ("exec_strategy.rs", include_str!("exec_strategy.rs")),
            (
                "exec_strategy_windows/supervisor.rs",
                include_str!("exec_strategy_windows/supervisor.rs"),
            ),
        ];
        for (name, src) in sources {
            let scan = scan_production(src);
            let prod: String = scan
                .lines
                .iter()
                .map(|(_, l)| l.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                !prod.contains("seen_request_ids.contains("),
                "{name} must use request_ids::check_and_record"
            );
            assert!(
                !prod.contains("const MAX_TRACKED_REQUEST_IDS"),
                "{name} must not define its own cap"
            );
            assert!(
                prod.contains("request_ids::check_and_record"),
                "{name} must call request_ids::check_and_record"
            );
        }
    }
}
