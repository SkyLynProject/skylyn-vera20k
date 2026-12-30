//! Simulation seat. No client imports and no privileged simulation actions.

use skylyn::{
    core::{ActorId, Authority, CommandSink, Delegation, Domain, Fact},
    ra2::CellKey,
};
use std::{cell::RefCell,collections::{BTreeMap,BTreeSet}};
use skylyn::ra2::runtime::seat;
use vera20k_sdk::{Category, Event, EventRecord, Find, NO_HANDLE, Op, Order, Trigger, prelude::*};
#[path = "../../shared/host.rs"]
mod host;
mod ingress;
/// Adapter capability boundary for W02 standard-seat facts. Shared host
/// projection calls these functions: the standard-player Bot links the sibling
/// SDK wrappers, while the legacy Copilot adapter isolates the old pin behind
/// its own conservative implementation of the same boundary.
mod adapter_facts {
    use vera20k_sdk::{Cell, EventRecord, Find, House, Op, Projectile, Prop, Status, Techno, TypeRef};

    pub(crate) fn own_selected(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::own_selected(u)
    }
    pub(crate) fn own_control_group(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::own_control_group(u)
    }
    pub(crate) fn team_script_member(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::team_script_member(u)
    }
    pub(crate) fn team_script_member_available() -> bool { true }
    /// The StandardPlayer seat reads the host team-script revocation axis.
    pub(crate) fn team_script_axis_applicable() -> bool { true }
    pub(crate) fn earned(h: House) -> Result<i64, Status> {
        vera20k_sdk::standard_player::earned(h)
    }
    pub(crate) fn is_cell_in_playfield(c: Cell) -> Result<bool, Status> {
        vera20k_sdk::standard_player::is_cell_in_playfield(c)
    }
    pub(crate) fn has_ground_grid() -> Result<bool, Status> {
        vera20k_sdk::standard_player::has_ground_grid()
    }
    pub(crate) fn map_extent() -> Result<(u16, u16), Status> {
        vera20k_sdk::standard_player::map_extent()
    }
    pub(crate) fn ground_extent() -> Result<(u16, u16), Status> {
        vera20k_sdk::standard_player::ground_extent()
    }
    pub(crate) fn can_repack_yard(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::can_repack_yard(u)
    }
    pub(crate) fn own_air_sortie_dock(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::own_air_sortie_dock(u)
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct StrikeInfo {
        pub kinds: u8,
        pub radius: u16,
    }
    pub(crate) fn strike_at(cell: Cell) -> Result<Option<StrikeInfo>, Status> {
        vera20k_sdk::standard_player::strike_at(cell).map(|info| info.map(|s| StrikeInfo {
            kinds: s.kinds,
            radius: s.radius,
        }))
    }
    pub(crate) fn own_sellable(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::own_sellable(u)
    }
    pub(crate) fn observed_weapon_ranges(u: Techno) -> Result<(i64, Option<i64>), Status> {
        vera20k_sdk::standard_player::observed_weapon_ranges(u)
    }
    pub(crate) fn strike_building_damage(u: Techno, kind: u8) -> Result<Option<i32>, Status> {
        vera20k_sdk::standard_player::strike_building_damage(u, kind)
    }
    pub(crate) fn strike_warning_query(me: House) -> Option<Find> {
        vera20k_sdk::standard_player::strike_warning_available()
            .then(|| Find::cells().seen_by(me).strike_warnings())
    }
    pub(crate) fn spyable(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::spyable(u)
    }
    pub(crate) fn repair_bay_available(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::repair_bay_available(u)
    }
    pub(crate) fn undeploy_origin(u: Techno) -> Result<Option<vera20k_sdk::Cell>, Status> {
        vera20k_sdk::standard_player::undeploy_origin(u)
    }
    pub(crate) fn repair_bay_visit_available(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::repair_bay_visit_available(u)
    }
    pub(crate) fn visible_crate(cell: vera20k_sdk::Cell) -> Result<bool, Status> {
        vera20k_sdk::standard_player::visible_crate(cell)
    }
    pub(crate) fn visible_crate_available() -> bool {
        vera20k_sdk::standard_player::visible_crate_available()
    }
    pub(crate) fn bunker_entry_available(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::bunker_entry_available(u)
    }
    pub(crate) fn own_garrison_available(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::own_garrison_available(u)
    }
    pub(crate) fn visible_bridge_needs_repair(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::visible_bridge_needs_repair(u)
    }
    pub(crate) fn visible_bridge_needs_repair_available() -> bool {
        vera20k_sdk::standard_player::visible_bridge_needs_repair_available()
    }
    pub(crate) fn engineer_type_facts(ty: TypeRef)
        -> Result<skylyn::ra2::l0::policy::asset_policy::EngineerTypeFacts, Status>
    {
        use vera20k_sdk::standard_player as sp;
        if !sp::engineer_target_rules_available() { return Err(Status::Unsupported); }
        let f = sp::engineer_target_flags(ty)?;
        Ok(skylyn::ra2::l0::policy::asset_policy::EngineerTypeFacts {
            building: f.building, repairable: f.repairable,
            considered_vehicle: f.considered_vehicle, bridge_hut: f.bridge_hut,
            occupiable: f.occupiable, capturable: f.capturable,
        })
    }
    pub(crate) fn condition_red() -> Result<f64, Status> {
        vera20k_sdk::standard_player::condition_red()
    }
    pub(crate) fn engineer_capture_level() -> Result<f32, Status> {
        vera20k_sdk::standard_player::engineer_capture_level()
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct OwnHandControl { pub selected: bool, pub group: i64, pub team_script_member: bool }
    pub(crate) fn own_hand_control(u: Techno) -> Result<OwnHandControl, Status> {
        let native = vera20k_sdk::standard_player::own_hand_control(u)?;
        Ok(OwnHandControl { selected: native.selected, group: native.group, team_script_member: native.team_script_member })
    }
    pub(crate) fn controlled_by_foreign(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::controlled_by_foreign(u)
    }
    pub(crate) fn own_liberation_controller(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::own_liberation_controller(u)
    }
    pub(crate) fn visible_enemy_invulnerable(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::visible_enemy_invulnerable(u)
    }
    pub(crate) fn liberation_target(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::liberation_target(u)
    }
    pub(crate) fn water_connected(a: Cell, b: Cell) -> Result<bool, Status> {
        vera20k_sdk::standard_player::water_connected(a, b)
    }
    pub(crate) fn grinder_enter_available(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::grinder_enter_available(u)
    }
    pub(crate) fn grinder_accept_by_available() -> bool {
        vera20k_sdk::standard_player::grinder_accept_by_available()
    }
    pub(crate) fn can_reach_by_available() -> bool {
        vera20k_sdk::standard_player::can_reach_by_available()
    }
    fn exact_pair_flag(actor: Techno, target: Techno, kind: u8) -> Result<bool, Status> {
        let available = match kind {
            0 => vera20k_sdk::standard_player::pair_can_take_building_available(),
            1 => vera20k_sdk::standard_player::can_garrison_by_available(),
            2 => vera20k_sdk::standard_player::grinder_accept_by_available(),
            3 => vera20k_sdk::standard_player::can_control_neutral_by_available(),
            4 => vera20k_sdk::standard_player::can_disarm_own_bomb_by_available(),
            5 => vera20k_sdk::standard_player::spy_uniform_matches_visible_enemy_available(),
            6 => vera20k_sdk::standard_player::own_bunker_contact_by_available(),
            7 => vera20k_sdk::standard_player::own_primary_same_group_available(),
            8 => vera20k_sdk::standard_player::bunker_entry_by_available(),
            9 => vera20k_sdk::standard_player::engineer_takes_in_one_available(),
            10 => vera20k_sdk::standard_player::parasite_reach_against_available(),
            11 => vera20k_sdk::standard_player::can_engage_by_available(),
            12 => vera20k_sdk::standard_player::c4_plantable_by_available(),
            13 => vera20k_sdk::standard_player::can_hurt_by_available(),
            14 => vera20k_sdk::standard_player::can_fire_at_by_available(),
            15 => vera20k_sdk::standard_player::engineer_repairs_building_by_available(),
            _ => false,
        };
        if !available { return Err(Status::Unsupported); }
        let cell = crate::client::get(target, Prop::Cell)?;
        let mut find = Find::objects().viewed_by_object(actor).near(Cell(cell), 2048);
        find = match kind {
            0 => find.pair_can_take_building(),
            1 => find.can_garrison_by(),
            2 => find.grinder_accept_by(),
            3 => find.can_control_neutral_by(),
            4 => find.can_disarm_own_bomb_by(),
            5 => find.spy_uniform_matches_visible_enemy(),
            6 => find.own_bunker_contact_by(),
            7 => find.own_primary_same_group(),
            8 => find.bunker_entry_by(),
            9 => find.engineer_takes_in_one(),
            10 => find.parasite_reach_against(),
            11 => find.can_engage_by(),
            12 => find.c4_plantable_by(),
            13 => find.can_hurt_by(),
            14 => find.can_fire_at_by(),
            15 => find.engineer_repairs_building_by(),
            _ => return Err(Status::Unsupported),
        };
        let mut after = 0i64;
        for _ in 0..8 {
            if crate::client::budget_left() < 45_000 { return Err(Status::Refused); }
            let mut buf = [0i64; 64];
            let (count, next) = find.page(&mut buf, after)?;
            if count > buf.len() { return Err(Status::Refused); }
            if buf[..count].iter().any(|raw| *raw == target.0) { return Ok(true); }
            if next == 0 { return Ok(false); }
            after = next;
        }
        Err(Status::Refused)
    }
    pub(crate) fn engineer_repairs_building_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 15)
    }
    pub(crate) fn engineer_repairs_building_by_available() -> bool {
        vera20k_sdk::standard_player::engineer_repairs_building_by_available()
    }
    pub(crate) fn pair_can_take_building(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 0)
    }
    pub(crate) fn can_garrison_by(actor: Techno, building: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, building, 1)
    }
    pub(crate) fn grinder_accept_by(actor: Techno, grinder: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, grinder, 2)
    }
    pub(crate) fn can_control_neutral_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 3)
    }
    pub(crate) fn can_control_neutral_by_available() -> bool {
        vera20k_sdk::standard_player::can_control_neutral_by_available()
    }
    pub(crate) fn can_disarm_own_bomb_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 4)
    }
    pub(crate) fn can_disarm_own_bomb_by_available() -> bool {
        vera20k_sdk::standard_player::can_disarm_own_bomb_by_available()
    }
    pub(crate) fn spy_uniform_matches_visible_enemy(actor: Techno, observer: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, observer, 5)
    }
    pub(crate) fn spy_uniform_matches_visible_enemy_available() -> bool {
        vera20k_sdk::standard_player::spy_uniform_matches_visible_enemy_available()
    }
    pub(crate) fn own_bunker_contact_by(actor: Techno, site: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, site, 6)
    }
    pub(crate) fn own_bunker_contact_by_available() -> bool {
        vera20k_sdk::standard_player::own_bunker_contact_by_available()
    }
    pub(crate) fn own_primary_same_group(candidate: Techno, peer: Techno) -> Result<bool, Status> {
        exact_pair_flag(candidate, peer, 7)
    }
    pub(crate) fn bunker_entry_by(actor: Techno, site: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, site, 8)
    }
    pub(crate) fn engineer_takes_in_one(actor: Techno, building: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, building, 9)
    }
    pub(crate) fn engineer_takes_in_one_available() -> bool {
        vera20k_sdk::standard_player::engineer_takes_in_one_available()
    }
    pub(crate) fn parasite_reach_against(actor: Techno, victim: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, victim, 10)
    }
    pub(crate) fn can_engage_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 11)
    }
    pub(crate) fn can_engage_by_available() -> bool {
        vera20k_sdk::standard_player::can_engage_by_available()
    }
    pub(crate) fn c4_plantable_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 12)
    }
    pub(crate) fn can_hurt_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 13)
    }
    pub(crate) fn can_hurt_by_available() -> bool {
        vera20k_sdk::standard_player::can_hurt_by_available()
    }
    pub(crate) fn can_fire_at_by(actor: Techno, target: Techno) -> Result<bool, Status> {
        exact_pair_flag(actor, target, 14)
    }
    pub(crate) fn can_fire_at_by_available() -> bool {
        vera20k_sdk::standard_player::can_fire_at_by_available()
    }
    pub(crate) fn mission_available() -> bool { vera20k_sdk::standard_player::mission_available() }
    pub(crate) fn mission(u: Techno) -> Result<i64, Status> { vera20k_sdk::standard_player::mission(u) }
    pub(crate) fn target_available() -> bool { vera20k_sdk::standard_player::target_available() }
    pub(crate) fn target(u: Techno) -> Result<i64, Status> { vera20k_sdk::standard_player::target(u) }
    pub(crate) fn destination_available() -> bool { vera20k_sdk::standard_player::destination_available() }
    pub(crate) fn destination(u: Techno) -> Result<i64, Status> { vera20k_sdk::standard_player::destination(u) }
    pub(crate) fn target_in_range_available() -> bool { vera20k_sdk::standard_player::target_in_range_available() }
    pub(crate) fn target_in_range(u: Techno) -> Result<bool, Status> { vera20k_sdk::standard_player::target_in_range(u) }
    pub(crate) fn can_fire_at_target_available() -> bool { vera20k_sdk::standard_player::can_fire_at_target_available() }
    pub(crate) fn can_fire_at_target(u: Techno) -> Result<bool, Status> { vera20k_sdk::standard_player::can_fire_at_target(u) }
    pub(crate) fn is_deployed_available() -> bool { vera20k_sdk::standard_player::is_deployed_available() }
    pub(crate) fn is_deployed(u: Techno) -> Result<bool, Status> { vera20k_sdk::standard_player::is_deployed(u) }
    pub(crate) fn c4_plantable_by_available() -> bool {
        vera20k_sdk::standard_player::c4_plantable_by_available()
    }
    pub(crate) fn visible_bomb_attachment_available() -> bool {
        vera20k_sdk::standard_player::visible_bomb_attachment_available()
    }
    pub(crate) fn visible_bomb_attachment(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::visible_bomb_attachment(u)
    }
    pub(crate) fn parasite_reach_against_available() -> bool {
        vera20k_sdk::standard_player::parasite_reach_against_available()
    }
    pub(crate) fn spy_class_effect_mask_available() -> bool {
        vera20k_sdk::standard_player::spy_class_effect_mask_available()
    }
    pub(crate) fn spy_class_effect_mask(house: House) -> Result<i64, Status> {
        vera20k_sdk::standard_player::spy_class_effect_mask(house)
    }
    pub(crate) fn spy_class_effect_observed_available() -> bool {
        vera20k_sdk::standard_player::spy_class_effect_observed_available()
    }
    pub(crate) fn spy_class_effect_observed(house: House, class: u8) -> Result<bool, Status> {
        vera20k_sdk::standard_player::spy_class_effect_observed(house, class)
    }
    pub(crate) fn bunker_entry_by_available() -> bool {
        vera20k_sdk::standard_player::bunker_entry_by_available()
    }
    pub(crate) fn current_producer_available() -> bool {
        vera20k_sdk::standard_player::current_producer_available()
    }
    pub(crate) fn current_producer(ty: i64) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::current_producer(vera20k_sdk::TypeRef(ty))
    }
    pub(crate) fn pending_production_commands_available() -> bool {
        vera20k_sdk::standard_player::pending_production_commands_available()
    }
    pub(crate) fn pending_production_commands(house: House) -> Result<bool, Status> {
        vera20k_sdk::standard_player::pending_production_commands(house)
    }
    pub(crate) fn pending_primary_commands_available() -> bool {
        vera20k_sdk::standard_player::pending_primary_commands_available()
    }
    pub(crate) fn pending_primary_commands(house: House) -> Result<bool, Status> {
        vera20k_sdk::standard_player::pending_primary_commands(house)
    }
    pub(crate) fn own_primary_factory_available() -> bool {
        vera20k_sdk::standard_player::own_primary_factory_available()
    }
    pub(crate) fn own_primary_factory(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::own_primary_factory(u)
    }
    pub(crate) fn own_primary_selectable_available() -> bool {
        vera20k_sdk::standard_player::own_primary_selectable_available()
    }
    pub(crate) fn own_primary_selectable(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::own_primary_selectable(u)
    }
    pub(crate) fn own_primary_same_group_available() -> bool {
        vera20k_sdk::standard_player::own_primary_same_group_available()
    }
    pub(crate) fn super_actor_observable_available() -> bool {
        vera20k_sdk::standard_player::super_actor_observable_available()
    }
    pub(crate) fn super_actor_observable(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::super_actor_observable(u)
    }
    pub(crate) fn intelligence_contact(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::intelligence_contact(u)
    }
    pub(crate) fn intelligence_contact_available() -> bool {
        vera20k_sdk::standard_player::intelligence_contact_available()
    }
    pub(crate) fn own_super_eta(raw: i64) -> Result<Option<i64>, Status> {
        if !vera20k_sdk::standard_player::own_super_eta_available() { return Err(Status::Unsupported); }
        vera20k_sdk::standard_player::own_super_eta(vera20k_sdk::SuperWeapon(raw))
    }
    pub(crate) fn own_super_eta_available() -> bool {
        vera20k_sdk::standard_player::own_super_eta_available()
    }
    pub(crate) fn chrono_source_cell(raw: i64) -> Result<Cell, Status> {
        if !vera20k_sdk::standard_player::chrono_source_cell_available() { return Err(Status::Unsupported); }
        vera20k_sdk::standard_player::chrono_source_cell(vera20k_sdk::SuperWeapon(raw))
    }
    pub(crate) fn chrono_source_cell_available() -> bool {
        vera20k_sdk::standard_player::chrono_source_cell_available()
    }
    pub(crate) fn own_chrono_eligible_by(actor: Techno, sw_raw: i64) -> Result<bool, Status> {
        if !vera20k_sdk::standard_player::own_chrono_eligible_available() { return Err(Status::Unsupported); }
        let mut find = Find::super_weapons().viewed_by_object(actor).own_chrono_eligible();
        let mut after = 0i64;
        for _ in 0..8 {
            if crate::client::budget_left() < 45_000 { return Err(Status::Refused); }
            let mut buf = [0i64; 32];
            let (count, next) = find.page(&mut buf, after)?;
            if count > buf.len() { return Err(Status::Refused); }
            if buf[..count].iter().any(|raw| *raw == sw_raw) { return Ok(true); }
            if next == 0 { return Ok(false); }
            after = next;
        }
        Err(Status::Refused)
    }
    pub(crate) fn own_chrono_eligible_available() -> bool {
        vera20k_sdk::standard_player::own_chrono_eligible_available()
    }
    fn page_object_list(mut find: Find) -> Result<Vec<Techno>, Status> {
        let mut out = Vec::new();
        let mut after = 0i64;
        for _ in 0..8 {
            if crate::client::budget_left() < 45_000 { return Err(Status::Refused); }
            let mut buf = [0i64; 64];
            let (count, next) = find.page(&mut buf, after)?;
            if count > buf.len() { return Err(Status::Refused); }
            for raw in &buf[..count] {
                if *raw <= 0 { return Err(Status::Refused); }
                if out.len() >= 128 { return Err(Status::Refused); }
                out.push(Techno(*raw));
            }
            if next == 0 { return Ok(out); }
            after = next;
        }
        Err(Status::Refused)
    }
    pub(crate) fn visible_bridge_repair_huts() -> Result<Vec<Techno>, Status> {
        if !vera20k_sdk::standard_player::visible_bridge_needs_repair_available() { return Err(Status::Unsupported); }
        page_object_list(Find::objects().visible_bridge_repair_huts())
    }
    pub(crate) fn visible_bomb_carriers(house: House) -> Result<Vec<Techno>, Status> {
        if !vera20k_sdk::standard_player::visible_bomb_attachment_available() { return Err(Status::Unsupported); }
        page_object_list(Find::objects().owned_by(house).where_prop(Prop::VisibleBombAttachment, Op::Eq, 1))
    }
    pub(crate) fn own_rearm_start(u: Techno) -> Result<Option<i64>, Status> {
        vera20k_sdk::standard_player::own_rearm_start(u)
    }
    pub(crate) fn own_rearm_start_available() -> bool {
        vera20k_sdk::standard_player::own_rearm_start_available()
    }
    pub(crate) fn naval_contact_visible(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::naval_contact_visible(u)
    }
    pub(crate) fn naval_contact_visible_available() -> bool {
        vera20k_sdk::standard_player::naval_contact_visible_available()
    }
    pub(crate) fn naval_contact_sensed_at(c: Cell) -> Result<bool, Status> {
        c.naval_contact_sensed_at()
    }
    pub(crate) fn naval_contact_sensed_at_available() -> bool {
        vera20k_sdk::standard_player::naval_contact_sensed_at_available()
    }
    pub(crate) fn is_campaign() -> Result<bool, Status> {
        vera20k_sdk::standard_player::is_campaign()
    }
    pub(crate) fn visible_passive_structure(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::visible_passive_structure(u)
    }
    pub(crate) fn visible_passive_structure_available() -> bool {
        vera20k_sdk::standard_player::visible_passive_structure_available()
    }
    pub(crate) fn wall_at(c: Cell) -> Result<bool, Status> {
        c.wall_at()
    }
    pub(crate) fn wall_owner(c: Cell) -> Result<Option<House>, Status> {
        c.wall_owner()
    }
    pub(crate) fn wall_at_available() -> bool {
        vera20k_sdk::standard_player::wall_at_available()
    }
    pub(crate) fn wall_owner_at_available() -> bool {
        vera20k_sdk::standard_player::wall_owner_at_available()
    }
    pub(crate) fn cell_visible_available() -> bool {
        vera20k_sdk::standard_player::cell_visible_available()
    }
    pub(crate) fn cell_visible(c: Cell) -> Result<bool, Status> {
        vera20k_sdk::standard_player::cell_visible(c)
    }
    pub(crate) fn ground_walkable_available() -> bool {
        vera20k_sdk::standard_player::ground_walkable_available()
    }
    pub(crate) fn known_placeable_available() -> bool {
        vera20k_sdk::standard_player::known_placeable_available()
    }
    pub(crate) fn building_perimeter_rows_available() -> bool {
        vera20k_sdk::standard_player::building_perimeter_rows_available()
    }
    pub(crate) fn clear_for_deploy_available() -> bool {
        vera20k_sdk::standard_player::clear_for_deploy_available()
    }
    pub(crate) fn wall_site_admits_available() -> bool {
        vera20k_sdk::standard_player::wall_site_admits_available()
    }
    pub(crate) fn occupiable_buildings_available() -> bool {
        vera20k_sdk::standard_player::occupiable_buildings_available()
    }
    pub(crate) fn placement_admits_available() -> bool {
        vera20k_sdk::standard_player::placement_admits_available()
    }
    pub(crate) fn occupiable_buildings(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::occupiable_buildings(u)
    }
    pub(crate) fn incoming_shot_primary_fields(u: Techno)
        -> Result<vera20k_sdk::standard_player::IncomingShotPrimaryFields, Status> {
        vera20k_sdk::standard_player::incoming_shot_primary_fields(u)
    }
    pub(crate) fn incoming_shot_count(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::incoming_shot_count(u)
    }
    pub(crate) fn incoming_shot_min_frames(u: Techno) -> Result<Option<i64>, Status> {
        vera20k_sdk::standard_player::incoming_shot_min_frames(u)
    }
    pub(crate) fn incoming_shot_damage(u: Techno) -> Result<Option<i64>, Status> {
        vera20k_sdk::standard_player::incoming_shot_damage(u)
    }
    pub(crate) fn incoming_shot_warhead(u: Techno) -> Result<Option<TypeRef>, Status> {
        vera20k_sdk::standard_player::incoming_shot_warhead(u)
    }
    pub(crate) fn incoming_shot_impact_cell(u: Techno) -> Result<Option<Cell>, Status> {
        vera20k_sdk::standard_player::incoming_shot_impact_cell(u)
    }
    pub(crate) fn incoming_shot_source(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::incoming_shot_source(u)
    }
    pub(crate) fn incoming_shot_projectile(u: Techno) -> Result<Option<Projectile>, Status> {
        vera20k_sdk::standard_player::incoming_shot_projectile(u)
    }
    pub(crate) fn incoming_shot_homing(u: Techno) -> Result<Option<bool>, Status> {
        vera20k_sdk::standard_player::incoming_shot_homing(u)
    }
    pub(crate) fn incoming_shot_count_available() -> bool { vera20k_sdk::standard_player::incoming_shot_count_available() }
    pub(crate) fn incoming_shot_min_frames_available() -> bool { vera20k_sdk::standard_player::incoming_shot_min_frames_available() }
    pub(crate) fn incoming_shot_damage_available() -> bool { vera20k_sdk::standard_player::incoming_shot_damage_available() }
    pub(crate) fn incoming_shot_warhead_available() -> bool { vera20k_sdk::standard_player::incoming_shot_warhead_available() }
    pub(crate) fn incoming_shot_impact_cell_available() -> bool { vera20k_sdk::standard_player::incoming_shot_impact_cell_available() }
    pub(crate) fn incoming_shot_source_available() -> bool { vera20k_sdk::standard_player::incoming_shot_source_available() }
    pub(crate) fn incoming_shot_projectile_available() -> bool { vera20k_sdk::standard_player::incoming_shot_projectile_available() }
    pub(crate) fn incoming_shot_homing_available() -> bool { vera20k_sdk::standard_player::incoming_shot_homing_available() }
    pub(crate) fn wall_upper_damage(c: Cell) -> Result<u8, Status> {
        vera20k_sdk::standard_player::wall_upper_damage(c)
    }
    pub(crate) fn foreign_yard(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::foreign_yard(u)
    }
    pub(crate) fn eligible_factory_available() -> bool { vera20k_sdk::standard_player::eligible_factory_available() }
    pub(crate) fn wall_upper_damage_available() -> bool { vera20k_sdk::standard_player::wall_upper_damage_available() }
    pub(crate) fn foreign_yard_available() -> bool { vera20k_sdk::standard_player::foreign_yard_available() }
    pub(crate) fn deploy_admits_at_available() -> bool { vera20k_sdk::standard_player::deploy_admits_at_available() }
    pub(crate) fn deploy_site_admits_available() -> bool { vera20k_sdk::standard_player::deploy_site_admits_available() }
    pub(crate) fn super_target_admits_available() -> bool { vera20k_sdk::standard_player::super_target_admits_available() }
    pub(crate) fn super_affected_available() -> bool { vera20k_sdk::standard_player::super_affected_available() }
    pub(crate) fn super_capture_eligible_available() -> bool { vera20k_sdk::standard_player::super_capture_eligible_available() }
    pub(crate) fn ground_walkable(c: Cell) -> Result<bool, Status> {
        vera20k_sdk::standard_player::ground_walkable(c)
    }
    pub(crate) fn pair_can_take_building_available() -> bool {
        vera20k_sdk::standard_player::pair_can_take_building_available()
    }
    pub(crate) fn can_garrison_by_available() -> bool {
        vera20k_sdk::standard_player::can_garrison_by_available()
    }
    pub(crate) fn shore_reach_by_available() -> bool {
        vera20k_sdk::standard_player::shore_reach_by_available()
    }
    /// Own alive on-map structures only; the Host answers factory facts for
    /// own active structures. A partial scan is an error (unknown), never an
    /// empty factory list.
    pub(crate) fn own_structures(house: House) -> Result<Vec<Techno>, Status> {
        page_object_list(Find::objects().owned_by(house)
            .where_prop(Prop::Category, Op::Eq, vera20k_sdk::Category::Building as i64)
            .where_prop(Prop::OnMap, Op::Eq, 1)
            .where_prop(Prop::HealthPercent, Op::Gt, 0))
    }
    pub(crate) fn factory_queued_cost(house: House, line: i64) -> Result<i64, Status> {
        use vera20k_sdk::standard_player::{self as native, FactoryKind};
        let kind = match line {
            0 => FactoryKind::Building,
            1 => FactoryKind::Defense,
            2 => FactoryKind::Infantry,
            3 => FactoryKind::Vehicle,
            4 => FactoryKind::Naval,
            5 => FactoryKind::Aircraft,
            _ => return Err(Status::Unsupported),
        };
        if native::uses_per_factory_queues(house)? {
            // Independent queues keep the house slot absent. The house-level
            // Queued count reflects only owner_view's first holder, so exact
            // queued-entry cost is resolvable only for one unambiguous holder
            // with no extra queued entries. Multiple work holders, queued
            // entries, waiting demands, NativeFactory queue entries or any
            // unreadable/old-Host fact stay Unknown rather than understating
            // the active held product's remaining balance in commitments.
            if !native::house_factory_slot_available(kind)
                || !native::building_factory_available(kind)
                || !native::native_building_factory_available()
            {
                return Err(Status::Unsupported);
            }
            fn work_cost(f: &native::BuildingFactory) -> (u32, bool, i64) {
                let has_work = f.product != 0 || f.queued != 0 || f.balance_owed != 0
                    || f.progress != 0 || f.waiting != 0 || f.queued_cost != 0 || f.on_hold;
                if !has_work { return (0, false, 0); }
                (1, f.waiting > 0 || f.queued_cost > 0 || f.queued > 1, f.queued_cost)
            }
            let structures = own_structures(house)?;
            let mut holders = 0u32;
            let mut ambiguous = false;
            let mut total = 0i64;
            if let Some(slot) = native::house_factory_slot(house, kind)? {
                let (h, a, c) = work_cost(&crate::per_factory::factory_slot_from_house(slot));
                holders = holders.saturating_add(h);
                ambiguous |= a;
                total = total.saturating_add(c);
            }
            for building in structures {
                if crate::client::budget_left() < 45_000 { return Err(Status::Refused); }
                if let Some(slot) = native::building_factory(building, kind)? {
                    let (h, a, c) = work_cost(&slot);
                    holders = holders.saturating_add(h);
                    ambiguous |= a;
                    total = total.saturating_add(c);
                }
                match native::native_building_factory(building) {
                    Ok(Some(nf)) => {
                        let has_work = nf.product != 0 || nf.queued != 0 || nf.balance_owed != 0
                            || nf.progress != 0 || nf.on_hold;
                        if has_work {
                            holders = holders.saturating_add(1);
                            if nf.queued > 1 || (nf.product == 0 && nf.queued > 0) {
                                ambiguous = true;
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => return Err(e),
                }
            }
            if ambiguous || holders > 1 { return Err(Status::Unsupported); }
            return Ok(total.min(i64::from(i32::MAX)));
        }
        native::factory_queued_cost(house, kind)
    }
    pub(crate) fn has_parasite(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::has_parasite(u)
    }
    pub(crate) fn own_tank_bunker(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::own_tank_bunker(u)
    }
    pub(crate) fn rules_supported() -> bool {
        // ABI Table::Property = 2; capability probe distinguishes a legacy
        // Host without RulesComplete from a supported-but-incomplete read.
        vera20k_sdk::standard_player::rules_complete_available()
    }
    pub(crate) fn rules_complete() -> Result<bool, Status> {
        vera20k_sdk::standard_player::rules_complete()
    }
    pub(crate) fn rules_digest() -> Result<u64, Status> {
        vera20k_sdk::standard_player::rules_digest()
    }

    /// Visible projectile projection for the W10 ground danger review.
    /// Host scope 9 is seat-gated (own/allied/currently sighted cells); no
    /// source/target/velocity/eta is read. `impact`/`homing` are None when
    /// the host property is unsupported/unknown, never guessed.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ProjectileView {
        pub raw: i64,
        pub ty: i64,
        pub cell: i64,
        pub impact: Option<i64>,
        pub homing: Option<bool>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum SaleReason {
        Building,
        Unit,
    }
    /// Exact own-seat sale fact. Both Sold and SaleRefund carry the same
    /// refund/object payload; the consumer deduplicates them and never sums
    /// two credits.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct SaleFact {
        pub house: House,
        pub object: Techno,
        pub object_type: i64,
        pub refund: i64,
        pub reason: SaleReason,
    }
    fn map_sale(f: vera20k_sdk::standard_player::SaleFact) -> SaleFact {
        SaleFact {
            house: f.house,
            object: f.object,
            object_type: f.object_type.0,
            refund: f.refund,
            reason: match f.reason {
                vera20k_sdk::standard_player::SaleReason::Building => SaleReason::Building,
                vera20k_sdk::standard_player::SaleReason::Unit => SaleReason::Unit,
            },
        }
    }
    pub(crate) fn sold(e: &EventRecord, own: House) -> Result<SaleFact, Status> {
        vera20k_sdk::standard_player::sold(e, own).map(map_sale)
    }
    pub(crate) fn sale_refund(e: &EventRecord, own: House) -> Result<SaleFact, Status> {
        vera20k_sdk::standard_player::sale_refund(e, own).map(map_sale)
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ProductionCancelledFact {
        pub house: House,
        pub product: Techno,
        pub product_type: i64,
        pub refund: i64,
        pub balance_owed: i64,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct RepairToggledFact {
        pub house: House,
        pub building: Techno,
        pub building_type: i64,
        pub on: bool,
        pub previous: bool,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum GrinderRefundSource { Victim, Cargo, Parasite }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct GrinderRefundFact {
        pub house: House, pub victim: Techno, pub victim_type: i64, pub refund: i64, pub source: GrinderRefundSource,
    }
    pub(crate) fn grinder_refund_credited(e: &EventRecord, own: House) -> Result<GrinderRefundFact, Status> {
        vera20k_sdk::standard_player::grinder_refund_credited(e, own).map(|f| GrinderRefundFact {
            house: f.house, victim: f.victim, victim_type: f.victim_type.0, refund: f.refund,
            source: match f.source {
                vera20k_sdk::standard_player::GrinderRefundSource::Victim => GrinderRefundSource::Victim,
                vera20k_sdk::standard_player::GrinderRefundSource::Cargo => GrinderRefundSource::Cargo,
                vera20k_sdk::standard_player::GrinderRefundSource::Parasite => GrinderRefundSource::Parasite,
            },
        })
    }
    pub(crate) fn repair_toggled(e: &EventRecord, own: House) -> Result<RepairToggledFact, Status> {
        vera20k_sdk::standard_player::repair_toggled(e, own).map(|f| RepairToggledFact {
            house: f.house,
            building: f.building,
            building_type: f.building_type.0,
            on: f.on,
            previous: f.previous,
        })
    }
    pub(crate) fn grinder_refund(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::grinder_refund(u)
    }
    pub(crate) fn repair_quote_cost(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::repair_quote_cost(u)
    }
    pub(crate) fn production_cancelled(e: &EventRecord, own: House) -> Result<ProductionCancelledFact, Status> {
        vera20k_sdk::standard_player::production_cancelled(e, own).map(|f| ProductionCancelledFact {
            house: f.house,
            product: f.product,
            product_type: f.product_type.0,
            refund: f.refund,
            balance_owed: f.balance_owed,
        })
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum ErrandEffectKind {
        SuicideDetonated, BombExploded, C4Planted, C4Exploded,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ErrandEffectFact {
        pub house: House,
        pub actor: Techno,
        pub target: Techno,
        pub actor_type: i64,
        pub at: u64,
        pub kind: ErrandEffectKind,
    }
    pub(crate) fn errand_effect(e: &EventRecord, own: House) -> Result<ErrandEffectFact, Status> {
        let f = vera20k_sdk::standard_player::errand_effect(e, own)?;
        let at = u64::try_from(f.at).map_err(|_| Status::Refused)?;
        Ok(ErrandEffectFact {
            house: f.house, actor: f.actor, target: f.target,
            actor_type: f.actor_type.0, at,
            kind: match f.kind {
                vera20k_sdk::standard_player::ErrandEffectKind::SuicideDetonated => ErrandEffectKind::SuicideDetonated,
                vera20k_sdk::standard_player::ErrandEffectKind::BombExploded => ErrandEffectKind::BombExploded,
                vera20k_sdk::standard_player::ErrandEffectKind::C4Planted => ErrandEffectKind::C4Planted,
                vera20k_sdk::standard_player::ErrandEffectKind::C4Exploded => ErrandEffectKind::C4Exploded,
            },
        })
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ProjectilePageStep {
        Continue(usize),
        Last(usize),
        Truncated(usize),
        Invalid,
    }

    // Stable creation-ID order, inclusive after, and 0 as the only terminal
    // cursor. Empty advancing pages are legitimate when scan fuel is spent.
    fn projectile_page_step(page: &[i64], count: usize, after: i64, next: i64,
        remaining: usize) -> ProjectilePageStep
    {
        if count > page.len()
            || page[..count].iter().any(|&raw| raw <= 0 || raw < after)
            || page[..count].windows(2).any(|pair| pair[0] >= pair[1])
            || (next != 0 && (next <= after
                || page[..count].last().is_some_and(|&last| next <= last)))
        {
            return ProjectilePageStep::Invalid;
        }
        if count > remaining {
            ProjectilePageStep::Truncated(remaining)
        } else if next == 0 {
            ProjectilePageStep::Last(count)
        } else if count == remaining {
            ProjectilePageStep::Truncated(count)
        } else {
            ProjectilePageStep::Continue(count)
        }
    }

    #[cfg(test)]
    #[test]
    fn projectile_page_prefix_truthfulness() {
        use ProjectilePageStep::*;
        assert_eq!(projectile_page_step(&[10, 20], 2, 10, 21, 3), Continue(2));
        assert_eq!(projectile_page_step(&[10, 20], 2, 10, 0, 2), Last(2));
        assert_eq!(projectile_page_step(&[10, 20], 2, 10, 21, 2), Truncated(2));
        assert_eq!(projectile_page_step(&[10, 20], 2, 10, 0, 1), Truncated(1));
        assert_eq!(projectile_page_step(&[0, 0], 0, 10, 19, 3), Continue(0));
        assert_eq!(projectile_page_step(&[0, 0], 0, 10, 0, 3), Last(0));
        assert_eq!(projectile_page_step(&[10, 20], 3, 10, 21, 3), Invalid);
        assert_eq!(projectile_page_step(&[10, 10], 2, 10, 21, 3), Invalid);
        assert_eq!(projectile_page_step(&[20, 10], 2, 10, 21, 3), Invalid);
        assert_eq!(projectile_page_step(&[9, 20], 2, 10, 21, 3), Invalid);
        assert_eq!(projectile_page_step(&[10, 20], 2, 10, 20, 3), Invalid);
        assert_eq!(projectile_page_step(&[0, 0], 0, 10, 10, 3), Invalid);
    }

    /// Preserve the lawful prefix on page/row/budget exhaustion. The bool
    /// certifies the visible catalog only, never hidden projectiles or exact
    /// per-target secondary payloads.
    pub(crate) fn visible_projectiles(floor: i32) -> Result<(Vec<ProjectileView>, bool), Status> {
        const MAX_PAGES: u16 = 16;
        const MAX_ROWS: usize = 256;
        const PAGE_CAP: usize = 64;
        let mut find = Find::projectiles();
        let mut after = 0i64;
        let mut pages = 0u16;
        let mut raws: Vec<i64> = Vec::new();
        let mut complete = true;
        loop {
            // The generic find can spend a large fraction of guest fuel.
            if pages >= MAX_PAGES || crate::client::budget_left() < floor.max(300_000) {
                complete = false;
                break;
            }
            let mut page = [0i64; PAGE_CAP];
            let (count, next) = match find.page(&mut page, after) {
                Ok(page) => page,
                Err(_) if raws.is_empty() => return Err(Status::Unsupported),
                Err(_) => { complete = false; break; }
            };
            let remaining = MAX_ROWS.saturating_sub(raws.len());
            pages += 1;
            match projectile_page_step(&page, count, after, next, remaining) {
                ProjectilePageStep::Continue(take) => {
                    raws.extend_from_slice(&page[..take]);
                    after = next;
                }
                ProjectilePageStep::Last(take) => {
                    raws.extend_from_slice(&page[..take]);
                    break;
                }
                ProjectilePageStep::Truncated(take) => {
                    raws.extend_from_slice(&page[..take]);
                    complete = false;
                    break;
                }
                ProjectilePageStep::Invalid => {
                    // A malformed page is not evidence; retain only prior pages.
                    complete = false;
                    break;
                }
            }
        }
        let mut out = Vec::with_capacity(raws.len());
        for raw in raws {
            if crate::client::budget_left() < floor {
                complete = false;
                break;
            }
            let p = Projectile(raw);
            let ty = match vera20k_sdk::standard_player::projectile_type(p) {
                Ok(v) if v.0 > 0 => v.0,
                _ => { complete = false; continue; }
            };
            let cell = match vera20k_sdk::standard_player::projectile_cell(p) {
                Ok(v) if v.0 > 0 => v.0,
                _ => { complete = false; continue; }
            };
            let impact = vera20k_sdk::standard_player::projectile_impact_cell(p)
                .ok()
                .map(|c| c.0);
            let homing = vera20k_sdk::standard_player::projectile_homing(p).ok();
            out.push(ProjectileView { raw, ty, cell, impact, homing });
        }
        Ok((out, complete))
    }
    pub(crate) fn factory_handoff(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::factory_handoff(u)
    }
    pub(crate) fn warping(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::warping(u)
    }
    pub(crate) fn repairing(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::repairing(u)
    }
    pub(crate) fn repair_bay(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::repair_bay(u)
    }
    pub(crate) fn building_repairing(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::building_repairing(u)
    }
    pub(crate) fn invulnerability_left(u: Techno) -> Result<u32, Status> {
        vera20k_sdk::standard_player::invulnerability_left(u)
    }
    pub(crate) fn occupied_reach(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::occupied_reach(u)
    }
    pub(crate) fn active_weapon(u: Techno) -> Result<i64, Status> {
        vera20k_sdk::standard_player::active_weapon(u)
    }
    pub(crate) fn controlled_by_own(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::controlled_by_own(u)
    }
    pub(crate) fn controller(u: Techno) -> Result<Option<Techno>, Status> {
        vera20k_sdk::standard_player::controller(u)
    }
    pub(crate) fn control_immune(u: Techno) -> Result<bool, Status> {
        vera20k_sdk::standard_player::control_immune(u)
    }
}
#[cfg(feature = "host-probes")]
mod probe;
const MIN_BUDGET: i32 = 90000;
/// P0-05: this adapter submits through the ticketed `standard_player::order_at` host protocol.
pub(crate) const ADAPTER_TICKETED: bool = true;
fn native_mineral_view_available() -> bool {
    vera20k_sdk::standard_player::ore_stock_available()
}
fn mineral_prop() -> Prop { Prop::OreStock }
mod client {
    use vera20k_sdk::{Find, Rules, Status};
    pub use vera20k_sdk::{budget_left, frame, get, log, lookup, name_of};
    pub fn rules_get<'a>(s: &str, k: &str, b: &'a mut [u8]) -> Result<&'a str, Status> {
        Rules::get(s, k, b)
    }
    pub fn find_page(q: &mut Find, o: &mut [i64], a: i64) -> Result<(usize, i64), Status> {
        q.page(o, a)
    }
}
fn purchase_cost(ty: TypeRef) -> Result<i64, vera20k_sdk::Status> {
    vera20k_sdk::standard_player::build_cost(ty)
}
/// ECON-GAP-01: exact per-holder factory projection under
/// `UsesPerFactoryQueues`. Reuses only appended `Factory.<Kind>.*`,
/// `NativeFactory.*` and `UsesPerFactoryQueues` properties (no new ABI IDs);
/// every read is an own-house/own-structure StandardPlayer read enforced by
/// the Host. Any unavailable/ambiguous holder stays Unknown, never Empty.
mod per_factory {
    use skylyn::ra2::runtime::{Line, production::{FactoryFact, ProductFact}};
    use vera20k_sdk::{House, Prop, Status};
    use vera20k_sdk::standard_player::{self as native, BuildingFactory, FactoryKind,
        HouseFactorySlot, NativeBuildingFactory};

    /// Scope order of `production::SCOPES` / `Facts` (Vehicle before Infantry).
    pub(crate) const KIND_ORDER: [FactoryKind; 6] = [
        FactoryKind::Building, FactoryKind::Defense, FactoryKind::Vehicle,
        FactoryKind::Infantry, FactoryKind::Naval, FactoryKind::Aircraft,
    ];

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct PerFactoryProjection {
        pub(crate) line: Line,
        pub(crate) fact: FactoryFact,
        /// The single clean held product, when `fact` is a Product.
        pub(crate) held: Option<BuildingFactory>,
    }
    impl PerFactoryProjection {
        fn unknown() -> Self {
            Self { line: Line::OpaqueDebt, fact: FactoryFact::Unknown, held: None }
        }
    }

    pub(crate) fn factory_slot_from_house(slot: HouseFactorySlot) -> BuildingFactory {
        let f = slot.factory;
        BuildingFactory {
            generation: f.generation, product: f.product, product_entity: f.product_entity,
            queued: f.queued, progress: f.progress, ready: f.ready, balance_owed: f.balance_owed,
            suspended: f.suspended, on_hold: f.on_hold, waiting: 0,
            queued_cost: slot.queued_cost,
        }
    }
    pub(crate) fn factory_slot_from_native(nf: NativeBuildingFactory) -> BuildingFactory {
        BuildingFactory {
            generation: nf.generation, product: nf.product, product_entity: nf.product_entity,
            queued: nf.queued, progress: nf.progress, ready: nf.ready,
            balance_owed: nf.balance_owed, suspended: nf.suspended, on_hold: nf.on_hold,
            waiting: 0,
            // NativeFactory exposes no queued cost. An active-only holder
            // (queued == 1) has no queued entries; queued > 1 stays opaque.
            queued_cost: 0,
        }
    }

    /// One holder's line, mirroring `project_factory_line`. Waiting demands
    /// and queued-entry costs beyond the single held product are positive
    /// work with no attributable product: opaque, never Empty/idle.
    pub(crate) fn building_factory_line(f: &BuildingFactory) -> Line {
        if f.waiting > 0 || f.queued_cost > 0 {
            return Line::OpaqueDebt;
        }
        let line = Line::from_native(f.product, f.queued, i64::from(f.ready));
        match line {
            Line::Empty if f.balance_owed > 0 => Line::OpaqueDebt,
            Line::Empty if f.progress != 0 || f.on_hold => Line::Contested,
            Line::Ready(_) if f.balance_owed > 0 || f.progress != 100 || f.on_hold =>
                Line::OpaqueDebt,
            Line::Busy(_) if f.progress == 100 => Line::OpaqueDebt,
            _ => line,
        }
    }

    /// Project every observed holder of one command scope into the Runtime's
    /// single per-scope fact:
    /// - no positive holder work -> Empty;
    /// - exactly one clean held product -> Product (exact holder entity,
    ///   generation, remaining balance and ready state);
    /// - opaque/extra work or more than one held product -> Unknown (one
    ///   Fact cannot attribute which holder a collect/receipt would settle).
    pub(crate) fn project_per_factory_kind(slots: &[(i64, BuildingFactory)])
        -> PerFactoryProjection
    {
        let mut product: Option<(BuildingFactory, Line)> = None;
        for (_, f) in slots {
            let line = building_factory_line(f);
            match line {
                Line::Empty => {}
                Line::Busy(ty) | Line::Ready(ty)
                    if f.product == ty && f.product_entity.is_some() =>
                {
                    if product.is_some() {
                        return PerFactoryProjection::unknown();
                    }
                    product = Some((*f, line));
                }
                _ => return PerFactoryProjection::unknown(),
            }
        }
        match product {
            None => PerFactoryProjection {
                line: Line::Empty, fact: FactoryFact::Empty, held: None,
            },
            Some((f, line)) => {
                let Some(entity) = f.product_entity.filter(|id| *id > 0) else {
                    return PerFactoryProjection::unknown();
                };
                PerFactoryProjection {
                    line,
                    fact: FactoryFact::Product(ProductFact {
                        entity, ty: f.product, generation: f.generation,
                        remaining: f.balance_owed, ready: matches!(line, Line::Ready(_)),
                    }),
                    held: Some(f),
                }
            }
        }
    }

    /// Any read error (old Host, unsupported, budget, vanished holder) stays
    /// Unknown; it never becomes Empty or a plannable Contested line.
    pub(crate) fn project_factory_read(read: Result<Vec<(i64, BuildingFactory)>, Status>)
        -> PerFactoryProjection
    {
        match read {
            Ok(slots) => project_per_factory_kind(&slots),
            Err(_) => PerFactoryProjection::unknown(),
        }
    }

    pub(crate) fn legacy_house_factory_tuple(me: House, kind: FactoryKind)
        -> Result<(i64, i64, bool, i64), Status>
    {
        let (ty, progress, ready, queued) = match kind {
            FactoryKind::Building => (Prop::Factory_Building_Type,
                Prop::Factory_Building_Progress, Prop::Factory_Building_Ready,
                Prop::Factory_Building_Queued),
            FactoryKind::Defense => (Prop::Factory_Defense_Type,
                Prop::Factory_Defense_Progress, Prop::Factory_Defense_Ready,
                Prop::Factory_Defense_Queued),
            FactoryKind::Infantry => (Prop::Factory_Infantry_Type,
                Prop::Factory_Infantry_Progress, Prop::Factory_Infantry_Ready,
                Prop::Factory_Infantry_Queued),
            FactoryKind::Vehicle => (Prop::Factory_Vehicle_Type,
                Prop::Factory_Vehicle_Progress, Prop::Factory_Vehicle_Ready,
                Prop::Factory_Vehicle_Queued),
            FactoryKind::Naval => (Prop::Factory_Naval_Type,
                Prop::Factory_Naval_Progress, Prop::Factory_Naval_Ready,
                Prop::Factory_Naval_Queued),
            FactoryKind::Aircraft => (Prop::Factory_Aircraft_Type,
                Prop::Factory_Aircraft_Progress, Prop::Factory_Aircraft_Ready,
                Prop::Factory_Aircraft_Queued),
        };
        let ty = crate::client::get(me, ty)?;
        let progress = crate::client::get(me, progress)?;
        let ready = match crate::client::get(me, ready)? {
            0 => false, 1 => true, _ => return Err(Status::Unsupported),
        };
        let queued = crate::client::get(me, queued)?;
        if ty < 0 || queued < 0 || !(0..=100).contains(&progress) {
            return Err(Status::Unsupported);
        }
        Ok((ty, progress, ready, queued))
    }

    /// Correlate the own legacy owner-view tuple with the exact building
    /// holding those fields. Positive but unmatched/ambiguous stays an error.
    pub(crate) fn native_holder_for_tuple(ty: i64, progress: i64, ready: bool, queued: i64,
        holders: &[(i64, NativeBuildingFactory)], used: &[bool])
        -> Result<Option<usize>, Status>
    {
        if ty == 0 && progress == 0 && !ready && queued == 0 {
            return Ok(None);
        }
        let mut found = None;
        for (idx, (_, nf)) in holders.iter().enumerate() {
            if used.get(idx).copied().unwrap_or(true) { continue; }
            if nf.product == ty && nf.progress == progress && nf.ready == ready
                && nf.queued == queued
            {
                if found.is_some() { return Err(Status::Unsupported); }
                found = Some(idx);
            }
        }
        found.map(Some).ok_or(Status::Unsupported)
    }

    /// Read the requested kinds exactly once over own alive on-map structures
    /// (plus the own house slot). `complete_set` attributes any NativeFactory
    /// fallback holders across all six scopes; a single-kind line read only
    /// resolves its own scope.
    pub(crate) fn read_per_factory_kinds<const N: usize>(
        me: House, kinds: [FactoryKind; N], complete_set: bool,
    ) -> [Result<Vec<(i64, BuildingFactory)>, Status>; N] {
        let available = kinds.map(|kind| native::building_factory_available(kind)
            && native::house_factory_slot_available(kind)
            && native::native_building_factory_available());
        let mut out: [Result<Vec<(i64, BuildingFactory)>, Status>; N] = std::array::from_fn(|i| {
            if available[i] { Ok(Vec::new()) } else { Err(Status::Unsupported) }
        });
        if !available.iter().any(|&a| a) { return out; }
        let structures = match crate::adapter_facts::own_structures(me) {
            Ok(v) => v,
            Err(e) => return std::array::from_fn(|_| Err(e)),
        };
        for i in 0..N {
            if !available[i] { continue; }
            match native::house_factory_slot(me, kinds[i]) {
                Ok(Some(slot)) => {
                    if let Ok(v) = &mut out[i] {
                        v.push((0, factory_slot_from_house(slot)));
                    }
                }
                Ok(None) => {}
                Err(e) => out[i] = Err(e),
            }
        }
        let mut native_holders: Vec<(i64, NativeBuildingFactory)> = Vec::new();
        let mut native_error: Option<Status> = None;
        for &building in &structures {
            if crate::client::budget_left() < 45_000 {
                return std::array::from_fn(|_| Err(Status::Refused));
            }
            for i in 0..N {
                if !available[i] || out[i].is_err() { continue; }
                match native::building_factory(building, kinds[i]) {
                    Ok(Some(f)) => {
                        if let Ok(v) = &mut out[i] { v.push((building.0, f)); }
                    }
                    Ok(None) => {}
                    Err(e) => out[i] = Err(e),
                }
            }
            match native::native_building_factory(building) {
                Ok(Some(nf)) => {
                    if nf.product != 0 || nf.queued != 0 || nf.balance_owed != 0
                        || nf.progress != 0 || nf.on_hold
                    {
                        native_holders.push((building.0, nf));
                    }
                }
                Ok(None) => {}
                Err(e) => { if native_error.is_none() { native_error = Some(e); } }
            }
        }
        if let Some(e) = native_error {
            if complete_set || matches!(out[0], Ok(ref v) if v.is_empty()) {
                return std::array::from_fn(|_| Err(e));
            }
        }
        if !native_holders.is_empty() {
            if complete_set {
                let mut used = vec![false; native_holders.len()];
                for i in 0..N {
                    if !matches!(out[i], Ok(ref v) if v.is_empty()) { continue; }
                    let tuple = match legacy_house_factory_tuple(me, kinds[i]) {
                        Ok(t) => t,
                        Err(e) => { out[i] = Err(e); continue; }
                    };
                    match native_holder_for_tuple(tuple.0, tuple.1, tuple.2, tuple.3,
                        &native_holders, &used)
                    {
                        Ok(Some(idx)) => {
                            used[idx] = true;
                            let (bid, nf) = native_holders[idx];
                            if let Ok(v) = &mut out[i] {
                                v.push((bid, factory_slot_from_native(nf)));
                            }
                        }
                        Ok(None) => {}
                        Err(e) => out[i] = Err(e),
                    }
                }
                if used.iter().any(|u| !*u) {
                    // Native work no observed own line accounts for: never
                    // pretend any scope is empty.
                    return std::array::from_fn(|_| Err(Status::Unsupported));
                }
            } else if N == 1 && matches!(out[0], Ok(ref v) if v.is_empty()) {
                let tuple = match legacy_house_factory_tuple(me, kinds[0]) {
                    Ok(t) => t,
                    Err(e) => return std::array::from_fn(|_| Err(e)),
                };
                let used = vec![false; native_holders.len()];
                match native_holder_for_tuple(tuple.0, tuple.1, tuple.2, tuple.3,
                    &native_holders, &used)
                {
                    Ok(Some(idx)) => {
                        let (bid, nf) = native_holders[idx];
                        if let Ok(v) = &mut out[0] {
                            v.push((bid, factory_slot_from_native(nf)));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => out[0] = Err(e),
                }
            }
        }
        out
    }
}

fn read_factory_line(me: House, product: Prop, _: Prop, _: Prop)
    -> Option<skylyn::ra2::runtime::Line>
{
    use vera20k_sdk::standard_player::{FactoryKind, SharedFactory, shared_factory};
    let kind = FactoryKind::from_product_property(product)?;
    match shared_factory(me, kind) {
        Ok(SharedFactory::PerFactory) => {
            let [read] = per_factory::read_per_factory_kinds(me, [kind], false);
            match read {
                Ok(slots) => Some(per_factory::project_per_factory_kind(&slots).line),
                Err(_) => None,
            }
        }
        Ok(facts) => Some(project_factory_line(facts)),
        Err(_) => None,
    }
}
fn native_production(me: House, now:u64) -> (Option<skylyn::ra2::runtime::production::Facts>,
    Option<skylyn::ra2::l0::investment::Observation>) {
    use skylyn::ra2::{runtime::{Line, production::{Facts, FactoryFact, ProductFact}},
        l0::investment::{Observation,LineObservation,Sample}};
    use vera20k_sdk::standard_player::{self as native,FactoryKind, SharedFactory, shared_factory};
    let kinds = per_factory::KIND_ORDER;
    let mut observed=Observation{at:now,blackout:native::power_blackout(me).ok(),
        spent:native::spent_credits(me).ok(),ground:[None;2]};
    if matches!(native::uses_per_factory_queues(me), Ok(true)) {
        let projections = per_factory::read_per_factory_kinds(me, kinds, true)
            .map(per_factory::project_factory_read);
        for (index, lane) in [(3usize,0usize),(2usize,1usize)] {
            let projection = projections[index];
            observed.ground[lane] = match (projection.fact, projection.held) {
                (FactoryFact::Empty, _) => Some(LineObservation{sample:Sample{at:now,active:false,
                    product:None,entity:None,progress:0},benefit:None}),
                (FactoryFact::Product(_), Some(f)) => {
                    // Per-building RunningProduct is not exposed; an own held
                    // product neither suspended, on hold nor complete is the
                    // exact per-holder active state. A benefit still requires
                    // the Host's ExtraFactoryDuration quote (per-factory
                    // routing answers none, so no credit is fabricated).
                    let active=!f.ready&&!f.suspended&&!f.on_hold&&f.progress<100
                        &&f.product_entity.is_some();
                    // Native percentage is floor(stage*100/54). Recover the
                    // actual stage by ceiling, not a fabricated progress tick.
                    let progress=((f.progress*54+99)/100) as u16;
                    let benefit=if active && client::budget_left()>=MIN_BUDGET+25_000 {
                        native::extra_factory_duration(TypeRef(f.product)).ok().zip(
                            native::build_cost(TypeRef(f.product)).ok().and_then(|p|i32::try_from(p).ok()))
                            .map(|((before,after),price)|(before,after,price))
                    }else{None};
                    Some(LineObservation{sample:Sample{at:now,active,product:Some(f.product),
                        entity:f.product_entity.and_then(|id|u64::try_from(id).ok()),progress},benefit})
                }
                _=>None,
            };
        }
        let products=std::array::from_fn(|i| projections[i].fact);
        return (Some(Facts(products)),Some(observed));
    }
    let products=kinds.map(|kind| {
        let Ok(facts) = shared_factory(me, kind) else { return FactoryFact::Unknown; };
        let line=project_factory_line(facts);
        let lane=match kind{FactoryKind::Infantry=>Some(0),FactoryKind::Vehicle=>Some(1),_=>None};
        if let Some(lane)=lane {
            observed.ground[lane]=match (line,facts) {
                (Line::Empty,_)=>Some(LineObservation{sample:Sample{at:now,active:false,
                    product:None,entity:None,progress:0},benefit:None}),
                (Line::Busy(_) | Line::Ready(_),SharedFactory::Present(f))=>{
                    let active=!f.ready&&!f.suspended&&!f.on_hold&&f.progress<100
                        &&f.product_entity.is_some()
                        &&native::running_ground_product(me,kind).ok().flatten()==f.product_entity;
                    // Native percentage is floor(stage*100/54). Recover the
                    // actual stage by ceiling, not a fabricated progress tick.
                    let progress=((f.progress*54+99)/100) as u16;
                    let benefit=if active && client::budget_left()>=MIN_BUDGET+25_000 {
                        native::extra_factory_duration(TypeRef(f.product)).ok().zip(
                            native::build_cost(TypeRef(f.product)).ok().and_then(|p|i32::try_from(p).ok()))
                            .map(|((before,after),price)|(before,after,price))
                    }else{None};
                    Some(LineObservation{sample:Sample{at:now,active,product:Some(f.product),
                        entity:f.product_entity.and_then(|id|u64::try_from(id).ok()),progress},benefit})
                }
                _=>None,
            };
        }
        match (line, facts) {
            (Line::Empty, _) => FactoryFact::Empty,
            (Line::Busy(_) | Line::Ready(_), SharedFactory::Present(f)) =>
                f.product_entity.map_or(FactoryFact::Unknown, |entity| FactoryFact::Product(ProductFact {
                    entity, ty: f.product, generation: f.generation, remaining: f.balance_owed, ready: f.ready,
                })),
            _ => FactoryFact::Unknown,
        }
    });
    (Some(Facts(products)),Some(observed))
}
fn project_factory_line(facts: vera20k_sdk::standard_player::SharedFactory)
    -> skylyn::ra2::runtime::Line
{
    use skylyn::ra2::runtime::Line;
    use vera20k_sdk::standard_player::SharedFactory;
    match facts {
        SharedFactory::Absent => Line::Empty,
        SharedFactory::OtherHolder => Line::OpaqueDebt,
        // Callers resolve the effective per-factory route through
        // `per_factory::read_per_factory_kinds`; this value must never be
        // presented as a plannable non-empty line.
        SharedFactory::PerFactory => Line::OpaqueDebt,
        SharedFactory::Present(f) => {
            let line = Line::from_native(f.product, f.queued, i64::from(f.ready));
            // Completion normally suspends the factory. Don't treat suspension
            // as cancellation; never free a remaining debt or call it ready.
            match line {
                Line::Empty if f.balance_owed > 0 => Line::OpaqueDebt,
                Line::Empty if f.progress != 0 || f.on_hold => Line::Contested,
                Line::Ready(_) if f.balance_owed > 0 || f.progress != 100 || f.on_hold =>
                    Line::OpaqueDebt,
                Line::Busy(_) if f.progress == 100 => Line::OpaqueDebt,
                _ => line,
            }
        }
    }
}
fn allowed_viewer() -> Option<House> {
    let h = House(client::get(Global, Prop::SeatHouse).ok()?);
    (h.0 != NO_HANDLE
        && client::get(h, Prop::IsDefeated) == Ok(0))
    .then_some(h)
}
fn unselected(u: Techno) -> bool {
    // Upstream review reserves OwnSelected (333) as Unsupported so a
    // deterministic bot cannot diverge across network peers. Unknown/refused
    // facts still fail closed; explicit Unsupported means no selection hold is
    // observable and delegated units remain eligible (player holds/revokes are
    // enforced separately through ManualHolds/CopilotIntent facts).
    match adapter_facts::own_selected(u) {
        Ok(false) | Err(vera20k_sdk::Status::Unsupported) => true,
        _ => false,
    }
}
fn grouped(obj: Techno) -> Option<bool> {
    // OwnControlGroup (334) is likewise reserved Unsupported upstream. Treat
    // an unsupported read as "not in an observable control group" for the
    // default Outside-group delegation, while malformed/refused reads remain
    // Unknown and fail closed. Client-side Copilot continues to use its legal
    // local client Selected/ControlGroup namespace.
    match adapter_facts::own_control_group(obj) {
        Ok(-1) => Some(false),
        Ok(0..=9) => Some(true),
        Err(vera20k_sdk::Status::Unsupported) => Some(false),
        _ => None,
    }
}
fn announce(s: &str) {
    client::log(s)
}
fn native_grant(h:House)->Option<Delegation>{
    if allowed_viewer()!=Some(h){return None;}
    seat::delegation(client::get(h,Prop::ControlDomains).ok()?)
}
fn current_grant(h:House,planned:Delegation)->Option<Delegation>{
    native_grant(h).filter(|live|*live==planned)
}
fn send_tracked(h:House,order:&Order,actor:Techno,domain:Domain,planned:Delegation,dual:bool)
    -> (bool, Option<skylyn::core::NativeTicket>)
{
    // The host's seat gate is not a substitute for the guest's domain grant.
    // Re-read at the last possible point, after all expensive preflight reads.
    let live=native_grant(h);
    if !seat::current(planned,live,domain,grouped(actor))
        ||dual&&!planned.domain_enabled(Domain::Production){return (false,None);}
    // Every production/force/ability order crosses the same numbered
    // StandardPlayer admission gate. True still means only a new enqueue.
    let ticket = ingress::send(order).map(|ticket| skylyn::core::NativeTicket {
        owner: h.0, key: ticket.key(),
    });
    (ticket.is_some(), ticket)
}
#[derive(Default)]
struct State {
    session: u64,
    epoch: u64,
    delegation: Delegation,
    run: Option<host::Session>,
    /// Shared logical-intent queue for the active run (staged by host::tick;
    /// cleared and barrier-invalidated on cancel/rewind).
    run_intents: Option<host::IntentBridge>,
    suspended: BTreeMap<i64,host::SuspendedOrders>,
    protected: seat::ManualHolds,
    /// AUTH-01/04 exact-incarnation manual holds from real player commands.
    holds: skylyn::core::ManualHolds,
    last: Option<u64>,
    subscribed:BTreeSet<i64>,
    event_flags:BTreeMap<i64,(bool,bool,bool)>,
    // Optional event feeds that the host refused or does not know, per seat.
    // Kept as a bitmask so the diagnostic is low-noise (only on change or
    // every 600 frames) and never fabricates an event or permission.
    optional_feeds:BTreeMap<i64,u32>,
    #[cfg(feature = "host-probes")]
    probe_events: u8,
}
/// Player manual takeover is durable across an AI-internal session rearm
/// (delegation domain change): the raw native handle remains held and the
/// host survey maps it to the newly observed exact ActorId. Genuine identity
/// gaps/rewinds clear the raw set fail-closed; explicit kill/transfer/sale
/// facts release it immediately.
fn reserve_manual_hold(st:&mut State,seat:i64,raw:i64,actor:Option<skylyn::core::ActorId>){
    if seat==NO_HANDLE||raw<=NO_HANDLE{return;}
    st.protected.reserve(seat,raw);
    if let Some(actor)=actor{st.holds.reserve(skylyn::core::HandId(seat),actor);}
}
fn release_manual_hold(st:&mut State,seat:i64,raw:i64){
    if seat==NO_HANDLE||raw<=NO_HANDLE{return;}
    st.protected.release(seat,raw);
    st.holds.release_native(skylyn::core::HandId(seat),raw);
}
impl State {
    fn cancel(&mut self) {
        if let Some(session) = self.run.take() {
            self.suspended.insert(session.viewer,session.suspend());
        }
        if let Some(mut intents) = self.run_intents.take() {
            let _ = intents.invalidate_all();
        }
        self.epoch = self.epoch.saturating_add(1);
    }
}
thread_local! {static STATE:RefCell<State>=RefCell::new(State::default());}
const DISPATCHED: i32 = 7;
const ENTERED:i32=3;
const EXITED:i32=4;
const SPIED:i32=5;
const LAUNCHED:i32=6;
const KILLED:i32=8;
const PRODUCT_ABANDONED:i32=9;
const TRANSFERRED:i32=10;
const COMMANDED:i32=11;
const REFUSED:i32=12;
const BORN:i32=13;
const DEPLOYED:i32=14;
const PASSENGER_ADDED:i32=15;
const PASSENGER_REMOVED:i32=16;
const SOLD_EVT:i32=17;
const SALE_REFUND_EVT:i32=18;
const PRODUCTION_CANCELLED_EVT:i32=19;
const REPAIR_TOGGLED_EVT:i32=20;
const GRINDER_REFUND_EVT:i32=1069;
const SUICIDE_DETONATED_EVT:i32=1070;
const BOMB_EXPLODED_EVT:i32=1071;
const C4_PLANTED_EVT:i32=1072;
const C4_EXPLODED_EVT:i32=1073;
const ENGINEER_REPAIRED_EVT:i32=1074;
// Which optional house-wide event feeds failed to register (HOOK-16).
const FEED_KILLED:u32=1<<0;
const FEED_TRANSFERRED:u32=1<<1;
const FEED_COMMANDED:u32=1<<2;
const FEED_REFUSED:u32=1<<3;
const FEED_ABANDONED:u32=1<<4;
const FEED_BORN:u32=1<<5;
const FEED_DEPLOYED:u32=1<<6;
const FEED_PASSENGER_ADDED:u32=1<<7;
const FEED_PASSENGER_REMOVED:u32=1<<8;
const FEED_SOLD:u32=1<<9;
const FEED_SALE_REFUND:u32=1<<10;
const FEED_PRODUCTION_CANCELLED:u32=1<<11;
const FEED_REPAIR_TOGGLED:u32=1<<12;
const FEED_GRINDER_REFUND:u32=1<<13;
const FEED_SUICIDE_DETONATED:u32=1<<14;
const FEED_BOMB_EXPLODED:u32=1<<15;
const FEED_C4_PLANTED:u32=1<<16;
const FEED_C4_EXPLODED:u32=1<<17;
const FEED_ENGINEER_REPAIRED:u32=1<<18;
const OPTIONAL_FEEDS:[(u32,&str);19]=[
    (FEED_KILLED,"KILLED"),(FEED_TRANSFERRED,"HOUSE_TRANSFERRED"),
    (FEED_COMMANDED,"COMMANDED"),(FEED_REFUSED,"ORDER_REFUSED"),
    (FEED_ABANDONED,"FACTORY_PRODUCT_ABANDONED"),(FEED_BORN,"BIRTH"),
    (FEED_DEPLOYED,"DEPLOYED"),(FEED_PASSENGER_ADDED,"PASSENGER_ADDED"),
    (FEED_PASSENGER_REMOVED,"PASSENGER_REMOVED"),
    (FEED_SOLD,"SOLD"),(FEED_SALE_REFUND,"SALE_REFUND"),
    (FEED_PRODUCTION_CANCELLED,"PRODUCTION_CANCELLED"),
    (FEED_REPAIR_TOGGLED,"REPAIR_TOGGLED"),
    (FEED_GRINDER_REFUND,"GRINDER_REFUND"),
    (FEED_SUICIDE_DETONATED,"SUICIDE_DETONATED"),(FEED_BOMB_EXPLODED,"BOMB_EXPLODED"),
    (FEED_C4_PLANTED,"C4_PLANTED"),(FEED_C4_EXPLODED,"C4_EXPLODED"),
    (FEED_ENGINEER_REPAIRED,"ENGINEER_REPAIRED"),
];
fn optional_feed_names(mask:u32)->String{
    OPTIONAL_FEEDS.iter()
        .filter(|entry| mask & entry.0 != 0)
        .map(|entry| entry.1)
        .collect::<Vec<_>>()
        .join(",")
}
// Bounded diagnostic cadence: immediately on a state change, otherwise only
// at the existing 600-frame logging cadence. No periodic spam per frame.
fn optional_feed_log_due(now:u64,changed:bool)->bool{changed||now%600<5}
fn optional_feed_log(house:i64,mask:u32)->Option<String>{
    (mask!=0).then(||format!("skylyn optional feeds unavailable house={house} feeds={} mask={mask:#x}",optional_feed_names(mask)))
}
// Event-driven projection hints: resolve only current-generation projection
// keys (never construct/fake actor incarnations). Missing rows are left to the
// next legal observation; no event grants authority or invents a key.
use skylyn::core::projection::{DirtyMask as ProjDirty, InboxEvent as ProjEvent, InboxEventKind as ProjKind};
fn projection_own_hint(s:&mut crate::host::Session,raw:i64,mask:ProjDirty,at:u64,now:u64)->bool{
    if let Some(key)=s.projection.own_key_for_native(raw){
        let _=s.projection.seed_hint(key,mask,at,now);true
    }else{false}
}
fn projection_contact_hint(s:&mut crate::host::Session,raw:i64,mask:ProjDirty,at:u64,now:u64)->bool{
    if let Some(key)=s.projection.contact_key_for_native(raw){
        let _=s.projection.seed_hint(key,mask,at,now);true
    }else{false}
}
fn projection_any_hint(s:&mut crate::host::Session,raw:i64,mask:ProjDirty,at:u64,now:u64)->bool{
    projection_own_hint(s,raw,mask,at,now)||projection_contact_hint(s,raw,mask,at,now)
}
fn projection_own_event(s:&mut crate::host::Session,raw:i64,kind:ProjKind,owner:Option<i64>,at:u64,now:u64)->bool{
    let session=s.projection.session();
    let Some(key)=s.projection.own_key_for_native(raw) else{return false;};
    let mut event=ProjEvent::new(at,session,kind,Some(key));
    if let Some(owner)=owner{event=event.owner(owner);}
    let _=s.projection.seed_event(event,now);true
}
fn product_abandoned(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now{return;}
    let Ok(product)=vera20k_sdk::standard_player::factory_product_abandoned(e,House(seat))else{return;};
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.runtime.factory_product_abandoned(at,product.0);
            projection_own_hint(s,product.0,ProjDirty::PRODUCTION.union(ProjDirty::IDENTITY),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.factory_product_abandoned(seat,at,product.0);
        }
    });
}
fn sale_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now{return;}
    let fact=match e.kind{
        Event::SOLD=>adapter_facts::sold(e,House(seat)),
        Event::SALE_REFUND=>adapter_facts::sale_refund(e,House(seat)),
        _=>return,
    };
    let Ok(fact)=fact else{return;};
    if fact.house.0!=seat||fact.object.0<=0||fact.object_type<=0||fact.refund<0{return;}
    let unit=matches!(fact.reason,adapter_facts::SaleReason::Unit);
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        release_manual_hold(&mut st,seat,fact.object.0);
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.sale_event(at,fact.object.0,fact.object_type,fact.refund,unit);
            projection_own_hint(s,fact.object.0,ProjDirty::IDENTITY.union(ProjDirty::PRODUCTION),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.sale_event(seat,at,fact.object.0,fact.object_type,fact.refund,unit);
        }
    });
}
fn production_cancelled_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now||e.kind!=Event::PRODUCTION_CANCELLED{return;}
    let Ok(fact)=adapter_facts::production_cancelled(e,House(seat))else{return;};
    if fact.house.0!=seat||fact.product.0<=0||fact.product_type<=0||fact.balance_owed<0{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.production_cancelled(at,fact.product.0,fact.product_type,fact.refund,fact.balance_owed);
            projection_own_hint(s,fact.product.0,ProjDirty::PRODUCTION.union(ProjDirty::IDENTITY),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.production_cancelled(seat,at,fact.product.0,fact.product_type,fact.refund,fact.balance_owed);
        }
    });
}
fn grinder_refund_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now||e.kind!=Event::GRINDER_REFUND{return;}
    let Ok(fact)=adapter_facts::grinder_refund_credited(e,House(seat))else{return;};
    if fact.house.0!=seat||fact.victim.0<=0||fact.victim_type<=0
        ||fact.refund==0||fact.refund<i64::from(i32::MIN)||fact.refund>i64::from(i32::MAX){return;}
    let source=match fact.source{
        adapter_facts::GrinderRefundSource::Victim=>0,
        adapter_facts::GrinderRefundSource::Cargo=>1,
        adapter_facts::GrinderRefundSource::Parasite=>2,
    };
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.grinder_refund_credited(at,fact.victim.0,fact.victim_type,fact.refund,source);
            projection_any_hint(s,fact.victim.0,ProjDirty::IDENTITY.union(ProjDirty::PRODUCTION),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.grinder_refund_credited(seat,at,fact.victim.0,fact.victim_type,fact.refund,source);
        }
    });
}
fn repair_toggled_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now||e.kind!=Event::REPAIR_TOGGLED{return;}
    let Ok(fact)=adapter_facts::repair_toggled(e,House(seat))else{return;};
    if fact.house.0!=seat||fact.building.0<=0||fact.building_type<=0||fact.on==fact.previous{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.repair_toggled(at,fact.building.0,fact.building_type,fact.on,fact.previous);
            projection_own_hint(s,fact.building.0,ProjDirty::HEALTH.union(ProjDirty::PRODUCTION),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.repair_toggled(seat,at,fact.building.0,fact.building_type,fact.on,fact.previous);
        }
    });
}
fn engineer_repaired_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    let Ok(fact)=vera20k_sdk::standard_player::engineer_repaired(e,House(seat))else{return;};
    let Ok(at)=u64::try_from(fact.at)else{return;};
    if at>now{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.runtime.specialist_repair_effect(at,fact.actor.0,fact.actor_type.0,
                fact.target.0,fact.target_type.0,fact.target_owner.0,skylyn::ra2::CellKey(fact.cell.0));
            projection_own_hint(s,fact.actor.0,ProjDirty::COMBAT.union(ProjDirty::IDENTITY),at,now);
            projection_any_hint(s,fact.target.0,ProjDirty::HEALTH.union(ProjDirty::COMBAT),at,now);
        }
    });
}
fn errand_effect_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now{return;}
    let Ok(fact)=adapter_facts::errand_effect(e,House(seat))else{return;};
    if fact.house.0!=seat||fact.actor.0<=0||fact.target.0<=0
        ||fact.actor_type<=0||fact.at!=at||fact.at>now{return;}
    let event=match fact.kind{
        adapter_facts::ErrandEffectKind::SuicideDetonated=>skylyn::ra2::runtime::specialist::ErrandEvent::SuicideDetonated,
        adapter_facts::ErrandEffectKind::BombExploded=>skylyn::ra2::runtime::specialist::ErrandEvent::BombExploded,
        adapter_facts::ErrandEffectKind::C4Planted=>skylyn::ra2::runtime::specialist::ErrandEvent::C4Planted,
        adapter_facts::ErrandEffectKind::C4Exploded=>skylyn::ra2::runtime::specialist::ErrandEvent::C4Exploded,
    };
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        // Only the active Runtime owns live errand attempts. A suspended
        // archive carries no pending errand state, so dropping the fact is
        // conservative (the errand never receives false positive credit).
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.specialist_errand_event_typed(at,fact.actor.0,fact.actor_type,fact.target.0,event);
            projection_own_hint(s,fact.actor.0,ProjDirty::COMBAT.union(ProjDirty::IDENTITY),at,now);
            projection_any_hint(s,fact.target.0,ProjDirty::HEALTH.union(ProjDirty::COMBAT),at,now);
        }
    });
}
fn killed(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    // The native seat-filtered feed carries the victim's creation serial
    // and owner at emission. A dead object cannot be re-read for its owner.
    if seat==NO_HANDLE||e.kind!=Event::KILLED||e.house!=seat||e.subject<=0
        ||e.other!=NO_HANDLE||at>now{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        release_manual_hold(&mut st,seat,e.subject);
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.runtime.object_killed(at,e.subject);
            projection_own_event(s,e.subject,ProjKind::Death,Some(seat),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.object_killed(seat,at,e.subject);
        }
    });
}
// A normalized own-seat HouseTransferred record carries only the own house,
// object serial and the mind-control flag. Its direction is read from the
// object's current Owner: a loss is terminal own-object evidence for the
// specialist/cohort ledgers (never a claimed death or killer), while a gain
// is an identity fact for the new Runtime only (never task success or a
// census replacement).
fn transfer_loss_shape(now:u64,at:u64,subject:i64,other:i64,house:i64,value:i64,seat:i64)->bool{
    seat!=NO_HANDLE&&at<=now&&subject>NO_HANDLE&&other==NO_HANDLE
        &&house==seat&&(value==0||value==1)
}
fn house_transferred(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if e.kind!=Event::HOUSE_TRANSFERRED
        ||!transfer_loss_shape(now,at,e.subject,e.other,e.house,e.value,seat){return;}
    let Ok((object,_mind_control))=vera20k_sdk::standard_player::house_transferred(e,House(seat))else{return;};
    let gained=client::get(Techno(object.0),Prop::Owner)==Ok(seat);
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        // An ownership transfer ends the old player hold; never carry it to
        // a gained or replacement incarnation.
        release_manual_hold(&mut st,seat,object.0);
        if gained{
            if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
                s.object_gained(at,object.0);
                if !projection_own_event(s,object.0,ProjKind::OwnerChanged,Some(seat),at,now){
                    if let Some(key)=s.projection.contact_key_for_native(object.0){
                        let _=s.projection.seed_owner_changed(key,seat,at,now);
                    }
                }
            }else if let Some(s)=st.suspended.get_mut(&seat){
                // Suspended runs retain the fact in the lifecycle archive only;
                // a fresh Runtime receives it as evidence, never old authority.
                s.object_gained(seat,at,object.0);
            }
        }else if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.runtime.object_killed(at,object.0);
            let new_owner=client::get(Techno(object.0),Prop::Owner).ok().filter(|o|*o!=NO_HANDLE);
            projection_own_event(s,object.0,ProjKind::OwnerChanged,new_owner,at,now);
            if let Some(key)=s.projection.own_key_for_native(object.0){
                let _=s.projection.seed_control_lost(key,at,now);
            }
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.object_killed(seat,at,object.0);
        }
    });
}
// Shared header for own-seat lifecycle facts read by the decoder below:
// the host's event record must be delivered in time and for the exact kind.
fn own_lifecycle_fact_header(now:u64,at:u64,seat:i64,kind:i32,expected:i32)->bool{
    seat!=NO_HANDLE&&at<=now&&kind==expected
}
// Own Birth fact (HOOK-12): the SDK decoder validates own house, kind and a
// positive subject, and keeps the producer only when it is ours. The event
// is a fact for the production/expansion/specialist ledgers; it never
// completes a task, releases debt or replaces the next complete census.
fn object_birth(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if !own_lifecycle_fact_header(now,at,seat,e.kind,Event::BIRTH){return;}
    let Ok((object,producer))=vera20k_sdk::standard_player::birth(e,House(seat))else{return;};
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.object_born(at,object.0,producer.map(|p|p.0));
            if let Some(key)=s.projection.own_key_for_native(object.0){
                let _=s.projection.seed_birth(key,at,now);
            }
            if let Some(p)=producer.map(|p|p.0){
                projection_own_hint(s,p,ProjDirty::PRODUCTION,at,now);
            }
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.object_born(seat,at,object.0,producer.map(|p|p.0));
        }
    });
}
// Own Deployed fact (HOOK-12): the source object may be uninitialized right
// after emission, so the record is the evidence and no live property is
// re-read. The exact became serial is passed only when it was ours.
fn object_deployed_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if !own_lifecycle_fact_header(now,at,seat,e.kind,Event::DEPLOYED){return;}
    let Ok((raw,became,deployed))=vera20k_sdk::standard_player::deployed(e,House(seat))else{return;};
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.object_deployed(at,raw.0,became.map(|b|b.0),deployed);
            projection_any_hint(s,raw.0,ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS).union(ProjDirty::AUTHORITY),at,now);
            if let Some(b)=became.map(|b|b.0){
                projection_any_hint(s,b,ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS).union(ProjDirty::AUTHORITY),at,now);
            }
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.object_deployed(seat,at,raw.0,became.map(|b|b.0),deployed);
        }
    });
}
// Carrier-side PassengerAdded/Removed mirror (HOOK-12). Both endpoints are
// own objects in the normalized record; it is retained as a fact only and
// never doubles as a completed TransportEntered/Exited trip.
fn passenger_changed_event(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if seat==NO_HANDLE||at>now||!matches!(e.kind,Event::PASSENGER_ADDED|Event::PASSENGER_REMOVED){return;}
    let added=e.kind==Event::PASSENGER_ADDED;
    let Ok((carrier,passenger,count,garrison))=vera20k_sdk::standard_player::passenger_changed(e,House(seat))else{return;};
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.passenger_changed(at,carrier.0,passenger.0,count,garrison,added);
            projection_any_hint(s,carrier.0,ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS),at,now);
            projection_any_hint(s,passenger.0,ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS),at,now);
        }else if let Some(s)=st.suspended.get_mut(&seat){
            s.passenger_changed(seat,at,carrier.0,passenger.0,count,garrison,added);
        }
    });
}
// Exact own-house native command hint path (HOOK-3). The aggregate dispatch
// receipt remains the primary exact result: these events only feed the
// runtime receipt hint and never authorize, retry or complete work.
fn native_hint_shape(now:u64,at:u64,kind:i32,seat:i64,house:i64,subject:i64,own_subject:bool)->bool{
    if seat==NO_HANDLE||house!=seat||at>now{return false;}
    match kind{
        Event::COMMANDED=>subject>NO_HANDLE&&own_subject,
        Event::ORDER_REFUSED=>subject==NO_HANDLE||(subject>NO_HANDLE&&own_subject),
        _=>false,
    }
}
fn native_command_hint(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    let own_subject=e.subject>NO_HANDLE&&client::get(Techno(e.subject),Prop::Owner)==Ok(seat);
    if !native_hint_shape(now,at,e.kind,seat,e.house,e.subject,own_subject){return;}
    // COMMANDED carries the issuer that executed it. SimModule commands are
    // our own hints; a real Player command on an own actor reserves an exact
    // incarnation ManualHold (AUTH-01) and is never treated as our receipt.
    let issuer=CommandIssuer::from_id(e.id);
    let player_commanded=e.kind==Event::COMMANDED&&issuer==Some(CommandIssuer::Player);
    if e.kind==Event::COMMANDED&&issuer!=Some(CommandIssuer::SimModule)&&!player_commanded{return;}
    // ORDER_REFUSED carries a RefuseReason in value2 (0..=10). Unknown codes
    // are not interpreted; no retry or completion is inferred from a hint.
    if e.kind==Event::ORDER_REFUSED&&!(0..=10).contains(&e.value2){return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|now<last){return;}
        // Player intervention on an own actor holds that exact ActorId
        // incarnation; a replacement unit with the same raw handle is a new
        // ActorId and is not silently held (AUTH-04). House-wide subjectless
        // player commands have no exact actor and are left to Host authority
        // cancellation, never guessed here.
        if player_commanded {
            if e.subject>NO_HANDLE {
                let actor=st.run.as_ref().filter(|s|s.viewer==seat)
                    .and_then(|s|s.identities.own(e.subject).map(|id|id.id));
                reserve_manual_hold(&mut st,seat,e.subject,actor);
                if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
                    if let Some(key)=s.projection.own_key_for_native(e.subject){
                        let _=s.projection.seed_manual_hold(key,at,now);
                    }
                }
            }
            return;
        }
        // Suspended sessions keep only exact dispatch receipts; hints are not
        // replayed into a retired run.
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==seat){
            s.receipt(e,CommandIssuer::SimModule);
        }
    });
}
fn launched(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let me=House(seat);
    let Ok(at)=u64::try_from(e.frame)else{return;};
    if me.0==NO_HANDLE||e.kind!=Event::SUPER_WEAPON_LAUNCHED||e.house!=me.0{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|u64::try_from(client::frame()).is_ok_and(|now|now<last)){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==me.0){
            s.runtime.ability_event(at,e.id,e.cell);
        }else if let Some(s)=st.suspended.get_mut(&me.0){
            s.ability_event(me.0,at,e.id,e.cell);
        }
    });
}
// Event ingestion is observation only. Use the actual native SeatHouse
// even if current write delegation has been revoked; exact pending pair
// and house still gate attribution. Never issue new actions here.
fn spied(e:&EventRecord){
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let me=House(seat);
    let Ok(at)=u64::try_from(e.frame)else{return;};
    // Native spy may already have been removed when the event is queued.
    if me.0==NO_HANDLE||e.kind!=Event::SPIED_BY||e.house!=me.0{return;}
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|u64::try_from(client::frame()).is_ok_and(|now|now<last)){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==me.0){
            s.runtime.spy_event(at,e.subject,e.other);
        }else if let Some(s)=st.suspended.get_mut(&me.0){
            s.spy_event(me.0,at,e.subject,e.other);
        }
    });
}
fn transfer_shape(now:u64,at:u64,passenger:i64,carrier:i64,space:i64,form:i64)->bool{
    at<=now&&passenger!=NO_HANDLE&&carrier!=NO_HANDLE&&passenger!=carrier
        &&match form{0=>space==1,1=>space>=0,_=>false}
}
fn transfer(e:&EventRecord){
    use skylyn::ra2::runtime::specialist::{Transfer,TransferEvent};
    let Ok(seat)=client::get(Global,Prop::SeatHouse)else{return;};
    let me=House(seat);
    let Ok(at)=u64::try_from(e.frame)else{return;};
    let kind=match e.kind{Event::TRANSPORT_ENTERED=>Transfer::Entered,Event::TRANSPORT_EXITED=>Transfer::Exited,_=>return};
    let Ok(now)=u64::try_from(client::frame())else{return;};
    if !transfer_shape(now,at,e.subject,e.other,e.value,e.value2)||me.0==NO_HANDLE||e.house!=me.0
        ||client::get(Techno(e.subject),Prop::Owner)!=Ok(me.0)
        ||e.value2==0&&client::get(Techno(e.other),Prop::Owner)!=Ok(me.0){return;}
    let event=TransferEvent{at,kind,passenger:e.subject,carrier:e.other,space:e.value,garrison:e.value2==1};
    STATE.with(|cell|{
        let mut st=cell.borrow_mut();
        if st.last.is_some_and(|last|u64::try_from(client::frame()).is_ok_and(|now|now<last)){return;}
        if let Some(s)=st.run.as_mut().filter(|s|s.viewer==me.0){
            if let Some(attempt)=s.runtime.group_event_attempt(event){
                s.runtime.group_transport_event(event,attempt);
            }else{
                s.runtime.transport_event(event);
            }
        }else if let Some(s)=st.suspended.get_mut(&me.0){
            if let Some(attempt)=s.group_event_attempt(me.0,event){
                s.group_transport_event(me.0,event,attempt);
            }else{
                s.transport_event(me.0,event);
            }
        }
    });
}
fn dispatch(e: &EventRecord) {
    use skylyn::core::{NativeDispatchReceipt, NativeDispatchState, NativeTicket};
    use vera20k_sdk::standard_player::{DispatchReceipt, DispatchState};
    let Ok(own) = client::get(Global, Prop::SeatHouse) else { return; };
    let Ok(event) = DispatchReceipt::decode(e, House(own)) else { return; };
    let Ok(now) = u64::try_from(client::frame()) else { return; };
    let tick = u64::from(event.dispatch_frame);
    if tick <= u64::from(event.ticket.frame) || tick > now { return; }
    let receipt = NativeDispatchReceipt {
        ticket: NativeTicket { owner: own, key: event.ticket.key() },
        tick,
        product_entity: event.product_entity,
        requested: event.requested,
        applied: event.applied,
        refused: event.refused,
        state: match event.state {
            DispatchState::NotDispatched => NativeDispatchState::NotDispatched,
            DispatchState::ReceiverResults => NativeDispatchState::ReceiverResults,
            DispatchState::Cancelled => NativeDispatchState::Cancelled,
        },
    };
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.last.is_some_and(|last| now < last) { return; }
        let matched = if let Some(s) = st.run.as_mut().filter(|s| s.viewer == own) {
            s.runtime.dispatch_receipt(receipt)
        } else if let Some(s) = st.suspended.get_mut(&own) {
            s.dispatch_receipt(receipt)
        } else { false };
        if matched {
            if let Some(raw) = receipt.product_entity.filter(|raw| *raw > 0) {
                let key = st.run.as_ref().filter(|s| s.viewer == own)
                    .and_then(|s| s.projection.own_key_for_native(raw));
                if let Some(key) = key {
                    if let Some(s) = st.run.as_mut().filter(|s| s.viewer == own) {
                        let _ = s.projection.seed_receipt(key,
                            u64::try_from(receipt.ticket.owner).unwrap_or(0),
                            receipt.ticket.key, tick, now);
                    }
                }
            }
        }
        #[cfg(feature = "host-probes")]
        if matched && st.probe_events < 8 {
            st.probe_events += 1;
            client::log(&format!("skylyn exact dispatch {receipt:?}"));
        }
        #[cfg(not(feature = "host-probes"))]
        let _ = matched;
    });
}
fn tick() {
    let Ok(now) = u64::try_from(vera20k_sdk::frame()) else {
        return;
    };
    STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        // Detect rewind even when all domains or the seat itself are unavailable.
        if st.last.is_some_and(|t|t>now){
            st.cancel();
            st.suspended.clear();
            st.subscribed.clear();
            st.event_flags.clear();
            st.optional_feeds.clear();
            st.protected.clear_match();
            st.holds.clear_match();
            host::invalidate();
            ingress::invalidate();
        }
        st.last=Some(now);
        let Some(me)=allowed_viewer()else{
            if st.run.is_some(){st.cancel();}
            st.delegation=Delegation::default();
            return;
        };
        // Low-noise degradation diagnostic (HOOK-16): report which optional
        // feeds are unavailable on the 600-frame cadence. Missing feeds only
        // withhold observations; no event, permission or completion is faked.
        if let Some(&missing)=st.optional_feeds.get(&me.0){
            if optional_feed_log_due(now,false){
                if let Some(line)=optional_feed_log(me.0,missing){client::log(&line);}
            }
        }
        let Some(grant)=native_grant(me)else{
            if now % 600 < 5 {
                client::log(&format!("skylyn native grant unavailable frame={now} raw={:?}",client::get(me,Prop::ControlDomains)));
            }
            if st.run.is_some(){st.cancel();}
            st.delegation=Delegation::default();
            return;
        };
        // Changes in *any* domain revoke the old proposal epoch. Retain only
        // same-house observational obligations; no old task leases survive.
        if st.run.as_ref().is_some_and(|s|s.viewer!=me.0)||st.delegation!=grant{
            if st.run.is_some(){st.cancel();}
            st.delegation=grant;
        }
        if !(grant.production||grant.forces||grant.abilities){return;}
        if !st.subscribed.contains(&me.0) {
            // The standard Bot requires the matching provisional host. A
            // failed subscription is unknown feedback, not permission to
            // substitute uncorrelated Commanded/OrderRefused hints.
            let registered = Trigger::on(Event::ORDER_DISPATCHED).house(me)
                .enqueue(DISPATCHED).done().is_ok();
            if !registered {
                if now % 600 < 5 { client::log("skylyn dispatch feed unavailable"); }
                return;
            }
            st.subscribed.insert(me.0);
        }
        if !st.event_flags.contains_key(&me.0){
            // The garrison may still be civilian at entry/ejection publication.
            // Ordinary cargo still requires both owners in transfer(); the new
            // garrison route accepts only exact pending passenger/site pairs.
            let entered=Trigger::on(Event::TRANSPORT_ENTERED).house(me).where_prop(Prop::Owner,Op::Eq,me.0).enqueue(ENTERED).done().is_ok();
            let exited=Trigger::on(Event::TRANSPORT_EXITED).house(me).where_prop(Prop::Owner,Op::Eq,me.0).enqueue(EXITED).done().is_ok();
            let spy=Trigger::on(Event::SPIED_BY).house(me).where_other(Prop::Owner,Op::Eq,me.0).enqueue(SPIED).done().is_ok();
            let ability=Trigger::on(Event::SUPER_WEAPON_LAUNCHED).house(me).enqueue(LAUNCHED).done().is_ok();
            // Optional on older hosts: a failed registration is recorded in
            // the per-seat bitmask and logged on change / 600-frame cadence
            // (never treated as an event, permission or completion). No death
            // event means conservative unresolved loss, not guessed death
            // from map disappearance.
            let mut missing=0u32;
            if Trigger::on(Event::KILLED).house(me).enqueue(KILLED).done().is_err(){missing|=FEED_KILLED;}
            // Optional: a normalized own transfer loss releases pending
            // specialist/cohort evidence exactly like a terminal own loss.
            if Trigger::on(Event::HOUSE_TRANSFERRED).house(me).enqueue(TRANSFERRED).done().is_err(){missing|=FEED_TRANSFERRED;}
            // Own-house command hints only; precise dispatch receipts remain
            // the authoritative result path.
            if Trigger::on(Event::COMMANDED).house(me).enqueue(COMMANDED).done().is_err(){missing|=FEED_COMMANDED;}
            if Trigger::on(Event::ORDER_REFUSED).house(me).enqueue(REFUSED).done().is_err(){missing|=FEED_REFUSED;}
            if Trigger::on(Event::FACTORY_PRODUCT_ABANDONED).house(me).enqueue(PRODUCT_ABANDONED).done().is_err(){missing|=FEED_ABANDONED;}
            // Optional own lifecycle facts (HOOK-12): house-wide normalized
            // records decoded before reaching Runtime; facts only, no credit.
            if Trigger::on(Event::BIRTH).house(me).enqueue(BORN).done().is_err(){missing|=FEED_BORN;}
            if Trigger::on(Event::DEPLOYED).house(me).enqueue(DEPLOYED).done().is_err(){missing|=FEED_DEPLOYED;}
            if Trigger::on(Event::PASSENGER_ADDED).house(me).enqueue(PASSENGER_ADDED).done().is_err(){missing|=FEED_PASSENGER_ADDED;}
            if Trigger::on(Event::PASSENGER_REMOVED).house(me).enqueue(PASSENGER_REMOVED).done().is_err(){missing|=FEED_PASSENGER_REMOVED;}
            if Trigger::on(Event::SOLD).house(me).enqueue(SOLD_EVT).done().is_err(){missing|=FEED_SOLD;}
            if Trigger::on(Event::SALE_REFUND).house(me).enqueue(SALE_REFUND_EVT).done().is_err(){missing|=FEED_SALE_REFUND;}
            if Trigger::on(Event::PRODUCTION_CANCELLED).house(me).enqueue(PRODUCTION_CANCELLED_EVT).done().is_err(){missing|=FEED_PRODUCTION_CANCELLED;}
            if Trigger::on(Event::REPAIR_TOGGLED).house(me).enqueue(REPAIR_TOGGLED_EVT).done().is_err(){missing|=FEED_REPAIR_TOGGLED;}
            if Trigger::on(Event::GRINDER_REFUND).house(me).enqueue(GRINDER_REFUND_EVT).done().is_err(){missing|=FEED_GRINDER_REFUND;}
            if Trigger::on(Event::SUICIDE_DETONATED).house(me).enqueue(SUICIDE_DETONATED_EVT).done().is_err(){missing|=FEED_SUICIDE_DETONATED;}
            if Trigger::on(Event::BOMB_EXPLODED).house(me).enqueue(BOMB_EXPLODED_EVT).done().is_err(){missing|=FEED_BOMB_EXPLODED;}
            if Trigger::on(Event::C4_PLANTED).house(me).enqueue(C4_PLANTED_EVT).done().is_err(){missing|=FEED_C4_PLANTED;}
            if Trigger::on(Event::C4_EXPLODED).house(me).enqueue(C4_EXPLODED_EVT).done().is_err(){missing|=FEED_C4_EXPLODED;}
            if Trigger::on(Event::ENGINEER_REPAIRED).house(me).enqueue(ENGINEER_REPAIRED_EVT).done().is_err(){missing|=FEED_ENGINEER_REPAIRED;}
            st.optional_feeds.insert(me.0,missing);
            if optional_feed_log_due(now,true){
                if let Some(line)=optional_feed_log(me.0,missing){client::log(&line);}
            }
            st.event_flags.insert(me.0,(entered&&exited,spy,ability));
        }
        if st.run.is_none() {
            host::invalidate();
            st.session=st.session.saturating_add(1);
            st.epoch=st.epoch.saturating_add(1);
            st.run = Some(host::Session {
                authority: std::rc::Rc::new(std::cell::RefCell::new(
                    skylyn::core::ActorAuthorityBook::new(skylyn::core::HandId(me.0), st.epoch),
                )),
                identities: Default::default(),
                skipped_snapshots: 0,
                front_sample_after: Default::default(),
                viewer: me.0,
                combat: true,
                reinforce: true,
                economy: true,
                expires: u64::MAX,
                next: now,
                runtime: skylyn::ra2::runtime::Runtime::new(now, st.session, st.epoch),
                projection: host::projection_sync::ProjectionSync::with_defaults(
                    host::projection_sync::ProjectionContext {
                        match_id: 0, session: st.session, seat: me.0,
                        authority_epoch: st.epoch, rule_digest: 0,
                    }),
                large_roster: Default::default(),
                pending_own_feed: Vec::new(),
            });
            let suspended = st.suspended.remove(&me.0);
            st.run.as_mut().unwrap().restore(suspended);
            let (events,spy_events,ability_events)=st.event_flags.get(&me.0).copied().unwrap_or_default();
            st.run.as_mut().unwrap().runtime.set_transport_events(events);
            st.run.as_mut().unwrap().runtime.set_spy_events(spy_events);
            let repair_events=st.optional_feeds.get(&me.0).is_some_and(|mask|mask&FEED_ENGINEER_REPAIRED==0);
            st.run.as_mut().unwrap().runtime.set_engineer_repair_events(repair_events);
            st.run.as_mut().unwrap().runtime.set_ability_events(ability_events);
            client::log(&format!("skylyn seat active raw_domains={:?} grant={grant:?}",client::get(me,Prop::ControlDomains)));
        }
        host::tick(&mut st, now);
        if (1..=8500).contains(&now) && client::budget_left() >= 100_000 {
            if let Some(run) = st.run.as_ref() {
                let trace = run.runtime.take_fuel_trace();
                if !trace.is_empty()
                    && (trace.contains("plan_enter") || trace.contains("raw_")
                        || trace.contains("front_pass"))
                {
                    client::log(&format!("skylyn fueltrace tick={now} left={} {trace}", client::budget_left()));
                }
            }
        }
        #[cfg(feature = "host-probes")]
        probe::sample(me, now);
    });
}
// Lightweight per-simulation-frame scheduler entry: every frame handles
// seat/grant/event state and polls the deterministic BudgetWindow/WorkQueue
// due job; heavy survey + Runtime advance run only when that job is due.
vera20k_sdk::on_frame!(every = 1, tick);
vera20k_sdk::on_events!(DISPATCHED => dispatch,ENTERED => transfer,EXITED => transfer,SPIED => spied,LAUNCHED => launched,KILLED => killed,PRODUCT_ABANDONED => product_abandoned,TRANSFERRED => house_transferred,COMMANDED => native_command_hint,REFUSED => native_command_hint,BORN => object_birth,DEPLOYED => object_deployed_event,PASSENGER_ADDED => passenger_changed_event,PASSENGER_REMOVED => passenger_changed_event,SOLD_EVT => sale_event,SALE_REFUND_EVT => sale_event,PRODUCTION_CANCELLED_EVT => production_cancelled_event,REPAIR_TOGGLED_EVT => repair_toggled_event,GRINDER_REFUND_EVT => grinder_refund_event,SUICIDE_DETONATED_EVT => errand_effect_event,BOMB_EXPLODED_EVT => errand_effect_event,C4_PLANTED_EVT => errand_effect_event,C4_EXPLODED_EVT => errand_effect_event,ENGINEER_REPAIRED_EVT => engineer_repaired_event);

