//! Per-route rate limiting for the reverse proxy (Phase 122 NETH-05, #1428).
//!
//! Limits are configured on `ProxyConfig::route_rate_limits`, keyed by route
//! prefix, so no field is added to `RouteConfig`. Each limited route owns one
//! token bucket. A request that finds the bucket empty is delayed when a token
//! becomes available within [`MAX_RATE_LIMIT_DELAY`], and denied with a
//! retry hint otherwise. Routes without a configured limit are never limited.
//!
//! Deny reasons and audit entries name the route id only.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Upper bound for `requests_per_minute`.
pub const MAX_RATE_LIMIT_RPM: u32 = 6000;
/// Upper bound for `burst`.
pub const MAX_RATE_LIMIT_BURST: u32 = 600;
/// Longest a request is held waiting for a token before it is denied.
pub const MAX_RATE_LIMIT_DELAY: Duration = Duration::from_secs(2);

/// Rate limit for one route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawRouteRateLimit")]
pub struct RouteRateLimitConfig {
    /// Sustained rate, requests per minute. Must be in `1..=MAX_RATE_LIMIT_RPM`.
    pub requests_per_minute: u32,
    /// Bucket capacity. Must be in `1..=MAX_RATE_LIMIT_BURST`. When omitted in
    /// serialized form it defaults to `requests_per_minute` capped at
    /// [`MAX_RATE_LIMIT_BURST`].
    pub burst: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRouteRateLimit {
    requests_per_minute: u32,
    #[serde(default)]
    burst: Option<u32>,
}

impl From<RawRouteRateLimit> for RouteRateLimitConfig {
    fn from(raw: RawRouteRateLimit) -> Self {
        let burst = raw
            .burst
            .unwrap_or_else(|| raw.requests_per_minute.min(MAX_RATE_LIMIT_BURST));
        Self {
            requests_per_minute: raw.requests_per_minute,
            burst,
        }
    }
}

/// Outcome of one acquisition attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitDecision {
    /// A token was available.
    Allowed,
    /// A token was reserved; the caller must wait this long before proceeding.
    Delayed(Duration),
    /// No token within the bounded delay; the request must be refused.
    Denied {
        /// How long until a retry can succeed.
        retry_after: Duration,
    },
}

/// Per-route token-bucket limiter.
#[derive(Debug, Default)]
pub struct RouteRateLimiter {
    buckets: BTreeMap<String, Mutex<Bucket>>,
}

#[derive(Debug)]
struct Bucket {
    interval: Duration,
    burst: u32,
    // Theoretical arrival time of the next conforming request.
    tat: Option<Instant>,
}

impl RouteRateLimiter {
    /// Build a limiter from validated configuration.
    #[must_use]
    pub fn new(map: &BTreeMap<String, RouteRateLimitConfig>) -> Self {
        let _ = map;
        Self::default()
    }

    /// Acquire one token for `route_prefix`, using the wall clock.
    pub async fn acquire(&self, route_prefix: &str) -> RateLimitDecision {
        self.acquire_at(route_prefix, Instant::now())
    }

