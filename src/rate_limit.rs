use crate::config::RateLimitConfig;
use crate::db::Database;
use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::Serialize;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct SearchRateLimiter {
    cfg: RateLimitConfig,
    db: Database,
    inner: Arc<Mutex<LimiterState>>,
}

struct LimiterState {
    paused: bool,
    next_allowed_at: Option<DateTime<Utc>>,
    consecutive_failures: u32,
    circuit_open_until: Option<DateTime<Utc>>,
    last_tidal_search_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RateLimitStatus {
    pub paused: bool,
    pub circuit_open: bool,
    pub circuit_open_until: Option<String>,
    pub consecutive_failures: u32,
    pub searches_last_hour: u32,
    pub max_searches_per_hour: u32,
    pub searches_last_day: u32,
    pub max_searches_per_day: u32,
    pub next_allowed_at: Option<String>,
    pub ready_for_slskd: bool,
    pub block_reason: Option<String>,
}

impl SearchRateLimiter {
    pub fn new(cfg: RateLimitConfig, db: Database) -> Self {
        // Hydrate next_allowed_at from SQLite so restarts never bypass the cooldown.
        let hydrated_next = db
            .last_search_at("slskd")
            .ok()
            .flatten()
            .map(|last| last + Duration::seconds(cfg.min_search_interval_secs as i64));

        Self {
            cfg,
            db,
            inner: Arc::new(Mutex::new(LimiterState {
                paused: false,
                next_allowed_at: hydrated_next,
                consecutive_failures: 0,
                circuit_open_until: None,
                last_tidal_search_at: None,
            })),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let mut st = self.inner.lock().unwrap();
        st.paused = paused;
    }

    pub fn is_paused(&self) -> bool {
        self.inner.lock().unwrap().paused
    }

    pub fn reset_circuit_breaker(&self) {
        let mut st = self.inner.lock().unwrap();
        st.consecutive_failures = 0;
        st.circuit_open_until = None;
    }

    pub fn can_search_tidal(&self, min_interval_secs: u64) -> bool {
        let st = self.inner.lock().unwrap();
        if st.paused {
            return false;
        }
        if let Some(last) = st.last_tidal_search_at
            && Utc::now() < last + Duration::seconds(min_interval_secs as i64)
        {
            return false;
        }
        true
    }

    pub fn record_tidal_search(&self) {
        let mut st = self.inner.lock().unwrap();
        st.last_tidal_search_at = Some(Utc::now());
    }

    pub fn status(&self) -> RateLimitStatus {
        let now = Utc::now();
        let st = self.inner.lock().unwrap();
        let searches_last_hour = self.db.searches_in_last_secs("slskd", 3600).unwrap_or(0);
        let searches_last_day = self.db.searches_in_last_secs("slskd", 86_400).unwrap_or(0);

        let circuit_open = st
            .circuit_open_until
            .map(|until| now < until)
            .unwrap_or(false);

        let mut block_reason = None;
        if st.paused {
            block_reason = Some("paused by user".to_string());
        } else if circuit_open {
            block_reason = Some("circuit breaker open after slskd search errors".to_string());
        } else if searches_last_hour >= self.cfg.max_searches_per_hour {
            block_reason = Some(format!(
                "hourly search cap reached ({}/{})",
                searches_last_hour, self.cfg.max_searches_per_hour
            ));
        } else if searches_last_day >= self.cfg.max_searches_per_day {
            block_reason = Some(format!(
                "daily search cap reached ({}/{})",
                searches_last_day, self.cfg.max_searches_per_day
            ));
        } else if let Some(next) = st.next_allowed_at
            && now < next
        {
            let wait = (next - now).num_seconds().max(1);
            block_reason = Some(format!("cooldown ({wait}s remaining)"));
        }

        RateLimitStatus {
            paused: st.paused,
            circuit_open,
            circuit_open_until: st.circuit_open_until.map(|t| t.to_rfc3339()),
            consecutive_failures: st.consecutive_failures,
            searches_last_hour,
            max_searches_per_hour: self.cfg.max_searches_per_hour,
            searches_last_day,
            max_searches_per_day: self.cfg.max_searches_per_day,
            next_allowed_at: st.next_allowed_at.map(|t| t.to_rfc3339()),
            ready_for_slskd: block_reason.is_none(),
            block_reason,
        }
    }

    /// Atomically checks whether a Soulseek search is permitted right now and reserves the slot.
    pub fn try_acquire_slskd_slot(&self) -> Result<(), String> {
        let now = Utc::now();
        let mut st = self.inner.lock().unwrap();

        if st.paused {
            return Err("paused by user".to_string());
        }
        if let Some(until) = st.circuit_open_until {
            if now < until {
                return Err(format!(
                    "circuit breaker open until {}",
                    until.to_rfc3339()
                ));
            }
            st.circuit_open_until = None;
            st.consecutive_failures = 0;
        }
        if let Some(next) = st.next_allowed_at
            && now < next
        {
            return Err(format!("cooldown {}s", (next - now).num_seconds().max(1)));
        }

        let hr = self.db.searches_in_last_secs("slskd", 3600).unwrap_or(0);
        if hr >= self.cfg.max_searches_per_hour {
            return Err(format!(
                "hourly cap reached ({hr}/{})",
                self.cfg.max_searches_per_hour
            ));
        }
        let day = self.db.searches_in_last_secs("slskd", 86_400).unwrap_or(0);
        if day >= self.cfg.max_searches_per_day {
            return Err(format!(
                "daily cap reached ({day}/{})",
                self.cfg.max_searches_per_day
            ));
        }

        let jitter = if self.cfg.jitter_secs > 0 {
            rand::rng().random_range(0..=self.cfg.jitter_secs)
        } else {
            0
        };
        let cooldown = (self.cfg.min_search_interval_secs + jitter) as i64;
        st.next_allowed_at = Some(now + Duration::seconds(cooldown));
        Ok(())
    }

    pub fn record_slskd_success(&self) {
        let mut st = self.inner.lock().unwrap();
        st.consecutive_failures = 0;
    }

    /// Records a slskd search error. Returns true if this tripped the circuit breaker.
    pub fn record_slskd_failure(&self) -> bool {
        let mut st = self.inner.lock().unwrap();
        st.consecutive_failures += 1;
        if st.consecutive_failures >= self.cfg.circuit_breaker_failures {
            let until = Utc::now() + Duration::seconds(self.cfg.circuit_breaker_cooldown_secs as i64);
            st.circuit_open_until = Some(until);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_cooldown_and_circuit_breaker() {
        let db = Database::open_in_memory().unwrap();
        let cfg = RateLimitConfig {
            min_search_interval_secs: 60,
            jitter_secs: 0,
            max_searches_per_hour: 10,
            max_searches_per_day: 100,
            circuit_breaker_failures: 2,
            circuit_breaker_cooldown_secs: 300,
            backoff_hours: vec![24],
        };
        let limiter = SearchRateLimiter::new(cfg, db);

        assert!(limiter.try_acquire_slskd_slot().is_ok());
        // Immediate second acquire must be blocked by cooldown.
        assert!(limiter.try_acquire_slskd_slot().is_err());

        // Circuit breaker trips on 2nd failure.
        assert!(!limiter.record_slskd_failure());
        assert!(limiter.record_slskd_failure());
        assert!(limiter.status().circuit_open);

        limiter.reset_circuit_breaker();
        assert!(!limiter.status().circuit_open);
    }
}