const AUTONOMOUS: bool = true;

#[cfg(test)]
mod factory_projection_tests {
    use super::project_factory_line;
    use super::per_factory::{
        KIND_ORDER, factory_slot_from_house, factory_slot_from_native, native_holder_for_tuple,
        project_factory_read, project_per_factory_kind,
    };
    use skylyn::ra2::runtime::{Line, production::{FactoryFact, ProductFact}};
    use vera20k_sdk::Status;
    use vera20k_sdk::standard_player::{
        BuildingFactory, FactoryKind, HouseFactory, HouseFactorySlot, NativeBuildingFactory,
        SharedFactory,
    };

    fn idle(building: i64) -> (i64, BuildingFactory) {
        (building, BuildingFactory {
            generation: 0, product: 0, product_entity: None, queued: 0, progress: 0,
            ready: false, balance_owed: 0, suspended: false, on_hold: false, waiting: 0,
            queued_cost: 0,
        })
    }
    fn busy(building: i64, product: i64, entity: i64, remaining: i64) -> (i64, BuildingFactory) {
        (building, BuildingFactory {
            generation: 7, product, product_entity: Some(entity), queued: 1, progress: 48,
            ready: false, balance_owed: remaining, suspended: false, on_hold: false, waiting: 0,
            queued_cost: 0,
        })
    }
    fn ready_paid(building: i64, product: i64, entity: i64) -> (i64, BuildingFactory) {
        (building, BuildingFactory {
            generation: 7, product, product_entity: Some(entity), queued: 1, progress: 100,
            ready: true, balance_owed: 0, suspended: true, on_hold: false, waiting: 0,
            queued_cost: 0,
        })
    }

