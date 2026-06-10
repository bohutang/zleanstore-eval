//! Mock SSD: it does NOT simulate flash, FTL, or garbage collection.
//! It only *records* the write requests each engine issues, classified by kind,
//! so we can compare the two designs' write behavior.
//!
//! SSD-internal write amplification is not simulated; instead it is applied as a
//! transparent analytical factor in `main.rs` (clearly labelled as a model),
//! derived from each engine's write *pattern* (random in-place vs. zone-aligned
//! sequential), following the measurements reported in the paper.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A real user/eviction/checkpoint page persist.
    User,
    /// Extra copy written by doublewrite buffering (in-place engines).
    Doublewrite,
}

#[derive(Default)]
pub struct MockSsd {
    pub user: u64,
    pub doublewrite: u64,
    pub db_gc: u64,
}

impl MockSsd {
    pub fn new() -> Self {
        MockSsd::default()
    }

    /// Record one 4 KiB page write request of the given kind.
    #[inline]
    pub fn record(&mut self, kind: Kind) {
        match kind {
            Kind::User => self.user += 1,
            Kind::Doublewrite => self.doublewrite += 1,
        }
    }
}
