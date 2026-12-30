//! Batch/delivery quantity conservation, ported from native
//! `assist/operations.rs::DeliveryProgress`.
//!
//! Distinct actors that currently hold a requested delivery and distinct
//! actors whose delivery was observed are tracked separately. Losing a holder
//! never consumes a delivered unit; repeated deliveries of one actor count once.
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryProgress {
    requested: usize,
    held: BTreeSet<u64>,
    delivered: BTreeSet<u64>,
}
impl DeliveryProgress {
    pub fn new(requested: usize) -> Self {
        Self { requested, held: BTreeSet::new(), delivered: BTreeSet::new() }
    }
    pub fn remaining(&self) -> usize {
        self.requested.saturating_sub(self.delivered.len())
    }
    pub fn delivered(&self) -> usize { self.delivered.len() }
    /// Record an actor currently holding an in-flight product. Bounded by
    /// remaining quantity; a delivered actor cannot become a holder again.
    pub fn observe_holder(&mut self, actor: u64) -> bool {
        if self.held.len() >= self.remaining() || self.delivered.contains(&actor) {
            return false;
        }
        self.held.insert(actor)
    }
    pub fn lose_holder(&mut self, actor: u64) { self.held.remove(&actor); }
    /// Only an observed holder can complete delivery, and a duplicate
    /// delivery receipt for an already-delivered actor returns false.
    pub fn observe_delivery(&mut self, actor: u64) -> bool {
        self.held.remove(&actor) && self.delivered.insert(actor)
    }
}

#[cfg(test)]
mod delivery_progress_tests {
    use super::*;
    #[test]
    fn distinct_delivery_and_lost_holder_conserve_quantity() {
        let mut d = DeliveryProgress::new(10);
        for id in 1..=6 {
            assert!(d.observe_holder(id));
            assert!(d.observe_delivery(id));
            assert!(!d.observe_delivery(id));
            assert!(!d.observe_holder(id));
        }
        assert_eq!(d.remaining(), 4);
        assert!(d.observe_holder(7));
        d.lose_holder(7);
        assert_eq!(d.remaining(), 4);
        assert_eq!(d.delivered(), 6);
    }
    #[test]
    fn holder_capacity_and_repeat_holder_receipts_are_conservative() {
        let mut d = DeliveryProgress::new(2);
        assert!(d.observe_holder(1));
        assert!(!d.observe_holder(1), "same holder is one distinct row");
        assert!(d.observe_holder(2));
        assert!(!d.observe_holder(3), "cannot exceed remaining quantity");
        // Delivery not preceded by holder observation is not a receipt.
        assert!(!d.observe_delivery(4));
        assert_eq!(d.delivered(), 0);
        assert_eq!(d.remaining(), 2);
        d.lose_holder(2);
        assert!(d.observe_holder(3));
        assert!(d.observe_delivery(1));
        assert_eq!((d.remaining(), d.delivered()), (1, 1));
        assert!(!d.observe_holder(1));
        // Remaining=1 and held=1 (actor 3), so a second new holder is refused.
        assert!(!d.observe_holder(5));
        assert!(d.observe_delivery(3));
        assert_eq!((d.remaining(), d.delivered()), (0, 2));
        assert!(!d.observe_holder(6));
    }
}