    #[test]
    fn no_alias_or_false_paid_ready() {
        assert_eq!(project_factory_line(SharedFactory::Absent), Line::Empty);
        assert_eq!(project_factory_line(SharedFactory::OtherHolder), Line::OpaqueDebt);
        // The effective per-factory route is resolved with per-building
        // holders by `read_factory_line`; the shared fallback never plans it.
        assert_eq!(project_factory_line(SharedFactory::PerFactory), Line::OpaqueDebt);
        let busy = HouseFactory {
            generation: 3, product: 42, product_entity: Some(900), queued: 1, progress: 48, ready: false,
            balance_owed: 320, suspended: false, on_hold: true,
        };
        assert_eq!(project_factory_line(SharedFactory::Present(busy)), Line::Busy(42));
        let ready = HouseFactory { ready: true, progress: 100, on_hold: false,
            suspended: true, ..busy };
        assert_eq!(project_factory_line(SharedFactory::Present(ready)), Line::OpaqueDebt);
        let paid = HouseFactory { balance_owed: 0, ..ready };
        assert_eq!(project_factory_line(SharedFactory::Present(paid)), Line::Ready(42));
        assert_eq!(project_factory_line(SharedFactory::Present(HouseFactory {
            queued: 2, ..paid
        })), Line::OpaqueDebt);
        assert_eq!(project_factory_line(SharedFactory::Present(HouseFactory {
            product: 0, queued: 0, ready: false, progress: 0, ..busy
        })), Line::OpaqueDebt);
    }

