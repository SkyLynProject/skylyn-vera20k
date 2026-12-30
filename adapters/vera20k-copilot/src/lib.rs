//! Opt-in Copilot client adapter: viewer/room AutomationAllowed + explicit
//! per-domain delegation, with player override. This adapter is a legacy
//! ticketless client path (Client::order), not a StandardPlayer/Bot seat; it
//! deliberately omits standard-player imports and never fabricates tickets
//! or native receipts. Submission occurs on render only and revalidates
//! fresh room, viewer, ownership, selection/group and budget at the final
//! admission boundary.
#[path = "../../shared/host.rs"]
mod host;
// One shared IntentBridge module instance for the probe and the host run hook
// (`host::intent_bridge`, re-used from host.rs) so State.run_intents, MoveProbe
// and host staging share the exact same queue/witness types.
use host::intent_bridge::{BridgeBudget, BridgeConfig, IntentBridge, StageIntent, StageOutcome};
use host::Port;
/// Copilot client-read capability boundary. It does not import
/// standard_player or StandardPlayer-only SDK wrappers. Shared host projection
/// routes optional standard-seat facts through these functions; Unsupported
/// keeps every conservative gate and never fabricates hidden state. Bot
/// implements the same boundary with the real SDK wrappers; the two roles
/// share core strategy/runtime but keep separate read/admission paths.
mod adapter_facts {
    use vera20k_sdk::{Cell, EventRecord, Find, House, Projectile, Prop, Status, Techno, TypeRef};

