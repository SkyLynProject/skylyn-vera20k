//! M12 native-domain projection and persistent local reservation primitives.
//! No SDK reads or commands occur here. The adapter supplies fresh facts.
use crate::core::{Delegation,Domain};
use std::collections::BTreeMap;

/// Frozen host ABI ControlDomains: production=1, forces=2, abilities=4,
/// super weapons=8. Preserve all four known bits in grant equality so a
/// change in any claim invalidates old proposals. Unknown bits fail closed.
pub fn delegation(mask:i64)->Option<Delegation>{
    if !(0..=15).contains(&mask){return None;}
    Some(Delegation{production:mask&1!=0,forces:mask&2!=0,abilities:mask&4!=0,super_weapons:mask&8!=0,
        ..Default::default()})
}

/// Even a grant expansion changes the proposal's authorization epoch.
/// Unknown or mismatching fresh data always denies an old proposal.
pub fn current(planned:Delegation,live:Option<Delegation>,domain:Domain,grouped:Option<bool>)->bool{
    live==Some(planned)&&planned.allows_entity(domain,grouped)
}

/// Copilot reservations are session-local to the native match and house.
/// Raw handles are intentionally conservative: reincarnation never silently
/// releases a manual hold. Only an explicit release or a known new match does.
#[derive(Default)]
pub struct ManualHolds{houses:BTreeMap<i64,std::collections::BTreeSet<i64>>}
impl ManualHolds{
    pub fn contains(&self,house:i64,actor:i64)->bool{
        self.houses.get(&house).is_some_and(|v|v.contains(&actor))
    }
    pub fn reserve(&mut self,house:i64,actor:i64)->bool{
        house!=0&&actor!=0&&self.houses.entry(house).or_default().insert(actor)
    }
    /// All selected actors are released if all were held; otherwise all are
    /// reserved. Validate the whole explicit selection before changing it.
    pub fn toggle(&mut self,house:i64,actors:&[i64])->Option<bool>{
        if house==0||actors.is_empty()||actors.contains(&0){return None;}
        let holds=self.houses.entry(house).or_default();
        let reserve=!actors.iter().all(|id|holds.contains(id));
        for &id in actors{if reserve{holds.insert(id);}else{holds.remove(&id);}}
        Some(reserve)
    }
    pub fn for_house(&self,house:i64)->std::collections::BTreeSet<i64>{
        self.houses.get(&house).cloned().unwrap_or_default()
    }
    pub fn release(&mut self,house:i64,actor:i64)->bool{
        self.houses.get_mut(&house).is_some_and(|v|v.remove(&actor))
    }
    pub fn clear_match(&mut self){self.houses.clear();}
}

#[cfg(test)]
mod round21_seat_tests {
    use super::*;
    #[test]
    fn delegation_preserves_all_four_known_bits_and_rejects_unknown() {
        assert!(delegation(-1).is_none());
        assert!(delegation(16).is_none());
        let all = Delegation { production: true, forces: true, abilities: true, super_weapons: true,
            ..Default::default() };
        assert_eq!(delegation(15), Some(all));
        let forces = delegation(2).unwrap();
        assert!(forces.forces && !forces.production && !forces.abilities && !forces.super_weapons);
        assert!(forces.allows_entity(Domain::Forces, Some(false)));
        assert!(!forces.allows_entity(Domain::Forces, Some(true)));
        assert!(!forces.allows_entity(Domain::Forces, None));
        assert!(!forces.allows_entity(Domain::Production, Some(false)));
    }
    #[test]
    fn current_requires_exact_live_grant_and_scope() {
        let planned = delegation(1 | 2).unwrap();
        assert!(current(planned, Some(planned), Domain::Forces, Some(false)));
        let expanded = delegation(1 | 2 | 8).unwrap();
        assert!(!current(planned, Some(expanded), Domain::Forces, Some(false)));
        assert!(!current(planned, None, Domain::Forces, Some(false)));
        assert!(!current(planned, Some(planned), Domain::Abilities, Some(false)));
        assert!(!current(planned, Some(planned), Domain::Forces, None));
    }
    #[test]
    fn manual_holds_toggle_is_atomic_and_clears_only_on_new_match() {
        let mut holds = ManualHolds::default();
        // Invalid hand zero is rejected; no hold state is created.
        assert!(!holds.reserve(0, 5));
        assert!(!holds.contains(0, 5));
        assert!(holds.reserve(7, 5));
        assert!(holds.contains(7, 5));
        assert!(holds.toggle(7, &[5, 6]).is_some_and(|v| v));
        assert!(holds.contains(7, 5) && holds.contains(7, 6));
        assert!(holds.toggle(7, &[5, 6]).is_some_and(|v| !v));
        assert!(!holds.contains(7, 5) && !holds.contains(7, 6));
        let before = holds.for_house(7);
        assert!(holds.toggle(7, &[8, 0]).is_none());
        assert_eq!(holds.for_house(7), before, "invalid selection must not partially mutate");
        holds.clear_match();
        assert!(holds.for_house(7).is_empty());
    }
}