    #[test]
    fn per_factory_single_holder_is_exact_busy_ready_or_empty() {
        let empty = project_per_factory_kind(&[]);
        assert_eq!((empty.line, empty.fact, empty.held), (Line::Empty, FactoryFact::Empty, None));
        let registered_idle = project_per_factory_kind(&[idle(10)]);
        assert_eq!((registered_idle.line, registered_idle.fact), (Line::Empty, FactoryFact::Empty));

        let held = busy(11, 42, 900, 320);
        let projected = project_per_factory_kind(&[held]);
        assert_eq!(projected.line, Line::Busy(42));
        assert_eq!(projected.fact, FactoryFact::Product(ProductFact {
            entity: 900, ty: 42, generation: 7, remaining: 320, ready: false,
        }));
        assert_eq!(projected.held, Some(held.1));

        let ready = ready_paid(12, 42, 901);
        assert_eq!(project_per_factory_kind(&[ready]), super::per_factory::PerFactoryProjection {
            line: Line::Ready(42),
            fact: FactoryFact::Product(ProductFact {
                entity: 901, ty: 42, generation: 7, remaining: 0, ready: true,
            }),
            held: Some(ready.1),
        });
        // Suspension is normal for a completed paid product; a held busy
        // product paused by on_hold/suspended still reports its exact product.
        let mut suspended = busy(13, 42, 902, 100);
        suspended.1.suspended = true;
        suspended.1.on_hold = true;
        let projected = project_per_factory_kind(&[suspended]);
        assert_eq!(projected.line, Line::Busy(42));
        assert_eq!(projected.fact, FactoryFact::Product(ProductFact {
            entity: 902, ty: 42, generation: 7, remaining: 100, ready: false,
        }));
    }