    // Lawful client-namespace own-object reads: Host client_reads allows every
    // `all`/`own`/`seen` property of this player's own objects (RFC 10), and
    // these ids are answered by the simulation Reader. They are plain
    // `client_get` calls; no StandardPlayer import, no foreign/hidden read.
    // Host-target unit tests have no wasm imports (the SDK `client_get`/`get`
    // externs do not exist there), so non-wasm builds keep the conservative
    // Unsupported answer; the real guest compiled for wasm32 reads live facts.
    #[cfg(target_arch = "wasm32")]
    fn read_own(u: Techno, prop: Prop) -> Result<i64, Status> {
        vera20k_sdk::client::get(u, prop)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn read_own(_: Techno, _: Prop) -> Result<i64, Status> { Err(Status::Unsupported) }
    #[cfg(target_arch = "wasm32")]
    const LEGAL_OWN_READS: bool = true;
    #[cfg(not(target_arch = "wasm32"))]
    const LEGAL_OWN_READS: bool = false;
    fn boolean(value: i64) -> Result<bool, Status> {
        match value { 0 => Ok(false), 1 => Ok(true), _ => Err(Status::Unsupported) }
    }
    pub(crate) fn own_selected(u: Techno) -> Result<bool, Status> {
        boolean(read_own(u, Prop::Selected)?)
    }
    pub(crate) fn own_control_group(u: Techno) -> Result<i64, Status> {
        read_own(u, Prop::ControlGroup)
    }
    pub(crate) fn team_script_member(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn team_script_member_available() -> bool { false }
    /// ClientCopilot role: TeamScriptMember is a StandardPlayer-only AI-seat
    /// axis not exposed by ClientView; host.rs projects that absent axis as
    /// role-not-applicable rather than a fabricated StandardPlayer read.
    /// Client authority still requires legal owner/group/selection/hold,
    /// ActorAuthorityBook admission and final Port/Client::order checks.
    pub(crate) fn team_script_axis_applicable() -> bool { false }
    pub(crate) fn earned(_: House) -> Result<i64, Status> { Err(Status::Unsupported) }
    pub(crate) fn is_cell_in_playfield(_: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn has_ground_grid() -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn map_extent() -> Result<(u16, u16), Status> { Err(Status::Unsupported) }
    pub(crate) fn ground_extent() -> Result<(u16, u16), Status> { Err(Status::Unsupported) }
    pub(crate) fn can_repack_yard(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_air_sortie_dock(_: Techno) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct StrikeInfo {
        pub kinds: u8,
        pub radius: u16,
    }
    pub(crate) fn strike_at(_: Cell) -> Result<Option<StrikeInfo>, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_sellable(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn observed_weapon_ranges(_: Techno) -> Result<(i64, Option<i64>), Status> { Err(Status::Unsupported) }
    pub(crate) fn strike_building_damage(_: Techno, _: u8) -> Result<Option<i32>, Status> { Err(Status::Unsupported) }
    pub(crate) fn strike_warning_query(_: House) -> Option<Find> { None }
    pub(crate) fn spyable(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn repair_bay_available(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn undeploy_origin(_: Techno) -> Result<Option<vera20k_sdk::Cell>, Status> { Err(Status::Unsupported) }
    pub(crate) fn repair_bay_visit_available(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_crate(_: vera20k_sdk::Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_crate_available() -> bool { false }
    pub(crate) fn bunker_entry_available(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_garrison_available(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_bridge_needs_repair(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_bridge_needs_repair_available() -> bool { false }
    pub(crate) fn engineer_type_facts(_: TypeRef)
        -> Result<skylyn::ra2::l0::policy::asset_policy::EngineerTypeFacts, Status>
    { Err(Status::Unsupported) }
    pub(crate) fn condition_red() -> Result<f64, Status> { Err(Status::Unsupported) }
    pub(crate) fn engineer_capture_level() -> Result<f32, Status> { Err(Status::Unsupported) }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct OwnHandControl { pub selected: bool, pub group: i64, pub team_script_member: bool }
    pub(crate) fn own_hand_control(_: Techno) -> Result<OwnHandControl, Status> { Err(Status::Unsupported) }
    pub(crate) fn controlled_by_foreign(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_liberation_controller(_: Techno) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_enemy_invulnerable(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn liberation_target(_: Techno) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn water_connected(_: Cell, _: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn grinder_enter_available(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn grinder_accept_by_available() -> bool { false }
    pub(crate) fn can_reach_by_available() -> bool { false }
    pub(crate) fn engineer_repairs_building_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn engineer_repairs_building_by_available() -> bool { false }
    pub(crate) fn pair_can_take_building(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_garrison_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn grinder_accept_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_control_neutral_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_control_neutral_by_available() -> bool { false }
    pub(crate) fn can_disarm_own_bomb_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_disarm_own_bomb_by_available() -> bool { false }
    pub(crate) fn spy_uniform_matches_visible_enemy(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn spy_uniform_matches_visible_enemy_available() -> bool { false }
    pub(crate) fn own_bunker_contact_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_bunker_contact_by_available() -> bool { false }
    pub(crate) fn own_primary_same_group(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn bunker_entry_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn engineer_takes_in_one(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn engineer_takes_in_one_available() -> bool { false }
    pub(crate) fn parasite_reach_against(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_engage_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_engage_by_available() -> bool { false }
    pub(crate) fn c4_plantable_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_hurt_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_hurt_by_available() -> bool { false }
    pub(crate) fn can_fire_at_by(_: Techno, _: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn can_fire_at_by_available() -> bool { false }
    // Own-object dynamic facts answered by Host `props.rs` (`Mission`,
    // `Target`, `Destination`, `TargetInRange`, `CanFireAtTarget`, `Deployed`).
    // A client seat may read them for its own objects; a foreign/disguised
    // object is refused by the Host visibility gate, so no hidden state leaks.
    pub(crate) fn mission_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn mission(u: Techno) -> Result<i64, Status> { read_own(u, Prop::Mission) }
    pub(crate) fn target_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn target(u: Techno) -> Result<i64, Status> { read_own(u, Prop::Target) }
    pub(crate) fn destination_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn destination(u: Techno) -> Result<i64, Status> { read_own(u, Prop::Destination) }
    pub(crate) fn target_in_range_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn target_in_range(u: Techno) -> Result<bool, Status> {
        boolean(read_own(u, Prop::TargetInRange)?)
    }
    pub(crate) fn can_fire_at_target_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn can_fire_at_target(u: Techno) -> Result<bool, Status> {
        boolean(read_own(u, Prop::CanFireAtTarget)?)
    }
    pub(crate) fn is_deployed_available() -> bool { LEGAL_OWN_READS }
    pub(crate) fn is_deployed(u: Techno) -> Result<bool, Status> {
        boolean(read_own(u, Prop::Deployed)?)
    }
    pub(crate) fn c4_plantable_by_available() -> bool { false }
    pub(crate) fn visible_bomb_attachment_available() -> bool { false }
    pub(crate) fn visible_bomb_attachment(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn parasite_reach_against_available() -> bool { false }
    pub(crate) fn spy_class_effect_mask_available() -> bool { false }
    pub(crate) fn spy_class_effect_mask(_: House) -> Result<i64, Status> { Err(Status::Unsupported) }
    pub(crate) fn spy_class_effect_observed_available() -> bool { false }
    pub(crate) fn spy_class_effect_observed(_: House, _: u8) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn bunker_entry_by_available() -> bool { false }
    pub(crate) fn current_producer_available() -> bool { false }
    pub(crate) fn current_producer(_: i64) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn pending_production_commands_available() -> bool { false }
    pub(crate) fn pending_production_commands(_: House) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn pending_primary_commands_available() -> bool { false }
    pub(crate) fn pending_primary_commands(_: House) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_primary_factory_available() -> bool { false }
    pub(crate) fn own_primary_factory(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_primary_selectable_available() -> bool { false }
    pub(crate) fn own_primary_selectable(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_primary_same_group_available() -> bool { false }
    pub(crate) fn super_actor_observable_available() -> bool { false }
    pub(crate) fn super_actor_observable(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn intelligence_contact(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn intelligence_contact_available() -> bool { false }
    pub(crate) fn own_super_eta(_: i64) -> Result<Option<i64>, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_super_eta_available() -> bool { false }
    pub(crate) fn chrono_source_cell(_: i64) -> Result<Cell, Status> { Err(Status::Unsupported) }
    pub(crate) fn chrono_source_cell_available() -> bool { false }
    pub(crate) fn own_chrono_eligible_by(_: Techno, _: i64) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_chrono_eligible_available() -> bool { false }
    pub(crate) fn visible_bridge_repair_huts() -> Result<Vec<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_bomb_carriers(_: House) -> Result<Vec<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_rearm_start(_: Techno) -> Result<Option<i64>, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_rearm_start_available() -> bool { false }
    pub(crate) fn naval_contact_visible(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn naval_contact_visible_available() -> bool { false }
    pub(crate) fn naval_contact_sensed_at(_: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn naval_contact_sensed_at_available() -> bool { false }
    pub(crate) fn is_campaign() -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_passive_structure(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn visible_passive_structure_available() -> bool { false }
    pub(crate) fn wall_at(_: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn wall_owner(_: Cell) -> Result<Option<House>, Status> { Err(Status::Unsupported) }
    pub(crate) fn wall_at_available() -> bool { false }
    pub(crate) fn wall_owner_at_available() -> bool { false }
    pub(crate) fn cell_visible_available() -> bool { false }
    pub(crate) fn cell_visible(_: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn ground_walkable_available() -> bool { false }
    /// ClientView exposes KnownPlaceable for own visible cells through the
    /// normal client read gate (hidden cells stay HIDDEN); building placement
    /// uses this client-legit fact, never a StandardPlayer import.
    pub(crate) fn known_placeable_available() -> bool { true }
    pub(crate) fn building_perimeter_rows_available() -> bool { false }
    pub(crate) fn clear_for_deploy_available() -> bool { false }
    pub(crate) fn wall_site_admits_available() -> bool { false }
    pub(crate) fn occupiable_buildings_available() -> bool { false }
    pub(crate) fn placement_admits_available() -> bool { false }
    pub(crate) fn occupiable_buildings(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    /// Local mirror of the optional standard-seat fact shape. Copilot does
    /// not import the SDK's StandardPlayer-only module/feature; this boundary
    /// stays Unsupported and never fabricates a value or pulls that import.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct IncomingShotPrimaryFields {
        pub min_frames: Option<i64>,
        pub damage: Option<i64>,
        pub warhead: Option<TypeRef>,
        pub impact_cell: Option<Cell>,
        pub projectile: Option<Projectile>,
        pub homing: Option<bool>,
    }
    pub(crate) fn incoming_shot_primary_fields(_: Techno)
        -> Result<IncomingShotPrimaryFields, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn incoming_shot_count(_: Techno) -> Result<i64, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_min_frames(_: Techno) -> Result<Option<i64>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_damage(_: Techno) -> Result<Option<i64>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_warhead(_: Techno) -> Result<Option<TypeRef>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_impact_cell(_: Techno) -> Result<Option<Cell>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_source(_: Techno) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_projectile(_: Techno) -> Result<Option<Projectile>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_homing(_: Techno) -> Result<Option<bool>, Status> { Err(Status::Unsupported) }
    pub(crate) fn incoming_shot_count_available() -> bool { false }
    pub(crate) fn incoming_shot_min_frames_available() -> bool { false }
    pub(crate) fn incoming_shot_damage_available() -> bool { false }
    pub(crate) fn incoming_shot_warhead_available() -> bool { false }
    pub(crate) fn incoming_shot_impact_cell_available() -> bool { false }
    pub(crate) fn incoming_shot_source_available() -> bool { false }
    pub(crate) fn incoming_shot_projectile_available() -> bool { false }
    pub(crate) fn incoming_shot_homing_available() -> bool { false }
    pub(crate) fn wall_upper_damage(_: Cell) -> Result<u8, Status> { Err(Status::Unsupported) }
    pub(crate) fn foreign_yard(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn eligible_factory_available() -> bool { false }
    pub(crate) fn wall_upper_damage_available() -> bool { false }
    pub(crate) fn foreign_yard_available() -> bool { false }
    pub(crate) fn deploy_admits_at_available() -> bool { false }
    pub(crate) fn deploy_site_admits_available() -> bool { false }
    pub(crate) fn super_target_admits_available() -> bool { false }
    pub(crate) fn super_affected_available() -> bool { false }
    pub(crate) fn super_capture_eligible_available() -> bool { false }
    pub(crate) fn ground_walkable(_: Cell) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn pair_can_take_building_available() -> bool { false }
    pub(crate) fn can_garrison_by_available() -> bool { false }
    pub(crate) fn shore_reach_by_available() -> bool { false }
    pub(crate) fn factory_queued_cost(_: House, _: i64) -> Result<i64, Status> { Err(Status::Unsupported) }
    pub(crate) fn has_parasite(_: Techno) -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn own_tank_bunker(_: Techno) -> Result<Option<Techno>, Status> { Err(Status::Unsupported) }
    pub(crate) fn rules_supported() -> bool { false }
    pub(crate) fn rules_complete() -> Result<bool, Status> { Err(Status::Unsupported) }
    pub(crate) fn rules_digest() -> Result<u64, Status> { Err(Status::Unsupported) }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum SaleReason {
        Building,
        Unit,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct SaleFact {
        pub house: House,
        pub object: Techno,
        pub object_type: i64,
        pub refund: i64,
        pub reason: SaleReason,
    }
    pub(crate) fn sold(_: &EventRecord, _: House) -> Result<SaleFact, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn sale_refund(_: &EventRecord, _: House) -> Result<SaleFact, Status> {
        Err(Status::Unsupported)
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
    pub(crate) fn grinder_refund_credited(_: &EventRecord, _: House) -> Result<GrinderRefundFact, Status> { Err(Status::Unsupported) }
    pub(crate) fn repair_toggled(_: &EventRecord, _: House) -> Result<RepairToggledFact, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn grinder_refund(_: Techno) -> Result<i64, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn repair_quote_cost(_: Techno) -> Result<i64, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn production_cancelled(_: &EventRecord, _: House) -> Result<ProductionCancelledFact, Status> {
        Err(Status::Unsupported)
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
    pub(crate) fn errand_effect(_: &EventRecord, _: House) -> Result<ErrandEffectFact, Status> {
        Err(Status::Unsupported)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ProjectileView {
        pub raw: i64,
        pub ty: i64,
        pub cell: i64,
        pub impact: Option<i64>,
        pub homing: Option<bool>,
    }
    pub(crate) fn factory_handoff(_: Techno) -> Result<Option<Techno>, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn warping(_: Techno) -> Result<bool, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn repairing(_: Techno) -> Result<bool, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn repair_bay(_: Techno) -> Result<Option<Techno>, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn building_repairing(_: Techno) -> Result<bool, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn invulnerability_left(_: Techno) -> Result<u32, Status> {
        Err(Status::Unsupported)
    }
    // Own-object public observations (Host `props.rs`): the currently selected
    // weapon index (-1 none) and an occupied building's garrison reach (0 when
    // not armed/occupied). Foreign reads stay refused by the Host gate.
    pub(crate) fn occupied_reach(u: Techno) -> Result<i64, Status> {
        read_own(u, Prop::OccupiedReach)
    }
    pub(crate) fn active_weapon(u: Techno) -> Result<i64, Status> {
        read_own(u, Prop::ActiveWeapon)
    }
    pub(crate) fn controlled_by_own(_: Techno) -> Result<bool, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn controller(_: Techno) -> Result<Option<Techno>, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn control_immune(_: Techno) -> Result<bool, Status> {
        Err(Status::Unsupported)
    }
    pub(crate) fn visible_projectiles(_: i32) -> Result<(Vec<ProjectileView>, bool), Status> {
        Err(Status::Unsupported)
    }
}
// Client-viewer adapter capability: no StandardPlayer imports are linked.
fn native_mineral_view_available() -> bool { true }
fn mineral_prop() -> Prop { Prop::Ore }
fn purchase_cost(ty: TypeRef) -> Result<i64, vera20k_sdk::Status> {
    client::get(ty, Prop::Cost)
}
fn native_production(_: House, _:u64) -> (Option<skylyn::ra2::runtime::production::Facts>,
    Option<skylyn::ra2::l0::investment::Observation>) { (None,None) }
fn read_factory_line(me: House, product: Prop, queued: Prop, ready: Prop)
    -> Option<skylyn::ra2::runtime::Line>
{
    Some(skylyn::ra2::runtime::Line::from_native(client::get(me, product).ok()?,
        client::get(me, queued).ok()?, client::get(me, ready).ok()?))
}
fn unselected(u: Techno) -> bool {
    client::get(u, Prop::Selected) == Ok(0)
}
fn current_grant(me:House,planned:Delegation)->Option<Delegation>{
    // Fresh room/viewer admission half of the effective grant. Both the
    // shared opening session and the shared probe Port::submit paths recheck
    // fresh ActorAuthorityBook admission (owner/group/hold/epoch), exact actor
    // identity, owner/on-map/health/cell, delegation/group, budget and frame
    // before send; returning the planned copy here is never host authorization.
    (allowed_viewer()==Some(me)).then_some(planned)
}
fn send(me:House,order:&Order,actor:Techno,domain:Domain,planned:Delegation,dual:bool)->bool{
    // Fresh last-moment checks: room/viewer/defeat may have changed since the
    // plan was formed, and a raw handle is not an identity guarantee.
    if allowed_viewer()!=Some(me) { return false; }
    if !seat::current(planned,current_grant(me,planned),domain,grouped(actor))
        ||dual&&!planned.domain_enabled(Domain::Production){return false;}
    if actor.0==NO_HANDLE
        || client::get(actor,Prop::Owner)!=Ok(me.0)
        || client::get(actor,Prop::OnMap)!=Ok(1)
        || client::get(actor,Prop::HealthPercent).map_or(true,|h|h<=0)
        || client::get(actor,Prop::Cell).map_or(true,|c|c==NO_HANDLE)
        || client::budget_left()<MIN_BUDGET
    { return false; }
    let frame=client::frame();
    let sent=Client::order(order).is_ok();
    // TicketlessObserved: a single Ok only proves the request was accepted by
    // the client path, never a native dispatch/receiver effect. If the frame
    // changed meanwhile, treat the attempt as unconfirmed rather than claiming
    // a correlated success; send_tracked still returns no fake ticket.
    sent && client::frame()==frame
}
fn send_tracked(me:House,order:&Order,actor:Techno,domain:Domain,planned:Delegation,dual:bool)
    -> (bool, Option<skylyn::core::NativeTicket>)
{
    // Legacy client protocol has no exact ticket/receipt transport (P0-01/05).
    // Return None and let the caller remain conservative-pending/observed.
    (send(me,order,actor,domain,planned,dual), None)
}
const OPEN: &str = "SkyLynOpening";
use skylyn::{
    core::{
        ActorAuthorityBook, ActorFacts, ActorId, Authority, CommandScope, CommandSink,
        Delegation, Domain, Fact, GroupScope, HandId, ManualHolds, TaskId,
        snapshot::{IdentityLedger, SnapshotStamp},
    },
    core::intent_queue::{
        CancelReason, IntentId, IntentStage, NativeSubmissionWitness, Priority, QueueStamp,
        ValidationContext,
    },
    ra2::{
        CellKey, Mode, UnitFacts, l0,
        runtime::{Asset, HostSnapshot, Line as RuntimeLine, Order as RuntimeOrder, Report, Role,
            Runtime, seat},
    },
};
use std::{cell::RefCell,collections::{BTreeMap,BTreeSet},rc::Rc};
use vera20k_sdk::client;
use vera20k_sdk::client::prelude::*;
use vera20k_sdk::{Category, Command, CommandIssuer, Event, EventRecord, Find, Op, Order};

const ARM: &str = "SkyLynMoveProbe";
const CANCEL: &str = "SkyLynCancelProbe";
const SCOPE: &str = "SkyLynGroupScope";
const MIN_BUDGET: i32 = 90_000;
/// P0-01/P0-05: the legacy client adapter has no ticket transport; keep its ticketless protocol.
pub(crate) const ADAPTER_TICKETED: bool = false;
const MAX_SCAN_PAGES: u16 = 16;
const HOLD: &str = "SkyLynManualHold";
use host::projection_sync::{
    DirtyMask as ProjDirty, InboxEvent as ProjEvent, InboxEventKind as ProjKind, InboxPush,
};

/// Shared-path single-task movement probe. Every authorization, task,
/// attempt, receipt and recovery decision lives in the shared
/// host::Session (Runtime W15/L2/Gateway + ActorAuthorityBook + identity
/// ledger); this struct only holds the exact armed request and last
/// observed snapshot evidence. No ticket is ever manufactured: the Port
/// sink declares TicketlessObserved and returns no ticket.
struct Probe {
    viewer: i64,
    raw: i64,
    ty: i64,
    actor: ActorId,
    goal: CellKey,
    armed_at: u64,
    deadline: u64,
    last_now: u64,
    last_identity_tick: Option<u64>,
    stamp: SnapshotStamp,
    session: host::Session,
    submitted: bool,
    task: Option<TaskId>,
    /// Shared-adapter logical queue for this probe's real ManualMove.
    bridge: IntentBridge,
    bridge_stamp: QueueStamp,
    bridge_intent: Option<IntentId>,
    /// Real Gateway attempt_id extracted from the active recovery projection
    /// after an accepted submit (never guessed or minted).
    bridge_attempt: Option<u64>,
    bridge_native_submitted: bool,
    bridge_effect_recorded: bool,
}
impl Probe {
    fn bridge_for(session: u64, epoch: u64) -> (IntentBridge, QueueStamp) {
        let stamp = QueueStamp { session, grant: epoch, authority_epoch: epoch, rule_digest: 0 };
        let config = BridgeConfig {
            max_orders_per_frame: 100,
            max_unit_entries_per_frame: 100,
            max_validations_per_frame: 100,
            ..BridgeConfig::default()
        };
        (IntentBridge::new(stamp, config), stamp)
    }
    fn invalidate_bridge(&mut self, reason: CancelReason) {
        if let Some(id) = self.bridge_intent.take() {
            let _ = self.bridge.record_cancelled(id, reason, self.last_now);
        }
        self.bridge_native_submitted = false;
        let _ = self.bridge.invalidate_all();
    }
    fn stage_bridge_intent(&mut self, cell: CellKey, now: u64) {
        // Local pre-admission correlation id only; the real TaskId is assigned
        // by manual_move_submit and no Gateway attempt/ticket is fabricated.
        let staging_task = TaskId(self.actor.native.unsigned_abs());
        let order = RuntimeOrder::ManualMove { ty: self.ty, at: cell, cell: self.goal };
        // 600-tick TTL matches the real Runtime manual-move task deadline.
        let request = StageIntent::new(self.actor, staging_task, Domain::Forces, order, now, 600)
            .priority(Priority::HIGH)
            .task_revision(self.stamp.revision.max(1));
        match self.bridge.stage_intent(request, now) {
            Ok(StageOutcome::Queued(id)) | Ok(StageOutcome::Duplicate(id)) => {
                self.bridge_intent = Some(id);
            }
            Ok(StageOutcome::Replaced { intent_id, .. }) => {
                self.bridge_intent = Some(intent_id);
            }
            Ok(_) | Err(_) => {}
        }
    }
    fn drain_bridge(&mut self, now: u64, identity_ok: bool, observed: bool,
        protected_now: bool, held_exact: bool,
        authority: &Rc<RefCell<ActorAuthorityBook>>) -> bool {
        let Some(id) = self.bridge_intent else { return false; };
        if !self.bridge_native_submitted {
            let actor = self.actor;
            let actor_live = |a: ActorId| a == actor && identity_ok;
            let actor_authorized = |a: ActorId, d: Domain| {
                if a != actor || d != Domain::Forces || !identity_ok { return false; }
                let book = authority.borrow();
                let Some(epoch) = book.current_epoch(a) else { return false; };
                book.admit(a, d, epoch).is_ok()
            };
            let target_valid = |t: &skylyn::core::intent_queue::TargetRef| {
                identity_ok && t.cell > 0
            };
            let ctx = ValidationContext {
                now,
                actor_live: &actor_live,
                actor_authorized: &actor_authorized,
                target_valid: &target_valid,
                quota_available: identity_ok && observed && !protected_now && !held_exact,
            };
            let batch = self.bridge.drain_batch(now, BridgeBudget::new(100, 100), &ctx);
            if batch.intents.iter().any(|intent| intent.intent_id == id) {
                return true;
            }
        }
        self.bridge.stage(id) == Some(IntentStage::AwaitingFinal)
    }
    /// Cancel the shared-runtime task and archive any unresolved ticketless
    /// attempt as TimedOutUnknown. Never sends Stop or fabricates an effect.
    fn cancel_shared(&mut self) {
        self.invalidate_bridge(CancelReason::PolicyCancelled);
        self.session.runtime.manual_move_cancel(self.last_now);
    }
}
/// Obtain the exact active Gateway attempt id for a real accepted ManualMove
/// through Runtime's public read-only recovery projection. Runtime currently
/// exposes no direct active-attempt accessor; `export_recovery` projects
/// `gateway.recovery_attempts()` including each attempt_id. Require exactly one
/// unique Active obligation for this exact actor/task; never guess or mint one.
fn gateway_attempt_for(runtime: &Runtime, actor: ActorId, task: TaskId, now: u64) -> Option<u64> {
    let bytes = runtime.export_recovery(now).ok()?;
    let package = skylyn::core::recovery::RecoveryPackage::decode(&bytes).ok()?;
    let mut found: Option<u64> = None;
    for obligation in package.obligations {
        if obligation.kind == skylyn::core::recovery::ObligationKind::Active
            && obligation.actor == actor
            && obligation.task_id == task
            && obligation.attempt_id > 0
        {
            match found {
                Some(existing) if existing != obligation.attempt_id => return None,
                _ => found = Some(obligation.attempt_id),
            }
        }
    }
    found
}
/// Cancel only local pending logical intents owned by one exact actor in the
/// shared IntentBridge (manual hold / single-actor player takeover).
/// `IntentBridge::cancel_actor` never withdraws a native-submitted intent and
/// never touches another actor or a cohort-subject intent; already-submitted
/// ticketless attempts remain tracked in Runtime/Gateway/Recovery.
fn cancel_pending_for_actor(bridge: &mut IntentBridge, actor: ActorId, now: u64,
    reason: CancelReason) -> usize {
    bridge.cancel_actor(actor, reason, now).cancelled.len()
}
/// Event-driven projection hints: resolve only current-generation keys, never
/// construct an actor incarnation or grant authority. Missing rows are left to
/// the next legal observation; overflow marks the projection inbox gap (the
/// shared seed path isolates the affected actor) and adds an explicit
/// continuity gap.
fn note_projection_push(projection: &mut host::projection_sync::ProjectionSync,
    push: InboxPush, at: u64, now: u64) {
    if push == InboxPush::OverflowGap {
        let _ = projection.seed_continuity_gap(at, now);
    }
}
fn projection_own_hint(session: &mut host::Session, raw: i64, mask: ProjDirty,
    at: u64, now: u64) -> bool {
    if raw <= NO_HANDLE { return false; }
    let Some(key) = session.projection.own_key_for_native(raw) else { return false; };
    let push = session.projection.seed_hint(key, mask, at, now);
    note_projection_push(&mut session.projection, push, at, now);
    true
}
fn projection_contact_hint(session: &mut host::Session, raw: i64, mask: ProjDirty,
    at: u64, now: u64) -> bool {
    if raw <= NO_HANDLE { return false; }
    let Some(key) = session.projection.contact_key_for_native(raw) else { return false; };
    let push = session.projection.seed_hint(key, mask, at, now);
    note_projection_push(&mut session.projection, push, at, now);
    true
}
fn projection_any_hint(session: &mut host::Session, raw: i64, mask: ProjDirty,
    at: u64, now: u64) -> bool {
    projection_own_hint(session, raw, mask, at, now)
        || projection_contact_hint(session, raw, mask, at, now)
}
fn projection_own_event(session: &mut host::Session, raw: i64, kind: ProjKind,
    owner: Option<i64>, at: u64, now: u64) -> bool {
    if raw <= NO_HANDLE { return false; }
    let Some(key) = session.projection.own_key_for_native(raw) else { return false; };
    let session_id = session.projection.session();
    let mut event = ProjEvent::new(at, session_id, kind, Some(key));
    if let Some(owner) = owner { event = event.owner(owner); }
    let push = session.projection.seed_event(event, now);
    note_projection_push(&mut session.projection, push, at, now);
    true
}
/// Seed the real client SimEvent stream into the active run's per-session
/// projection inbox. Only events for this viewer house and no-future events
/// are attributed; every hint resolves an existing current-generation key and
/// never fabricates an incarnation, authority or hidden fact.
fn seed_projection_event(session: &mut host::Session, ev: &EventRecord, now: u64) {
    if ev.house != session.viewer { return; }
    let Ok(at) = u64::try_from(ev.frame) else { return; };
    if at > now { return; }
    let viewer = session.viewer;
    match ev.kind {
        Event::COMMANDED => {
            if ev.subject > NO_HANDLE
                && client::get(Techno(ev.subject), Prop::Owner) == Ok(viewer)
            {
                let mask = ProjDirty::AUTHORITY.union(ProjDirty::COMBAT);
                if projection_own_hint(session, ev.subject, mask, at, now)
                    && CommandIssuer::from_id(ev.id) == Some(CommandIssuer::Player)
                {
                    if let Some(key) = session.projection.own_key_for_native(ev.subject) {
                        let push = session.projection.seed_manual_hold(key, at, now);
                        note_projection_push(&mut session.projection, push, at, now);
                    }
                }
            }
        }
        Event::ORDER_REFUSED => {
            if ev.subject > NO_HANDLE
                && client::get(Techno(ev.subject), Prop::Owner) == Ok(viewer)
            {
                projection_own_hint(session, ev.subject, ProjDirty::AUTHORITY, at, now);
            }
        }
        Event::KILLED => {
            // Own-seat normalized KILLED carries the victim serial and no
            // other handle; a dead object is never re-read for its owner.
            if ev.subject > NO_HANDLE && ev.other == NO_HANDLE {
                projection_own_event(session, ev.subject, ProjKind::Death, Some(viewer), at, now);
            }
        }
        Event::HOUSE_TRANSFERRED => {
            if ev.subject > NO_HANDLE && ev.other == NO_HANDLE && (ev.value == 0 || ev.value == 1) {
                let gained = client::get(Techno(ev.subject), Prop::Owner) == Ok(viewer);
                if gained {
                    if !projection_own_event(session, ev.subject, ProjKind::OwnerChanged,
                        Some(viewer), at, now)
                    {
                        if let Some(key) = session.projection.contact_key_for_native(ev.subject) {
                            let push = session.projection.seed_owner_changed(key, viewer, at, now);
                            note_projection_push(&mut session.projection, push, at, now);
                        }
                    }
                } else {
                    let new_owner = client::get(Techno(ev.subject), Prop::Owner).ok()
                        .filter(|owner| *owner != NO_HANDLE);
                    if projection_own_event(session, ev.subject, ProjKind::OwnerChanged,
                        new_owner, at, now)
                    {
                        if let Some(key) = session.projection.own_key_for_native(ev.subject) {
                            let push = session.projection.seed_control_lost(key, at, now);
                            note_projection_push(&mut session.projection, push, at, now);
                        }
                    }
                }
            }
        }
        Event::BIRTH => {
            // A new object normally has no row yet; the legal feed creates it.
            // Seed only when the current generation already maps this native.
            if let Some(key) = session.projection.own_key_for_native(ev.subject) {
                let push = session.projection.seed_birth(key, at, now);
                note_projection_push(&mut session.projection, push, at, now);
            }
        }
        Event::DEPLOYED => {
            let mask = ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS)
                .union(ProjDirty::AUTHORITY);
            if ev.subject > NO_HANDLE { projection_any_hint(session, ev.subject, mask, at, now); }
            if ev.other > NO_HANDLE { projection_any_hint(session, ev.other, mask, at, now); }
        }
        Event::PASSENGER_ADDED | Event::PASSENGER_REMOVED
        | Event::TRANSPORT_ENTERED | Event::TRANSPORT_EXITED => {
            let mask = ProjDirty::IDENTITY.union(ProjDirty::KINEMATICS);
            if ev.subject > NO_HANDLE { projection_any_hint(session, ev.subject, mask, at, now); }
            if ev.other > NO_HANDLE { projection_any_hint(session, ev.other, mask, at, now); }
        }
        Event::SOLD | Event::SALE_REFUND | Event::PRODUCTION_CANCELLED => {
            let mask = ProjDirty::IDENTITY.union(ProjDirty::PRODUCTION);
            if ev.subject > NO_HANDLE { projection_own_hint(session, ev.subject, mask, at, now); }
        }
        Event::REPAIR_TOGGLED => {
            let mask = ProjDirty::HEALTH.union(ProjDirty::PRODUCTION);
            if ev.subject > NO_HANDLE { projection_own_hint(session, ev.subject, mask, at, now); }
        }
        Event::GRINDER_REFUND => {
            let mask = ProjDirty::IDENTITY.union(ProjDirty::PRODUCTION);
            if ev.subject > NO_HANDLE { projection_any_hint(session, ev.subject, mask, at, now); }
        }
        _ => {}
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeAction {
    None,
    Complete,
    NotConfirmed,
    AuthorityLost,
    CannotAssign,
}
struct State {
    session: u64,
    epoch: u64,
    delegation: Delegation,
    last_frame: Option<u64>,
    run: Option<host::Session>,
    probe: Option<Probe>,
    /// Shared logical-intent queue for the active run (Opening/Economy/
    /// Reinforce/Front). Created lazily by host::tick through
    /// `run_intent_bridge`; cleared and barrier-invalidated on cancel/rewind.
    run_intents: Option<IntentBridge>,
    suspended: BTreeMap<i64,host::SuspendedOrders>,
    protected:seat::ManualHolds,
    /// AUTH-01/04 exact-incarnation core holds (shared host book reads this).
    holds: ManualHolds,
    hold_key:i32,
    front_key: i32,
    reinforce_key: i32,
    economy_key: i32,
    open_key: i32,
    arm_key: i32,
    cancel_key: i32,
    scope_key: i32,
}
impl Default for State {
    fn default() -> Self {
        Self {
            session: 1,
            epoch: 1,
            delegation: Delegation::default(),
            last_frame: None,
            run: None,
            probe: None,
            run_intents: None,
            suspended:BTreeMap::new(),
            protected:Default::default(),
            holds:Default::default(),
            hold_key:-1,
            front_key: -1,
            reinforce_key: -1,
            economy_key: -1,
            open_key: -1,
            arm_key: -1,
            cancel_key: -1,
            scope_key: -1,
        }
    }
}
impl State {
    fn cancel(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
        self.delegation.forces = false;
        self.delegation.production = false;
        self.delegation.abilities = false;
        self.delegation.super_weapons = false;
        if let Some(mut probe) = self.probe.take() {
            probe.cancel_shared();
            self.suspended.insert(probe.viewer, probe.session.suspend());
        }
        if let Some(session) = self.run.take() {
            self.suspended.insert(session.viewer,session.suspend());
        }
        if let Some(mut intents) = self.run_intents.take() {
            let _ = intents.invalidate_all();
        }
        // No Stop: cancelling never undoes an admitted native action and never
        // overrides player input. Unresolved ticketless attempts are archived
        // unknown by manual_move_cancel, not credited.
    }
    /// Frame rewind / new match: cancel shared tasks, then drop suspended,
    /// protected and hold state fail-closed and isolate the new session.
    fn rewind(&mut self) {
        self.cancel();
        self.suspended.clear();
        self.protected.clear_match();
        self.holds.clear_match();
        self.session = self.session.saturating_add(1);
    }
}
/// Shared bridge configuration for the run intent queue (bounded 100 orders /
/// 100 unit entries per callback frame, matching the MoveProbe default).
fn run_intent_config() -> BridgeConfig {
    BridgeConfig {
        max_orders_per_frame: 100,
        max_unit_entries_per_frame: 100,
        max_validations_per_frame: 100,
        ..BridgeConfig::default()
    }
}
fn run_intent_stamp(st: &State) -> QueueStamp {
    // Copilot has no rules-digest transport; rule_digest stays 0 and a real
    // session/epoch change invalidates the queue through observe_context.
    QueueStamp {
        session: st.session,
        grant: st.epoch,
        authority_epoch: st.epoch,
        rule_digest: 0,
    }
}
/// Shared logical-intent bridge for the active run. host::tick stages drained
/// W15/runtime proposals here; a cancelled/rewound run drops its bridge, so
/// this only ever creates one for the current session/epoch.
fn run_intent_bridge(st: &mut State) -> &mut IntentBridge {
    let stamp = run_intent_stamp(st);
    let config = run_intent_config();
    st.run_intents.get_or_insert_with(|| IntentBridge::new(stamp, config))
}
/// Apply the current session/grant/authority context to the run bridge.
/// Returns whether the O(1) barrier changed and invalidated local intents.
fn sync_run_intents(st: &mut State) -> bool {
    let stamp = run_intent_stamp(st);
    let Some(intents) = st.run_intents.as_mut() else { return false; };
    intents.observe_context(stamp).changed
}
/// Cancel only local pending intents of this exact actor in the run bridge;
/// no bridge yet means no queued logical intents to cancel.
fn cancel_run_actor_intents(st: &mut State, actor: ActorId, now: u64,
    reason: CancelReason) -> usize {
    let Some(intents) = st.run_intents.as_mut() else { return 0; };
    cancel_pending_for_actor(intents, actor, now, reason)
}
/// Legacy raw-handle holds are the Copilot boundary; exact-incarnation holds
/// supplement them whenever the live identity ledger knows the actor. Both are
/// maintained together so a rearmed run maps the hold to the current ActorId
/// while an unknown/reused raw handle remains conservatively held.
fn reserve_manual_hold(st:&mut State,seat:i64,raw:i64,actor:Option<ActorId>){
    if seat==0||raw<=NO_HANDLE{return;}
    st.protected.reserve(seat,raw);
    if let Some(actor)=actor{st.holds.reserve(skylyn::core::HandId(seat),actor);}
}
fn release_manual_hold(st:&mut State,seat:i64,raw:i64){
    if seat==0||raw<=NO_HANDLE{return;}
    st.protected.release(seat,raw);
    st.holds.release_native(skylyn::core::HandId(seat),raw);
}
/// Reserve a hold for an own actor named by a real player command. Exact
/// ActorId is captured only from the live identity ledger; an unknown identity
/// keeps the conservative raw hold and never invents an incarnation.
fn hold_player_actor(st:&mut State,seat:i64,raw:i64){
    if raw<=NO_HANDLE||allowed_viewer()!=Some(House(seat))
        ||client::get(Techno(raw),Prop::Owner)!=Ok(seat){return;}
    let actor=st.run.as_ref().filter(|s|s.viewer==seat)
        .and_then(|s|s.identities.own(raw).map(|i|i.id))
        .or_else(||st.probe.as_ref().filter(|p|p.viewer==seat)
            .and_then(|p|p.session.identities.own(raw).map(|i|i.id)));
    reserve_manual_hold(st,seat,raw,actor);
}
thread_local! { static STATE:RefCell<State>=RefCell::new(State::default()); }

fn announce(s: &str) {
    let _ = Local::show_message(s, 0);
}
fn allowed_viewer() -> Option<House> {
    let me = Client::viewer();
    if me.0 == NO_HANDLE
        || Client::is_spectator()
        || client::get(Global, Prop::AutomationAllowed) != Ok(1)
        || client::get(me, Prop::IsDefeated) != Ok(0)
    {
        None
    } else {
        Some(me)
    }
}
fn grouped(obj: Techno) -> Option<bool> {
    match client::get(obj, Prop::ControlGroup).ok()? {
        -1 => Some(false),
        0..=9 => Some(true),
        _ => None,
    }
}
fn read_unit(me: House, id: ActorId, delegation: &Delegation) -> Option<UnitFacts> {
    let obj = Techno(id.native);
    if client::get(obj, Prop::Owner).ok()? != me.0
        || client::get(obj, Prop::OnMap).ok()? != 1
        || client::get(obj, Prop::HealthPercent).ok()? <= 0
        || !delegation.allows_entity(Domain::Forces, grouped(obj))
    {
        return None;
    }
    let ty = TypeRef(client::get(obj, Prop::Type).ok()?);
    if ty.0 == NO_HANDLE {
        return None;
    }
    let cat = client::get(ty, Prop::Category).ok();
    let mobile = cat.map(|c| {
        c == Category::Infantry as i64
            || c == Category::Vehicle as i64
            || c == Category::Aircraft as i64
    });
    let speed = client::get(ty, Prop::Speed).ok();
    let movement = l0::native_mobility(mobile, speed);
    let cell = Cell(client::get(obj, Prop::Cell).ok()?);
    if cell.0 == NO_HANDLE {
        return None;
    }
    Some(UnitFacts {
        position: Fact::Known(CellKey(cell.0)),
        xy: Some((cell.x() as i32, cell.y() as i32)),
        movement,
    })
}
/// Only one explicitly selected own unit is accepted. Truncated enumeration
/// never masquerades as a complete selection.
fn selected_actors(me:House)->Option<Vec<i64>>{
    use skylyn::core::snapshot::{scan,Incomplete};
    let now=client::frame();
    let mut find=Find::objects().owned_by(me).where_prop(Prop::OnMap,Op::Eq,1);
    let rows=scan::<128>(MAX_SCAN_PAGES,|after,page|{
        if client::budget_left()<MIN_BUDGET{return Err(Incomplete::Budget);}
        client::find_page(&mut find,page,after).map_err(|_|Incomplete::Host)
    }).complete().ok()?;
    let mut selected=Vec::new();
    for raw in rows{
        if client::budget_left()<MIN_BUDGET{return None;}
        let obj=Techno(raw);
        match client::get(obj,Prop::Selected){
            Ok(0)=>{},
            Ok(1) if client::get(obj,Prop::Owner)==Ok(me.0)=>selected.push(raw),
            _=>return None,
        }
    }
    (client::frame()==now&&allowed_viewer()==Some(me)).then_some(selected)
}
fn selected_one(me:House)->Option<Techno>{
    let selected=selected_actors(me)?;
    (selected.len()==1).then(||Techno(selected[0]))
}
/// Shared-path probe tick: build the exact legal own-unit observation, drive
/// the shared ActorAuthorityBook + identity ledger + Runtime/W15/L2/Gateway
/// and submit through the shared Port (TicketlessObserved). Returns are mapped
/// to the same user-visible announcements as the historical probe; no state
/// or task is mutated on any other viewer's behalf.
fn probe_tick(st: &mut State, now: u64) {
    let Some(me) = allowed_viewer() else {
        st.cancel();
        return;
    };
    if st.probe.as_ref().map(|p| p.viewer) != Some(me.0) {
        st.cancel();
        return;
    }
    if client::budget_left() < MIN_BUDGET {
        return;
    }
    let action = {
        let Some(probe) = st.probe.as_mut() else { return; };
        probe.last_now = now;
        if u64::try_from(client::frame()).ok() != Some(now) {
            return;
        }
        let unit = Techno(probe.raw);
        let ty = client::get(unit, Prop::Type).ok();
        let cell = client::get(unit, Prop::Cell).ok()
            .filter(|c| *c != NO_HANDLE).map(CellKey);
        let grouped_fact = grouped(unit);
        let protected_now = st.protected.contains(me.0, probe.raw);
        let held_exact = st.holds.contains(HandId(me.0), probe.actor);
        // Legal client observation: owner/on-map/health/group/mobility via
        // read_unit plus fresh type/cell/group reads. Hold (raw or exact)
        // and failed/unknown reads never authorize.
        let observed = ty == Some(probe.ty) && cell.is_some()
            && grouped_fact.is_some() && !protected_now && !held_exact
            && read_unit(me, probe.actor, &st.delegation).is_some();
        if probe.last_identity_tick != Some(now) {
            if observed {
                if let Ok(stamp) = probe.session.identities.observe(
                    st.session, now, now, [(probe.raw, probe.ty)]) {
                    probe.stamp = stamp;
                    probe.last_identity_tick = Some(now);
                } else {
                    probe.session.identities.mark_gap();
                    probe.last_identity_tick = Some(now);
                }
            } else {
                probe.session.identities.mark_gap();
                probe.last_identity_tick = Some(now);
            }
        }
        let identity_ok = observed
            && probe.session.identities.own(probe.raw).map(|i| i.id) == Some(probe.actor);
        let holds_for_book = {
            let mut h = st.holds.clone();
            if protected_now { h.reserve(HandId(me.0), probe.actor); }
            h
        };
        {
            let mut book = probe.session.authority.borrow_mut();
            if identity_ok {
                // ClientCopilot role: the StandardPlayer team-script
                // revocation axis is not exposed by ClientView and is not
                // applicable here; owner/group/hold/delegation/selection are
                // still enforced below and by ActorAuthorityBook::admit.
                let fact = ActorFacts::new(probe.actor, Fact::Known(HandId(me.0)),
                    grouped_fact, Fact::Known(false));
                book.observe_frame(now, &st.delegation, [fact], &holds_for_book, true);
            } else {
                book.observe_frame(now, &st.delegation,
                    std::iter::empty::<ActorFacts>(), &holds_for_book, true);
            }
        }
        let authority = probe.session.authority.clone();
        probe.session.runtime.bind_actor_authority(authority.clone(), now);
        // Authority/session/epoch context barrier for the logical intent queue.
        // Follow the actor's actual book epoch (same as Port::submit). Copilot
        // has no rule-digest transport (rules_digest is Unsupported), so
        // rule_digest stays 0; cancel/rewind additionally invalidate_all().
        let actor_epoch = probe.session.authority.borrow().current_epoch(probe.actor)
            .unwrap_or(st.epoch);
        let queue_stamp = QueueStamp {
            session: st.session,
            grant: st.epoch,
            authority_epoch: actor_epoch,
            rule_digest: 0,
        };
        if probe.bridge_stamp != queue_stamp {
            let changed = probe.bridge.observe_context(queue_stamp);
            probe.bridge_stamp = queue_stamp;
            if changed.changed && !probe.bridge_native_submitted {
                probe.bridge_intent = None;
            }
        }
        if !identity_ok {
            ProbeAction::AuthorityLost
        } else {
            let cell = cell.expect("observed cell");
            // Stage and drain the local LogicalCommandQueue intent (bounded
            // 100-order/100-unit frame budget) before running the existing real
            // Runtime::manual_move_submit W15/Gateway/ActorAuthorityBook path.
            if !probe.bridge_native_submitted && probe.bridge_intent.is_none() {
                probe.stage_bridge_intent(cell, now);
            }
            let bridge_ready = probe.drain_bridge(now, identity_ok, observed,
                protected_now, held_exact, &authority);
            let snapshot = HostSnapshot {
                native_production: None,
                stamp: probe.stamp.clone(),
                own_handles: vec![probe.raw],
                own_types: vec![(probe.actor, probe.ty)],
                auxiliary: Default::default(),
                native_land: None,
                defense: Default::default(),
                aux_production: Default::default(),
                own_pages: 1,
                autonomous: false,
                power: None,
                now,
                auth: Authority {
                    epoch: st.epoch,
                    allowed: [(probe.actor, Domain::Forces)].into(),
                },
                assets: vec![Asset {
                    id: probe.actor, ty: probe.ty, role: Role::Other,
                    cell, ready: true, radar: false,
                }],
                offers: Vec::new(),
                cash: 0,
                line: RuntimeLine::Empty,
                site: None,
                front: None,
                district: None,
            };
            let protected = st.protected.for_house(me.0);
            let host::Session { runtime, identities, authority, .. } = &mut probe.session;
            let mut writer = Port {
                native_ticket: None,
                authority: Some(authority.clone()),
                frame: now,
                protected: &protected,
                identities: Some(identities),
                probe_actor: Some(probe.actor),
                expansion_recruit: None,
                recovery_maker: None,
                observed_expansion: None,
                initial_sites: &[],
                observed_long_game: None,
                observed_ability: None,
                ability_hazards: Vec::new(),
                ability_protected: std::collections::BTreeSet::new(),
                observed_economy: None,
                observed_maintenance: None,
                observed_ground_ops: None,
                observed_hospital: None,
                observed_theater: None,
                observed_specialists: None,
                blocked_specialist: Vec::new(),
                specialist_quote: None,
                observed_mobility: None,
                observed_invuln_avoid: None,
                observed_screen_ops: None,
                observed_front: None,
                defense_preflight: Default::default(),
                regional_preflight: None,
                shipyard_preflight: None,
                auxiliary_quotes: Vec::new(),
                committed: 0,
                purchase_quotes: Default::default(),
                economy: false,
                combat: false,
                reinforce: false,
                reserve: None,
                me: me.0,
                session: st.session,
                delegation: st.delegation,
            };
            let mut action = ProbeAction::None;
            if !probe.submitted && bridge_ready {
                match runtime.manual_move_submit(
                    &snapshot, probe.actor, probe.ty, probe.goal, &mut writer) {
                    Ok(task) => {
                        probe.submitted = true;
                        probe.task = Some(task);
                        probe.deadline = now.saturating_add(600);
                        if runtime.active_pending(CommandScope::ManualMove) {
                            // Real Host/Gateway acceptance: bind with real attempt id.
                            if let Some(intent) = probe.bridge_intent {
                                if let Some(attempt) = gateway_attempt_for(runtime,
                                    probe.actor, task, now) {
                                    let witness = NativeSubmissionWitness::from_gateway(attempt, now);
                                    if probe.bridge.record_native_submitted(intent, witness, now).is_ok() {
                                        probe.bridge_native_submitted = true;
                                        probe.bridge_attempt = Some(attempt);
                                    }
                                }
                            }
                        } else if let Some(intent) = probe.bridge_intent {
                            // Real sink refusal: bounded retry aligned with the
                            // Runtime manual-move 30-tick retry cadence.
                            let _ = probe.bridge.record_refused(intent,
                                Some(now.saturating_add(30)), now);
                        }
                    }
                    Err(_) => {
                        if let Some(intent) = probe.bridge_intent {
                            let _ = probe.bridge.record_refused(intent,
                                Some(now.saturating_add(30)), now);
                        }
                        action = ProbeAction::CannotAssign;
                    }
                }
            }
            if action == ProbeAction::None && (probe.submitted || bridge_ready) {
                action = match runtime.advance(&snapshot, &mut writer) {
                    Report::Complete => ProbeAction::Complete,
                    Report::Stopped("authority lost") | Report::Stopped("lost task") => {
                        ProbeAction::AuthorityLost
                    }
                    Report::Stopped(_) => ProbeAction::NotConfirmed,
                    _ => ProbeAction::None,
                };
                // Runtime retries a refused sink internally at the 30-tick cadence
                // through the same real W15/Gateway path. Once the real Gateway
                // shows a pending accepted attempt, bind the staged intent to its
                // real attempt_id (never a guessed witness).
                if !probe.bridge_native_submitted && probe.bridge_intent.is_some()
                    && runtime.active_pending(CommandScope::ManualMove) {
                    if let Some(task) = probe.task {
                        let intent = probe.bridge_intent;
                        if intent.is_some_and(|id| probe.bridge.stage(id) == Some(IntentStage::AwaitingFinal)) {
                            if let Some(attempt) = gateway_attempt_for(runtime,
                                probe.actor, task, now) {
                                if let Some(intent) = intent {
                                    let witness = NativeSubmissionWitness::from_gateway(attempt, now);
                                    if probe.bridge.record_native_submitted(intent, witness, now).is_ok() {
                                        probe.bridge_native_submitted = true;
                                        probe.bridge_attempt = Some(attempt);
                                    }
                                }
                            }
                        }
                    }
                }
                // Observed destination reached: record real effect on the
                // native-submitted intent exactly once.
                if action == ProbeAction::Complete && probe.bridge_native_submitted
                    && !probe.bridge_effect_recorded {
                    if let Some(intent) = probe.bridge_intent {
                        if probe.bridge.record_effect(intent, now).is_ok() {
                            probe.bridge_effect_recorded = true;
                        }
                    }
                }
            }
            action
        }
    };
    match action {
        ProbeAction::None => {}
        ProbeAction::Complete => {
            announce("SkyLyn: observed destination reached");
            st.cancel();
        }
        ProbeAction::NotConfirmed => {
            announce("SkyLyn: move not confirmed by deadline or progress");
            st.cancel();
        }
        ProbeAction::AuthorityLost => {
            if let Some(probe) = st.probe.as_mut() {
                probe.invalidate_bridge(CancelReason::AuthorityLost);
            }
            announce("SkyLyn: delegation released");
            st.cancel();
        }
        ProbeAction::CannotAssign => {
            announce("SkyLyn: cannot assign move");
            st.cancel();
        }
    }
}
fn start() {
    host::invalidate();
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        let session = st.session.saturating_add(1);
        *st = State {
            session,
            ..State::default()
        };
        let _ = Local::register_hotkey(ARM, "Ctrl+Alt+M");
        let cancellable = Local::register_hotkey(CANCEL, "Ctrl+Alt+X").is_ok()
            && Hotkey::id(CANCEL).is_ok_and(|id| id >= 0);
        let _ = Local::register_hotkey(SCOPE, "Ctrl+Alt+G");
        if cancellable&&Local::register_hotkey(HOLD,"Ctrl+Alt+H").is_ok(){
            st.hold_key=Hotkey::id(HOLD).unwrap_or(-1);
        }
        if cancellable && Local::register_hotkey("SkyLynEconomy", "Ctrl+Alt+E").is_ok() {
            st.economy_key = Hotkey::id("SkyLynEconomy").unwrap_or(-1);
        }
        if cancellable && Local::register_hotkey("SkyLynReinforce", "Ctrl+Alt+R").is_ok() {
            st.reinforce_key = Hotkey::id("SkyLynReinforce").unwrap_or(-1);
        }
        if cancellable && Local::register_hotkey("SkyLynFront", "Ctrl+Alt+F").is_ok() {
            st.front_key = Hotkey::id("SkyLynFront").unwrap_or(-1);
        }
        if cancellable && Local::register_hotkey(OPEN, "Ctrl+Alt+B").is_ok() {
            st.open_key = Hotkey::id(OPEN).unwrap_or(-1);
        } else {
            announce("SkyLyn opening key unavailable");
        }
        st.arm_key = Hotkey::id(ARM).unwrap_or(-1);
        st.cancel_key = Hotkey::id(CANCEL).unwrap_or(-1);
        st.scope_key = Hotkey::id(SCOPE).unwrap_or(-1);
    });
    client::log("SkyLyn: disarmed");
}
fn on_hotkey(e: &ClientEventRecord) {
    STATE.with(|state| {
        let mut st = state.borrow_mut();
        if st.cancel_key >= 0 && e.id == st.cancel_key {
            st.cancel();
            announce("SkyLyn: cancelled; no new orders");
            return;
        }
        if st.hold_key>=0&&e.id==st.hold_key{
            let Some(me)=allowed_viewer()else{return;};
            let Some(selected)=selected_actors(me)else{
                announce("SkyLyn: incomplete selection; manual holds unchanged");return;
            };
            let Some(held)=st.protected.toggle(me.0,&selected)else{
                announce("SkyLyn: select units to reserve or release");return;
            };
            let hand=skylyn::core::HandId(me.0);
            let now=u64::try_from(client::frame()).unwrap_or(0);
            if held{
                let exact:Vec<ActorId>=st.run.as_ref().filter(|s|s.viewer==me.0)
                    .map(|s|selected.iter().filter_map(|&raw|s.identities.own(raw).map(|i|i.id)).collect())
                    .unwrap_or_default();
                for actor in exact{st.holds.reserve(hand,actor);}
                // Actor-scoped hold: only the selected actors' local pending
                // logical intents are cancelled and their projection rows
                // marked ManualHold; the shared run, other actors' tasks and
                // already-submitted ticketless attempts stay alive.
                if st.run.as_ref().is_some_and(|s|s.viewer==me.0) {
                    for &raw in &selected {
                        let actor=st.run.as_ref().and_then(|s|s.identities.own(raw).map(|i|i.id));
                        if let Some(actor)=actor {
                            let _=cancel_run_actor_intents(&mut st,actor,now,CancelReason::ManualOverride);
                        }
                        if let Some(run)=st.run.as_mut() {
                            if let Some(key)=run.projection.own_key_for_native(raw) {
                                let push=run.projection.seed_manual_hold(key,now,now);
                                note_projection_push(&mut run.projection,push,now,now);
                            }
                        }
                    }
                }
                // A single-task probe on a held actor is cancelled; a probe
                // on another actor is unrelated and stays armed.
                if st.probe.as_ref().is_some_and(|p|p.viewer==me.0&&selected.contains(&p.raw)) {
                    if let Some(mut probe)=st.probe.take() {
                        probe.cancel_shared();
                        st.suspended.insert(probe.viewer,probe.session.suspend());
                    }
                }
            }else{
                for &raw in &selected{release_manual_hold(&mut st,me.0,raw);}
            }
            // Holds persist through rearming; never cancel the whole run for an
            // actor-scoped hold (Ctrl+Alt+X remains the explicit full cancel).
            announce(if held{"SkyLyn: selected units reserved for player"}
                else{"SkyLyn: selected holds released; rearm explicitly"});
            return;
        }
        if st.scope_key >= 0 && e.id == st.scope_key {
            st.cancel();
            st.delegation.group_scope = match st.delegation.group_scope {
                GroupScope::Inside => GroupScope::Outside,
                GroupScope::Outside => GroupScope::Inside,
            };
            announce(match st.delegation.group_scope {
                GroupScope::Inside => "SkyLyn: grouped only",
                GroupScope::Outside => "SkyLyn: ungrouped only",
            });
            return;
        }
        let combat = st.front_key >= 0 && e.id == st.front_key;
        let reinforce = combat || st.reinforce_key >= 0 && e.id == st.reinforce_key;
        let economy = reinforce || st.economy_key >= 0 && e.id == st.economy_key;
        if economy || st.open_key >= 0 && e.id == st.open_key {
            if st.run.is_some() {
                st.cancel();
                announce("SkyLyn: opening cancelled");
                return;
            }
            if st.probe.is_some() {
                announce("SkyLyn: cancel movement first");
                return;
            }
            let Some(me) = allowed_viewer() else {
                announce("SkyLyn: automation not allowed");
                return;
            };
            let Ok(now) = u64::try_from(client::frame()) else {
                return;
            };
            st.cancel();
            st.session=st.session.saturating_add(1);
            st.delegation.forces = true;
            st.delegation.production = true;
            st.run = Some(host::Session {
                authority: std::rc::Rc::new(std::cell::RefCell::new(
                    skylyn::core::ActorAuthorityBook::new(skylyn::core::HandId(me.0), st.epoch),
                )),
                identities: Default::default(),
                skipped_snapshots: 0,
                front_sample_after: Default::default(),
                economy,
                combat,
                reinforce,
                viewer: me.0,
                next: now,
                expires: now.saturating_add(10800),
                runtime: skylyn::ra2::runtime::Runtime::new(now, st.session, st.epoch),
                projection: host::projection_sync::ProjectionSync::with_defaults(
                    host::projection_sync::ProjectionContext {
                        match_id: 0, session: st.session, seat: me.0,
                        authority_epoch: st.epoch, rule_digest: 0,
                    }),
                large_roster: Default::default(),
                pending_own_feed: Vec::new(),
                buildable_types: Default::default(),
            });
            let suspended = st.suspended.remove(&me.0);
            st.run.as_mut().unwrap().restore(suspended);
            announce(if combat {
                "SkyLyn: economy, production and ground combat delegated. Ctrl+Alt+X cancels"
            } else if reinforce {
                "SkyLyn: economy and ground production delegated. Ctrl+Alt+X cancels"
            } else if economy {
                "SkyLyn: opening, miner orders and replacement delegated. Ctrl+Alt+X cancels"
            } else {
                "SkyLyn: MCV and building queue delegated. Ctrl+Alt+X cancels"
            });
            return;
        }
        if st.run.is_some() {
            return;
        }
        if st.arm_key < 0 || e.id != st.arm_key {
            return;
        }
        if st.probe.is_some() {
            announce("SkyLyn: cancel the current probe first");
            return;
        }
        let Some(me) = allowed_viewer() else {
            announce("SkyLyn: automation not allowed");
            return;
        };
        let Some(unit) = selected_one(me) else {
            announce("SkyLyn: select exactly one own unit");
            return;
        };
        if st.protected.contains(me.0,unit.0){
            announce("SkyLyn: held unit; release with Ctrl+Alt+H first");return;
        }
        let Ok(target) = Cursor::cell() else {
            return;
        };
        if target.0 == NO_HANDLE {
            return;
        }
        let Ok(now) = u64::try_from(client::frame()) else {
            return;
        };
        let probe_id = ActorId {
            session: st.session,
            native: unit.0,
            incarnation: 0,
        };
        // Explicit user opt-in grants only Domain::Forces for this selected
        // own actor under the current group scope; owner/on-map/health/group/
        // mobility are freshly observed and Native is required.
        let grant = Delegation {
            forces: true,
            ..st.delegation
        };
        if !read_unit(me, probe_id, &grant)
            .and_then(|u| u.movement.known().cloned())
            .is_some_and(|m| m.contains(&Mode::Native))
        {
            announce("SkyLyn: unit not authorized or mobility unknown");
            return;
        }
        let Ok(ty) = client::get(unit, Prop::Type) else {
            announce("SkyLyn: unit not authorized or mobility unknown");
            return;
        };
        if ty == 0 || ty == NO_HANDLE {
            announce("SkyLyn: unit not authorized or mobility unknown");
            return;
        }
        let mut ledger = IdentityLedger::default();
        let Ok(stamp) = ledger.observe(st.session, now, now, [(unit.0, ty)]) else {
            return;
        };
        let Some(actor) = ledger.own(unit.0).map(|i| i.id) else {
            return;
        };
        // Fresh shared session for this explicit task: shared Runtime/W15/L2/
        // Gateway, ActorAuthorityBook and identity ledger. Suspended orders
        // from an earlier same-viewer run travel in; a newer epoch archives
        // them detached rather than reviving any old task/attempt.
        let mut session = host::Session {
            authority: Rc::new(RefCell::new(ActorAuthorityBook::new(HandId(me.0), st.epoch))),
            identities: ledger,
            skipped_snapshots: 0,
            front_sample_after: Default::default(),
            viewer: me.0,
            economy: false,
            combat: false,
            reinforce: false,
            runtime: Runtime::new(now, st.session, st.epoch),
            next: now,
            expires: now.saturating_add(10800),
            projection: host::projection_sync::ProjectionSync::with_defaults(
                host::projection_sync::ProjectionContext {
                    match_id: 0, session: st.session, seat: me.0,
                    authority_epoch: st.epoch, rule_digest: 0,
                }),
            large_roster: Default::default(),
            pending_own_feed: Vec::new(),
            buildable_types: Default::default(),
        };
        let suspended = st.suspended.remove(&me.0);
        session.restore(suspended);
        st.delegation = grant;
        let (bridge, bridge_stamp) = Probe::bridge_for(st.session, st.epoch);
        st.probe = Some(Probe {
            viewer: me.0,
            raw: unit.0,
            ty,
            actor,
            goal: CellKey(target.0),
            armed_at: now,
            deadline: now.saturating_add(660),
            last_now: now,
            last_identity_tick: Some(now),
            stamp,
            session,
            submitted: false,
            task: None,
            bridge,
            bridge_stamp,
            bridge_intent: None,
            bridge_attempt: None,
            bridge_native_submitted: false,
            bridge_effect_recorded: false,
        });
        announce("SkyLyn: move intent armed");
    });
}
fn on_sim_event(e: &ClientEventRecord) {
    let Some(sim) = e.sim_event() else {
        // Malformed/truncated SimEvent payload: no house or actor can be
        // attributed, so only the active run's projection continuity gap is
        // recorded. No actor incarnation, hint or authority is fabricated.
        STATE.with(|s| {
            let mut st = s.borrow_mut();
            let now = u64::try_from(client::frame()).unwrap_or(0);
            if let Some(run) = st.run.as_mut() {
                let _ = run.projection.seed_continuity_gap(now, now);
            }
        });
        return;
    };
    let ev = *sim;
    let now = u64::try_from(client::frame()).unwrap_or(0);
    STATE.with(|state| {
        let mut st = state.borrow_mut();
        // 1. Real client_on_events -> active run's per-session ProjectionSync
        // inbox via seed_* (viewer-house legal events only, current-generation
        // keys only, no fabricated incarnation/authority, overflow => gap).
        if let Some(session) = st.run.as_mut() {
            seed_projection_event(session, &ev, now);
        }
        // 2. Existing native command hint / refusal receipt observation.
        if let Some(session) = st.run.as_mut() {
            session.receipt(&ev, CommandIssuer::ClientModule);
        }
        // 3. A dead own actor ends its raw hold; exact holds are pruned by the
        // next complete census so a replacement incarnation is never held.
        if ev.kind == Event::KILLED && ev.subject > NO_HANDLE && ev.other == NO_HANDLE
            && st.run.as_ref().is_some_and(|run| run.viewer == ev.house)
        {
            release_manual_hold(&mut st, ev.house, ev.subject);
        }
        // 4. Explicit player input yields at the host boundary, not inside
        // policy. An event is a hint, never a correlated attempt receipt/effect.
        if ev.kind == Event::COMMANDED
            && CommandIssuer::from_id(ev.id) == Some(CommandIssuer::Player)
        {
            if st.run.as_ref().is_some_and(|o| o.viewer == ev.house) {
                if ev.subject != 0 {
                    // Single-actor player command: reserve that exact actor and
                    // cancel only its local pending logical intents. The shared
                    // run, unrelated actors/tasks and already-submitted ticketless
                    // observation stay alive; Port final checks + authority holds
                    // block any later submission for the held actor.
                    hold_player_actor(&mut st, ev.house, ev.subject);
                    let actor = st.run.as_ref()
                        .and_then(|s| s.identities.own(ev.subject).map(|i| i.id));
                    if let Some(actor) = actor {
                        let _ = cancel_run_actor_intents(&mut st, actor, now,
                            CancelReason::ManualOverride);
                    }
                    announce("SkyLyn: player control");
                } else {
                    // House-wide player order has no exact actor and yields the
                    // entire shared run, as before.
                    st.cancel();
                    announce("SkyLyn: player control");
                }
                return;
            }
            let matches = st.probe.as_ref().is_some_and(|p| p.viewer == ev.house
                && (ev.subject == 0 || ev.subject == p.raw));
            if matches {
                if ev.subject != 0 {
                    hold_player_actor(&mut st, ev.house, ev.subject);
                }
                st.cancel();
                announce("SkyLyn: player control");
            }
        }
    });
}
fn render(_dt: f32, _alpha: f32) {
    let Ok(now) = u64::try_from(client::frame()) else {
        return;
    };
    STATE.with(|s| {
        let mut st = s.borrow_mut();
        if st.last_frame.is_some_and(|t| now < t) {
            // Frame/session rewind: cancel shared work, drop suspended/holds
            // fail-closed and isolate the new session; no old task or attempt
            // may be restored into it.
            st.rewind();
            host::invalidate();
        }
        st.last_frame = Some(now);
        // Client render may be invoked repeatedly for one simulation frame
        // (redraw, overlay, pause/resume). Strategy, logical intents and native
        // order submission are per sim frame: the shared FrameScheduler gate
        // admits one Run per session+seat+sim_frame and returns Duplicate for
        // repeats (it is reset by host::invalidate on rewind/start). Events and
        // hotkeys remain immediate in their own callbacks.
        if st.run.is_some() || st.probe.is_some() {
            let seat = st.run.as_ref().map(|r| r.viewer)
                .or_else(|| st.probe.as_ref().map(|p| p.viewer)).unwrap_or(0);
            if matches!(host::render_admit(st.session, seat, now), host::RenderAdmit::Duplicate) {
                return;
            }
        }
        if st.run.is_some() {
            let _ = sync_run_intents(&mut st);
            host::tick(&mut st, now);
            return;
        }
        if st.probe.is_none() {
            return;
        }
        probe_tick(&mut st, now);
    });
}
vera20k_sdk::on_start!(start);
vera20k_sdk::on_render!(render);
vera20k_sdk::on_client_event!(
    ClientEvent::Hotkey => on_hotkey,
    ClientEvent::SimEvent => on_sim_event,
);

const AUTONOMOUS: bool = false;

#[cfg(test)]
mod adapter_facts_capability_tests {
    use super::adapter_facts;
    use vera20k_sdk::Techno;

    /// P0-01/DUAL-02: Copilot compiles against the same reviewed sibling SDK
    /// source but without standard-player. Shared host code must receive
    /// explicit conservative failure for every optional StandardPlayer-only
    /// fact, never a fabricated value or import. (Source test, NOT_RUN.)
    #[test]
    fn copilot_standard_capabilities_stay_unsupported() {
        let u = Techno(1);
        assert!(adapter_facts::factory_handoff(u).is_err());
        assert!(adapter_facts::warping(u).is_err());
        assert!(adapter_facts::repairing(u).is_err());
        assert!(adapter_facts::repair_bay(u).is_err());
        assert!(adapter_facts::building_repairing(u).is_err());
        assert!(adapter_facts::invulnerability_left(u).is_err());
        assert!(adapter_facts::controlled_by_own(u).is_err());
        assert!(adapter_facts::controller(u).is_err());
        assert!(adapter_facts::control_immune(u).is_err());
        assert!(adapter_facts::visible_projectiles(0).is_err());
        let empty = vera20k_sdk::EventRecord::default();
        assert!(adapter_facts::sold(&empty, vera20k_sdk::House(1)).is_err());
        assert!(adapter_facts::sale_refund(&empty, vera20k_sdk::House(1)).is_err());
        assert!(adapter_facts::production_cancelled(&empty, vera20k_sdk::House(1)).is_err());
        assert!(adapter_facts::repair_toggled(&empty, vera20k_sdk::House(1)).is_err());
        assert!(adapter_facts::grinder_refund(u).is_err());
        assert!(adapter_facts::repair_quote_cost(u).is_err());
        assert!(adapter_facts::team_script_member(u).is_err());
        assert!(adapter_facts::earned(vera20k_sdk::House(1)).is_err());
        assert!(adapter_facts::is_cell_in_playfield(vera20k_sdk::Cell(0)).is_err());
        assert!(adapter_facts::has_ground_grid().is_err());
        assert!(adapter_facts::map_extent().is_err());
        assert!(adapter_facts::ground_extent().is_err());
        assert!(adapter_facts::can_repack_yard(u).is_err());
        assert!(adapter_facts::own_air_sortie_dock(u).is_err());
        assert!(adapter_facts::rules_complete().is_err());
        assert!(adapter_facts::rules_digest().is_err());
        assert!(adapter_facts::has_parasite(u).is_err());
        assert!(adapter_facts::own_tank_bunker(u).is_err());
        assert!(adapter_facts::strike_at(vera20k_sdk::Cell(0)).is_err());
        assert!(adapter_facts::own_sellable(u).is_err());
        assert!(adapter_facts::observed_weapon_ranges(u).is_err());
    }

    /// Lawful client-namespace own-object facts are exposed without the
    /// StandardPlayer feature: Host `client_reads` allows own-object
    /// `all`/`own` properties, and these ids are answered by the simulation
    /// Reader. Availability is pure; values are exercised by real-Host tests.
    #[test]
    fn copilot_legal_own_object_facts_are_available() {
        // Host-target tests have no wasm imports; the real guest is wasm32.
        let live = cfg!(target_arch = "wasm32");
        assert_eq!(adapter_facts::mission_available(), live);
        assert_eq!(adapter_facts::target_available(), live);
        assert_eq!(adapter_facts::destination_available(), live);
        assert_eq!(adapter_facts::target_in_range_available(), live);
        assert_eq!(adapter_facts::can_fire_at_target_available(), live);
        assert_eq!(adapter_facts::is_deployed_available(), live);
        assert!(!adapter_facts::team_script_member_available());
        assert!(adapter_facts::repair_bay_available(Techno(1)).is_err());
        assert!(!adapter_facts::can_reach_by_available());
    }
}

#[cfg(test)]
mod shared_intent_cancel_tests {
    use super::*;
    use skylyn::core::intent_queue::{TargetRef, ValidationContext};
    fn stamp() -> QueueStamp {
        QueueStamp { session: 9, grant: 7, authority_epoch: 1, rule_digest: 0xabc }
    }
    fn actor(n: i64) -> ActorId {
        ActorId { session: 9, native: n, incarnation: 1 }
    }
    fn all_live(_: ActorId) -> bool { true }
    fn all_auth(_: ActorId, _: Domain) -> bool { true }
    fn all_target(_: &TargetRef) -> bool { true }
    fn ctx(now: u64) -> ValidationContext<'static> {
        ValidationContext { now, actor_live: &all_live, actor_authorized: &all_auth,
            target_valid: &all_target, quota_available: true }
    }
    fn move_stage(now: u64, n: i64, cell: i64) -> StageIntent {
        StageIntent::new(actor(n), TaskId(n as u64), Domain::Forces,
            RuntimeOrder::ManualMove { ty: 70, at: CellKey(n), cell: CellKey(cell) },
            now, 10_000)
    }
    fn queued(outcome: StageOutcome) -> IntentId {
        match outcome {
            StageOutcome::Queued(id) => id,
            StageOutcome::Replaced { intent_id, .. } => intent_id,
            other => panic!("expected queued, got {other:?}"),
        }
    }
    #[test]
    fn cancel_pending_for_actor_is_scoped_and_keeps_native_submitted() {
        let now = 10u64;
        let mut b = IntentBridge::new(stamp(), run_intent_config());
        let a = actor(1);
        let a_sub = queued(b.stage_intent(move_stage(now, 1, 1000), now).unwrap());
        let first = b.drain_batch(now, BridgeBudget::new(10, 10), &ctx(now));
        assert_eq!(first.intents.len(), 1);
        assert_eq!(first.intents[0].intent_id, a_sub);
        b.record_native_submitted(a_sub,
            NativeSubmissionWitness::from_gateway(77, now), now).unwrap();
        assert_eq!(b.stage(a_sub), Some(IntentStage::NativeSubmitted));
        // Pending local intent for the same exact actor on another scope/order.
        let a_local = queued(b.stage_intent(StageIntent::new(a, TaskId(11), Domain::Forces,
            RuntimeOrder::ManualMove { ty: 70, at: CellKey(1), cell: CellKey(1001) },
            now, 10_000), now).unwrap());
        let b_local = queued(b.stage_intent(move_stage(now, 2, 2000), now).unwrap());
        assert_ne!(a_sub, a_local);
        let cancelled = cancel_pending_for_actor(&mut b, a, now, CancelReason::ManualOverride);
        assert_eq!(cancelled, 1);
        assert_eq!(b.stage(a_local), Some(IntentStage::Cancelled));
        assert_eq!(b.stage(b_local), Some(IntentStage::Queued));
        assert_eq!(b.stage(a_sub), Some(IntentStage::NativeSubmitted));
        assert_eq!(b.metrics().submitted, 1);
        // Cancelling an actor with nothing local pending is a no-op.
        assert_eq!(cancel_pending_for_actor(&mut b, a, now, CancelReason::ManualOverride), 0);
        assert_eq!(b.stage(b_local), Some(IntentStage::Queued));
    }
    #[test]
    fn run_intent_stamp_change_invalidates_local_intents_and_cancel_clears_bridge() {
        let mut st = State { session: 9, epoch: 7, ..State::default() };
        let now = 10u64;
        let id = {
            let bridge = run_intent_bridge(&mut st);
            queued(bridge.stage_intent(move_stage(now, 3, 3000), now).unwrap())
        };
        assert_eq!(st.run_intents.as_ref().unwrap().stage(id), Some(IntentStage::Queued));
        assert!(!sync_run_intents(&mut st));
        st.epoch = st.epoch.saturating_add(1);
        assert!(sync_run_intents(&mut st));
        assert_eq!(st.run_intents.as_ref().unwrap().stage(id), Some(IntentStage::Invalidated));
        st.cancel();
        assert!(st.run_intents.is_none());
    }
    #[test]
    fn projection_overflow_seeds_explicit_continuity_gap() {
        use host::projection_sync::{ProjectionConfig, ProjectionContext, ProjectionSync};
        let ctx = ProjectionContext { match_id: 1, session: 9, seat: 5,
            authority_epoch: 7, rule_digest: 0 };
        let mut sync = ProjectionSync::new(ctx,
            ProjectionConfig { event_capacity: 1, ..ProjectionConfig::default() });
        let first = sync.seed_continuity_gap(1, 1);
        let second = sync.seed_continuity_gap(2, 2);
        assert_eq!(first, InboxPush::Queued);
        assert_eq!(second, InboxPush::OverflowGap);
        // The shared overflow path marks the inbox gap; the Copilot helper also
        // seeds an explicit continuity gap (never silently treating loss as OK).
        note_projection_push(&mut sync, second, 2, 2);
        assert!(sync.inbox_gap());
        assert!(sync.coverage().inbox_gap);
    }
}

#[cfg(test)]
mod manual_hold_boundary_tests {
    use super::*;

    #[test]
    fn cancel_revokes_all_four_domains_and_keeps_holds_until_release() {
        let mut st=State::default();
        let epoch=st.epoch;
        st.delegation=Delegation{production:true,forces:true,abilities:true,super_weapons:true,
            ..Delegation::default()};
        let exact=ActorId{session:st.session,native:42,incarnation:7};
        reserve_manual_hold(&mut st,5,42,Some(exact));
        st.cancel();
        assert_eq!(st.delegation,Delegation::default());
        assert_eq!(st.epoch,epoch.saturating_add(1));
        assert!(st.probe.is_none()&&st.run.is_none());
        assert!(st.protected.contains(5,42));
        assert!(st.holds.contains(skylyn::core::HandId(5),exact));
        // Rearm does not silently release a hold; only explicit release or a new match does.
        st.session=st.session.saturating_add(1);
        st.delegation.forces=true;
        assert!(st.protected.contains(5,42));
        assert!(st.holds.contains(skylyn::core::HandId(5),exact));
        release_manual_hold(&mut st,5,42);
        assert!(!st.protected.contains(5,42));
        assert!(st.holds.for_hand(skylyn::core::HandId(5)).is_empty());
    }

    #[test]
    fn hold_reservation_rejects_invalid_seat_or_handle_and_clears_only_on_new_match() {
        let mut st=State::default();
        reserve_manual_hold(&mut st,0,42,None);
        reserve_manual_hold(&mut st,5,NO_HANDLE,None);
        assert!(!st.protected.contains(0,42)&&!st.protected.contains(5,NO_HANDLE));
        reserve_manual_hold(&mut st,5,42,None);
        assert!(st.protected.contains(5,42));
        st.protected.clear_match();
        st.holds.clear_match();
        assert!(!st.protected.contains(5,42));
    }

    fn test_probe_session(st_session: u64, epoch: u64, viewer: i64, now: u64)
        -> (host::Session, ActorId)
    {
        let delegation = Delegation { forces: true, ..Default::default() };
        let mut ledger = IdentityLedger::default();
        ledger.observe(st_session, now, now, [(71, 70)]).unwrap();
        let actor = ledger.own(71).unwrap().id;
        let mut book = ActorAuthorityBook::new(HandId(viewer), epoch);
        book.observe_frame(now, &delegation, [ActorFacts::owned(actor, HandId(viewer))],
            &ManualHolds::default(), true);
        let session = host::Session {
            authority: Rc::new(RefCell::new(book)),
            identities: ledger,
            skipped_snapshots: 0,
            front_sample_after: Default::default(),
            viewer,
            economy: false,
            combat: false,
            reinforce: false,
            runtime: Runtime::new(now, st_session, epoch),
            next: now,
            expires: u64::MAX,
            projection: host::projection_sync::ProjectionSync::with_defaults(
                host::projection_sync::ProjectionContext {
                    match_id: 0, session: st_session, seat: viewer,
                    authority_epoch: epoch, rule_digest: 0,
                }),
            large_roster: Default::default(),
            pending_own_feed: Vec::new(),
            buildable_types: Default::default(),
        };
        (session, actor)
    }

    #[test]
    fn shared_probe_cancel_suspends_for_viewer_and_rewind_drops_state_fail_closed() {
        let mut st = State::default();
        st.session = 3;
        st.epoch = 5;
        st.delegation = Delegation { forces: true, ..Default::default() };
        let (session, actor) = test_probe_session(3, 5, 9, 10);
        let stamp = SnapshotStamp { tick: 10, revision: 1, host_generation: Fact::Unknown };
        let (bridge, bridge_stamp) = Probe::bridge_for(3, 5);
        st.probe = Some(Probe {
            viewer: 9, raw: 71, ty: 70, actor, goal: CellKey::at(15, 10),
            armed_at: 10, deadline: 610, last_now: 10, last_identity_tick: Some(10),
            stamp, session, submitted: false, task: None,
            bridge, bridge_stamp, bridge_intent: None, bridge_attempt: None,
            bridge_native_submitted: false, bridge_effect_recorded: false,
        });
        reserve_manual_hold(&mut st, 9, 71, Some(actor));
        st.cancel();
        assert_eq!(st.epoch, 6);
        assert_eq!(st.delegation, Delegation::default());
        assert!(st.probe.is_none());
        assert!(st.suspended.contains_key(&9), "cancel suspends by viewer");
        assert!(st.protected.contains(9, 71), "hold survives cancel/rearm");
        assert!(st.holds.contains(HandId(9), actor));
        st.delegation.forces = true;
        st.rewind();
        assert_eq!(st.session, 4);
        assert_eq!(st.epoch, 7);
        assert!(st.suspended.is_empty());
        assert!(!st.protected.contains(9, 71));
        assert!(st.holds.for_hand(HandId(9)).is_empty());
        assert!(st.probe.is_none());
    }

    #[test]
    fn shared_probe_rewind_drops_inflight_shared_attempt_without_stop() {
        use skylyn::ra2::runtime::Order as RtOrder;
        struct TestSink(usize);
        impl CommandSink<RtOrder> for TestSink {
            fn submit(&mut self, _: ActorId, _: &RtOrder) -> bool {
                self.0 += 1;
                true
            }
        }
        let mut st = State::default();
        st.session = 3;
        st.epoch = 5;
        st.delegation = Delegation { forces: true, ..Default::default() };
        let (mut session, actor) = test_probe_session(3, 5, 9, 10);
        let stamp = SnapshotStamp { tick: 10, revision: 1, host_generation: Fact::Unknown };
        let snapshot = HostSnapshot {
            native_production: None,
            stamp: stamp.clone(),
            own_handles: vec![71],
            own_types: vec![(actor, 70)],
            auxiliary: Default::default(),
            native_land: None,
            defense: Default::default(),
            aux_production: Default::default(),
            own_pages: 1,
            autonomous: false,
            power: None,
            now: 10,
            auth: Authority { epoch: 5, allowed: [(actor, Domain::Forces)].into() },
            assets: vec![Asset { id: actor, ty: 70, role: Role::Other,
                cell: CellKey::at(10, 10), ready: true, radar: false }],
            offers: Vec::new(),
            cash: 0,
            line: RuntimeLine::Empty,
            site: None,
            front: None,
            district: None,
        };
        session.runtime.bind_actor_authority(session.authority.clone(), 10);
        let mut sink = TestSink(0);
        let task = session.runtime.manual_move_submit(
            &snapshot, actor, 70, CellKey::at(15, 10), &mut sink).unwrap();
        assert_eq!(sink.0, 1);
        let (bridge, bridge_stamp) = Probe::bridge_for(3, 5);
        st.probe = Some(Probe {
            viewer: 9, raw: 71, ty: 70, actor, goal: CellKey::at(15, 10),
            armed_at: 10, deadline: 610, last_now: 10, last_identity_tick: Some(10),
            stamp, session, submitted: true, task: Some(task),
            bridge, bridge_stamp, bridge_intent: None, bridge_attempt: None,
            bridge_native_submitted: false, bridge_effect_recorded: false,
        });
        st.rewind();
        assert!(st.probe.is_none());
        assert!(st.suspended.is_empty(), "rewind drops suspended obligations");
        assert_eq!(st.session, 4);
        assert_eq!(sink.0, 1, "rewind/cancel never appends a Stop order");
    }

    #[test]
    fn real_manual_move_exposes_gateway_attempt_only_when_pending() {
        use skylyn::ra2::runtime::Order as RtOrder;
        struct TestSink(bool);
        impl CommandSink<RtOrder> for TestSink {
            fn submit(&mut self, _: ActorId, _: &RtOrder) -> bool { self.0 }
        }
        for accepted in [true, false] {
            let (mut session, actor) = test_probe_session(3, 5, 9, 10);
            let stamp = SnapshotStamp { tick: 10, revision: 1, host_generation: Fact::Unknown };
            let snapshot = HostSnapshot {
                native_production: None,
                stamp,
                own_handles: vec![71],
                own_types: vec![(actor, 70)],
                auxiliary: Default::default(),
                native_land: None,
                defense: Default::default(),
                aux_production: Default::default(),
                own_pages: 1,
                autonomous: false,
                power: None,
                now: 10,
                auth: Authority { epoch: 5, allowed: [(actor, Domain::Forces)].into() },
                assets: vec![Asset { id: actor, ty: 70, role: Role::Other,
                    cell: CellKey::at(10, 10), ready: true, radar: false }],
                offers: Vec::new(),
                cash: 0,
                line: RuntimeLine::Empty,
                site: None,
                front: None,
                district: None,
            };
            session.runtime.bind_actor_authority(session.authority.clone(), 10);
            let mut sink = TestSink(accepted);
            let task = session.runtime.manual_move_submit(
                &snapshot, actor, 70, CellKey::at(15, 10), &mut sink).unwrap();
            if accepted {
                assert!(session.runtime.active_pending(CommandScope::ManualMove));
                let attempt = gateway_attempt_for(&session.runtime, actor, task, 10)
                    .expect("accepted manual move has a real Gateway attempt id");
                assert!(attempt > 0);
            } else {
                assert!(!session.runtime.active_pending(CommandScope::ManualMove));
                assert_eq!(gateway_attempt_for(&session.runtime, actor, task, 10), None);
            }
        }
    }

    #[test]
    fn client_role_revocation_projection_never_weakens_legal_authority() {
        use skylyn::core::RevokeReason;
        let a = ActorId { session: 1, native: 71, incarnation: 1 };
        let hand = HandId(1);
        let d = Delegation { forces: true, ..Default::default() };
        let holds = ManualHolds::default();
        // Unknown/refused StandardPlayer reads stay Unknown and non-fresh;
        // only an explicit Ok read is fresh. Known(true) always revokes.
        for (read, previous, expected, fresh) in [
            (Ok(true), Some(Fact::Known(false)), Fact::Known(true), true),
            (Ok(false), None, Fact::Known(false), true),
            (Err(vera20k_sdk::Status::Unsupported), None, Fact::Unknown, false),
            (Err(vera20k_sdk::Status::Refused), Some(Fact::Known(false)), Fact::Known(false), false),
        ] {
            let (fact, is_fresh) = host::host_revocation_fact(read, previous);
            assert_eq!(fact, expected);
            assert_eq!(is_fresh, fresh);
        }
        let (unknown, fresh) = host::host_revocation_fact(
            Err(vera20k_sdk::Status::Unsupported), None);
        assert!(!fresh);
        let mut book = ActorAuthorityBook::new(hand, 1);
        book.observe_frame(1, &d,
            [ActorFacts::new(a, Fact::Known(hand), Some(false), unknown)], &holds, true);
        assert_eq!(book.denied_reason(a), Some(RevokeReason::HostRevokeUnknown));
        assert!(book.admit(a, Domain::Forces, book.current_epoch(a).unwrap()).is_err());
        // Copilot is client-role: only the non-applicable StandardPlayer
        // team-script axis is projected; owner/group/hold/delegation still deny.
        assert!(!adapter_facts::team_script_member_available());
        assert!(!adapter_facts::team_script_axis_applicable());
        let (client_fact, client_fresh) = host::client_role_revocation_fact();
        assert_eq!(client_fact.clone(), Fact::Known(false));
        assert!(client_fresh);
        let mut client_book = ActorAuthorityBook::new(hand, 1);
        client_book.observe_frame(1, &d,
            [ActorFacts::new(a, Fact::Known(hand), Some(false), client_fact.clone())], &holds, true);
        assert!(client_book.admit(a, Domain::Forces,
            client_book.current_epoch(a).unwrap()).is_ok());
        let cases = [
            (ActorFacts::new(a, Fact::Known(HandId(2)), Some(false), client_fact.clone()),
                RevokeReason::OwnershipChanged),
            (ActorFacts::new(a, Fact::Known(hand), None, client_fact.clone()),
                RevokeReason::GroupUnknown),
            (ActorFacts::new(a, Fact::Known(hand), Some(true), client_fact.clone()),
                RevokeReason::GroupExcluded),
        ];
        for (facts, expected) in cases {
            let mut b = ActorAuthorityBook::new(hand, 1);
            b.observe_frame(1, &d, [facts], &holds, true);
            assert_eq!(b.denied_reason(a), Some(expected));
            assert!(b.admit(a, Domain::Forces, b.current_epoch(a).unwrap()).is_err());
        }
        let mut held = ManualHolds::default();
        held.reserve(hand, a);
        let mut b = ActorAuthorityBook::new(hand, 1);
        b.observe_frame(1, &d,
            [ActorFacts::new(a, Fact::Known(hand), Some(false), client_fact)], &held, true);
        assert_eq!(b.denied_reason(a), Some(RevokeReason::ManualHold));
        assert!(b.admit(a, Domain::Forces, b.current_epoch(a).unwrap()).is_err());
    }
}
