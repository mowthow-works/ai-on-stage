use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

pub const DEFAULT_PACER_MIN_INTERVAL_SECS: u64 = 12;
pub const DEFAULT_PACER_WINDOW_SECS: u64 = 62;
pub const DEFAULT_PACER_MAX_PER_WINDOW: usize = 3;

#[derive(Clone, Copy, Debug)]
pub struct RatePacerConfig {
    pub min_interval: Duration,
    pub window: Duration,
    pub max_per_window: usize,
}

impl RatePacerConfig {
    pub fn production() -> Self {
        Self {
            min_interval: Duration::from_secs(DEFAULT_PACER_MIN_INTERVAL_SECS),
            window: Duration::from_secs(DEFAULT_PACER_WINDOW_SECS),
            max_per_window: DEFAULT_PACER_MAX_PER_WINDOW,
        }
    }

    pub fn disabled_for_test() -> Self {
        Self {
            min_interval: Duration::ZERO,
            window: Duration::ZERO,
            max_per_window: 1000,
        }
    }
}

#[derive(Default, Debug)]
pub struct ParticipantRatePacer {
    history: HashMap<String, VecDeque<Instant>>,
}

impl ParticipantRatePacer {
    pub fn compute_wait(
        &mut self,
        participant_id: &str,
        now: Instant,
        cfg: RatePacerConfig,
    ) -> Duration {
        let queue = self.history.entry(participant_id.to_string()).or_default();
        if !cfg.window.is_zero() {
            while let Some(&front) = queue.front() {
                if now.saturating_duration_since(front) >= cfg.window {
                    queue.pop_front();
                } else {
                    break;
                }
            }
        }

        let mut wait = Duration::ZERO;
        if !cfg.min_interval.is_zero() {
            if let Some(&last) = queue.back() {
                let elapsed = now.saturating_duration_since(last);
                if elapsed < cfg.min_interval {
                    wait = wait.max(cfg.min_interval - elapsed);
                }
            }
        }
        if !cfg.window.is_zero() && cfg.max_per_window > 0 && queue.len() >= cfg.max_per_window {
            let idx = queue.len() - cfg.max_per_window;
            if let Some(&anchor) = queue.get(idx) {
                let elapsed = now.saturating_duration_since(anchor);
                if elapsed < cfg.window {
                    wait = wait.max(cfg.window - elapsed);
                }
            }
        }
        wait
    }

    pub fn record_send(&mut self, participant_id: &str, now: Instant) {
        let queue = self.history.entry(participant_id.to_string()).or_default();
        queue.push_back(now);
        while queue.len() > 32 {
            queue.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_min_interval_and_window_limit() {
        let cfg = RatePacerConfig {
            min_interval: Duration::from_secs(10),
            window: Duration::from_secs(60),
            max_per_window: 2,
        };
        let mut pacer = ParticipantRatePacer::default();
        let t0 = Instant::now();

        assert_eq!(pacer.compute_wait("p1", t0, cfg), Duration::ZERO);
        pacer.record_send("p1", t0);

        // 3秒後 → 最小間隔の残り7秒待ち
        assert_eq!(
            pacer.compute_wait("p1", t0 + Duration::from_secs(3), cfg),
            Duration::from_secs(7)
        );

        // 15秒後に2回目送信
        let t1 = t0 + Duration::from_secs(15);
        assert_eq!(pacer.compute_wait("p1", t1, cfg), Duration::ZERO);
        pacer.record_send("p1", t1);

        // 30秒後に3回目 → ウィンドウ上限(2件/60秒)で t0+60s まで30秒待ち
        let t2 = t0 + Duration::from_secs(30);
        assert_eq!(pacer.compute_wait("p1", t2, cfg), Duration::from_secs(30));

        // 別参加者は影響を受けない
        assert_eq!(pacer.compute_wait("p2", t2, cfg), Duration::ZERO);
    }
}