    #[test]
    fn per_factory_opaque_or_waiting_work_is_never_empty() {
        let mutations: [fn(&mut BuildingFactory); 6] = [
            |f| { f.waiting = 1; },
            |f| { f.queued_cost = 5; },
            |f| { f.queued = 2; },
            |f| { f.ready = true; f.balance_owed = 10; f.progress = 100; },
            |f| { f.progress = 100; },
            |f| { f.product_entity = None; },
        ];
        for mutate in mutations {
            let mut held = busy(14, 42, 903, 320);
            mutate(&mut held.1);
            let projected = project_per_factory_kind(&[held]);
            assert_eq!(projected.line, Line::OpaqueDebt, "{:?}", held.1);
            assert_eq!(projected.fact, FactoryFact::Unknown);
            assert_eq!(projected.held, None);
        }
        let mut waiting_idle = idle(15);
        waiting_idle.1.waiting = 2;
        let projected = project_per_factory_kind(&[waiting_idle]);
        assert_eq!((projected.line, projected.fact), (Line::OpaqueDebt, FactoryFact::Unknown));

        // Old Host / unsupported / budget / vanished holder errors stay
        // Unknown and never become an Empty or plannable Contested line.
        for status in [Status::Unsupported, Status::NotFound, Status::Refused] {
            let projected = project_factory_read(Err(status));
            assert_eq!(projected.line, Line::OpaqueDebt);
            assert_eq!(projected.fact, FactoryFact::Unknown);
            assert_eq!(projected.held, None);
        }
    }