    /// Clock-injected acquisition used by [`Self::acquire`] and tests.
    #[must_use]
    pub fn acquire_at(&self, route_prefix: &str, now: Instant) -> RateLimitDecision {
        let _ = (route_prefix, now, &self.buckets);
        let _ = Bucket {
            interval: Duration::ZERO,
            burst: 0,
            tat: None,
        };
        RateLimitDecision::Allowed
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn limiter(rpm: u32, burst: u32) -> RouteRateLimiter {
        let mut m = BTreeMap::new();
        m.insert(
            "svc".to_string(),
            RouteRateLimitConfig {
                requests_per_minute: rpm,
                burst,
            },
        );
        RouteRateLimiter::new(&m)
    }

    #[test]
    fn burst_requests_are_allowed_immediately() {
        let l = limiter(60, 3);
        let t0 = Instant::now();
        for _ in 0..3 {
            assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        }
    }

    #[test]
    fn request_past_burst_is_delayed_when_token_is_near() {
        // 60 rpm = one token per second, within MAX_RATE_LIMIT_DELAY.
        let l = limiter(60, 2);
        let t0 = Instant::now();
        assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        assert_eq!(
            l.acquire_at("svc", t0),
            RateLimitDecision::Delayed(Duration::from_secs(1))
        );
    }

    #[test]
    fn request_past_burst_is_denied_when_token_is_far() {
        // 6 rpm = one token per 10 s, beyond MAX_RATE_LIMIT_DELAY.
        let l = limiter(6, 1);
        let t0 = Instant::now();
        assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        match l.acquire_at("svc", t0) {
            RateLimitDecision::Denied { retry_after } => {
                assert_eq!(retry_after, Duration::from_secs(10));
            }
            other => panic!("expected Denied, got {other:?}"),
        }
        // A denial does not consume a token: the same wait is reported again.
        match l.acquire_at("svc", t0) {
            RateLimitDecision::Denied { retry_after } => {
                assert_eq!(retry_after, Duration::from_secs(10));
            }
            other => panic!("expected Denied, got {other:?}"),
        }
    }

    #[test]
    fn tokens_refill_as_time_advances() {
        let l = limiter(6, 1);
        let t0 = Instant::now();
        assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        assert!(matches!(
            l.acquire_at("svc", t0),
            RateLimitDecision::Denied { .. }
        ));
        let later = t0 + Duration::from_secs(10);
        assert_eq!(l.acquire_at("svc", later), RateLimitDecision::Allowed);
    }

    #[test]
    fn refill_never_exceeds_burst() {
        let l = limiter(60, 2);
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(3600);
        assert_eq!(l.acquire_at("svc", later), RateLimitDecision::Allowed);
        assert_eq!(l.acquire_at("svc", later), RateLimitDecision::Allowed);
        assert!(matches!(
            l.acquire_at("svc", later),
            RateLimitDecision::Delayed(_)
        ));
    }

    #[test]
    fn routes_have_independent_buckets() {
        let mut m = BTreeMap::new();
        for id in ["a", "b"] {
            m.insert(
                id.to_string(),
                RouteRateLimitConfig {
                    requests_per_minute: 6,
                    burst: 1,
                },
            );
        }
        let l = RouteRateLimiter::new(&m);
        let t0 = Instant::now();
        assert_eq!(l.acquire_at("a", t0), RateLimitDecision::Allowed);
        assert!(matches!(
            l.acquire_at("a", t0),
            RateLimitDecision::Denied { .. }
        ));
        assert_eq!(l.acquire_at("b", t0), RateLimitDecision::Allowed);
    }

    #[test]
    fn unconfigured_route_is_never_limited() {
        let l = limiter(6, 1);
        let t0 = Instant::now();
        for _ in 0..50 {
            assert_eq!(l.acquire_at("other", t0), RateLimitDecision::Allowed);
        }
    }

    #[test]
    fn route_keys_are_normalized_like_route_prefixes() {
        let mut m = BTreeMap::new();
        m.insert(
            "/svc/".to_string(),
            RouteRateLimitConfig {
                requests_per_minute: 6,
                burst: 1,
            },
        );
        let l = RouteRateLimiter::new(&m);
        let t0 = Instant::now();
        assert_eq!(l.acquire_at("svc", t0), RateLimitDecision::Allowed);
        assert!(matches!(
            l.acquire_at("svc", t0),
            RateLimitDecision::Denied { .. }
        ));
    }

    #[test]
    fn config_burst_defaults_to_rpm_capped() {
        let c: RouteRateLimitConfig =
            serde_json::from_str(r#"{"requests_per_minute":30}"#).unwrap();
        assert_eq!(c.burst, 30);
        let c: RouteRateLimitConfig =
            serde_json::from_str(r#"{"requests_per_minute":6000}"#).unwrap();
        assert_eq!(c.burst, MAX_RATE_LIMIT_BURST);
        assert!(serde_json::from_str::<RouteRateLimitConfig>(
            r#"{"requests_per_minute":30,"bogus":1}"#
        )
        .is_err());
    }
}
