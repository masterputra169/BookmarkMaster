//! Real-time runtime telemetry for the Windows monitoring dashboard.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ActiveTask {
    pub item_id: i64,
    pub stage: String,
    pub label: String,
    pub started_at: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct ClusterProgress {
    pub running: bool,
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct XSyncProgress {
    pub running: bool,
    pub status: String,
}

#[derive(Debug, Clone, Default)]
pub struct ObsidianSyncProgress {
    pub running: bool,
    pub status: String,
    pub last_synced_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct HoaxScanProgress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub suspicious_found: usize,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct MonitorSnapshot {
    pub pipeline_running: bool,
    pub watcher_active: bool,
    pub watcher_path: Option<String>,
    pub active_tasks: Vec<ActiveTask>,
    pub items_per_minute: f64,
    pub fetch_ok: u64,
    pub fetch_fail: u64,
    pub classify_ok: u64,
    pub classify_fail: u64,
    pub session_prompt_tokens: u64,
    pub session_output_tokens: u64,
    pub session_cost_usd: f64,
    pub throughput_history: Vec<(f64, f64)>,
    pub cluster: ClusterProgress,
    pub x_sync: XSyncProgress,
    pub obsidian_sync: ObsidianSyncProgress,
    pub hoax_scan: HoaxScanProgress,
    pub last_banner: Option<(bool, String)>,
}

pub struct Metrics {
    pipeline_running: AtomicBool,
    watcher_active: AtomicBool,
    watcher_path: Mutex<Option<String>>,
    active_tasks: Mutex<Vec<ActiveTask>>,
    completions: Mutex<VecDeque<Instant>>,
    throughput_samples: Mutex<VecDeque<(Instant, f64)>>,
    fetch_ok: AtomicU64,
    fetch_fail: AtomicU64,
    classify_ok: AtomicU64,
    classify_fail: AtomicU64,
    session_prompt_tokens: AtomicU64,
    session_output_tokens: AtomicU64,
    session_cost_micro_usd: AtomicU64,
    cluster: Mutex<ClusterProgress>,
    x_sync: Mutex<XSyncProgress>,
    obsidian_sync: Mutex<ObsidianSyncProgress>,
    hoax_scan: Mutex<HoaxScanProgress>,
    last_banner: Mutex<Option<(bool, String)>>,
    started: Instant,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            pipeline_running: AtomicBool::new(false),
            watcher_active: AtomicBool::new(false),
            watcher_path: Mutex::new(None),
            active_tasks: Mutex::new(Vec::new()),
            completions: Mutex::new(VecDeque::new()),
            throughput_samples: Mutex::new(VecDeque::new()),
            fetch_ok: AtomicU64::new(0),
            fetch_fail: AtomicU64::new(0),
            classify_ok: AtomicU64::new(0),
            classify_fail: AtomicU64::new(0),
            session_prompt_tokens: AtomicU64::new(0),
            session_output_tokens: AtomicU64::new(0),
            session_cost_micro_usd: AtomicU64::new(0),
            cluster: Mutex::new(ClusterProgress::default()),
            x_sync: Mutex::new(XSyncProgress::default()),
            obsidian_sync: Mutex::new(ObsidianSyncProgress::default()),
            hoax_scan: Mutex::new(HoaxScanProgress::default()),
            last_banner: Mutex::new(None),
            started: Instant::now(),
        }
    }

    pub fn set_pipeline_running(&self, on: bool) {
        self.pipeline_running.store(on, Ordering::SeqCst);
    }

    pub fn is_pipeline_running(&self) -> bool {
        self.pipeline_running.load(Ordering::SeqCst)
    }

    pub fn set_watcher(&self, active: bool, path: Option<String>) {
        self.watcher_active.store(active, Ordering::SeqCst);
        *self.watcher_path.lock().unwrap() = path;
    }

    pub fn set_banner(&self, is_error: bool, msg: impl Into<String>) {
        *self.last_banner.lock().unwrap() = Some((is_error, msg.into()));
    }

    pub fn clear_banner(&self) {
        *self.last_banner.lock().unwrap() = None;
    }

    pub fn begin_task(&self, item_id: i64, stage: &str, label: String) {
        let mut tasks = self.active_tasks.lock().unwrap();
        tasks.retain(|t| t.item_id != item_id);
        tasks.push(ActiveTask {
            item_id,
            stage: stage.to_string(),
            label,
            started_at: Instant::now(),
        });
    }

    pub fn end_task(&self, item_id: i64) {
        self.active_tasks.lock().unwrap().retain(|t| t.item_id != item_id);
    }

    pub fn inc_fetch_ok(&self) {
        self.fetch_ok.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_fetch_fail(&self) {
        self.fetch_fail.fetch_add(1, Ordering::Relaxed);
    }

    pub fn inc_classify_ok(&self) {
        self.classify_ok.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let mut c = self.completions.lock().unwrap();
        c.push_back(now);
        while c.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(300)) {
            c.pop_front();
        }
        let ipm = Self::compute_ipm(&c, now);
        drop(c);
        let mut s = self.throughput_samples.lock().unwrap();
        s.push_back((now, ipm));
        if s.len() > 60 {
            s.pop_front();
        }
    }

    pub fn inc_classify_fail(&self) {
        self.classify_fail.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_session_usage(&self, prompt: i64, output: i64, cost_usd: f64) {
        self.session_prompt_tokens
            .fetch_add(prompt.max(0) as u64, Ordering::Relaxed);
        self.session_output_tokens
            .fetch_add(output.max(0) as u64, Ordering::Relaxed);
        let micro = (cost_usd.max(0.0) * 1_000_000.0).round() as u64;
        self.session_cost_micro_usd
            .fetch_add(micro, Ordering::Relaxed);
    }

    pub fn set_cluster(&self, p: ClusterProgress) {
        *self.cluster.lock().unwrap() = p;
    }

    /// Atomically starts clustering if not already running; returns `false` when already in flight.
    pub fn try_start_cluster(&self, p: ClusterProgress) -> bool {
        let mut g = self.cluster.lock().unwrap();
        if g.running {
            return false;
        }
        *g = p;
        true
    }

    pub fn finish_cluster_if_running(&self, err_msg: Option<String>) {
        let mut g = self.cluster.lock().unwrap();
        if g.running {
            g.running = false;
            g.phase.clear();
            if err_msg.is_some() {
                g.last_error = err_msg;
            }
        }
    }

    pub fn set_x_sync(&self, p: XSyncProgress) {
        *self.x_sync.lock().unwrap() = p;
    }

    pub fn set_obsidian_sync(&self, p: ObsidianSyncProgress) {
        *self.obsidian_sync.lock().unwrap() = p;
    }

    pub fn set_hoax_scan(&self, p: HoaxScanProgress) {
        *self.hoax_scan.lock().unwrap() = p;
    }

    /// Atomically starts hoax scan if not already running; returns `false` when already in flight.
    pub fn try_start_hoax_scan(&self, p: HoaxScanProgress) -> bool {
        let mut g = self.hoax_scan.lock().unwrap();
        if g.running {
            return false;
        }
        *g = p;
        true
    }

    /// Monotonically advances hoax scan progress under the `hoax_scan` mutex.
    pub fn advance_hoax_scan(&self, delta_done: usize, delta_suspicious: usize) {
        let mut g = self.hoax_scan.lock().unwrap();
        g.done = g.done.saturating_add(delta_done).min(g.total);
        g.suspicious_found = g.suspicious_found.saturating_add(delta_suspicious);
        g.status = format!(
            "Memindai {}/{} bookmark ({} Curiga Hoaks ditemukan)...",
            g.done, g.total, g.suspicious_found
        );
    }

    pub fn finish_hoax_scan_if_running(&self, status: &str) {
        let mut g = self.hoax_scan.lock().unwrap();
        if g.running {
            g.running = false;
            g.status = status.to_string();
        }
    }

    pub fn is_hoax_scan_running(&self) -> bool {
        self.hoax_scan.lock().unwrap().running
    }

    fn compute_ipm(c: &VecDeque<Instant>, now: Instant) -> f64 {
        let count_60 = c
            .iter()
            .filter(|t| now.duration_since(**t) <= Duration::from_secs(60))
            .count();
        if count_60 > 0 {
            return count_60 as f64;
        }
        let count_300 = c.len();
        count_300 as f64 / 5.0
    }

    pub fn snapshot(&self) -> MonitorSnapshot {
        let now = Instant::now();
        let ipm = {
            let mut c = self.completions.lock().unwrap();
            while c.front().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(300)) {
                c.pop_front();
            }
            Self::compute_ipm(&c, now)
        };
        let history: Vec<(f64, f64)> = self
            .throughput_samples
            .lock()
            .unwrap()
            .iter()
            .map(|(t, v)| (t.duration_since(self.started).as_secs_f64(), *v))
            .collect();
        MonitorSnapshot {
            pipeline_running: self.pipeline_running.load(Ordering::SeqCst),
            watcher_active: self.watcher_active.load(Ordering::SeqCst),
            watcher_path: self.watcher_path.lock().unwrap().clone(),
            active_tasks: self.active_tasks.lock().unwrap().clone(),
            items_per_minute: ipm,
            fetch_ok: self.fetch_ok.load(Ordering::Relaxed),
            fetch_fail: self.fetch_fail.load(Ordering::Relaxed),
            classify_ok: self.classify_ok.load(Ordering::Relaxed),
            classify_fail: self.classify_fail.load(Ordering::Relaxed),
            session_prompt_tokens: self.session_prompt_tokens.load(Ordering::Relaxed),
            session_output_tokens: self.session_output_tokens.load(Ordering::Relaxed),
            session_cost_usd: self.session_cost_micro_usd.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            throughput_history: history,
            cluster: self.cluster.lock().unwrap().clone(),
            x_sync: self.x_sync.lock().unwrap().clone(),
            obsidian_sync: self.obsidian_sync.lock().unwrap().clone(),
            hoax_scan: self.hoax_scan.lock().unwrap().clone(),
            last_banner: self.last_banner.lock().unwrap().clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hoax_scan_monotonic_and_single_flight_guards() {
        let m = Metrics::new();
        assert!(m.try_start_cluster(ClusterProgress {
            running: true,
            phase: "start".into(),
            done: 0,
            total: 10,
            last_error: None,
        }));
        assert!(!m.try_start_cluster(ClusterProgress {
            running: true,
            phase: "dup".into(),
            done: 0,
            total: 10,
            last_error: None,
        }));
        m.finish_cluster_if_running(Some("aborted".into()));
        assert!(!m.snapshot().cluster.running);

        assert!(m.try_start_hoax_scan(HoaxScanProgress {
            running: true,
            done: 0,
            total: 20,
            suspicious_found: 0,
            status: "start".into(),
        }));
        assert!(!m.try_start_hoax_scan(HoaxScanProgress {
            running: true,
            done: 0,
            total: 20,
            suspicious_found: 0,
            status: "dup".into(),
        }));
        m.advance_hoax_scan(15, 2);
        m.advance_hoax_scan(15, 1);
        let hs = m.snapshot().hoax_scan;
        assert_eq!(hs.done, 20);
        assert_eq!(hs.suspicious_found, 3);
        m.finish_hoax_scan_if_running("stopped");
        assert!(!m.snapshot().hoax_scan.running);
    }
}