    #[test]
    fn per_factory_multiple_holders_do_not_alias_products() {
        let first = busy(20, 42, 910, 100);
        let second = busy(21, 42, 911, 200);
        let projected = project_per_factory_kind(&[first, second]);
        assert_eq!((projected.line, projected.fact, projected.held),
            (Line::OpaqueDebt, FactoryFact::Unknown, None));

        let ready = ready_paid(22, 45, 912);
        let projected = project_per_factory_kind(&[busy(23, 42, 913, 50), ready]);
        assert_eq!((projected.line, projected.fact),
            (Line::OpaqueDebt, FactoryFact::Unknown));

        // One clean product plus another clean registered/idle holder still
        // attributes the exact building-held product.
        let projected = project_per_factory_kind(&[busy(24, 42, 914, 75), idle(25)]);
        assert_eq!(projected.line, Line::Busy(42));
        assert_eq!(projected.fact, FactoryFact::Product(ProductFact {
            entity: 914, ty: 42, generation: 7, remaining: 75, ready: false,
        }));
        assert_eq!(projected.held, Some(busy(24, 42, 914, 75).1));
    }

    #[test]
    fn house_and_native_slots_convert_without_fabricating_waiting_or_cost() {
        let house = HouseFactorySlot {
            factory: HouseFactory {
                generation: 3, product: 42, product_entity: Some(900), queued: 1,
                progress: 48, ready: false, balance_owed: 320, suspended: false, on_hold: false,
            },
            queued_cost: 500,
        };
        let converted = factory_slot_from_house(house);
        assert_eq!((converted.waiting, converted.queued_cost), (0, 500));
        assert_eq!(project_per_factory_kind(&[(0, converted)]).fact, FactoryFact::Unknown,
            "positive queued-entry cost stays opaque, never an idle slot");
        let mut clean = house;
        clean.queued_cost = 0;
        let projected = project_per_factory_kind(&[(0, factory_slot_from_house(clean))]);
        assert_eq!(projected.line, Line::Busy(42));
        assert_eq!(projected.fact, FactoryFact::Product(ProductFact {
            entity: 900, ty: 42, generation: 3, remaining: 320, ready: false,
        }));

        let native = NativeBuildingFactory {
            generation: 4, product: 55, product_entity: Some(901), queued: 1, progress: 10,
            ready: false, balance_owed: 250, suspended: false, on_hold: false,
        };
        let converted = factory_slot_from_native(native);
        assert_eq!((converted.waiting, converted.queued_cost), (0, 0));
        let projected = project_per_factory_kind(&[(30, converted)]);
        assert_eq!(projected.line, Line::Busy(55));
        assert_eq!(projected.fact, FactoryFact::Product(ProductFact {
            entity: 901, ty: 55, generation: 4, remaining: 250, ready: false,
        }));
        let queued_native = factory_slot_from_native(NativeBuildingFactory { queued: 2, ..native });
        let projected = project_per_factory_kind(&[(30, queued_native)]);
        assert_eq!((projected.line, projected.fact),
            (Line::OpaqueDebt, FactoryFact::Unknown));
    }

