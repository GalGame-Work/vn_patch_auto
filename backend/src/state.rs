// SPDX-License-Identifier: MPL-2.0
// License terms: https://www.mozilla.org/MPL/2.0/

use crate::config::Config;
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SUBMISSION_WINDOW: Duration = Duration::from_secs(60 * 60);
const SUBMISSIONS_PER_IP: usize = 10;
const SUBMISSIONS_GLOBAL: usize = 100;
const MAX_TRACKED_IPS: usize = 1024;

#[derive(Clone, Default)]
pub struct SubmissionLimiter {
    buckets: Arc<Mutex<SubmissionBuckets>>,
}

#[derive(Default)]
struct SubmissionBuckets {
    by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global: VecDeque<Instant>,
}

impl SubmissionLimiter {
    pub fn try_acquire(&self, ip: IpAddr) -> Result<(), u64> {
        self.try_acquire_at(ip, Instant::now())
    }

    fn try_acquire_at(&self, ip: IpAddr, now: Instant) -> Result<(), u64> {
        let mut buckets = self
            .buckets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune(&mut buckets.global, now);
        if buckets.global.len() >= SUBMISSIONS_GLOBAL {
            return Err(retry_after(&buckets.global, now));
        }

        if buckets.by_ip.len() >= MAX_TRACKED_IPS && !buckets.by_ip.contains_key(&ip) {
            buckets.by_ip.retain(|_, times| {
                prune(times, now);
                !times.is_empty()
            });
        }
        if buckets.by_ip.len() >= MAX_TRACKED_IPS && !buckets.by_ip.contains_key(&ip) {
            return Err(SUBMISSION_WINDOW.as_secs());
        }

        let times = buckets.by_ip.entry(ip).or_default();
        prune(times, now);
        if times.len() >= SUBMISSIONS_PER_IP {
            return Err(retry_after(times, now));
        }

        times.push_back(now);
        buckets.global.push_back(now);
        Ok(())
    }
}

fn prune(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|time| now.saturating_duration_since(*time) >= SUBMISSION_WINDOW)
    {
        times.pop_front();
    }
}

fn retry_after(times: &VecDeque<Instant>, now: Instant) -> u64 {
    times
        .front()
        .map(|first| {
            // 向上取整：剩余 3599.x 秒时返回 3600，避免 Retry-After 比实际窗口少 1 秒。
            let remaining = first
                .checked_add(SUBMISSION_WINDOW)
                .unwrap_or(now)
                .saturating_duration_since(now);
            (remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)).max(1)
        })
        .unwrap_or(SUBMISSION_WINDOW.as_secs())
}

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub http: reqwest::Client,
    pub cfg: Config,
    pub submissions: SubmissionLimiter,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_limiter_enforces_per_ip_and_global_windows() {
        let limiter = SubmissionLimiter::default();
        let now = Instant::now();
        let ip = "192.0.2.1".parse().unwrap();
        for _ in 0..SUBMISSIONS_PER_IP {
            assert!(limiter.try_acquire_at(ip, now).is_ok());
        }
        assert!(limiter.try_acquire_at(ip, now).is_err());

        let global_limiter = SubmissionLimiter::default();
        for index in 0..SUBMISSIONS_GLOBAL {
            let ip = IpAddr::V4(std::net::Ipv4Addr::new(
                10,
                0,
                (index / 250) as u8,
                (index % 250 + 1) as u8,
            ));
            assert!(global_limiter.try_acquire_at(ip, now).is_ok());
        }
        let next_ip = IpAddr::V4(std::net::Ipv4Addr::new(10, 1, 0, 1));
        assert!(global_limiter.try_acquire_at(next_ip, now).is_err());
    }

    #[test]
    fn submission_limiter_expires_old_entries() {
        let limiter = SubmissionLimiter::default();
        let now = Instant::now();
        let ip = "192.0.2.2".parse().unwrap();
        for _ in 0..SUBMISSIONS_PER_IP {
            assert!(limiter.try_acquire_at(ip, now).is_ok());
        }
        assert!(limiter
            .try_acquire_at(ip, now + SUBMISSION_WINDOW + Duration::from_secs(1))
            .is_ok());
    }
}
