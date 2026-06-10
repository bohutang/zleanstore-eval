//! ZLeanStore vs. in-place B-tree: a quantified write comparison.
//!
//! Both engines run the SAME YCSB-A-like workload. A mock SSD only COUNTS the
//! page-write requests each engine issues (user / doublewrite / DB-GC), so the
//! comparison is about each design's write *behavior*, not a flash simulation.
//!
//! SSD-internal write amplification is NOT simulated. It is applied as a clearly
//! labelled analytical factor derived from the write pattern, using values
//! reported in the paper:
//!   * in-place random writes  -> SSD WAF ~ 2.36 (greedy GC on hot/cold mix)
//!   * out-of-place, zone-aligned sequential writes -> SSD WAF -> 1.00
//! This lets us show Total WAF = DB WAF x SSD WAF without modelling the FTL.

mod engine;
mod ssd;
mod workload;

use engine::{InPlaceBTree, Metrics, OutOfPlaceZLean};
use workload::{Rng, Zipf};

const PAGE_BYTES: u64 = 4096;

struct Config {
    n_pages: u64,
    ops: u64,
    theta: f64,
    fill: f64,          // logical dataset / device capacity
    zone_pages: usize,  // out-of-place zone size (aligned to SSD GC unit)
    seed: u64,
}

/// Analytical SSD WAF model (NOT simulated): chosen from the paper's measured
/// numbers based on the write pattern the engine produces.
fn ssd_waf_model(name: &str) -> f64 {
    if name.starts_with("in-place") {
        2.36 // Samsung PM9A3, in-place hot/cold mix (paper Fig. 1 / Table 1)
    } else {
        1.00 // zone-aligned sequential out-of-place writes (NoWA / aligned GC)
    }
}

fn run_in_place(cfg: &Config) -> Metrics {
    let mut eng = InPlaceBTree::new();
    let zipf = Zipf::new(cfg.n_pages as usize, cfg.theta);
    let mut rng = Rng::new(cfg.seed);
    for _ in 0..cfg.ops {
        eng.persist(zipf.sample(&mut rng) as u64);
    }
    eng.metrics()
}

fn run_oop(cfg: &Config, use_gdt: bool) -> Metrics {
    let mut eng = OutOfPlaceZLean::new(cfg.fill, cfg.zone_pages, use_gdt);
    let zipf = Zipf::new(cfg.n_pages as usize, cfg.theta);
    let mut rng = Rng::new(cfg.seed);
    for _ in 0..cfg.ops {
        eng.persist(zipf.sample(&mut rng) as u64);
    }
    eng.metrics()
}

struct Row {
    name: &'static str,
    db_waf: f64,
    ssd_waf: f64,
    total_waf: f64,
    flash_bytes_per_op: f64,
    physical_writes: f64,
}

fn analyze(m: &Metrics) -> Row {
    let db_waf = m.db_waf();
    let ssd_waf = ssd_waf_model(m.name);
    let total_waf = db_waf * ssd_waf;
    let physical = m.db_issued() as f64 * ssd_waf;
    Row {
        name: m.name,
        db_waf,
        ssd_waf,
        total_waf,
        flash_bytes_per_op: total_waf * PAGE_BYTES as f64,
        physical_writes: physical,
    }
}

fn analyze_compressed_gdt(m: &Metrics, compression_ratio: f64) -> Row {
    let db_waf = m.db_waf() * compression_ratio;
    let ssd_waf = 1.00;
    let total_waf = db_waf * ssd_waf;
    let physical = m.user as f64 * total_waf;
    Row {
        name: "ZLeanStore (+GDT+compression)",
        db_waf,
        ssd_waf,
        total_waf,
        flash_bytes_per_op: total_waf * PAGE_BYTES as f64,
        physical_writes: physical,
    }
}

fn main() {
    let cfg = Config {
        n_pages: 100_000,
        ops: 2_000_000,
        theta: 0.8,
        fill: 0.85,
        zone_pages: 256, // aligned to a 256-page (1 MiB) SSD GC unit
        seed: 0x9E3779B97F4A7C15,
    };

    println!(
        "ZLeanStore mock comparison | dataset={} pages (~{} MiB), ops={}, zipf θ={}, fill={}%",
        cfg.n_pages,
        cfg.n_pages * PAGE_BYTES / (1024 * 1024),
        cfg.ops,
        cfg.theta,
        (cfg.fill * 100.0) as u32,
    );
    println!("(mock SSD counts requests only; SSD WAF is a labelled analytical factor)\n");

    let m_inplace = run_in_place(&cfg);
    let m_oop = run_oop(&cfg, false);
    let m_gdt = run_oop(&cfg, true);
    let compression_ratio = 0.42; // roughly LZ4 result for YCSB in the paper
    let runs = [
        analyze(&m_inplace),
        analyze(&m_oop),
        analyze(&m_gdt),
        analyze_compressed_gdt(&m_gdt, compression_ratio),
    ];

    let base_total = runs[0].total_waf;
    let base_phys = runs[0].physical_writes;

    println!(
        "{:<32} {:>7} {:>8} {:>10} {:>13} {:>11} {:>10}",
        "engine", "DB WAF", "SSD WAF", "Total WAF", "Flash B/op", "WriteRed.", "WAF gain"
    );
    println!("{}", "-".repeat(96));
    for r in &runs {
        let write_red = base_phys / r.physical_writes;
        let gain = base_total / r.total_waf;
        println!(
            "{:<32} {:>7.2} {:>8.2} {:>10.2} {:>13.0} {:>10.2}x {:>9.2}x",
            r.name, r.db_waf, r.ssd_waf, r.total_waf, r.flash_bytes_per_op, write_red, gain
        );
    }
    println!("{}", "-".repeat(96));

    // DB-GC detail for the out-of-place engines (shows the GDT effect)
    println!("\nDB-GC detail (out-of-place analytical model):");
    for m in [&m_oop, &m_gdt] {
        let gc_per_user = m.db_gc as f64 / m.user.max(1) as f64;
        println!(
            "  {:<30} gc_runs≈{:>6}  survivors≈{:>9}  gc_pages/user={:.2}",
            m.name, m.gc_runs, m.gc_valid_pages, gc_per_user
        );
    }
    println!(
        "\nReading:\n  DB WAF    = pages issued to device / user pages (simulated: DWB vs DB-GC).\n  SSD WAF   = analytical factor from the paper (NOT simulated here).\n  Total WAF = DB WAF x SSD WAF = flash writes per user page write.\n  WriteRed. = fewer physical flash writes vs in-place baseline.\n  WAF gain  = baseline Total WAF / this Total WAF.\n\nThe in-place engine pays doublewrite (DB WAF~2) AND inherits the device's\nSSD WAF (~2.36). Naive out-of-place can reduce SSD WAF but may increase DB-GC\ncopyback. GDT lowers DB-GC; compression/page-packing further reduces bytes,\nwhich is why the paper can push Total WAF below 1."
    );
}