    #[test]
    fn native_fallback_correlation_requires_unique_positive_match() {
        let holder = NativeBuildingFactory {
            generation: 4, product: 42, product_entity: Some(900), queued: 1, progress: 48,
            ready: false, balance_owed: 320, suspended: false, on_hold: false,
        };
        let holders = [(30, holder), (31, NativeBuildingFactory { product: 43, ..holder })];
        assert_eq!(native_holder_for_tuple(42, 48, false, 1, &holders, &[false, false]),
            Ok(Some(0)));
        assert_eq!(native_holder_for_tuple(0, 0, false, 0, &holders, &[false, false]),
            Ok(None));
        assert_eq!(native_holder_for_tuple(44, 48, false, 1, &holders, &[false, false]),
            Err(Status::Unsupported));
        assert_eq!(native_holder_for_tuple(42, 48, false, 1, &holders, &[true, false]),
            Err(Status::Unsupported));
        let twins = [(30, holder), (31, holder)];
        assert_eq!(native_holder_for_tuple(42, 48, false, 1, &twins, &[false, false]),
            Err(Status::Unsupported));
        assert_eq!(native_holder_for_tuple(42, 48, false, 1, &twins, &[true, false]),
            Ok(Some(1)));
        assert_eq!(KIND_ORDER, [
            FactoryKind::Building, FactoryKind::Defense, FactoryKind::Vehicle,
            FactoryKind::Infantry, FactoryKind::Naval, FactoryKind::Aircraft,
        ]);
    }
}

