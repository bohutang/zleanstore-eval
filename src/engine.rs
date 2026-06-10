//! Minimal storage-engine simulation used by the demo.
//!
//! We intentionally keep this small and deterministic:
//! - `InPlaceBTree` records one user page write plus one doublewrite-buffer write.
//! - `OutOfPlaceZLean` records user writes, then estimates DB-GC copyback writes
//!   from the observed workload skew and configured fill factor.
//!
//! This is not a full DBMS. It is a clear quantitative model for the paper's
//! core equation: Total WAF = DB WAF x SSD WAF.

use crate::ssd::{Kind, MockSsd};

#[derive(Debug, Clone)]
pub struct Metrics {
    pub name: &'static str,
    pub user: u64,
    pub doublewrite: u64,
    pub db_gc: u64,
    pub gc_runs: u64,
    pub gc_valid_pages: u64,
}

impl Metrics {
    pub fn db_issued(&self) -> u64 {
        self.user + self.doublewrite + self.db_gc
    }

    pub fn db_waf(&self) -> f64 {
        self.db_issued() as f64 / self.user.max(1) as f64
    }
}

// ---------------------------------------------------------------------------
// Traditional in-place B-tree
// ---------------------------------------------------------------------------

pub struct InPlaceBTree {
    ssd: MockSsd,
}

impl InPlaceBTree {
    pub fn new() -> Self {
        InPlaceBTree { ssd: MockSsd::new() }
    }

    /// Persist one dirty B-tree page.
    /// In-place systems need a safe copy first to survive torn pages.
    pub fn persist(&mut self, _pid: u64) {
        self.ssd.record(Kind::Doublewrite);
        self.ssd.record(Kind::User);
    }

    pub fn metrics(&self) -> Metrics {
        Metrics {
            name: "in-place B-tree (+DWB)",
            user: self.ssd.user,
            doublewrite: self.ssd.doublewrite,
            db_gc: self.ssd.db_gc,
            gc_runs: 0,
            gc_valid_pages: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// ZLeanStore-style analytical model
// ---------------------------------------------------------------------------

pub struct OutOfPlaceZLean {
    ssd: MockSsd,
    use_gdt: bool,
    fill: f64,
    zone_pages: usize,
    /// Lightweight workload signal: count writes per page id.
    writes_per_pid: std::collections::HashMap<u64, u32>,
}

impl OutOfPlaceZLean {
    pub fn new(fill: f64, zone_pages: usize, use_gdt: bool) -> Self {
        OutOfPlaceZLean {
            ssd: MockSsd::new(),
            use_gdt,
            fill,
            zone_pages,
            writes_per_pid: std::collections::HashMap::new(),
        }
    }

    /// Persist one dirty page out-of-place. No doublewrite is needed: the old
    /// page remains valid until the new version is durable.
    pub fn persist(&mut self, pid: u64) {
        self.ssd.record(Kind::User);
        *self.writes_per_pid.entry(pid).or_insert(0) += 1;
    }

    /// Estimate database-level GC copyback.
    ///
    /// A log-structured/out-of-place store must copy still-valid pages when it
    /// reclaims zones. In a simple model, DB WAF from GC is approximately:
    ///   valid_ratio / (1 - valid_ratio)
    /// where valid_ratio is the live fraction in victim zones.
    ///
    /// Without GDT, victim zones mix hot and cold pages, so the valid ratio is
    /// close to fill factor. With GDT, hot pages die together, reducing victim
    /// valid ratio. We derive a small workload-dependent benefit from skew:
    /// more concentrated writes => GDT works better.
    fn estimate_gc_writes(&self) -> (u64, u64, u64) {
        let user = self.ssd.user.max(1);

        // Concentration proxy: fraction of writes hitting the top 10% hottest pages.
        let mut counts: Vec<u32> = self.writes_per_pid.values().copied().collect();
        counts.sort_unstable_by(|a, b| b.cmp(a));
        let hot_n = (counts.len().max(1) + 9) / 10;
        let hot_writes: u64 = counts.iter().take(hot_n).map(|&x| x as u64).sum();
        let hot_fraction = hot_writes as f64 / user as f64;

        let valid_ratio = if self.use_gdt {
            // GDT groups similar deathtimes: higher skew => lower victim valid ratio.
            // Clamp to a reasonable range so this remains a conservative model.
            let reduction = 0.10 + 0.45 * hot_fraction; // 10%-55% relative reduction
            (self.fill * (1.0 - reduction)).clamp(0.05, 0.80)
        } else {
            // No GDT: mixed zones behave roughly like fill-factor victims.
            self.fill.clamp(0.05, 0.95)
        };

        let gc_overhead = valid_ratio / (1.0 - valid_ratio);
        let db_gc = (user as f64 * gc_overhead).round() as u64;
        let gc_runs = ((db_gc as f64 / self.zone_pages as f64).ceil() as u64).max(1);
        let gc_valid_pages = db_gc;
        (db_gc, gc_runs, gc_valid_pages)
    }

    pub fn metrics(&self) -> Metrics {
        let (db_gc, gc_runs, gc_valid_pages) = self.estimate_gc_writes();
        Metrics {
            name: if self.use_gdt {
                "out-of-place ZLeanStore (+GDT)"
            } else {
                "out-of-place (no GDT)"
            },
            user: self.ssd.user,
            doublewrite: self.ssd.doublewrite,
            db_gc,
            gc_runs,
            gc_valid_pages,
        }
    }
}