#[cfg(test)]
mod round12_transfer_tests{
    use super::*;
    #[test]
    fn round12_transfer_event_shape(){
        assert!(transfer_shape(10,9,20,21,1,0));
        assert!(transfer_shape(10,10,20,21,0,1));
        assert!(!transfer_shape(10,11,20,21,1,0));
        assert!(!transfer_shape(10,10,20,20,1,0));
        assert!(!transfer_shape(10,10,NO_HANDLE,21,1,0));
        assert!(!transfer_shape(10,10,20,NO_HANDLE,1,0));
        assert!(!transfer_shape(10,10,20,21,2,0));
        assert!(!transfer_shape(10,10,20,21,-1,1));
        assert!(!transfer_shape(10,10,20,21,1,2));
    }
}

#[cfg(test)]
mod lifecycle_event_tests {
    use super::*;
    #[test]
    fn own_transfer_loss_shape_is_exact() {
        assert!(transfer_loss_shape(10,10,20,NO_HANDLE,7,0,7));
        assert!(transfer_loss_shape(10,9,20,0,7,1,7));
        assert!(!transfer_loss_shape(10,11,20,0,7,0,7));
        assert!(!transfer_loss_shape(10,10,0,0,7,0,7));
        assert!(!transfer_loss_shape(10,10,20,21,7,0,7));
        assert!(!transfer_loss_shape(10,10,20,0,8,0,7));
        assert!(!transfer_loss_shape(10,10,20,0,7,2,7));
        assert!(!transfer_loss_shape(10,10,20,0,0,0,NO_HANDLE));
    }
    #[test]
    fn native_command_hints_are_own_house_and_known_kind_only() {
        let seated=(10u64,10u64,Event::COMMANDED,7i64,7i64);
        assert!(native_hint_shape(seated.0,seated.1,seated.2,seated.3,seated.4,20,true));
        assert!(!native_hint_shape(10,10,Event::COMMANDED,7,7,20,false));
        assert!(!native_hint_shape(10,10,Event::COMMANDED,7,7,0,false));
        assert!(!native_hint_shape(10,11,Event::COMMANDED,7,7,20,true));
        assert!(!native_hint_shape(10,10,Event::COMMANDED,7,8,20,true));
        assert!(!native_hint_shape(10,10,Event::COMMANDED,NO_HANDLE,0,20,true));
        assert!(native_hint_shape(10,10,Event::ORDER_REFUSED,7,7,0,false));
        assert!(native_hint_shape(10,10,Event::ORDER_REFUSED,7,7,20,true));
        assert!(!native_hint_shape(10,10,Event::ORDER_REFUSED,7,7,20,false));
        assert!(!native_hint_shape(10,11,Event::ORDER_REFUSED,7,7,20,true));
        assert!(!native_hint_shape(10,10,Event::KILLED,7,7,20,true));
    }
    #[test]
    fn lifecycle_fact_header_and_sdk_decoders_are_own_only() {
        assert!(own_lifecycle_fact_header(10,10,7,Event::BIRTH,Event::BIRTH));
        assert!(!own_lifecycle_fact_header(10,11,7,Event::BIRTH,Event::BIRTH));
        assert!(!own_lifecycle_fact_header(10,10,NO_HANDLE,Event::BIRTH,Event::BIRTH));
        assert!(!own_lifecycle_fact_header(10,10,7,Event::DEPLOYED,Event::BIRTH));
        let own=House(7);
        let born=EventRecord{kind:Event::BIRTH,house:7,subject:30,other:20,..Default::default()};
        assert_eq!(vera20k_sdk::standard_player::birth(&born,own),Ok((Techno(30),Some(Techno(20)))));
        assert_eq!(vera20k_sdk::standard_player::birth(&EventRecord{house:8,..born},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::birth(&EventRecord{kind:Event::DEPLOYED,..born},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::birth(&EventRecord{subject:0,..born},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::birth(&EventRecord{other:0,..born},own),Ok((Techno(30),None)));
        let deployed=EventRecord{kind:Event::DEPLOYED,house:7,subject:31,other:32,value:1,..Default::default()};
        assert_eq!(vera20k_sdk::standard_player::deployed(&deployed,own),Ok((Techno(31),Some(Techno(32)),true)));
        assert_eq!(vera20k_sdk::standard_player::deployed(&EventRecord{value:0,other:0,..deployed},own),Ok((Techno(31),None,false)));
        assert_eq!(vera20k_sdk::standard_player::deployed(&EventRecord{value:2,..deployed},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::deployed(&EventRecord{house:8,..deployed},own),Err(vera20k_sdk::Status::Refused));
        let added=EventRecord{kind:Event::PASSENGER_ADDED,house:7,subject:40,other:41,value:2,value2:1,..Default::default()};
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&added,own),Ok((Techno(40),Techno(41),2,true)));
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&EventRecord{kind:Event::PASSENGER_REMOVED,value2:0,..added},own),Ok((Techno(40),Techno(41),2,false)));
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&EventRecord{other:40,..added},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&EventRecord{value2:2,..added},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&EventRecord{value:-1,..added},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::passenger_changed(&EventRecord{house:0,..added},own),Err(vera20k_sdk::Status::Refused));
        let moved=EventRecord{kind:Event::HOUSE_TRANSFERRED,house:7,subject:50,value:1,..Default::default()};
        assert_eq!(vera20k_sdk::standard_player::house_transferred(&moved,own),Ok((Techno(50),true)));
        assert_eq!(vera20k_sdk::standard_player::house_transferred(&EventRecord{house:8,..moved},own),Err(vera20k_sdk::Status::Refused));
        assert_eq!(vera20k_sdk::standard_player::house_transferred(&EventRecord{other:3,..moved},own),Err(vera20k_sdk::Status::Refused));
    }
    #[test]
    fn optional_feed_diagnostics_are_masked_bounded_and_silent_when_all_present() {
        assert_eq!(optional_feed_names(0),"");
        assert_eq!(optional_feed_names(FEED_BORN|FEED_DEPLOYED|FEED_PASSENGER_REMOVED),"BIRTH,DEPLOYED,PASSENGER_REMOVED");
        assert_eq!(optional_feed_names(FEED_KILLED|FEED_TRANSFERRED),"KILLED,HOUSE_TRANSFERRED");
        assert_eq!(optional_feed_names(FEED_GRINDER_REFUND),"GRINDER_REFUND");
        assert_eq!(optional_feed_names(FEED_SUICIDE_DETONATED|FEED_BOMB_EXPLODED|FEED_C4_PLANTED|FEED_C4_EXPLODED),
            "SUICIDE_DETONATED,BOMB_EXPLODED,C4_PLANTED,C4_EXPLODED");
        assert!(optional_feed_log(7,0).is_none());
        let line=optional_feed_log(7,FEED_BORN|FEED_COMMANDED).expect("diagnostic");
        assert!(line.contains("house=7")&&line.contains("COMMANDED,BIRTH")&&line.contains("mask=0x24"),"{line}");
        assert!(optional_feed_log_due(0,true));
        assert!(optional_feed_log_due(601,true));
        assert!(optional_feed_log_due(600,false));
        assert!(optional_feed_log_due(604,false),"5-frame cadence tolerance window");
        assert!(!optional_feed_log_due(605,false));
        assert!(!optional_feed_log_due(300,false));
    }
}

#[cfg(test)]
mod manual_hold_rearm_tests {
    use super::*;
    #[test]
    fn player_hold_raw_takeover_survives_session_rearm_until_explicit_release() {
        let mut st=State::default();
        let old=ActorId{session:1,native:42,incarnation:3};
        reserve_manual_hold(&mut st,2,42,Some(old));
        assert!(st.protected.contains(2,42)&&st.holds.contains(skylyn::core::HandId(2),old));
        // Delegation rearm changes session/epoch and retires old exact ids;
        // the raw player takeover remains the durable fact mapped by survey.
        st.session=st.session.saturating_add(1);
        st.epoch=st.epoch.saturating_add(1);
        st.holds.clear_match();
        assert!(st.protected.contains(2,42));
        release_manual_hold(&mut st,2,42);
        assert!(!st.protected.contains(2,42));
        assert!(st.holds.for_hand(skylyn::core::HandId(2)).is_empty());
    }
    #[test]
    fn explicit_kill_transfer_or_sale_releases_every_incarnation_of_the_native() {
        let mut st=State::default();
        let a=ActorId{session:1,native:42,incarnation:3};
        let b=ActorId{session:1,native:42,incarnation:4};
        reserve_manual_hold(&mut st,2,42,None);
        st.holds.reserve(skylyn::core::HandId(2),a);
        st.holds.reserve(skylyn::core::HandId(2),b);
        release_manual_hold(&mut st,2,42);
        assert!(!st.protected.contains(2,42));
        assert!(st.holds.for_hand(skylyn::core::HandId(2)).is_empty());
    }
}
