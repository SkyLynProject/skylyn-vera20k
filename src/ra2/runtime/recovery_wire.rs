//! P0-03 REC-01/02 Runtime adapter: export/import of the portable core
//! recovery package. This module is a child of runtime (Lead adds
//! `mod recovery_wire;` to runtime.rs) and only projects safe, own-command
//! obligations; it never serializes hidden world state or credentials.
//!
//! Supported Order codec variants are an append-only self-contained tag
//! range 1..=45: the original 10 production orders, Round18 local actions
//! (Grind..PlantC4), GuardGround/FallBack/ReconMove/Attack/Advance/Engage/
//! CombatMove/CrateMove/CrateStop/EvadeGround/InfantryPose/Mobility/
//! Specialist/Asset/Hospital/HospitalApproach/RepairVehicle, and the final
//! closure tags 40..=45 for Regroup/RegionalSupport/Ability/Expansion plus
//! Specialist GroupBoard/GroupUnload (tag 35's action sub-tags 0..=7 remain
//! unchanged). Payloads are fixed little-endian i64 fields with strict
//! exact-length, bool/enum range, non-negative u16/u8 and positive raw/type/
//! cell checks; canonical Manifest rows use a bounded count-prefixed
//! representation. Recovery never replays commands: imported obligations are
//! exact Sent receipts revalidated by the current Host/authority/rule context
//! and settle only through real receipts/effects.
use super::recovery::{DetachedRecoveryBatch, SuspendedProduction};
use super::reinforce::Product;
use super::{
    CellKey, Order, Role, Runtime, ability, expansion, front, ground_ops, hospital, long_game,
    maintenance, mobility, specialist, theater,
};
use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
use crate::core::{
    ActionCodec, ActorId, AttemptState, CommandScope, EncodedAction, FactKey, Gateway,
    GatewayOrigin, NativeTicket, ObligationKind, RecoveryAttemptError, RecoveryAttemptView,
    RecoveryError, RecoveryHeader, RecoveryObligation, RecoveryPackage, Resource, RestoreContext,
    Tick, MAX_ENCODED_ACTION_BYTES, MAX_FACTS_PER_OBLIGATION, MAX_OBLIGATION_AMOUNT, MAX_TICKS,
    RECOVERY_LEGACY_SCHEMA_VERSION, RECOVERY_SCHEMA_VERSION, restore_from_bytes,
};

pub const ORDER_TAG_DEPLOY: u16 = 1;
pub const ORDER_TAG_QUEUE: u16 = 2;
pub const ORDER_TAG_QUEUE_DEFENSE: u16 = 3;
pub const ORDER_TAG_PLACE_DEFENSE: u16 = 4;
pub const ORDER_TAG_TRAIN: u16 = 5;
pub const ORDER_TAG_COLLECT: u16 = 6;
pub const ORDER_TAG_RECOVER_HARVEST: u16 = 7;
pub const ORDER_TAG_HARVEST: u16 = 8;
pub const ORDER_TAG_PLACE: u16 = 9;
pub const ORDER_TAG_SCOUT: u16 = 10;
// Round18 append-only local actions (11..=22).
pub const ORDER_TAG_GRIND: u16 = 11;
pub const ORDER_TAG_NEUTRAL_CONTROL: u16 = 12;
pub const ORDER_TAG_BUNKER: u16 = 13;
pub const ORDER_TAG_FORCE_ATTACK_CELL: u16 = 14;
pub const ORDER_TAG_FORTIFICATION_MOVE: u16 = 15;
pub const ORDER_TAG_MUSTER_MOVE: u16 = 16;
pub const ORDER_TAG_WITHDRAWAL_MOVE: u16 = 17;
pub const ORDER_TAG_WITHDRAWAL_STOP: u16 = 18;
pub const ORDER_TAG_PROTECTED_STRIKE: u16 = 19;
pub const ORDER_TAG_PACK_YARD: u16 = 20;
pub const ORDER_TAG_TOGGLE_PRIMARY_FACTORY: u16 = 21;
pub const ORDER_TAG_PLANT_C4: u16 = 22;
// Production old orders (23..=39).
pub const ORDER_TAG_GUARD_GROUND: u16 = 23;
pub const ORDER_TAG_FALL_BACK: u16 = 24;
pub const ORDER_TAG_RECON_MOVE: u16 = 25;
pub const ORDER_TAG_ATTACK: u16 = 26;
pub const ORDER_TAG_ADVANCE: u16 = 27;
pub const ORDER_TAG_ENGAGE: u16 = 28;
pub const ORDER_TAG_COMBAT_MOVE: u16 = 29;
pub const ORDER_TAG_CRATE_MOVE: u16 = 30;
pub const ORDER_TAG_CRATE_STOP: u16 = 31;
pub const ORDER_TAG_EVADE_GROUND: u16 = 32;
pub const ORDER_TAG_INFANTRY_POSE: u16 = 33;
pub const ORDER_TAG_MOBILITY: u16 = 34;
pub const ORDER_TAG_SPECIALIST: u16 = 35;
pub const ORDER_TAG_ASSET: u16 = 36;
pub const ORDER_TAG_HOSPITAL: u16 = 37;
pub const ORDER_TAG_HOSPITAL_APPROACH: u16 = 38;
pub const ORDER_TAG_REPAIR_VEHICLE: u16 = 39;
// Final lossless closure (40..=45); Specialist tag 35 action sub-tags remain
// 0..=7 and GroupBoard/GroupUnload are top-level append-only orders.
pub const ORDER_TAG_REGROUP: u16 = 40;
pub const ORDER_TAG_REGIONAL_SUPPORT: u16 = 41;
pub const ORDER_TAG_ABILITY: u16 = 42;
pub const ORDER_TAG_EXPANSION: u16 = 43;
pub const ORDER_TAG_SPECIALIST_GROUP_BOARD: u16 = 44;
pub const ORDER_TAG_SPECIALIST_GROUP_UNLOAD: u16 = 45;
/// ClientCopilot explicit single-actor manual move (TicketlessObserved path).
pub const ORDER_TAG_MANUAL_MOVE: u16 = 46;

/// Detached/historical attempts no longer retain their original L2 deadline
/// metadata after suspension; export gives them a bounded recovery horizon so
/// they cannot become an unbounded replay window.
pub const RECOVERY_DETACHED_WINDOW: Tick = 900;
pub const RECOVERY_DETACHED_NO_PROGRESS: Tick = 300;

#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeOrderCodec;
pub fn runtime_order_codec() -> RuntimeOrderCodec { RuntimeOrderCodec }

fn encode_i64s(values: &[i64]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(values.len() * 8);
    for value in values { payload.extend_from_slice(&value.to_le_bytes()); }
    payload
}
fn decode_fixed_i64s(payload: &[u8], count: usize, field: &'static str)
    -> Result<Vec<i64>, RecoveryError>
{
    let expected = count.checked_mul(8).ok_or(RecoveryError::InvalidActionPayload("length"))?;
    if payload.len() < expected { return Err(RecoveryError::InvalidActionPayload("truncated payload")); }
    if payload.len() > expected { return Err(RecoveryError::InvalidActionPayload("trailing payload")); }
    let mut values = Vec::with_capacity(count);
    for index in 0..count {
        let start = index * 8;
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&payload[start..start + 8]);
        let value = i64::from_le_bytes(bytes);
        if value <= 0 { return Err(RecoveryError::InvalidActionPayload(field)); }
        values.push(value);
    }
    Ok(values)
}
fn positive(value: i64, field: &'static str) -> Result<i64, RecoveryError> {
    if value <= 0 { Err(RecoveryError::InvalidActionPayload(field)) } else { Ok(value) }
}
fn product_tag(product: Product) -> u8 {
    match product {
        Product::Miner => 0,
        Product::Infantry => 1,
        Product::Armor => 2,
        Product::Maker => 3,
        Product::Naval => 4,
        Product::Aircraft => 5,
    }
}
fn product_from_tag(tag: u8) -> Result<Product, RecoveryError> {
    match tag {
        0 => Ok(Product::Miner),
        1 => Ok(Product::Infantry),
        2 => Ok(Product::Armor),
        3 => Ok(Product::Maker),
        4 => Ok(Product::Naval),
        5 => Ok(Product::Aircraft),
        _ => Err(RecoveryError::InvalidActionPayload("product tag")),
    }
}
fn decode_train_collect(payload: &[u8], field: &'static str)
    -> Result<(i64, Product), RecoveryError>
{
    if payload.len() < 9 { return Err(RecoveryError::InvalidActionPayload("truncated payload")); }
    if payload.len() > 9 { return Err(RecoveryError::InvalidActionPayload("trailing payload")); }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&payload[..8]);
    let ty = positive(i64::from_le_bytes(bytes), field)?;
    let product = product_from_tag(payload[8])?;
    Ok((ty, product))
}

fn decode_raw_i64s(payload: &[u8], _field: &'static str)
    -> Result<Vec<i64>, RecoveryError>
{
    if payload.is_empty() { return Err(RecoveryError::InvalidActionPayload("truncated payload")); }
    if payload.len() % 8 != 0 {
        return Err(RecoveryError::InvalidActionPayload("trailing payload"));
    }
    let mut values = Vec::with_capacity(payload.len() / 8);
    for chunk in payload.chunks_exact(8) {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(chunk);
        values.push(i64::from_le_bytes(bytes));
    }
    Ok(values)
}
fn expect_fields(values: &[i64], count: usize, _field: &'static str)
    -> Result<(), RecoveryError>
{
    if values.len() < count {
        Err(RecoveryError::InvalidActionPayload("truncated payload"))
    } else if values.len() > count {
        Err(RecoveryError::InvalidActionPayload("trailing payload"))
    } else { Ok(()) }
}
fn positive_i64(value: i64, field: &'static str) -> Result<i64, RecoveryError> {
    if value <= 0 { Err(RecoveryError::InvalidActionPayload(field)) } else { Ok(value) }
}
fn nonneg_i64(value: i64, field: &'static str) -> Result<i64, RecoveryError> {
    if value < 0 { Err(RecoveryError::InvalidActionPayload(field)) } else { Ok(value) }
}
fn u64_value(value: i64, field: &'static str) -> Result<u64, RecoveryError> {
    if value < 0 { Err(RecoveryError::InvalidActionPayload(field)) } else { Ok(value as u64) }
}
fn u16_value(value: i64, field: &'static str) -> Result<u16, RecoveryError> {
    u16::try_from(value).map_err(|_| RecoveryError::InvalidActionPayload(field))
}
fn u8_value(value: i64, field: &'static str) -> Result<u8, RecoveryError> {
    u8::try_from(value).map_err(|_| RecoveryError::InvalidActionPayload(field))
}
fn bool_value(value: i64, field: &'static str) -> Result<bool, RecoveryError> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}
fn bool_i64(value: bool) -> i64 { if value { 1 } else { 0 } }

fn encode_post(post: &front::rotation::Post) -> Vec<i64> {
    vec![post.cell.0, i64::from(post.xy.0), i64::from(post.xy.1)]
}
fn decode_post(values: &[i64], off: usize, field: &'static str)
    -> Result<front::rotation::Post, RecoveryError>
{
    if values.len() < off + 3 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(front::rotation::Post {
        cell: CellKey(positive_i64(values[off], field)?),
        xy: (u16_value(values[off + 1], field)?, u16_value(values[off + 2], field)?),
    })
}
fn encode_actor(actor: ActorId) -> Vec<i64> {
    vec![actor.session as i64, actor.native, actor.incarnation as i64]
}
fn decode_actor(values: &[i64], off: usize, field: &'static str)
    -> Result<ActorId, RecoveryError>
{
    if values.len() < off + 3 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(ActorId {
        session: u64_value(values[off], field)?,
        native: positive_i64(values[off + 1], field)?,
        incarnation: u64_value(values[off + 2], field)?,
    })
}

fn encode_contact(contact: &front::Contact) -> Vec<i64> {
    vec![contact.target, contact.ty, contact.hp, contact.cell.0,
        i64::from(contact.xy.0), i64::from(contact.xy.1), bool_i64(contact.building)]
}
fn decode_contact(values: &[i64], off: usize, field: &'static str)
    -> Result<front::Contact, RecoveryError>
{
    if values.len() < off + 7 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(front::Contact {
        target: positive_i64(values[off], field)?,
        ty: nonneg_i64(values[off + 1], field)?,
        hp: nonneg_i64(values[off + 2], field)?,
        cell: CellKey(positive_i64(values[off + 3], field)?),
        xy: (u16_value(values[off + 4], field)?, u16_value(values[off + 5], field)?),
        building: bool_value(values[off + 6], field)?,
    })
}
fn encode_victim(victim: &front::tactical::Victim) -> Vec<i64> {
    let mut out = encode_contact(&victim.contact);
    out.push(victim.ty);
    out
}
fn decode_victim(values: &[i64], off: usize, field: &'static str)
    -> Result<front::tactical::Victim, RecoveryError>
{
    if values.len() < off + 8 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(front::tactical::Victim {
        contact: decode_contact(values, off, field)?,
        ty: nonneg_i64(values[off + 7], field)?,
    })
}

fn encode_identity(identity: &specialist::Identity) -> Vec<i64> {
    let mut out = encode_actor(identity.id);
    out.push(identity.ty);
    out
}
fn decode_identity(values: &[i64], off: usize, field: &'static str)
    -> Result<specialist::Identity, RecoveryError>
{
    if values.len() < off + 4 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(specialist::Identity {
        id: decode_actor(values, off, field)?,
        ty: positive_i64(values[off + 3], field)?,
    })
}
fn encode_pad(pad: &mobility::Pad) -> Vec<i64> {
    let mut out = encode_actor(pad.id);
    out.push(pad.ty);
    out.extend(encode_post(&pad.at));
    out
}
fn decode_pad(values: &[i64], off: usize, field: &'static str)
    -> Result<mobility::Pad, RecoveryError>
{
    if values.len() < off + 7 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(mobility::Pad {
        id: decode_actor(values, off, field)?,
        ty: positive_i64(values[off + 3], field)?,
        at: decode_post(values, off + 4, field)?,
    })
}
fn encode_convoy(convoy: &mobility::Convoy) -> Vec<i64> {
    let mut out = encode_actor(convoy.id);
    out.push(convoy.ty);
    out.extend(encode_post(&convoy.at));
    out.extend(encode_pad(&convoy.anchor));
    out
}
fn decode_convoy(values: &[i64], off: usize, field: &'static str)
    -> Result<mobility::Convoy, RecoveryError>
{
    if values.len() < off + 14 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(mobility::Convoy {
        id: decode_actor(values, off, field)?,
        ty: positive_i64(values[off + 3], field)?,
        at: decode_post(values, off + 4, field)?,
        anchor: decode_pad(values, off + 7, field)?,
    })
}

fn target_kind_tag(kind: specialist::TargetKind) -> i64 {
    match kind {
        specialist::TargetKind::Capture => 0,
        specialist::TargetKind::EnemyCapture => 1,
        specialist::TargetKind::Spy => 2,
        specialist::TargetKind::Repair => 3,
        specialist::TargetKind::Depot => 4,
        specialist::TargetKind::Garrison => 5,
        specialist::TargetKind::Bridge => 6,
        specialist::TargetKind::BridgeDone => 7,
        specialist::TargetKind::Disarm => 8,
        specialist::TargetKind::DisarmDone => 9,
        specialist::TargetKind::Errand => 10,
        specialist::TargetKind::PlantC4 => 11,
    }
}
fn target_kind_from_tag(tag: i64, field: &'static str)
    -> Result<specialist::TargetKind, RecoveryError>
{
    Ok(match tag {
        0 => specialist::TargetKind::Capture,
        1 => specialist::TargetKind::EnemyCapture,
        2 => specialist::TargetKind::Spy,
        3 => specialist::TargetKind::Repair,
        4 => specialist::TargetKind::Depot,
        5 => specialist::TargetKind::Garrison,
        6 => specialist::TargetKind::Bridge,
        7 => specialist::TargetKind::BridgeDone,
        8 => specialist::TargetKind::Disarm,
        9 => specialist::TargetKind::DisarmDone,
        10 => specialist::TargetKind::Errand,
        11 => specialist::TargetKind::PlantC4,
        _ => return Err(RecoveryError::InvalidActionPayload(field)),
    })
}
fn encode_target(target: &specialist::Target) -> Vec<i64> {
    let mut out = vec![target.raw, target.ty, target.owner];
    out.extend(encode_post(&target.at));
    out.push(target.hp);
    out.push(target.strength);
    out.push(target_kind_tag(target.kind));
    match target.own {
        Some(actor) => {
            out.push(1);
            out.extend(encode_actor(actor));
        }
        None => out.extend([0, 0, 0, 0]),
    }
    out
}
fn decode_target(values: &[i64], off: usize, field: &'static str)
    -> Result<specialist::Target, RecoveryError>
{
    if values.len() < off + 13 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let own = bool_value(values[off + 9], field)?;
    let own_actor = if own {
        Some(decode_actor(values, off + 10, field)?)
    } else {
        if values[off + 10] != 0 || values[off + 11] != 0 || values[off + 12] != 0 {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        None
    };
    Ok(specialist::Target {
        raw: positive_i64(values[off], field)?,
        ty: positive_i64(values[off + 1], field)?,
        owner: nonneg_i64(values[off + 2], field)?,
        at: decode_post(values, off + 3, field)?,
        hp: nonneg_i64(values[off + 6], field)?,
        strength: nonneg_i64(values[off + 7], field)?,
        kind: target_kind_from_tag(values[off + 8], field)?,
        own: own_actor,
    })
}

fn intent_tag(intent: ground_ops::Intent) -> i64 {
    match intent {
        ground_ops::Intent::Guard => 0,
        ground_ops::Intent::Sleep => 1,
        ground_ops::Intent::Move => 2,
        ground_ops::Intent::AttackMove => 3,
        ground_ops::Intent::Attack => 4,
        ground_ops::Intent::Transition => 5,
        ground_ops::Intent::Other => 6,
    }
}
fn intent_from_tag(tag: i64, field: &'static str) -> Result<ground_ops::Intent, RecoveryError> {
    Ok(match tag {
        0 => ground_ops::Intent::Guard,
        1 => ground_ops::Intent::Sleep,
        2 => ground_ops::Intent::Move,
        3 => ground_ops::Intent::AttackMove,
        4 => ground_ops::Intent::Attack,
        5 => ground_ops::Intent::Transition,
        6 => ground_ops::Intent::Other,
        _ => return Err(RecoveryError::InvalidActionPayload(field)),
    })
}

fn encode_maneuver(style: front::tactical::Maneuver) -> Vec<i64> {
    match style {
        front::tactical::Maneuver::Close => vec![0, 0, 0, 0, 0, 0, 0],
        front::tactical::Maneuver::Kite => vec![1, 0, 0, 0, 0, 0, 0],
        front::tactical::Maneuver::Retreat => vec![2, 0, 0, 0, 0, 0, 0],
        front::tactical::Maneuver::Muster { anchor } => vec![3, i64::from(anchor.0), i64::from(anchor.1), 0, 0, 0, 0],
        front::tactical::Maneuver::Support { screen, at } => {
            let a = encode_actor(screen);
            vec![4, a[0], a[1], a[2], at.0, 0, 0]
        }
    }
}
fn decode_maneuver(values: &[i64], off: usize, field: &'static str)
    -> Result<front::tactical::Maneuver, RecoveryError>
{
    if values.len() < off + 7 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let tag = nonneg_i64(values[off], field)?;
    let rest = &values[off + 1..off + 7];
    match tag {
        0 | 1 | 2 => {
            if rest.iter().any(|v| *v != 0) {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(match tag {
                0 => front::tactical::Maneuver::Close,
                1 => front::tactical::Maneuver::Kite,
                _ => front::tactical::Maneuver::Retreat,
            })
        }
        3 => {
            if rest[2..].iter().any(|v| *v != 0) {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(front::tactical::Maneuver::Muster {
                anchor: (u16_value(rest[0], field)?, u16_value(rest[1], field)?),
            })
        }
        4 => {
            if rest[4] != 0 || rest[5] != 0 {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(front::tactical::Maneuver::Support {
                screen: decode_actor(rest, 0, field)?,
                at: CellKey(positive_i64(rest[3], field)?),
            })
        }
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}

fn encode_mobility_action(action: &mobility::Action) -> Vec<i64> {
    match action {
        mobility::Action::Fire { target } => {
            let mut out = vec![0];
            out.extend(encode_mobility_contact(target));
            out
        }
        mobility::Action::Sail { target, post } => {
            let mut out = vec![1];
            out.extend(encode_mobility_contact(target));
            out.extend(encode_post(post));
            out
        }
        mobility::Action::Launch { target, pad } => {
            let mut out = vec![2];
            out.extend(encode_mobility_contact(target));
            out.extend(encode_pad(pad));
            out
        }
        mobility::Action::Ferry { anchor, post } => {
            let mut out = vec![3];
            out.extend(encode_pad(anchor));
            out.extend(encode_post(post));
            out
        }
        mobility::Action::Patrol { goal, post } => {
            let mut out = vec![4];
            out.extend(encode_post(goal));
            out.extend(encode_post(post));
            out
        }
        mobility::Action::Escort { convoy, post } => {
            let mut out = vec![5];
            out.extend(encode_convoy(convoy));
            out.extend(encode_post(post));
            out
        }
        mobility::Action::Recover { pad } => {
            let mut out = vec![6];
            out.extend(encode_pad(pad));
            out
        }
    }
}
fn decode_mobility_action(values: &[i64], field: &'static str)
    -> Result<mobility::Action, RecoveryError>
{
    if values.is_empty() {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let tag = nonneg_i64(values[0], field)?;
    match tag {
        0 => {
            expect_fields(values, 9, field)?;
            Ok(mobility::Action::Fire { target: decode_mobility_contact(values, 1, field)? })
        }
        1 => {
            expect_fields(values, 12, field)?;
            Ok(mobility::Action::Sail {
                target: decode_mobility_contact(values, 1, field)?,
                post: decode_post(values, 9, field)?,
            })
        }
        2 => {
            expect_fields(values, 16, field)?;
            Ok(mobility::Action::Launch {
                target: decode_mobility_contact(values, 1, field)?,
                pad: decode_pad(values, 9, field)?,
            })
        }
        3 => {
            expect_fields(values, 11, field)?;
            Ok(mobility::Action::Ferry {
                anchor: decode_pad(values, 1, field)?,
                post: decode_post(values, 8, field)?,
            })
        }
        4 => {
            expect_fields(values, 7, field)?;
            Ok(mobility::Action::Patrol {
                goal: decode_post(values, 1, field)?,
                post: decode_post(values, 4, field)?,
            })
        }
        5 => {
            expect_fields(values, 18, field)?;
            Ok(mobility::Action::Escort {
                convoy: decode_convoy(values, 1, field)?,
                post: decode_post(values, 15, field)?,
            })
        }
        6 => {
            expect_fields(values, 8, field)?;
            Ok(mobility::Action::Recover { pad: decode_pad(values, 1, field)? })
        }
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}

fn nonneg_i32_value(value: i64, field: &'static str) -> Result<i32, RecoveryError> {
    let value = nonneg_i64(value, field)?;
    i32::try_from(value).map_err(|_| RecoveryError::InvalidActionPayload(field))
}
fn target_domain_tag(domain: mobility::TargetDomain) -> i64 {
    match domain {
        mobility::TargetDomain::Land => 0,
        mobility::TargetDomain::Sea => 1,
        mobility::TargetDomain::Air => 2,
    }
}
fn target_domain_from_tag(tag: i64, field: &'static str)
    -> Result<mobility::TargetDomain, RecoveryError>
{
    match tag {
        0 => Ok(mobility::TargetDomain::Land),
        1 => Ok(mobility::TargetDomain::Sea),
        2 => Ok(mobility::TargetDomain::Air),
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}
fn item_tag(item: Item) -> i64 {
    match item {
        Item::Power => 0,
        Item::Refinery => 1,
        Item::Barracks => 2,
        Item::Weapons => 3,
        Item::Defense => 4,
        Item::Radar => 5,
        Item::Tech => 6,
        Item::Shipyard => 7,
        Item::Aircraft => 8,
        Item::Purifier => 9,
        Item::IndustrialPlant => 10,
        Item::RobotControl => 11,
        Item::SpySatellite => 12,
        Item::CloningVats => 13,
        Item::Repair => 14,
        Item::Support => 15,
        Item::Superweapon => 16,
        Item::SupportSuperweapon => 17,
    }
}
fn item_from_tag(tag: i64, field: &'static str) -> Result<Item, RecoveryError> {
    Ok(match tag {
        0 => Item::Power,
        1 => Item::Refinery,
        2 => Item::Barracks,
        3 => Item::Weapons,
        4 => Item::Defense,
        5 => Item::Radar,
        6 => Item::Tech,
        7 => Item::Shipyard,
        8 => Item::Aircraft,
        9 => Item::Purifier,
        10 => Item::IndustrialPlant,
        11 => Item::RobotControl,
        12 => Item::SpySatellite,
        13 => Item::CloningVats,
        14 => Item::Repair,
        15 => Item::Support,
        16 => Item::Superweapon,
        17 => Item::SupportSuperweapon,
        _ => return Err(RecoveryError::InvalidActionPayload(field)),
    })
}
fn encode_role(role: Role) -> Vec<i64> {
    match role {
        Role::Maker(id) => vec![0, id, 0, 0],
        Role::Yard => vec![1, 0, 0, 0],
        Role::Truck => vec![2, 0, 0, 0],
        Role::SlaveMiner(id) => vec![3, id, 0, 0],
        Role::Building(item) => vec![4, 0, item_tag(item), 0],
        Role::Other => vec![5, 0, 0, 0],
    }
}
fn decode_role(values: &[i64], off: usize, field: &'static str)
    -> Result<Role, RecoveryError>
{
    if values.len() < off.saturating_add(4) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let tag = nonneg_i64(values[off], field)?;
    match tag {
        0 => {
            if values[off + 2] != 0 || values[off + 3] != 0 {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(Role::Maker(positive_i64(values[off + 1], field)?))
        }
        1 | 2 | 5 => {
            if values[off + 1] != 0 || values[off + 2] != 0 || values[off + 3] != 0 {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(match tag {
                1 => Role::Yard,
                2 => Role::Truck,
                _ => Role::Other,
            })
        }
        3 => {
            if values[off + 2] != 0 || values[off + 3] != 0 {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(Role::SlaveMiner(positive_i64(values[off + 1], field)?))
        }
        4 => {
            if values[off + 1] != 0 || values[off + 3] != 0 {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            Ok(Role::Building(item_from_tag(values[off + 2], field)?))
        }
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}
fn encode_mobility_contact(contact: &mobility::Contact) -> Vec<i64> {
    let mut out = vec![contact.id, contact.ty];
    out.extend(encode_post(&contact.at));
    out.extend([
        contact.hp,
        target_domain_tag(contact.domain),
        bool_i64(contact.building),
    ]);
    out
}
fn decode_mobility_contact(values: &[i64], off: usize, field: &'static str)
    -> Result<mobility::Contact, RecoveryError>
{
    if values.len() < off.saturating_add(8) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(mobility::Contact {
        id: positive_i64(values[off], field)?,
        ty: positive_i64(values[off + 1], field)?,
        at: decode_post(values, off + 2, field)?,
        hp: nonneg_i64(values[off + 5], field)?,
        domain: target_domain_from_tag(values[off + 6], field)?,
        building: bool_value(values[off + 7], field)?,
    })
}
fn encode_theater_fighter(fighter: &theater::Fighter) -> Vec<i64> {
    let mut out = encode_actor(fighter.id);
    out.push(fighter.ty);
    out.extend(encode_post(&fighter.at));
    out.extend([
        target_domain_tag(fighter.domain),
        i64::from(fighter.hp),
        fighter.cost,
        i64::from(fighter.strength),
        bool_i64(fighter.idle),
        bool_i64(fighter.attacking),
    ]);
    out
}
fn decode_theater_fighter(values: &[i64], off: usize, field: &'static str)
    -> Result<theater::Fighter, RecoveryError>
{
    if values.len() < off.saturating_add(13) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(theater::Fighter {
        id: decode_actor(values, off, field)?,
        ty: positive_i64(values[off + 3], field)?,
        at: decode_post(values, off + 4, field)?,
        domain: target_domain_from_tag(values[off + 7], field)?,
        hp: u16_value(values[off + 8], field)?,
        cost: nonneg_i64(values[off + 9], field)?,
        strength: nonneg_i32_value(values[off + 10], field)?,
        idle: bool_value(values[off + 11], field)?,
        attacking: bool_value(values[off + 12], field)?,
    })
}
fn encode_theater_core(core: &theater::Core) -> Vec<i64> {
    let mut out = encode_actor(core.id);
    out.push(core.ty);
    out.extend(encode_post(&core.at));
    out.extend(encode_role(core.role));
    out
}
fn decode_theater_core(values: &[i64], off: usize, field: &'static str)
    -> Result<theater::Core, RecoveryError>
{
    if values.len() < off.saturating_add(11) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(theater::Core {
        id: decode_actor(values, off, field)?,
        ty: positive_i64(values[off + 3], field)?,
        at: decode_post(values, off + 4, field)?,
        role: decode_role(values, off + 7, field)?,
    })
}
fn encode_regroup(q: &long_game::Regroup) -> Vec<i64> {
    let mut out = vec![q.at as i64];
    out.extend(encode_theater_fighter(&q.actor));
    out.extend(encode_theater_core(&q.home));
    out.extend(encode_post(&q.post));
    out
}
fn decode_regroup(values: &[i64], field: &'static str)
    -> Result<long_game::Regroup, RecoveryError>
{
    expect_fields(values, 28, field)?;
    Ok(long_game::Regroup {
        at: u64_value(values[0], field)?,
        actor: decode_theater_fighter(values, 1, field)?,
        home: decode_theater_core(values, 14, field)?,
        post: decode_post(values, 25, field)?,
    })
}
fn encode_theater_support(s: &theater::Support) -> Vec<i64> {
    let mut out = encode_theater_fighter(&s.actor);
    out.extend(encode_theater_core(&s.donor));
    out.extend(encode_theater_core(&s.destination));
    out.extend(encode_mobility_contact(&s.threat));
    out.extend(encode_post(&s.post));
    out
}
fn decode_theater_support(values: &[i64], field: &'static str)
    -> Result<theater::Support, RecoveryError>
{
    expect_fields(values, 46, field)?;
    Ok(theater::Support {
        actor: decode_theater_fighter(values, 0, field)?,
        donor: decode_theater_core(values, 13, field)?,
        destination: decode_theater_core(values, 24, field)?,
        threat: decode_mobility_contact(values, 35, field)?,
        post: decode_post(values, 43, field)?,
    })
}
fn ability_kind_tag(kind: ability::Kind) -> i64 {
    match kind {
        ability::Kind::Paradrop => 0,
        ability::Kind::Recon => 1,
        ability::Kind::Missile => 2,
        ability::Kind::Storm => 3,
        ability::Kind::Mutator => 4,
        ability::Kind::Dominator => 5,
        ability::Kind::Curtain => 6,
        ability::Kind::Shield => 7,
        ability::Kind::Reveal => 8,
        ability::Kind::Delivery => 9,
        ability::Kind::Chrono => 10,
    }
}
fn ability_kind_from_tag(tag: i64, field: &'static str)
    -> Result<ability::Kind, RecoveryError>
{
    Ok(match tag {
        0 => ability::Kind::Paradrop,
        1 => ability::Kind::Recon,
        2 => ability::Kind::Missile,
        3 => ability::Kind::Storm,
        4 => ability::Kind::Mutator,
        5 => ability::Kind::Dominator,
        6 => ability::Kind::Curtain,
        7 => ability::Kind::Shield,
        8 => ability::Kind::Reveal,
        9 => ability::Kind::Delivery,
        10 => ability::Kind::Chrono,
        _ => return Err(RecoveryError::InvalidActionPayload(field)),
    })
}
fn encode_ability_quote(q: &ability::Quote) -> Vec<i64> {
    let mut out = vec![ability_kind_tag(q.kind), q.at as i64];
    out.extend(encode_actor(q.provider));
    out.extend([
        q.provider_ty,
        q.raw,
        q.ty,
        i64::from(q.type_id),
    ]);
    out.extend(encode_theater_core(&q.core));
    out.extend(encode_mobility_contact(&q.threat));
    out.extend(encode_post(&q.target));
    out
}
fn decode_ability_quote(values: &[i64], field: &'static str)
    -> Result<ability::Quote, RecoveryError>
{
    expect_fields(values, 31, field)?;
    Ok(ability::Quote {
        kind: ability_kind_from_tag(values[0], field)?,
        at: u64_value(values[1], field)?,
        provider: decode_actor(values, 2, field)?,
        provider_ty: positive_i64(values[5], field)?,
        raw: positive_i64(values[6], field)?,
        ty: positive_i64(values[7], field)?,
        type_id: nonneg_i32_value(values[8], field)?,
        core: decode_theater_core(values, 9, field)?,
        threat: decode_mobility_contact(values, 20, field)?,
        target: decode_post(values, 28, field)?,
    })
}
fn encode_expansion_action(a: &expansion::Action) -> Vec<i64> {
    let p = a.plot;
    let mut out = encode_actor(p.actor);
    out.push(p.ty);
    out.push(p.into);
    out.extend(encode_post(&p.goal));
    out.extend(encode_post(&p.origin));
    out.extend([i64::from(p.size.0), i64::from(p.size.1)]);
    out.extend(encode_post(&a.from));
    match a.post {
        Some(post) => {
            out.push(1);
            out.extend(encode_post(&post));
        }
        None => out.extend([0; 4]),
    }
    out
}
fn decode_expansion_action(values: &[i64], field: &'static str)
    -> Result<expansion::Action, RecoveryError>
{
    expect_fields(values, 20, field)?;
    let post = if bool_value(values[16], field)? {
        Some(decode_post(values, 17, field)?)
    } else {
        if values[17] != 0 || values[18] != 0 || values[19] != 0 {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        None
    };
    Ok(expansion::Action {
        plot: expansion::Plot {
            actor: decode_actor(values, 0, field)?,
            ty: positive_i64(values[3], field)?,
            into: positive_i64(values[4], field)?,
            goal: decode_post(values, 5, field)?,
            origin: decode_post(values, 8, field)?,
            size: (
                u16_value(values[11], field)?,
                u16_value(values[12], field)?,
            ),
        },
        from: decode_post(values, 13, field)?,
        post,
    })
}
fn group_mode_tag(mode: specialist::group::Mode) -> i64 {
    match mode {
        specialist::group::Mode::Garrison => 0,
        specialist::group::Mode::Ferry => 1,
        specialist::group::Mode::Combat => 2,
        specialist::group::Mode::Transport => 3,
    }
}
fn group_mode_from_tag(tag: i64, field: &'static str)
    -> Result<specialist::group::Mode, RecoveryError>
{
    Ok(match tag {
        0 => specialist::group::Mode::Garrison,
        1 => specialist::group::Mode::Ferry,
        2 => specialist::group::Mode::Combat,
        3 => specialist::group::Mode::Transport,
        _ => return Err(RecoveryError::InvalidActionPayload(field)),
    })
}
fn encode_group_manifest(m: specialist::group::Manifest)
    -> Result<Vec<i64>, RecoveryError>
{
    if !m.valid() {
        return Err(RecoveryError::InvalidActionPayload("group manifest"));
    }
    let rows = m.rows();
    let mut out = Vec::with_capacity(1 + rows.len() * 2);
    out.push(rows.len() as i64);
    for (r, t) in rows {
        out.push(r);
        out.push(t);
    }
    Ok(out)
}
fn encode_group_site(site: &specialist::group::Site)
    -> Result<Vec<i64>, RecoveryError>
{
    let mut out = vec![group_mode_tag(site.mode), site.raw, site.ty, site.owner];
    out.extend(encode_post(&site.at));
    match site.own {
        Some(id) => {
            out.push(1);
            out.extend(encode_actor(id));
        }
        None => out.extend([0; 4]),
    }
    out.push(i64::from(site.hp));
    match site.cargo {
        Some(m) => {
            out.push(1);
            out.extend(encode_group_manifest(m)?);
        }
        None => out.extend([0, 0]),
    }
    out.push(site.space);
    out.push(i64::from(site.capacity));
    Ok(out)
}
fn decode_group_site(values: &[i64], off: usize, field: &'static str)
    -> Result<(specialist::group::Site, usize), RecoveryError>
{
    if values.len() < off.saturating_add(16) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let mode = group_mode_from_tag(nonneg_i64(values[off], field)?, field)?;
    let raw = positive_i64(values[off + 1], field)?;
    let ty = positive_i64(values[off + 2], field)?;
    let owner = positive_i64(values[off + 3], field)?;
    let at = decode_post(values, off + 4, field)?;
    let own = if bool_value(values[off + 7], field)? {
        Some(decode_actor(values, off + 8, field)?)
    } else {
        if values[off + 8] != 0 || values[off + 9] != 0 || values[off + 10] != 0 {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        None
    };
    let hp = u16_value(values[off + 11], field)?;
    let cargo_some = bool_value(values[off + 12], field)?;
    let count = nonneg_i64(values[off + 13], field)?;
    let count = usize::try_from(count)
        .map_err(|_| RecoveryError::InvalidActionPayload(field))?;
    if count > specialist::group::MANIFEST_STORAGE_CAP
        || (!cargo_some && count != 0)
    {
        return Err(RecoveryError::InvalidActionPayload(field));
    }
    let rows_end = off.saturating_add(14).saturating_add(count.saturating_mul(2));
    if values.len() < rows_end.saturating_add(2) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let cargo = if cargo_some {
        let mut rows = Vec::with_capacity(count);
        let mut previous = 0i64;
        for index in 0..count {
            let r = positive_i64(values[off + 14 + index * 2], field)?;
            let t = positive_i64(values[off + 15 + index * 2], field)?;
            if index > 0 && r <= previous {
                return Err(RecoveryError::InvalidActionPayload(field));
            }
            previous = r;
            rows.push((r, t));
        }
        Some(specialist::group::Manifest::new(rows)
            .ok_or(RecoveryError::InvalidActionPayload(field))?)
    } else {
        None
    };
    let space = values[rows_end];
    if space < -1 {
        return Err(RecoveryError::InvalidActionPayload(field));
    }
    let capacity = u8_value(values[rows_end + 1], field)?;
    if capacity == 0
        || usize::from(capacity) > specialist::group::MANIFEST_STORAGE_CAP
    {
        return Err(RecoveryError::InvalidActionPayload(field));
    }
    let next = rows_end.saturating_add(2);
    Ok((
        specialist::group::Site {
            mode,
            raw,
            ty,
            owner,
            at,
            own,
            hp,
            cargo,
            space,
            capacity,
        },
        next,
    ))
}
fn encode_group_quote(q: &specialist::group::Quote)
    -> Result<Vec<i64>, RecoveryError>
{
    let mut out = encode_group_site(&q.site)?;
    match q.anchor {
        Some(anchor) => {
            out.push(1);
            out.extend(encode_pad(&anchor));
        }
        None => out.extend([0; 8]),
    }
    out.push(i64::from(q.want));
    Ok(out)
}
fn decode_group_quote(values: &[i64], off: usize, field: &'static str)
    -> Result<(specialist::group::Quote, usize), RecoveryError>
{
    let (site, next) = decode_group_site(values, off, field)?;
    if values.len() < next.saturating_add(8) {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let anchor = if bool_value(values[next], field)? {
        Some(decode_pad(values, next + 1, field)?)
    } else {
        if values[next + 1..next + 8].iter().any(|v| *v != 0) {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        None
    };
    let want_index = next.saturating_add(8);
    if values.len() <= want_index {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let want = u8_value(values[want_index], field)?;
    if want == 0
        || usize::from(want) > specialist::group::MANIFEST_STORAGE_CAP
        || usize::from(want) > usize::from(site.capacity)
    {
        return Err(RecoveryError::InvalidActionPayload(field));
    }
    Ok((
        specialist::group::Quote { site, anchor, want },
        want_index.saturating_add(1),
    ))
}

fn encode_specialist_action(action: &specialist::Action)
    -> Result<Vec<i64>, RecoveryError>
{
    match action {
        specialist::Action::Stage { target, post } => {
            let mut out = vec![0];
            out.extend(encode_target(target));
            out.extend(encode_post(post));
            Ok(out)
        }
        specialist::Action::Board { carrier, anchor } => {
            let mut out = vec![1];
            out.extend(encode_identity(carrier));
            out.extend(encode_pad(anchor));
            Ok(out)
        }
        specialist::Action::Unload { passenger, anchor } => {
            let mut out = vec![2];
            out.extend(encode_identity(passenger));
            out.extend(encode_pad(anchor));
            Ok(out)
        }
        specialist::Action::Capture { target }
        | specialist::Action::Repair { target }
        | specialist::Action::Infiltrate { target }
        | specialist::Action::Attack { target }
        | specialist::Action::PlantC4 { target } => {
            let tag = match action {
                specialist::Action::Capture { .. } => 3,
                specialist::Action::Repair { .. } => 4,
                specialist::Action::Infiltrate { .. } => 5,
                specialist::Action::Attack { .. } => 6,
                _ => 7,
            };
            let mut out = vec![tag];
            out.extend(encode_target(target));
            Ok(out)
        }
        // GroupBoard/GroupUnload are encoded by dedicated Order tags 44/45
        // (who + at + full group::Quote), never as tag 35 action sub-tags.
        specialist::Action::GroupBoard { .. } | specialist::Action::GroupUnload { .. } =>
            Err(RecoveryError::InvalidActionPayload(
                "group specialist action requires dedicated order tag")),
    }
}
fn decode_specialist_action(values: &[i64], field: &'static str)
    -> Result<specialist::Action, RecoveryError>
{
    if values.is_empty() {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let tag = nonneg_i64(values[0], field)?;
    match tag {
        0 => {
            expect_fields(values, 17, field)?;
            Ok(specialist::Action::Stage {
                target: decode_target(values, 1, field)?,
                post: decode_post(values, 14, field)?,
            })
        }
        1 => {
            expect_fields(values, 12, field)?;
            Ok(specialist::Action::Board {
                carrier: decode_identity(values, 1, field)?,
                anchor: decode_pad(values, 5, field)?,
            })
        }
        2 => {
            expect_fields(values, 12, field)?;
            Ok(specialist::Action::Unload {
                passenger: decode_identity(values, 1, field)?,
                anchor: decode_pad(values, 5, field)?,
            })
        }
        3 | 4 | 5 | 6 | 7 => {
            expect_fields(values, 14, field)?;
            let target = decode_target(values, 1, field)?;
            Ok(match tag {
                3 => specialist::Action::Capture { target },
                4 => specialist::Action::Repair { target },
                5 => specialist::Action::Infiltrate { target },
                6 => specialist::Action::Attack { target },
                _ => specialist::Action::PlantC4 { target },
            })
        }
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}

fn encode_asset_order(order: &maintenance::AssetOrder) -> Vec<i64> {
    match order {
        maintenance::AssetOrder::RepairBuilding(q) => {
            let mut out = vec![0, q.tick as i64];
            out.extend(encode_identity(&q.building));
            out.extend(encode_post(&q.cell));
            out.extend([q.hp, q.strength, q.reserve]);
            match q.priority {
                Some(p) => out.extend([1, i64::from(p)]),
                None => out.extend([0, 0]),
            }
            out.push(bool_i64(q.targeted));
            match q.switch_before {
                Some(v) => out.extend([1, bool_i64(v)]),
                None => out.extend([0, 0]),
            }
            match q.quote_cost {
                Some(c) => out.extend([1, c]),
                None => out.extend([0, 0]),
            }
            out
        }
        maintenance::AssetOrder::SellBuilding(q) => {
            let mut out = vec![1, q.tick as i64];
            out.extend(encode_identity(&q.building));
            out.extend(encode_post(&q.cell));
            out.extend([q.hp, q.strength, i64::from(q.distance), bool_i64(q.threatened)]);
            out
        }
        maintenance::AssetOrder::AvoidMiner(q) => {
            let mut out = vec![2, q.tick as i64];
            out.extend(encode_identity(&q.miner));
            out.extend(encode_post(&q.from));
            out.extend(encode_post(&q.post));
            out
        }
        maintenance::AssetOrder::SlaveMove(q) => {
            let mut out = vec![3, q.tick as i64];
            out.extend(encode_identity(&q.miner));
            out.extend(encode_post(&q.from));
            out.extend(encode_post(&q.post));
            out
        }
        maintenance::AssetOrder::SlaveDeploy(q) => {
            let mut out = vec![4, q.tick as i64];
            out.extend(encode_identity(&q.miner));
            out.push(q.into);
            out.extend(encode_post(&q.at));
            out
        }
        maintenance::AssetOrder::SlaveUndeploy(q) => {
            let mut out = vec![5, q.tick as i64];
            out.extend(encode_identity(&q.building));
            out.push(q.mobile_ty);
            out.extend(encode_post(&q.cell));
            out
        }
        maintenance::AssetOrder::SlaveBuy(q) => {
            let mut out = vec![6, q.tick as i64];
            out.extend(encode_identity(&q.producer));
            out.extend(encode_post(&q.cell));
            out.extend([q.ty, q.into, q.cost, bool_i64(q.take)]);
            out
        }
    }
}
fn optional_bool_fields(values: &[i64], flag_off: usize, field: &'static str)
    -> Result<Option<bool>, RecoveryError>
{
    if values.len() < flag_off + 2 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let some = bool_value(values[flag_off], field)?;
    if some {
        Ok(Some(bool_value(values[flag_off + 1], field)?))
    } else {
        if values[flag_off + 1] != 0 {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        Ok(None)
    }
}
fn decode_asset_order(values: &[i64], field: &'static str)
    -> Result<maintenance::AssetOrder, RecoveryError>
{
    if values.is_empty() {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let tag = nonneg_i64(values[0], field)?;
    match tag {
        0 => {
            expect_fields(values, 19, field)?;
            let priority = if bool_value(values[12], field)? {
                Some(u8_value(values[13], field)?)
            } else {
                if values[13] != 0 { return Err(RecoveryError::InvalidActionPayload(field)); }
                None
            };
            let switch_before = optional_bool_fields(values, 15, field)?;
            let quote_cost = if bool_value(values[17], field)? {
                Some(nonneg_i64(values[18], field)?)
            } else {
                if values[18] != 0 { return Err(RecoveryError::InvalidActionPayload(field)); }
                None
            };
            Ok(maintenance::AssetOrder::RepairBuilding(maintenance::BuildingRepair {
                tick: u64_value(values[1], field)?,
                building: decode_identity(values, 2, field)?,
                cell: decode_post(values, 6, field)?,
                hp: nonneg_i64(values[9], field)?,
                strength: nonneg_i64(values[10], field)?,
                reserve: nonneg_i64(values[11], field)?,
                priority,
                targeted: bool_value(values[14], field)?,
                switch_before,
                quote_cost,
            }))
        }
        1 => {
            expect_fields(values, 13, field)?;
            let distance = i32::try_from(values[11])
                .map_err(|_| RecoveryError::InvalidActionPayload(field))?;
            if distance < 0 { return Err(RecoveryError::InvalidActionPayload(field)); }
            Ok(maintenance::AssetOrder::SellBuilding(maintenance::SaleQuote {
                tick: u64_value(values[1], field)?,
                building: decode_identity(values, 2, field)?,
                cell: decode_post(values, 6, field)?,
                hp: nonneg_i64(values[9], field)?,
                strength: nonneg_i64(values[10], field)?,
                distance,
                threatened: bool_value(values[12], field)?,
            }))
        }
        2 => {
            expect_fields(values, 12, field)?;
            Ok(maintenance::AssetOrder::AvoidMiner(maintenance::MinerAvoid {
                tick: u64_value(values[1], field)?,
                miner: decode_identity(values, 2, field)?,
                from: decode_post(values, 6, field)?,
                post: decode_post(values, 9, field)?,
            }))
        }
        3 => {
            expect_fields(values, 12, field)?;
            Ok(maintenance::AssetOrder::SlaveMove(maintenance::SlaveMove {
                tick: u64_value(values[1], field)?,
                miner: decode_identity(values, 2, field)?,
                from: decode_post(values, 6, field)?,
                post: decode_post(values, 9, field)?,
            }))
        }
        4 => {
            expect_fields(values, 10, field)?;
            Ok(maintenance::AssetOrder::SlaveDeploy(maintenance::SlaveDeploy {
                tick: u64_value(values[1], field)?,
                miner: decode_identity(values, 2, field)?,
                into: positive_i64(values[6], field)?,
                at: decode_post(values, 7, field)?,
            }))
        }
        5 => {
            expect_fields(values, 10, field)?;
            Ok(maintenance::AssetOrder::SlaveUndeploy(maintenance::SlaveUndeploy {
                tick: u64_value(values[1], field)?,
                building: decode_identity(values, 2, field)?,
                mobile_ty: positive_i64(values[6], field)?,
                cell: decode_post(values, 7, field)?,
            }))
        }
        6 => {
            expect_fields(values, 13, field)?;
            Ok(maintenance::AssetOrder::SlaveBuy(maintenance::SlaveBuy {
                tick: u64_value(values[1], field)?,
                producer: decode_identity(values, 2, field)?,
                cell: decode_post(values, 6, field)?,
                ty: positive_i64(values[9], field)?,
                into: positive_i64(values[10], field)?,
                cost: positive_i64(values[11], field)?,
                take: bool_value(values[12], field)?,
            }))
        }
        _ => Err(RecoveryError::InvalidActionPayload(field)),
    }
}

fn encode_hospital_quote(q: &hospital::Quote) -> Vec<i64> {
    let mut out = vec![q.at as i64];
    out.extend(encode_identity(&q.patient));
    out.extend(encode_post(&q.from));
    out.extend([q.hp, q.strength]);
    out.extend(encode_identity(&q.facility));
    out.extend(encode_post(&q.location));
    out
}
fn decode_hospital_quote(values: &[i64], off: usize, field: &'static str)
    -> Result<hospital::Quote, RecoveryError>
{
    if values.len() < off + 17 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    Ok(hospital::Quote {
        at: u64_value(values[off], field)?,
        patient: decode_identity(values, off + 1, field)?,
        from: decode_post(values, off + 5, field)?,
        hp: nonneg_i64(values[off + 8], field)?,
        strength: nonneg_i64(values[off + 9], field)?,
        facility: decode_identity(values, off + 10, field)?,
        location: decode_post(values, off + 14, field)?,
    })
}
fn decode_repair_quote(values: &[i64], off: usize, field: &'static str)
    -> Result<maintenance::Quote, RecoveryError>
{
    if values.len() < off + 23 {
        return Err(RecoveryError::InvalidActionPayload("truncated payload"));
    }
    let backup = if bool_value(values[off + 18], field)? {
        Some(decode_identity(values, off + 19, field)?)
    } else {
        if values[off + 19..off + 23].iter().any(|v| *v != 0) {
            return Err(RecoveryError::InvalidActionPayload(field));
        }
        None
    };
    Ok(maintenance::Quote {
        tick: u64_value(values[off], field)?,
        patient: decode_identity(values, off + 1, field)?,
        from: decode_post(values, off + 5, field)?,
        hp: nonneg_i64(values[off + 8], field)?,
        strength: nonneg_i64(values[off + 9], field)?,
        depot: decode_identity(values, off + 10, field)?,
        location: decode_post(values, off + 14, field)?,
        reserve: nonneg_i64(values[off + 17], field)?,
        backup,
    })
}

impl ActionCodec<Order> for RuntimeOrderCodec {
    fn encode(&self, action: &Order) -> Result<EncodedAction, RecoveryError> {
        let encoded = match *action {
            Order::Deploy { from, into, at } => EncodedAction::new(ORDER_TAG_DEPLOY,
                encode_i64s(&[from, into, at.0])),
            Order::Queue(ty) => EncodedAction::new(ORDER_TAG_QUEUE, encode_i64s(&[ty])),
            Order::QueueDefense(ty) => EncodedAction::new(ORDER_TAG_QUEUE_DEFENSE, encode_i64s(&[ty])),
            Order::PlaceDefense(ty, cell) => EncodedAction::new(ORDER_TAG_PLACE_DEFENSE,
                encode_i64s(&[ty, cell.0])),
            Order::Train(ty, product) => {
                let mut payload = encode_i64s(&[ty]);
                payload.push(product_tag(product));
                EncodedAction::new(ORDER_TAG_TRAIN, payload)
            }
            Order::Collect(ty, product) => {
                let mut payload = encode_i64s(&[ty]);
                payload.push(product_tag(product));
                EncodedAction::new(ORDER_TAG_COLLECT, payload)
            }
            Order::RecoverHarvest { ty, at, cell } => EncodedAction::new(ORDER_TAG_RECOVER_HARVEST,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::Harvest { ty, cell } => EncodedAction::new(ORDER_TAG_HARVEST,
                encode_i64s(&[ty, cell.0])),
            Order::Place(ty, cell) => EncodedAction::new(ORDER_TAG_PLACE,
                encode_i64s(&[ty, cell.0])),
            Order::Scout { ty, cell } => EncodedAction::new(ORDER_TAG_SCOUT,
                encode_i64s(&[ty, cell.0])),
            // Round18 append-only local actions (tags 11..=22).
            Order::Grind { ty, at, target } => EncodedAction::new(ORDER_TAG_GRIND,
                encode_i64s(&[ty, at.0, target])),
            Order::NeutralControl { ty, at, target } => EncodedAction::new(ORDER_TAG_NEUTRAL_CONTROL,
                encode_i64s(&[ty, at.0, target])),
            Order::Bunker { ty, at, site, exit } => EncodedAction::new(ORDER_TAG_BUNKER,
                encode_i64s(&[ty, at.0, site, bool_i64(exit)])),
            Order::ForceAttackCell { ty, at, cell } => EncodedAction::new(ORDER_TAG_FORCE_ATTACK_CELL,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::FortificationMove { ty, at, cell } => EncodedAction::new(ORDER_TAG_FORTIFICATION_MOVE,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::MusterMove { ty, at, cell } => EncodedAction::new(ORDER_TAG_MUSTER_MOVE,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::WithdrawalMove { ty, at, cell } => EncodedAction::new(ORDER_TAG_WITHDRAWAL_MOVE,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::WithdrawalStop { ty, at } => EncodedAction::new(ORDER_TAG_WITHDRAWAL_STOP,
                encode_i64s(&[ty, at.0])),
            Order::ProtectedStrike { ty, at, target } => EncodedAction::new(ORDER_TAG_PROTECTED_STRIKE,
                encode_i64s(&[ty, at.0, target])),
            Order::PackYard { ty, at } => EncodedAction::new(ORDER_TAG_PACK_YARD,
                encode_i64s(&[ty, at.0])),
            Order::TogglePrimaryFactory { ty, at } => EncodedAction::new(ORDER_TAG_TOGGLE_PRIMARY_FACTORY,
                encode_i64s(&[ty, at.0])),
            Order::PlantC4 { ty, at, target } => EncodedAction::new(ORDER_TAG_PLANT_C4,
                encode_i64s(&[ty, at.0, target])),
            // Production old orders (tags 23..=39).
            Order::GuardGround { ty, at, before, target, destination } => {
                EncodedAction::new(ORDER_TAG_GUARD_GROUND,
                    encode_i64s(&[ty, at.0, intent_tag(before), target, destination]))
            }
            Order::FallBack { ty, post } => {
                let mut v = vec![ty];
                v.extend(encode_post(&post));
                EncodedAction::new(ORDER_TAG_FALL_BACK, encode_i64s(&v))
            }
            Order::ReconMove { ty, at, goal, post } => {
                let mut v = vec![ty, at.0];
                v.extend(encode_post(&goal));
                v.extend(encode_post(&post));
                EncodedAction::new(ORDER_TAG_RECON_MOVE, encode_i64s(&v))
            }
            Order::Attack { ty, goal } => {
                let mut v = vec![ty];
                v.extend(encode_contact(&goal));
                EncodedAction::new(ORDER_TAG_ATTACK, encode_i64s(&v))
            }
            Order::Advance { ty, goal } => {
                let mut v = vec![ty];
                v.extend(encode_contact(&goal));
                EncodedAction::new(ORDER_TAG_ADVANCE, encode_i64s(&v))
            }
            Order::Engage { ty, at, victim } => {
                let mut v = vec![ty, at.0];
                v.extend(encode_victim(&victim));
                EncodedAction::new(ORDER_TAG_ENGAGE, encode_i64s(&v))
            }
            Order::CombatMove { ty, at, victim, post, style } => {
                let mut v = vec![ty, at.0];
                v.extend(encode_victim(&victim));
                v.extend(encode_post(&post));
                v.extend(encode_maneuver(style));
                EncodedAction::new(ORDER_TAG_COMBAT_MOVE, encode_i64s(&v))
            }
            Order::CrateMove { ty, at, cell } => EncodedAction::new(ORDER_TAG_CRATE_MOVE,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::CrateStop { ty, at, cell } => EncodedAction::new(ORDER_TAG_CRATE_STOP,
                encode_i64s(&[ty, at.0, cell.0])),
            Order::EvadeGround { ty, at, source, post } => {
                let mut v = vec![ty, at.0];
                v.extend(encode_contact(&source));
                v.extend(encode_post(&post));
                EncodedAction::new(ORDER_TAG_EVADE_GROUND, encode_i64s(&v))
            }
            Order::InfantryPose { q } => {
                let mut v = vec![q.tick as i64];
                v.extend(encode_actor(q.actor));
                v.push(q.ty);
                v.extend(encode_post(&q.at));
                v.push(bool_i64(q.before));
                match q.target {
                    Some(target) => {
                        v.push(1);
                        v.extend(encode_victim(&target));
                    }
                    None => v.extend([0; 9]),
                }
                EncodedAction::new(ORDER_TAG_INFANTRY_POSE, encode_i64s(&v))
            }
            Order::Mobility { ty, at, action } => {
                let mut v = vec![ty, at.0];
                v.extend(encode_mobility_action(&action));
                EncodedAction::new(ORDER_TAG_MOBILITY, encode_i64s(&v))
            }
            Order::Specialist { who, at,
                action: specialist::Action::GroupBoard { q } } => {
                let mut v = encode_identity(&who);
                v.push(at.0);
                v.extend(encode_group_quote(&q)?);
                EncodedAction::new(ORDER_TAG_SPECIALIST_GROUP_BOARD, encode_i64s(&v))
            }
            Order::Specialist { who, at,
                action: specialist::Action::GroupUnload { q } } => {
                let mut v = encode_identity(&who);
                v.push(at.0);
                v.extend(encode_group_quote(&q)?);
                EncodedAction::new(ORDER_TAG_SPECIALIST_GROUP_UNLOAD, encode_i64s(&v))
            }
            Order::Specialist { who, at, action } => {
                let act = encode_specialist_action(&action)?;
                let mut v = encode_identity(&who);
                v.push(at.0);
                v.extend(act);
                EncodedAction::new(ORDER_TAG_SPECIALIST, encode_i64s(&v))
            }
            Order::Asset { a } => {
                let v = encode_asset_order(&a);
                EncodedAction::new(ORDER_TAG_ASSET, encode_i64s(&v))
            }
            Order::Hospital { q } => {
                let v = encode_hospital_quote(&q);
                EncodedAction::new(ORDER_TAG_HOSPITAL, encode_i64s(&v))
            }
            Order::HospitalApproach { a } => {
                let mut v = encode_hospital_quote(&a.q);
                v.extend(encode_post(&a.start));
                EncodedAction::new(ORDER_TAG_HOSPITAL_APPROACH, encode_i64s(&v))
            }
            Order::RepairVehicle { q } => {
                let mut v = vec![q.tick as i64];
                v.extend(encode_identity(&q.patient));
                v.extend(encode_post(&q.from));
                v.extend([q.hp, q.strength]);
                v.extend(encode_identity(&q.depot));
                v.extend(encode_post(&q.location));
                v.push(q.reserve);
                match q.backup {
                    Some(id) => {
                        v.push(1);
                        v.extend(encode_identity(&id));
                    }
                    None => v.extend([0; 5]),
                }
                EncodedAction::new(ORDER_TAG_REPAIR_VEHICLE, encode_i64s(&v))
            }
            // Final lossless closure for Regroup/RegionalSupport/Ability/Expansion
            // (tags 40..=43; GroupBoard/GroupUnload use 44/45 above): every field, nested
            // Post/Goal/Quote, Option and enum is encoded; live Host/authority/
            // rule validity is still checked on recovery/execution.
            Order::Regroup { q } => EncodedAction::new(ORDER_TAG_REGROUP,
                encode_i64s(&encode_regroup(&q))),
            Order::RegionalSupport { s } => EncodedAction::new(ORDER_TAG_REGIONAL_SUPPORT,
                encode_i64s(&encode_theater_support(&s))),
            Order::Ability { q } => EncodedAction::new(ORDER_TAG_ABILITY,
                encode_i64s(&encode_ability_quote(&q))),
            Order::Expansion { a } => EncodedAction::new(ORDER_TAG_EXPANSION,
                encode_i64s(&encode_expansion_action(&a))),
            Order::ManualMove { ty, at, cell } => EncodedAction::new(ORDER_TAG_MANUAL_MOVE,
                encode_i64s(&[ty, at.0, cell.0])),
        };
        if encoded.payload.len() > MAX_ENCODED_ACTION_BYTES {
            return Err(RecoveryError::ActionTooLarge(encoded.payload.len()));
        }
        Ok(encoded)
    }
    fn decode(&self, encoded: &EncodedAction) -> Result<Order, RecoveryError> {
        if encoded.payload.len() > MAX_ENCODED_ACTION_BYTES {
            return Err(RecoveryError::ActionTooLarge(encoded.payload.len()));
        }
        let payload = &encoded.payload;
        match encoded.tag {
            ORDER_TAG_DEPLOY => {
                let v = decode_fixed_i64s(payload, 3, "deploy value")?;
                Ok(Order::Deploy { from: v[0], into: v[1], at: CellKey(v[2]) })
            }
            ORDER_TAG_QUEUE => {
                let v = decode_fixed_i64s(payload, 1, "queue type")?;
                Ok(Order::Queue(v[0]))
            }
            ORDER_TAG_QUEUE_DEFENSE => {
                let v = decode_fixed_i64s(payload, 1, "queue defense type")?;
                Ok(Order::QueueDefense(v[0]))
            }
            ORDER_TAG_PLACE_DEFENSE => {
                let v = decode_fixed_i64s(payload, 2, "place defense value")?;
                Ok(Order::PlaceDefense(v[0], CellKey(v[1])))
            }
            ORDER_TAG_TRAIN => {
                let (ty, product) = decode_train_collect(payload, "train type")?;
                Ok(Order::Train(ty, product))
            }
            ORDER_TAG_COLLECT => {
                let (ty, product) = decode_train_collect(payload, "collect type")?;
                Ok(Order::Collect(ty, product))
            }
            ORDER_TAG_RECOVER_HARVEST => {
                let v = decode_fixed_i64s(payload, 3, "recover harvest value")?;
                Ok(Order::RecoverHarvest { ty: v[0], at: CellKey(v[1]), cell: CellKey(v[2]) })
            }
            ORDER_TAG_HARVEST => {
                let v = decode_fixed_i64s(payload, 2, "harvest value")?;
                Ok(Order::Harvest { ty: v[0], cell: CellKey(v[1]) })
            }
            ORDER_TAG_PLACE => {
                let v = decode_fixed_i64s(payload, 2, "place value")?;
                Ok(Order::Place(v[0], CellKey(v[1])))
            }
            ORDER_TAG_SCOUT => {
                let v = decode_fixed_i64s(payload, 2, "scout value")?;
                Ok(Order::Scout { ty: v[0], cell: CellKey(v[1]) })
            }
            // Round18 append-only local actions (tags 11..=22).
            ORDER_TAG_GRIND => {
                let v = decode_raw_i64s(payload, "grind")?;
                expect_fields(&v, 3, "grind")?;
                Ok(Order::Grind {
                    ty: positive_i64(v[0], "grind ty")?,
                    at: CellKey(positive_i64(v[1], "grind at")?),
                    target: positive_i64(v[2], "grind target")?,
                })
            }
            ORDER_TAG_NEUTRAL_CONTROL => {
                let v = decode_raw_i64s(payload, "neutral control")?;
                expect_fields(&v, 3, "neutral control")?;
                Ok(Order::NeutralControl {
                    ty: positive_i64(v[0], "neutral ty")?,
                    at: CellKey(positive_i64(v[1], "neutral at")?),
                    target: positive_i64(v[2], "neutral target")?,
                })
            }
            ORDER_TAG_BUNKER => {
                let v = decode_raw_i64s(payload, "bunker")?;
                expect_fields(&v, 4, "bunker")?;
                Ok(Order::Bunker {
                    ty: positive_i64(v[0], "bunker ty")?,
                    at: CellKey(positive_i64(v[1], "bunker at")?),
                    site: positive_i64(v[2], "bunker site")?,
                    exit: bool_value(v[3], "bunker exit")?,
                })
            }
            ORDER_TAG_FORCE_ATTACK_CELL => {
                let v = decode_raw_i64s(payload, "force attack cell")?;
                expect_fields(&v, 3, "force attack cell")?;
                Ok(Order::ForceAttackCell {
                    ty: positive_i64(v[0], "force attack ty")?,
                    at: CellKey(positive_i64(v[1], "force attack at")?),
                    cell: CellKey(positive_i64(v[2], "force attack cell")?),
                })
            }
            ORDER_TAG_FORTIFICATION_MOVE => {
                let v = decode_raw_i64s(payload, "fortification move")?;
                expect_fields(&v, 3, "fortification move")?;
                Ok(Order::FortificationMove {
                    ty: positive_i64(v[0], "fortification ty")?,
                    at: CellKey(positive_i64(v[1], "fortification at")?),
                    cell: CellKey(positive_i64(v[2], "fortification cell")?),
                })
            }
            ORDER_TAG_MUSTER_MOVE => {
                let v = decode_raw_i64s(payload, "muster move")?;
                expect_fields(&v, 3, "muster move")?;
                Ok(Order::MusterMove {
                    ty: positive_i64(v[0], "muster ty")?,
                    at: CellKey(positive_i64(v[1], "muster at")?),
                    cell: CellKey(positive_i64(v[2], "muster cell")?),
                })
            }
            ORDER_TAG_WITHDRAWAL_MOVE => {
                let v = decode_raw_i64s(payload, "withdrawal move")?;
                expect_fields(&v, 3, "withdrawal move")?;
                Ok(Order::WithdrawalMove {
                    ty: positive_i64(v[0], "withdrawal ty")?,
                    at: CellKey(positive_i64(v[1], "withdrawal at")?),
                    cell: CellKey(positive_i64(v[2], "withdrawal cell")?),
                })
            }
            ORDER_TAG_WITHDRAWAL_STOP => {
                let v = decode_raw_i64s(payload, "withdrawal stop")?;
                expect_fields(&v, 2, "withdrawal stop")?;
                Ok(Order::WithdrawalStop {
                    ty: positive_i64(v[0], "withdrawal stop ty")?,
                    at: CellKey(positive_i64(v[1], "withdrawal stop at")?),
                })
            }
            ORDER_TAG_PROTECTED_STRIKE => {
                let v = decode_raw_i64s(payload, "protected strike")?;
                expect_fields(&v, 3, "protected strike")?;
                Ok(Order::ProtectedStrike {
                    ty: positive_i64(v[0], "protected strike ty")?,
                    at: CellKey(positive_i64(v[1], "protected strike at")?),
                    target: positive_i64(v[2], "protected strike target")?,
                })
            }
            ORDER_TAG_PACK_YARD => {
                let v = decode_raw_i64s(payload, "pack yard")?;
                expect_fields(&v, 2, "pack yard")?;
                Ok(Order::PackYard {
                    ty: positive_i64(v[0], "pack yard ty")?,
                    at: CellKey(positive_i64(v[1], "pack yard at")?),
                })
            }
            ORDER_TAG_TOGGLE_PRIMARY_FACTORY => {
                let v = decode_raw_i64s(payload, "toggle primary factory")?;
                expect_fields(&v, 2, "toggle primary factory")?;
                Ok(Order::TogglePrimaryFactory {
                    ty: positive_i64(v[0], "toggle ty")?,
                    at: CellKey(positive_i64(v[1], "toggle at")?),
                })
            }
            ORDER_TAG_PLANT_C4 => {
                let v = decode_raw_i64s(payload, "plant c4")?;
                expect_fields(&v, 3, "plant c4")?;
                Ok(Order::PlantC4 {
                    ty: positive_i64(v[0], "plant c4 ty")?,
                    at: CellKey(positive_i64(v[1], "plant c4 at")?),
                    target: positive_i64(v[2], "plant c4 target")?,
                })
            }
            // Production old orders (tags 23..=39).
            ORDER_TAG_GUARD_GROUND => {
                let v = decode_raw_i64s(payload, "guard ground")?;
                expect_fields(&v, 5, "guard ground")?;
                Ok(Order::GuardGround {
                    ty: positive_i64(v[0], "guard ty")?,
                    at: CellKey(positive_i64(v[1], "guard at")?),
                    before: intent_from_tag(v[2], "guard intent")?,
                    target: nonneg_i64(v[3], "guard target")?,
                    destination: nonneg_i64(v[4], "guard destination")?,
                })
            }
            ORDER_TAG_FALL_BACK => {
                let v = decode_raw_i64s(payload, "fall back")?;
                expect_fields(&v, 4, "fall back")?;
                Ok(Order::FallBack {
                    ty: positive_i64(v[0], "fallback ty")?,
                    post: decode_post(&v, 1, "fallback post")?,
                })
            }
            ORDER_TAG_RECON_MOVE => {
                let v = decode_raw_i64s(payload, "recon move")?;
                expect_fields(&v, 8, "recon move")?;
                Ok(Order::ReconMove {
                    ty: positive_i64(v[0], "recon ty")?,
                    at: CellKey(positive_i64(v[1], "recon at")?),
                    goal: decode_post(&v, 2, "recon goal")?,
                    post: decode_post(&v, 5, "recon post")?,
                })
            }
            ORDER_TAG_ATTACK => {
                let v = decode_raw_i64s(payload, "attack")?;
                expect_fields(&v, 8, "attack")?;
                Ok(Order::Attack {
                    ty: positive_i64(v[0], "attack ty")?,
                    goal: decode_contact(&v, 1, "attack goal")?,
                })
            }
            ORDER_TAG_ADVANCE => {
                let v = decode_raw_i64s(payload, "advance")?;
                expect_fields(&v, 8, "advance")?;
                Ok(Order::Advance {
                    ty: positive_i64(v[0], "advance ty")?,
                    goal: decode_contact(&v, 1, "advance goal")?,
                })
            }
            ORDER_TAG_ENGAGE => {
                let v = decode_raw_i64s(payload, "engage")?;
                expect_fields(&v, 10, "engage")?;
                Ok(Order::Engage {
                    ty: positive_i64(v[0], "engage ty")?,
                    at: CellKey(positive_i64(v[1], "engage at")?),
                    victim: decode_victim(&v, 2, "engage victim")?,
                })
            }
            ORDER_TAG_COMBAT_MOVE => {
                let v = decode_raw_i64s(payload, "combat move")?;
                expect_fields(&v, 20, "combat move")?;
                Ok(Order::CombatMove {
                    ty: positive_i64(v[0], "combat move ty")?,
                    at: CellKey(positive_i64(v[1], "combat move at")?),
                    victim: decode_victim(&v, 2, "combat move victim")?,
                    post: decode_post(&v, 10, "combat move post")?,
                    style: decode_maneuver(&v, 13, "combat move style")?,
                })
            }
            ORDER_TAG_CRATE_MOVE => {
                let v = decode_raw_i64s(payload, "crate move")?;
                expect_fields(&v, 3, "crate move")?;
                Ok(Order::CrateMove {
                    ty: positive_i64(v[0], "crate move ty")?,
                    at: CellKey(positive_i64(v[1], "crate move at")?),
                    cell: CellKey(positive_i64(v[2], "crate move cell")?),
                })
            }
            ORDER_TAG_CRATE_STOP => {
                let v = decode_raw_i64s(payload, "crate stop")?;
                expect_fields(&v, 3, "crate stop")?;
                Ok(Order::CrateStop {
                    ty: positive_i64(v[0], "crate stop ty")?,
                    at: CellKey(positive_i64(v[1], "crate stop at")?),
                    cell: CellKey(positive_i64(v[2], "crate stop cell")?),
                })
            }
            ORDER_TAG_EVADE_GROUND => {
                let v = decode_raw_i64s(payload, "evade ground")?;
                expect_fields(&v, 12, "evade ground")?;
                Ok(Order::EvadeGround {
                    ty: positive_i64(v[0], "evade ty")?,
                    at: CellKey(positive_i64(v[1], "evade at")?),
                    source: decode_contact(&v, 2, "evade source")?,
                    post: decode_post(&v, 9, "evade post")?,
                })
            }
            ORDER_TAG_INFANTRY_POSE => {
                let v = decode_raw_i64s(payload, "infantry pose")?;
                expect_fields(&v, 18, "infantry pose")?;
                let target = if bool_value(v[9], "infantry pose target")? {
                    Some(decode_victim(&v, 10, "infantry pose victim")?)
                } else {
                    if v[10..18].iter().any(|x| *x != 0) {
                        return Err(RecoveryError::InvalidActionPayload("infantry pose target"));
                    }
                    None
                };
                Ok(Order::InfantryPose { q: ground_ops::PoseQuote {
                    tick: u64_value(v[0], "infantry pose tick")?,
                    actor: decode_actor(&v, 1, "infantry pose actor")?,
                    ty: positive_i64(v[4], "infantry pose ty")?,
                    at: decode_post(&v, 5, "infantry pose at")?,
                    before: bool_value(v[8], "infantry pose before")?,
                    target,
                } })
            }
            ORDER_TAG_MOBILITY => {
                let v = decode_raw_i64s(payload, "mobility")?;
                if v.len() < 3 {
                    return Err(RecoveryError::InvalidActionPayload("truncated payload"));
                }
                Ok(Order::Mobility {
                    ty: positive_i64(v[0], "mobility ty")?,
                    at: CellKey(positive_i64(v[1], "mobility at")?),
                    action: decode_mobility_action(&v[2..], "mobility action")?,
                })
            }
            ORDER_TAG_SPECIALIST => {
                let v = decode_raw_i64s(payload, "specialist")?;
                if v.len() < 6 {
                    return Err(RecoveryError::InvalidActionPayload("truncated payload"));
                }
                Ok(Order::Specialist {
                    who: decode_identity(&v, 0, "specialist who")?,
                    at: CellKey(positive_i64(v[4], "specialist at")?),
                    action: decode_specialist_action(&v[5..], "specialist action")?,
                })
            }
            ORDER_TAG_ASSET => {
                let v = decode_raw_i64s(payload, "asset")?;
                Ok(Order::Asset { a: decode_asset_order(&v, "asset order")? })
            }
            ORDER_TAG_HOSPITAL => {
                let v = decode_raw_i64s(payload, "hospital")?;
                expect_fields(&v, 17, "hospital")?;
                Ok(Order::Hospital { q: decode_hospital_quote(&v, 0, "hospital quote")? })
            }
            ORDER_TAG_HOSPITAL_APPROACH => {
                let v = decode_raw_i64s(payload, "hospital approach")?;
                expect_fields(&v, 20, "hospital approach")?;
                Ok(Order::HospitalApproach { a: hospital::Approach {
                    q: decode_hospital_quote(&v, 0, "hospital approach quote")?,
                    start: decode_post(&v, 17, "hospital approach start")?,
                } })
            }
            ORDER_TAG_REPAIR_VEHICLE => {
                let v = decode_raw_i64s(payload, "repair vehicle")?;
                expect_fields(&v, 23, "repair vehicle")?;
                Ok(Order::RepairVehicle {
                    q: decode_repair_quote(&v, 0, "repair vehicle quote")?,
                })
            }
            ORDER_TAG_REGROUP => {
                let v = decode_raw_i64s(payload, "regroup")?;
                Ok(Order::Regroup { q: decode_regroup(&v, "regroup")? })
            }
            ORDER_TAG_REGIONAL_SUPPORT => {
                let v = decode_raw_i64s(payload, "regional support")?;
                Ok(Order::RegionalSupport {
                    s: decode_theater_support(&v, "regional support")?,
                })
            }
            ORDER_TAG_ABILITY => {
                let v = decode_raw_i64s(payload, "ability")?;
                Ok(Order::Ability { q: decode_ability_quote(&v, "ability")? })
            }
            ORDER_TAG_EXPANSION => {
                let v = decode_raw_i64s(payload, "expansion")?;
                Ok(Order::Expansion { a: decode_expansion_action(&v, "expansion")? })
            }
            ORDER_TAG_SPECIALIST_GROUP_BOARD | ORDER_TAG_SPECIALIST_GROUP_UNLOAD => {
                let v = decode_raw_i64s(payload, "specialist group")?;
                if v.len() < 5 {
                    return Err(RecoveryError::InvalidActionPayload("truncated payload"));
                }
                let who = decode_identity(&v, 0, "specialist group who")?;
                let at = CellKey(positive_i64(v[4], "specialist group at")?);
                let (q, end) = decode_group_quote(&v, 5, "specialist group quote")?;
                if end != v.len() {
                    return Err(RecoveryError::InvalidActionPayload(
                        if end < v.len() { "trailing payload" } else { "truncated payload" },
                    ));
                }
                let action = if encoded.tag == ORDER_TAG_SPECIALIST_GROUP_BOARD {
                    specialist::Action::GroupBoard { q }
                } else {
                    specialist::Action::GroupUnload { q }
                };
                Ok(Order::Specialist { who, at, action })
            }
            ORDER_TAG_MANUAL_MOVE => {
                let v = decode_raw_i64s(payload, "manual move")?;
                expect_fields(&v, 3, "manual move")?;
                Ok(Order::ManualMove {
                    ty: positive_i64(v[0], "manual move ty")?,
                    at: CellKey(positive_i64(v[1], "manual move at")?),
                    cell: CellKey(positive_i64(v[2], "manual move cell")?),
                })
            }
            other => Err(RecoveryError::UnknownActionTag(other)),
        }
    }
}

/// Host/Bot persistence bridge value: canonical recovery package bytes plus
/// the exact origin/header metadata that must be persisted alongside them.
/// The adapter owns storage/atomicity; Core never reads hidden world state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoverySnapshot {
    pub schema: u16,
    pub session: u64,
    pub grant: u64,
    pub epoch: u64,
    pub namespace: u32,
    pub started: Tick,
    pub now: Tick,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredRecoveryObligation {
    pub kind: ObligationKind,
    pub actor: ActorId,
    pub task_id: crate::core::TaskId,
    pub revision: u64,
    pub attempt_id: u64,
    pub ticket: Option<NativeTicket>,
    pub action: Order,
    pub scope: Option<CommandScope>,
    /// Preserved L2 TaskSpec claims (read-only metadata; no task/lease revival).
    pub claims: Vec<Resource>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedRecoveryObligation {
    pub actor: ActorId,
    pub task_id: crate::core::TaskId,
    pub attempt_id: u64,
    pub reason: &'static str,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Every validated obligation is restored either as Active Gateway pending
    /// or same-origin Detached history; refused is empty on Ok (all-or-nothing).
    pub restored: Vec<RestoredRecoveryObligation>,
    pub refused: Vec<RefusedRecoveryObligation>,
    pub total_reserve: i64,
    pub total_debt: i64,
}

fn map_restore_error(error: RecoveryAttemptError) -> RecoveryError {
    match error {
        RecoveryAttemptError::ActorPending => RecoveryError::ImportConflict("actor already pending"),
        RecoveryAttemptError::ScopePending => RecoveryError::ImportConflict("scope already pending"),
        RecoveryAttemptError::DuplicateAttemptId(id) => RecoveryError::DuplicateAttempt(id),
        RecoveryAttemptError::DuplicateTicket(ticket) => RecoveryError::DuplicateTicket(ticket),
        RecoveryAttemptError::InvalidAttempt => RecoveryError::InvalidAttemptId,
    }
}
fn attach_accounting(obligations: &mut [RecoveryObligation], reserve: i64, debt: i64,
    mut facts: Vec<FactKey>) -> Result<(), RecoveryError>
{
    if reserve < 0 { return Err(RecoveryError::ReserveOutOfRange); }
    if debt < 0 { return Err(RecoveryError::DebtOutOfRange); }
    if obligations.is_empty() {
        if reserve != 0 || debt != 0 || !facts.is_empty() {
            return Err(RecoveryError::UnrepresentableObligation(
                "reserve/debt/facts without an obligation to carry them"));
        }
        return Ok(());
    }
    let mut remaining = reserve;
    for obligation in obligations.iter_mut() {
        let take = remaining.min(MAX_OBLIGATION_AMOUNT);
        obligation.reserve = take;
        remaining -= take;
    }
    if remaining != 0 {
        return Err(RecoveryError::UnrepresentableObligation(
            "reserve exceeds per-obligation recovery bound"));
    }
    let mut remaining = debt;
    for obligation in obligations.iter_mut() {
        let take = remaining.min(MAX_OBLIGATION_AMOUNT);
        obligation.debt = take;
        remaining -= take;
    }
    if remaining != 0 {
        return Err(RecoveryError::UnrepresentableObligation(
            "debt exceeds per-obligation recovery bound"));
    }
    if !facts.is_empty() {
        facts.sort();
        facts.dedup();
        let chunks: Vec<&[FactKey]> = facts.chunks(MAX_FACTS_PER_OBLIGATION).collect();
        if chunks.len() > obligations.len() {
            return Err(RecoveryError::UnrepresentableObligation(
                "too many facts for the obligation count"));
        }
        for (obligation, chunk) in obligations.iter_mut().zip(chunks) {
            obligation.facts = chunk.to_vec();
        }
    }
    Ok(())
}

impl Runtime {
    /// Export a canonical portable recovery package for the current Runtime
    /// context. Only Active current-origin pending obligations and same-origin
    /// detached obligations whose attempt epoch/namespace/session/grant match
    /// are included; foreign history stays isolated and is not mixed in.
    /// Unsupported Order variants or unrepresentable reserve/debt/facts/claims
    /// reject the entire export with a typed error (no partial package).
    /// Schema v2 includes lossless TaskSpec claims from L2 or restored metadata.
    pub fn export_recovery(&self, now: Tick) -> Result<Vec<u8>, RecoveryError> {
        if now < self.started { return Err(RecoveryError::InvalidTimestamp); }
        let namespace = self.l2.namespace();
        let header = RecoveryHeader { schema: RECOVERY_SCHEMA_VERSION, session: self.session,
            grant: self.grant, epoch: self.grant, namespace, started: self.started, now };
        let current_origin = GatewayOrigin { session: self.session, grant: self.grant,
            started: self.started, namespace };
        let fallback_deadline = now.checked_add(RECOVERY_DETACHED_WINDOW)
            .filter(|deadline| *deadline <= MAX_TICKS)
            .ok_or(RecoveryError::FieldOutOfRange("deadline"))?;
        let codec = RuntimeOrderCodec;

        let mut active_views = self.gateway.recovery_attempts();
        active_views.sort_by_key(|view| (view.actor, view.attempt_id));
        let mut active = Vec::with_capacity(active_views.len());
        for view in active_views {
            if view.epoch != header.epoch {
                return Err(RecoveryError::EpochMismatch { expected: header.epoch,
                    found: view.epoch });
            }
            let action = codec.encode(&view.action)?;
            let (deadline, no_progress_limit) = self.l2.task(view.task)
                .map(|task| (task.spec.deadline, task.spec.no_progress_limit))
                .unwrap_or((fallback_deadline, RECOVERY_DETACHED_NO_PROGRESS));
            let claims = self.l2.task(view.task)
                .map(|task| task.spec.claims.clone())
                .or_else(|| self.recovered_claims.get(&(view.task, view.attempt_id)).cloned())
                .unwrap_or_default();
            active.push(RecoveryObligation { kind: ObligationKind::Active,
                task_id: view.task, revision: view.revision, actor: view.actor,
                domain: view.domain, action, scope: view.scope, ticket: view.ticket,
                attempt_id: view.attempt_id, epoch: view.epoch, deadline,
                no_progress_limit, reserve: 0, debt: 0, facts: Vec::new(), claims,
                origin: current_origin, origin_ts: view.tick });
        }
        let (_, active_debt, active_facts) = self.recovered.recovery_accounting();
        if active_debt < 0 { return Err(RecoveryError::DebtOutOfRange); }
        let committed = self.committed();
        if committed < active_debt {
            return Err(RecoveryError::UnrepresentableObligation(
                "committed reserve is below imported debt"));
        }
        let active_reserve = committed.saturating_sub(active_debt);
        attach_accounting(&mut active, active_reserve, active_debt, active_facts)?;

        let mut detached = Vec::new();
        for record in &self.detached {
            for batch in record.recovery_batches(self.session, self.grant, header.epoch, namespace) {
                let DetachedRecoveryBatch { origin, attempts, claims, reserved, debt, facts } = batch;
                if attempts.is_empty() {
                    if reserved != 0 || debt != 0 || !facts.is_empty() {
                        return Err(RecoveryError::UnrepresentableObligation(
                            "detached reserve/debt/facts without matching obligation"));
                    }
                    continue;
                }
                let debt = debt.max(0);
                let Some(reserve) = reserved.checked_sub(debt) else {
                    return Err(RecoveryError::UnrepresentableObligation(
                        "detached debt exceeds reserved accounting"));
                };
                if reserve < 0 { return Err(RecoveryError::ReserveOutOfRange); }
                let mut batch_obligations = Vec::with_capacity(attempts.len());
                for view in attempts {
                    if view.epoch != header.epoch { continue; }
                    let action = codec.encode(&view.action)?;
                    let obligation_claims = claims.get(&view.task).cloned().unwrap_or_default();
                    batch_obligations.push(RecoveryObligation { kind: ObligationKind::Detached,
                        task_id: view.task, revision: view.revision, actor: view.actor,
                        domain: view.domain, action, scope: view.scope, ticket: view.ticket,
                        attempt_id: view.attempt_id, epoch: view.epoch,
                        deadline: fallback_deadline,
                        no_progress_limit: RECOVERY_DETACHED_NO_PROGRESS, reserve: 0,
                        debt: 0, facts: Vec::new(), claims: obligation_claims, origin,
                        origin_ts: view.tick });
                }
                if batch_obligations.is_empty() {
                    if reserve != 0 || debt != 0 || !facts.is_empty() {
                        return Err(RecoveryError::UnrepresentableObligation(
                            "detached accounting has no matching-epoch obligation"));
                    }
                    continue;
                }
                attach_accounting(&mut batch_obligations, reserve, debt, facts)?;
                detached.extend(batch_obligations);
            }
        }
        let mut obligations = active;
        obligations.extend(detached);
        RecoveryPackage::new(header, obligations).encode()
    }

    /// Host/Bot minimal persistence bridge: pure read producing the canonical
    /// package bytes plus exact origin metadata in one bounded value.
    pub fn save_recovery_snapshot(&self, now: Tick) -> Result<RecoverySnapshot, RecoveryError> {
        let bytes = self.export_recovery(now)?;
        Ok(RecoverySnapshot {
            schema: RECOVERY_SCHEMA_VERSION,
            session: self.session,
            grant: self.grant,
            epoch: self.grant,
            namespace: self.l2.namespace(),
            started: self.started,
            now,
            bytes,
        })
    }
    /// Host/Bot minimal restore bridge: verify stored metadata against the
    /// embedded canonical header, then run import_recovery on a fresh Runtime
    /// with its live authority book bound. Legacy schema v1 snapshots remain
    /// accepted (claims empty); no replay/task revival is performed.
    pub fn load_recovery_snapshot(&mut self, snapshot: &RecoverySnapshot, now: Tick,
        max_age: Tick, actor_generation_ok: &dyn Fn(&ActorId) -> bool)
        -> Result<RecoveryReport, RecoveryError>
    {
        let package = RecoveryPackage::decode(&snapshot.bytes)?;
        let header = &package.header;
        if header.schema != snapshot.schema
            || header.session != snapshot.session
            || header.grant != snapshot.grant
            || header.epoch != snapshot.epoch
            || header.namespace != snapshot.namespace
            || header.started != snapshot.started
            || header.now != snapshot.now
        {
            return Err(RecoveryError::OriginMismatch);
        }
        self.import_recovery(&snapshot.bytes, now, max_age, actor_generation_ok)
    }

    /// Import a canonical recovery package into a fresh Runtime. Decode and
    /// all validation (schema/session/grant/epoch/time/actor generation/
    /// uniqueness/bounds), action decode, live authority book check, origin/
    /// namespace/start match and conflict checks happen before any mutation.
    /// On Ok active obligations become Gateway pending attempts (exact old
    /// ticket/attempt identity, Sent/unconfirmed), detached obligations become
    /// same-origin detached archive records, reserve/debt/facts are carried in
    /// the imported ledger accounting, no new command is submitted, and no
    /// success is reported. Restored claims are preserved in the report,
    /// recovered_claims metadata and detached records for owner revalidation /
    /// lossless re-export, but never reacquired as L2 leases or task revival;
    /// legacy schema v1 packages decode with empty claims. Any error leaves the
    /// Runtime unchanged.
    pub fn import_recovery(&mut self, bytes: &[u8], now: Tick, max_age: Tick,
        actor_generation_ok: &dyn Fn(&ActorId) -> bool) -> Result<RecoveryReport, RecoveryError>
    {
        let context = RestoreContext { current_session: self.session, grant: self.grant,
            epoch: self.grant, now, min_schema: RECOVERY_LEGACY_SCHEMA_VERSION, max_age,
            actor_generation_ok };
        let validated = restore_from_bytes(bytes, &context)?;
        // Pure action decode/validation happens before live checks or any
        // mutation; a malformed command rejects the whole package.
        let codec = RuntimeOrderCodec;
        let decoded_actions: Vec<Order> = validated.obligations.iter()
            .map(|obligation| codec.decode(&obligation.action))
            .collect::<Result<Vec<_>, _>>()?;
        if now < self.started { return Err(RecoveryError::InvalidTimestamp); }
        if self.started != validated.header.started
            || self.session != validated.header.session
            || self.grant != validated.header.grant
        {
            return Err(RecoveryError::OriginMismatch);
        }
        if self.l2.namespace() != validated.header.namespace {
            return Err(RecoveryError::NamespaceMismatch { expected: self.l2.namespace(),
                found: validated.header.namespace });
        }
        let fresh = self.last.is_none() && !self.gateway.has_attempts()
            && self.l2.task_ids().is_empty() && self.detached.is_empty()
            && self.recovered_claims.is_empty()
            && self.job.is_none() && self.defense_job.is_none()
            && self.service.reserved() == 0 && self.recovered.reserved(None) == 0
            && self.ability.reserved() == 0 && self.terminal.is_none();
        if !fresh { return Err(RecoveryError::ImportRuntimeNotEmpty); }
        let Some(book_rc) = self.authority_book.as_ref() else {
            return Err(RecoveryError::ImportAuthorityUnavailable);
        };
        {
            let book = book_rc.borrow();
            for obligation in &validated.obligations {
                if book.admit(obligation.actor, obligation.domain, obligation.epoch).is_err() {
                    return Err(RecoveryError::ImportAuthorityDenied(obligation.actor));
                }
                if obligation.kind == ObligationKind::Active {
                    let current = GatewayOrigin { session: self.session, grant: self.grant,
                        started: self.started, namespace: self.l2.namespace() };
                    if obligation.origin != current {
                        return Err(RecoveryError::OriginMismatch);
                    }
                } else if obligation.origin.started > self.started {
                    return Err(RecoveryError::OriginMismatch);
                }
            }
        }

        let current_origin = GatewayOrigin { session: self.session, grant: self.grant,
            started: self.started, namespace: self.l2.namespace() };
        let mut active_gateway = Gateway::new(1);
        active_gateway.set_origin(current_origin);
        let mut detached_plan: Vec<SuspendedProduction> = Vec::new();
        let mut restored = Vec::with_capacity(validated.obligations.len());
        let mut task_ids = Vec::with_capacity(validated.obligations.len());
        let mut imported_claims: std::collections::BTreeMap<(crate::core::TaskId, u64), Vec<Resource>> =
            std::collections::BTreeMap::new();
        let mut active_count = 0usize;
        let mut active_reserve: i64 = 0;
        let mut active_debt: i64 = 0;
        let mut active_facts: Vec<FactKey> = Vec::new();

        for (index, obligation) in validated.obligations.iter().enumerate() {
            let action = decoded_actions[index];
            let view = RecoveryAttemptView { actor: obligation.actor,
                attempt_id: obligation.attempt_id, task: obligation.task_id,
                revision: obligation.revision, domain: obligation.domain, action,
                scope: obligation.scope, ticket: obligation.ticket, epoch: obligation.epoch,
                tick: obligation.origin_ts, state: AttemptState::Sent };
            match obligation.kind {
                ObligationKind::Active => {
                    active_gateway.restore_recovery_attempt(view).map_err(map_restore_error)?;
                    active_count = active_count.saturating_add(1);
                    active_reserve = active_reserve.checked_add(obligation.reserve)
                        .ok_or(RecoveryError::TotalBudgetExceeded)?;
                    active_debt = active_debt.checked_add(obligation.debt)
                        .ok_or(RecoveryError::TotalBudgetExceeded)?;
                    active_facts.extend(obligation.facts.iter().copied());
                }
                ObligationKind::Detached => {
                    let mut gateway = Gateway::new(1);
                    gateway.set_origin(obligation.origin);
                    gateway.restore_recovery_attempt(view).map_err(map_restore_error)?;
                    let mut record = SuspendedProduction::from_recovery_gateway(gateway);
                    record.absorb_recovery_accounting(obligation.reserve, obligation.debt,
                        obligation.facts.clone());
                    record.absorb_task_claims(obligation.task_id, obligation.claims.clone());
                    detached_plan.push(record);
                }
            }
            if !obligation.claims.is_empty() {
                imported_claims.insert((obligation.task_id, obligation.attempt_id),
                    obligation.claims.clone());
            }
            task_ids.push(obligation.task_id);
            restored.push(RestoredRecoveryObligation { kind: obligation.kind,
                actor: obligation.actor, task_id: obligation.task_id,
                revision: obligation.revision, attempt_id: obligation.attempt_id,
                ticket: obligation.ticket, action, scope: obligation.scope,
                claims: obligation.claims.clone() });
        }
        if self.detached.len().saturating_add(detached_plan.len())
            > super::MAX_DETACHED_RECORDS
        {
            return Err(RecoveryError::ImportConflict("detached archive capacity"));
        }
        active_facts.sort();
        active_facts.dedup();
        let total_reserve = validated.obligations.iter()
            .fold(0i64, |total, obligation| total.saturating_add(obligation.reserve));
        let total_debt = validated.obligations.iter()
            .fold(0i64, |total, obligation| total.saturating_add(obligation.debt));

        // Infallible commit: every fallible validation/construction finished.
        self.gateway = active_gateway;
        self.l2.reserve_task_ids(task_ids);
        self.detached.extend(detached_plan);
        for ((task, _attempt_id), claims) in &imported_claims {
            self.recovered.absorb_task_claims(*task, claims.clone());
        }
        self.recovered_claims.extend(imported_claims);
        if active_count > 0 || active_reserve != 0 || active_debt != 0 || !active_facts.is_empty() {
            self.recovered.absorb_recovery_accounting(active_reserve, active_debt, active_facts);
        }
        Ok(RecoveryReport { restored, refused: Vec::new(), total_reserve, total_debt })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{ActorAuthorityBook, ActorFacts, Authority, CommandSink, Coordinator,
        Delegation, Domain, EncodedAction, FactKey, FactKind, GroupScope, HandId, ManualHolds,
        ObligationKind, Proposal, RecoveryPackage, Submit, TaskId, TaskSpec, WIRE_HEADER_BYTES};
    use crate::ra2::l0::plan_policy::BuildPlanItem as Item;
    use crate::ra2::runtime::front::rotation::Post;
    use crate::ra2::runtime::{Role, ability, expansion, mobility, specialist, theater};
    use std::cell::RefCell;
    use std::rc::Rc;

    struct TicketSend(NativeTicket);
    impl CommandSink<Order> for TicketSend {
        fn submit(&mut self, _: ActorId, _: &Order) -> bool { panic!("ticket required") }
        fn submit_with_ticket(&mut self, _: ActorId, _: &Order)
            -> (bool, Option<NativeTicket>) { (true, Some(self.0)) }
    }
    fn hand() -> HandId { HandId(7) }
    fn actor(n: i64, session: u64, incarnation: u64) -> ActorId {
        ActorId { session, native: n, incarnation }
    }
    fn delegation() -> Delegation {
        Delegation { production: true, forces: true, abilities: false,
            super_weapons: false, group_scope: GroupScope::Outside }
    }
    fn authority_book(actors: &[ActorId], grant: u64) -> Rc<RefCell<ActorAuthorityBook>> {
        let mut book = ActorAuthorityBook::new(hand(), grant);
        let holds = ManualHolds::default();
        let facts: Vec<_> = actors.iter().map(|actor| ActorFacts::owned(*actor, hand())).collect();
        book.observe_frame(100, &delegation(), facts, &holds, true);
        Rc::new(RefCell::new(book))
    }
    fn fresh_target(actors: &[ActorId]) -> (Runtime, Rc<RefCell<ActorAuthorityBook>>) {
        let mut runtime = Runtime::new(100, 1, 2);
        let book = authority_book(actors, 2);
        runtime.bind_actor_authority(book.clone(), 100);
        (runtime, book)
    }
    fn source_with_active(action: Order) -> (Runtime, ActorId, TaskId, NativeTicket) {
        let a = actor(701, 1, 1);
        let domain = if matches!(action, Order::FallBack { .. }) {
            Domain::Forces
        } else {
            Domain::Production
        };
        let auth = Authority { epoch: 2, allowed: [(a, domain)].into() };
        let mut runtime = Runtime::new(100, 1, 2);
        let task = runtime.l2.assign(TaskSpec { actor: a, domain, goal: action,
            claims: vec![], deadline: 900, no_progress_limit: 200 }, &auth, 100).unwrap();
        let ticket = NativeTicket { owner: 7, key: 11_u64 << 32 };
        assert_eq!(runtime.gateway.submit_guarded(CommandScope::Building, &runtime.l2,
            &auth, 100, Proposal { actor: a, task, revision: 1, domain, action },
            &mut TicketSend(ticket)), Submit::Submitted);
        (runtime, a, task, ticket)
    }
    fn source() -> (Runtime, ActorId, TaskId, NativeTicket) {
        let (mut runtime, a, task, ticket) = source_with_active(Order::Queue(80));
        runtime.recovered.absorb_recovery_accounting(1200, 300,
            vec![FactKey::new(FactKind::Sale, 7), FactKey::new(FactKind::Repair, 4),
                FactKey::new(FactKind::Cancel, 9)]);
        (runtime, a, task, ticket)
    }
    fn regroup_with_role(role: crate::ra2::runtime::Role) -> Order {
        let post = |x: u16, y: u16| Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) };
        Order::Regroup { q: crate::ra2::runtime::long_game::Regroup {
            at: 1,
            actor: crate::ra2::runtime::theater::Fighter {
                id: actor(701, 1, 1), ty: 70, at: post(2, 2),
                domain: crate::ra2::runtime::mobility::TargetDomain::Land,
                hp: 800, cost: 500, strength: 50, idle: true, attacking: false,
            },
            home: crate::ra2::runtime::theater::Core {
                id: actor(702, 1, 1), ty: 80, at: post(5, 5),
                role,
            },
            post: post(3, 3),
        } }
    }
    fn regroup_order() -> Order {
        regroup_with_role(crate::ra2::runtime::Role::Yard)
    }
    fn final_recovery_orders() -> Vec<Order> {
        let post = |x: u16, y: u16| Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) };
        let id = |n: i64| actor(n, 1, 1);
        let who = specialist::Identity { id: id(20), ty: 120 };
        let core = || theater::Core { id: id(702), ty: 80, at: post(5, 5), role: Role::Yard };
        let threat = || mobility::Contact {
            id: 91, ty: 191, at: post(6, 6), hp: 500,
            domain: mobility::TargetDomain::Land, building: true,
        };
        let site = specialist::group::Site {
            mode: specialist::group::Mode::Ferry,
            raw: 90, ty: 190, owner: 1, at: post(9, 10),
            own: Some(id(90)), hp: 100,
            cargo: Some(specialist::group::Manifest::new(vec![(30, 130), (31, 131)]).unwrap()),
            space: 2, capacity: 5,
        };
        let group_q = specialist::group::Quote {
            site,
            anchor: Some(mobility::Pad { id: id(88), ty: 80, at: post(6, 6) }),
            want: 2,
        };
        vec![
            regroup_order(),
            Order::RegionalSupport { s: theater::Support {
                actor: theater::Fighter {
                    id: id(701), ty: 70, at: post(2, 2),
                    domain: mobility::TargetDomain::Land,
                    hp: 800, cost: 500, strength: 50, idle: false, attacking: true,
                },
                donor: core(),
                destination: theater::Core {
                    id: id(703), ty: 80, at: post(5, 5),
                    role: Role::Building(Item::Refinery),
                },
                threat: threat(),
                post: post(7, 7),
            } },
            Order::Ability { q: ability::Quote {
                kind: ability::Kind::Paradrop, at: 1, provider: id(2), provider_ty: 80,
                raw: 90, ty: 191, type_id: 7,
                core: core(), threat: threat(), target: post(10, 10),
            } },
            Order::Expansion { a: expansion::Action {
                plot: expansion::Plot {
                    actor: id(4), ty: 77, into: 78,
                    goal: post(11, 11), origin: post(12, 12), size: (3, 4),
                },
                from: post(13, 13),
                post: Some(post(14, 14)),
            } },
            Order::Specialist { who, at: post(8, 10).cell,
                action: specialist::Action::GroupBoard { q: group_q } },
            Order::Specialist { who, at: post(8, 10).cell,
                action: specialist::Action::GroupUnload {
                    q: specialist::group::Quote {
                        site: specialist::group::Site {
                            mode: specialist::group::Mode::Garrison,
                            raw: 90, ty: 190, owner: 1, at: post(9, 10),
                            own: None, hp: 100, cargo: None, space: -1, capacity: 5,
                        },
                        anchor: None, want: 1,
                    },
                } },
        ]
    }
    fn snapshot(runtime: &Runtime, actor: ActorId) -> (bool, Option<(u64, u64, AttemptState)>,
        Vec<TaskId>, usize, i64, i64, i64)
    {
        (runtime.active_pending(CommandScope::Building),
            runtime.gateway.last(actor).map(|a| (a.id, a.native_ticket.map_or(0, |t| t.key), a.state)),
            runtime.l2.task_ids(), runtime.detached_len(), runtime.committed(),
            runtime.recovered.reserved(None), runtime.detached_reserved())
    }

    #[test]
    fn order_codec_roundtrips_supported_variants_and_rejects_unknown_or_malformed() {
        let codec = RuntimeOrderCodec;
        let orders = [
            Order::Deploy { from: 1, into: 2, at: CellKey(3) },
            Order::Queue(4),
            Order::QueueDefense(5),
            Order::PlaceDefense(6, CellKey(7)),
            Order::Train(8, Product::Miner),
            Order::Collect(9, Product::Armor),
            Order::RecoverHarvest { ty: 10, at: CellKey(11), cell: CellKey(12) },
            Order::Harvest { ty: 13, cell: CellKey(14) },
            Order::Place(15, CellKey(16)),
            Order::Scout { ty: 17, cell: CellKey(18) },
        ];
        for order in orders {
            let encoded = codec.encode(&order).unwrap();
            assert!(encoded.payload.len() <= MAX_ENCODED_ACTION_BYTES);
            assert_eq!(codec.decode(&encoded).unwrap(), order);
        }
        for (index, product) in [Product::Miner, Product::Infantry, Product::Armor,
            Product::Maker, Product::Naval, Product::Aircraft].into_iter().enumerate() {
            let order = Order::Train(20 + index as i64, product);
            assert_eq!(codec.decode(&codec.encode(&order).unwrap()).unwrap(), order);
        }
        // DR-05: every Order variant is now covered by append-only tags
        // 1..=45 (Regroup/RegionalSupport/Ability/Expansion moved from
        // UnsupportedAction to tags 40..=43; GroupBoard/GroupUnload use tags
        // 44..=45; the old rejection assertion is replaced by the final-codec
        // roundtrip/malformed coverage below).
        // Unknown tag / oversized payload / truncated / trailing / invalid values.
        assert_eq!(codec.decode(&EncodedAction::new(999, vec![])).err(),
            Some(RecoveryError::UnknownActionTag(999)));
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_QUEUE,
            vec![0; MAX_ENCODED_ACTION_BYTES + 1])).err(),
            Some(RecoveryError::ActionTooLarge(MAX_ENCODED_ACTION_BYTES + 1)));
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_QUEUE, vec![0; 4])).err(),
            Some(RecoveryError::InvalidActionPayload("truncated payload")));
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_QUEUE, vec![0; 9])).err(),
            Some(RecoveryError::InvalidActionPayload("trailing payload")));
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_QUEUE, vec![0; 8])).err(),
            Some(RecoveryError::InvalidActionPayload("queue type")));
        let mut bad_product = vec![0u8; 8];
        bad_product.copy_from_slice(&5i64.to_le_bytes());
        bad_product.push(6);
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_TRAIN, bad_product)).err(),
            Some(RecoveryError::InvalidActionPayload("product tag")));
    }

    #[test]
    fn order_codec_roundtrips_round18_and_extended_production_orders() {
        use crate::ra2::runtime::{front, ground_ops, hospital, maintenance, mobility, specialist};
        let codec = RuntimeOrderCodec;
        let post = |x: u16, y: u16| Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) };
        let id = |n: i64| actor(n, 1, 1);
        let contact = |target: i64| front::Contact {
            target, ty: 191, hp: 500, cell: post(5, 5).cell, xy: (5, 5), building: true,
        };
        let mcontact = |id: i64| mobility::Contact {
            id, ty: 191, at: post(5, 5), hp: 500,
            domain: mobility::TargetDomain::Land, building: true,
        };
        let victim = |target: i64| front::tactical::Victim { contact: contact(target), ty: 191 };
        let identity = |n: i64| specialist::Identity { id: id(n), ty: 70 };
        let pad = |n: i64| mobility::Pad { id: id(n), ty: 80, at: post(6, 6) };
        let convoy = |n: i64| mobility::Convoy { id: id(n), ty: 81, at: post(7, 7), anchor: pad(88) };
        let target = specialist::Target {
            raw: 90, ty: 191, owner: 0, at: post(5, 5), hp: 500, strength: 500,
            kind: specialist::TargetKind::Capture, own: None,
        };
        let hq = hospital::Quote {
            at: 1, patient: identity(2), from: post(3, 4), hp: 100, strength: 200,
            facility: identity(3), location: post(4, 4),
        };
        let at = CellKey(1);
        let orders = vec![
            Order::Grind { ty: 70, at, target: 90 },
            Order::NeutralControl { ty: 70, at, target: 91 },
            Order::Bunker { ty: 70, at, site: 92, exit: false },
            Order::Bunker { ty: 70, at, site: 92, exit: true },
            Order::ForceAttackCell { ty: 70, at, cell: CellKey(2) },
            Order::FortificationMove { ty: 70, at, cell: CellKey(3) },
            Order::MusterMove { ty: 70, at, cell: CellKey(4) },
            Order::WithdrawalMove { ty: 70, at, cell: CellKey(5) },
            Order::WithdrawalStop { ty: 70, at },
            Order::ProtectedStrike { ty: 70, at, target: 93 },
            Order::PackYard { ty: 73, at },
            Order::TogglePrimaryFactory { ty: 73, at },
            Order::PlantC4 { ty: 70, at, target: 94 },
            Order::ManualMove { ty: 70, at, cell: CellKey(8) },
            Order::GuardGround { ty: 70, at, before: ground_ops::Intent::AttackMove,
                target: 91, destination: 6 },
            Order::FallBack { ty: 70, post: post(2, 2) },
            Order::ReconMove { ty: 70, at, goal: post(2, 2), post: post(3, 3) },
            Order::Attack { ty: 70, goal: contact(91) },
            Order::Advance { ty: 70, goal: contact(92) },
            Order::Engage { ty: 70, at, victim: victim(91) },
            Order::CombatMove { ty: 70, at, victim: victim(91), post: post(3, 3),
                style: front::tactical::Maneuver::Close },
            Order::CombatMove { ty: 70, at, victim: victim(92), post: post(3, 3),
                style: front::tactical::Maneuver::Kite },
            Order::CombatMove { ty: 70, at, victim: victim(92), post: post(3, 3),
                style: front::tactical::Maneuver::Retreat },
            Order::CombatMove { ty: 70, at, victim: victim(93), post: post(3, 3),
                style: front::tactical::Maneuver::Muster { anchor: (7, 8) } },
            Order::CombatMove { ty: 70, at, victim: victim(94), post: post(3, 3),
                style: front::tactical::Maneuver::Support { screen: id(3), at: CellKey(9) } },
            Order::CrateMove { ty: 70, at, cell: CellKey(6) },
            Order::CrateStop { ty: 70, at, cell: CellKey(7) },
            Order::EvadeGround { ty: 70, at, source: contact(95), post: post(3, 3) },
            Order::InfantryPose { q: ground_ops::PoseQuote {
                tick: 1, actor: id(2), ty: 70, at: post(3, 4), before: false,
                target: Some(victim(96)),
            } },
            Order::InfantryPose { q: ground_ops::PoseQuote {
                tick: 1, actor: id(2), ty: 70, at: post(3, 4), before: true, target: None,
            } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Fire { target: mcontact(91) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Sail {
                target: mcontact(92), post: post(3, 3) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Launch {
                target: mcontact(93), pad: pad(88) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Ferry {
                anchor: pad(88), post: post(3, 3) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Patrol {
                goal: post(3, 3), post: post(4, 4) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Escort {
                convoy: convoy(89), post: post(4, 4) } },
            Order::Mobility { ty: 70, at, action: mobility::Action::Recover { pad: pad(90) } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Stage {
                target, post: post(4, 4) } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Board {
                carrier: identity(3), anchor: pad(88) } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Unload {
                passenger: identity(4), anchor: pad(88) } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Capture { target } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Repair { target } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Infiltrate { target } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::Attack { target } },
            Order::Specialist { who: identity(2), at, action: specialist::Action::PlantC4 { target } },
            Order::Asset { a: maintenance::AssetOrder::RepairBuilding(maintenance::BuildingRepair {
                tick: 1, building: identity(3), cell: post(4, 4), hp: 100, strength: 200,
                reserve: 50, priority: Some(2), targeted: true, switch_before: Some(false),
                quote_cost: Some(30),
            }) },
            Order::Asset { a: maintenance::AssetOrder::SellBuilding(maintenance::SaleQuote {
                tick: 1, building: identity(3), cell: post(4, 4), hp: 100, strength: 200,
                distance: 5, threatened: true,
            }) },
            Order::Asset { a: maintenance::AssetOrder::AvoidMiner(maintenance::MinerAvoid {
                tick: 1, miner: identity(4), from: post(3, 4), post: post(5, 4),
            }) },
            Order::Asset { a: maintenance::AssetOrder::SlaveMove(maintenance::SlaveMove {
                tick: 1, miner: identity(4), from: post(3, 4), post: post(5, 4),
            }) },
            Order::Asset { a: maintenance::AssetOrder::SlaveDeploy(maintenance::SlaveDeploy {
                tick: 1, miner: identity(4), into: 42, at: post(5, 4),
            }) },
            Order::Asset { a: maintenance::AssetOrder::SlaveUndeploy(maintenance::SlaveUndeploy {
                tick: 1, building: identity(3), mobile_ty: 42, cell: post(5, 4),
            }) },
            Order::Asset { a: maintenance::AssetOrder::SlaveBuy(maintenance::SlaveBuy {
                tick: 1, producer: identity(3), cell: post(5, 4), ty: 42, into: 43,
                cost: 100, take: true,
            }) },
            Order::Hospital { q: hq.clone() },
            Order::HospitalApproach { a: hospital::Approach { q: hq, start: post(5, 4) } },
            Order::RepairVehicle { q: maintenance::Quote {
                tick: 1, patient: identity(2), from: post(3, 4), hp: 100, strength: 200,
                depot: identity(3), location: post(4, 4), reserve: 50, backup: Some(identity(4)),
            } },
            Order::RepairVehicle { q: maintenance::Quote {
                tick: 1, patient: identity(2), from: post(3, 4), hp: 100, strength: 200,
                depot: identity(3), location: post(4, 4), reserve: 50, backup: None,
            } },
        ];
        for order in &orders {
            let encoded = codec.encode(order).unwrap();
            assert!(encoded.payload.len() <= MAX_ENCODED_ACTION_BYTES);
            assert_eq!(codec.decode(&encoded).unwrap(), *order, "roundtrip {order:?}");
        }
        // Exact little-endian bytes and append-only tags for representative cases.
        let grind = Order::Grind { ty: 70, at: CellKey(3), target: 90 };
        let encoded = codec.encode(&grind).unwrap();
        assert_eq!(encoded.tag, ORDER_TAG_GRIND);
        assert_eq!(encoded.payload, encode_i64s(&[70, 3, 90]));
        assert_eq!(codec.decode(&EncodedAction::new(ORDER_TAG_GRIND, encode_i64s(&[70, 3, 90]))).unwrap(), grind);
        let fallback = Order::FallBack { ty: 70, post: post(2, 3) };
        let encoded = codec.encode(&fallback).unwrap();
        assert_eq!(encoded.tag, ORDER_TAG_FALL_BACK);
        assert_eq!(encoded.payload, encode_i64s(&[70, fallback_cell(&post(2, 3)), 2, 3]));
        // Strict malformed payload rejection for new tags.
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_GRIND, encode_i64s(&[70, 3]))),
            Err(RecoveryError::InvalidActionPayload(_))));
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_GRIND, encode_i64s(&[70, 3, 90, 1]))),
            Err(RecoveryError::InvalidActionPayload(_))));
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_GRIND, encode_i64s(&[70, 3, -1]))),
            Err(RecoveryError::InvalidActionPayload(_))));
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_BUNKER, encode_i64s(&[70, 3, 92, 2]))),
            Err(RecoveryError::InvalidActionPayload(_))));
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_FALL_BACK, encode_i64s(&[70, 2, 70_000, 3]))),
            Err(RecoveryError::InvalidActionPayload(_))));
        let bad_attack = encode_i64s(&[70, 91, 191, -1, 5, 5, 5, 1]);
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_ATTACK, bad_attack)),
            Err(RecoveryError::InvalidActionPayload(_))));
        let bad_mobility = encode_i64s(&[70, 1, 0, 91, 191, 500, 1, 1, 1, 9, 0]);
        assert!(matches!(codec.decode(&EncodedAction::new(ORDER_TAG_MOBILITY, bad_mobility)),
            Err(RecoveryError::InvalidActionPayload(_))));
        assert_eq!(codec.decode(&EncodedAction::new(47, vec![])).err(),
            Some(RecoveryError::UnknownActionTag(47)));
    }
    #[test]
    fn order_codec_roundtrips_final_orders_and_group_actions_losslessly() {
        let codec = RuntimeOrderCodec;
        let post = |x: u16, y: u16| Post { cell: CellKey(1 + i64::from(x) + 512 * i64::from(y)), xy: (x, y) };
        let id = |n: i64| actor(n, 1, 1);
        let mut orders = final_recovery_orders();
        for role in [Role::Maker(11), Role::Yard, Role::Truck, Role::SlaveMiner(12), Role::Other] {
            orders.push(regroup_with_role(role));
        }
        for item in [
            Item::Power, Item::Refinery, Item::Barracks, Item::Weapons, Item::Defense,
            Item::Radar, Item::Tech, Item::Shipyard, Item::Aircraft, Item::Purifier,
            Item::IndustrialPlant, Item::RobotControl, Item::SpySatellite, Item::CloningVats,
            Item::Repair, Item::Support, Item::Superweapon, Item::SupportSuperweapon,
        ] {
            orders.push(regroup_with_role(Role::Building(item)));
        }
        let fighter = |domain| theater::Fighter {
            id: id(701), ty: 70, at: post(2, 2), domain,
            hp: 800, cost: 500, strength: 50, idle: false, attacking: true,
        };
        let core = |role| theater::Core { id: id(702), ty: 80, at: post(5, 5), role };
        let contact = |domain| mobility::Contact {
            id: 91, ty: 191, at: post(6, 6), hp: 500, domain, building: true,
        };
        for domain in [mobility::TargetDomain::Land, mobility::TargetDomain::Sea,
            mobility::TargetDomain::Air]
        {
            orders.push(Order::RegionalSupport { s: theater::Support {
                actor: fighter(domain),
                donor: core(Role::Maker(42)),
                destination: core(Role::Building(Item::SupportSuperweapon)),
                threat: contact(domain),
                post: post(7, 7),
            } });
        }
        let kinds = [
            ability::Kind::Paradrop, ability::Kind::Recon, ability::Kind::Missile,
            ability::Kind::Storm, ability::Kind::Mutator, ability::Kind::Dominator,
            ability::Kind::Curtain, ability::Kind::Shield, ability::Kind::Reveal,
            ability::Kind::Delivery, ability::Kind::Chrono,
        ];
        for (index, kind) in kinds.into_iter().enumerate() {
            orders.push(Order::Ability { q: ability::Quote {
                kind, at: 1, provider: id(2), provider_ty: 80,
                raw: 90 + index as i64, ty: 191,
                type_id: 7 + i32::try_from(index).unwrap(),
                core: core(if index % 2 == 0 { Role::Maker(42) } else { Role::Building(Item::Weapons) }),
                threat: contact(mobility::TargetDomain::Sea),
                target: post(10, 10),
            } });
        }
        for post_option in [None, Some(post(14, 14))] {
            orders.push(Order::Expansion { a: expansion::Action {
                plot: expansion::Plot {
                    actor: id(4), ty: 77, into: 78,
                    goal: post(11, 11), origin: post(12, 12), size: (3, 4),
                },
                from: post(13, 13),
                post: post_option,
            } });
        }
        let who = specialist::Identity { id: id(20), ty: 120 };
        let manifest2 = specialist::group::Manifest::new(vec![(30, 130), (31, 131)]).unwrap();
        let pad = || mobility::Pad { id: id(88), ty: 80, at: post(6, 6) };
        let board_q = specialist::group::Quote {
            site: specialist::group::Site {
                mode: specialist::group::Mode::Ferry,
                raw: 90, ty: 190, owner: 1, at: post(9, 10),
                own: Some(id(90)), hp: 100,
                cargo: Some(manifest2), space: 2, capacity: 5,
            },
            anchor: Some(pad()), want: 2,
        };
        orders.push(Order::Specialist { who, at: post(8, 10).cell,
            action: specialist::Action::GroupBoard { q: board_q } });
        let max_rows = specialist::group::Manifest::new(
            (1..=16).map(|i: i64| (i, 130_i64)).collect(),
        ).unwrap();
        let max_order = Order::Specialist { who, at: post(8, 10).cell,
            action: specialist::Action::GroupBoard { q: specialist::group::Quote {
                site: specialist::group::Site {
                    mode: specialist::group::Mode::Ferry,
                    raw: 90, ty: 190, owner: 1, at: post(9, 10),
                    own: Some(id(90)), hp: 100,
                    cargo: Some(max_rows), space: 0, capacity: 16,
                },
                anchor: Some(pad()), want: 2,
            } } };

        for order in &orders {
            let encoded = codec.encode(order).expect("final order encodes");
            assert!(encoded.payload.len() <= MAX_ENCODED_ACTION_BYTES,
                "payload bound for {order:?}");
            let expected_tag = match order {
                Order::Regroup { .. } => ORDER_TAG_REGROUP,
                Order::RegionalSupport { .. } => ORDER_TAG_REGIONAL_SUPPORT,
                Order::Ability { .. } => ORDER_TAG_ABILITY,
                Order::Expansion { .. } => ORDER_TAG_EXPANSION,
                Order::Specialist { action: specialist::Action::GroupBoard { .. }, .. } =>
                    ORDER_TAG_SPECIALIST_GROUP_BOARD,
                Order::Specialist { action: specialist::Action::GroupUnload { .. }, .. } =>
                    ORDER_TAG_SPECIALIST_GROUP_UNLOAD,
                Order::Specialist { .. } => ORDER_TAG_SPECIALIST,
                Order::ManualMove { .. } => ORDER_TAG_MANUAL_MOVE,
                other => panic!("unexpected final order {other:?}"),
            };
            assert_eq!(encoded.tag, expected_tag, "tag for {order:?}");
            assert_eq!(codec.decode(&encoded).unwrap(), *order, "roundtrip {order:?}");
        }

        // Exact little-endian bytes for tag 40 (README/format regression).
        let encoded = codec.encode(&regroup_order()).unwrap();
        assert_eq!(encoded.tag, ORDER_TAG_REGROUP);
        let expected = vec![
            1,
            1, 701, 1, 70, post(2, 2).cell.0, 2, 2, 0, 800, 500, 50, 1, 0,
            1, 702, 1, 80, post(5, 5).cell.0, 5, 5, 1, 0, 0, 0,
            post(3, 3).cell.0, 3, 3,
        ];
        assert_eq!(encoded.payload, encode_i64s(&expected));

        // A 16-row Manifest is the worst case; GroupBoard/Unload still fit
        // MAX_ENCODED_ACTION_BYTES (62 i64 fields = 496 bytes <= 512).
        let encoded = codec.encode(&max_order).unwrap();
        assert_eq!(encoded.tag, ORDER_TAG_SPECIALIST_GROUP_BOARD);
        assert_eq!(encoded.payload.len(), 62 * 8);
        assert!(encoded.payload.len() <= MAX_ENCODED_ACTION_BYTES);
        assert_eq!(codec.decode(&encoded).unwrap(), max_order);

        // Unknown tag and strict malformed rejection across all final tags.
        assert_eq!(codec.decode(&EncodedAction::new(47, vec![])).err(),
            Some(RecoveryError::UnknownActionTag(47)));
        let regroup_encoded = codec.encode(&regroup_order()).unwrap();
        let mut bad = regroup_encoded.clone();
        bad.payload.truncate(regroup_encoded.payload.len() - 8);
        assert_eq!(codec.decode(&bad).err(),
            Some(RecoveryError::InvalidActionPayload("truncated payload")));
        let mut bad = regroup_encoded.clone();
        bad.payload.extend_from_slice(&0i64.to_le_bytes());
        assert_eq!(codec.decode(&bad).err(),
            Some(RecoveryError::InvalidActionPayload("trailing payload")));
        let mut bad = regroup_encoded.clone();
        bad.payload[0..8].copy_from_slice(&(-1i64).to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = regroup_encoded.clone();
        bad.payload[8 * 8..9 * 8].copy_from_slice(&3i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = regroup_encoded.clone();
        bad.payload[12 * 8..13 * 8].copy_from_slice(&2i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));

        let ability_order = orders.iter()
            .find(|order| match *order { Order::Ability { .. } => true, _ => false })
            .expect("ability fixture");
        let ability_encoded = codec.encode(ability_order).unwrap();
        let mut bad = ability_encoded.clone();
        bad.payload[0..8].copy_from_slice(&11i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = ability_encoded.clone();
        bad.payload[6 * 8..7 * 8].copy_from_slice(&0i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = ability_encoded.clone();
        bad.payload[8 * 8..9 * 8].copy_from_slice(&(-1i64).to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));

        let expansion_none = orders.iter()
            .find(|order| match *order {
                Order::Expansion { a } => a.post.is_none(),
                _ => false,
            })
            .expect("expansion None fixture");
        let expansion_encoded = codec.encode(expansion_none).unwrap();
        assert_eq!(expansion_encoded.payload.len(), 20 * 8);
        let mut bad = expansion_encoded.clone();
        bad.payload[16 * 8..17 * 8].copy_from_slice(&2i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = expansion_encoded.clone();
        bad.payload[17 * 8..18 * 8].copy_from_slice(&1i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));

        let board_order = orders.iter()
            .find(|order| match *order {
                Order::Specialist { action: specialist::Action::GroupBoard { .. }, .. } => true,
                _ => false,
            })
            .expect("group board fixture");
        let board_encoded = codec.encode(board_order).unwrap();
        let group_mutations: [usize; 9] = [5, 12, 17, 18, 19, 21, 25, 33, 33];
        for (index, (field, value)) in group_mutations.into_iter()
            .zip([4i64, 2, 2, 17, 0, 30, 2, 0, 6])
            .enumerate()
        {
            let mut bad = board_encoded.clone();
            bad.payload[field * 8..(field + 1) * 8].copy_from_slice(&value.to_le_bytes());
            assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))),
                "malformed group field case {index} at {field} value {value}");
        }
        let mut bad = board_encoded.clone();
        bad.payload.truncate(board_encoded.payload.len() - 8);
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
        let mut bad = board_encoded.clone();
        bad.payload.extend_from_slice(&0i64.to_le_bytes());
        assert!(matches!(codec.decode(&bad), Err(RecoveryError::InvalidActionPayload(_))));
    }

    #[test]
    fn export_import_final_closure_orders_restore_sent_without_submission_or_revival() {
        for order in final_recovery_orders() {
            let (source, a, _task, ticket) = source_with_active(order);
            let bytes = source.export_recovery(150).unwrap();
            let package = RecoveryPackage::decode(&bytes).unwrap();
            assert_eq!(package.obligations.len(), 1);
            assert_eq!(RuntimeOrderCodec.decode(&package.obligations[0].action).unwrap(), order);
            let (mut target, _book) = fresh_target(&[a]);
            let check = |candidate: &ActorId| *candidate == a;
            let report = target.import_recovery(&bytes, 150, 1000, &check).unwrap();
            assert_eq!(report.restored.len(), 1, "restored final order {order:?}");
            assert_eq!(report.restored[0].action, order);
            assert_eq!(report.restored[0].ticket, Some(ticket));
            assert_eq!(target.gateway.last(a).unwrap().state, AttemptState::Sent);
            assert_eq!(target.gateway.recovery_attempts().len(), 1);
            assert!(target.l2.task_ids().is_empty(),
                "import never revives tasks for final order {order:?}");
            assert_eq!(target.detached_len(), 0);
        }
    }

    #[test]
    fn export_import_preserves_claims_active_detached_and_legacy_v1() {
        let a = actor(701, 1, 1);
        let auth = Authority { epoch: 2, allowed: [(a, Domain::Production)].into() };
        let claims = vec![
            Resource::Actor(a),
            Resource::Shared("lane:alpha".into()),
            Resource::Shared("lane:beta".into()),
        ];
        let order = Order::Queue(80);
        let mut source = Runtime::new(100, 1, 2);
        let task = source.l2.assign(TaskSpec { actor: a, domain: Domain::Production,
            goal: order, claims: claims.clone(), deadline: 900, no_progress_limit: 200 },
            &auth, 100).unwrap();
        let ticket = NativeTicket { owner: 7, key: 11_u64 << 32 };
        assert_eq!(source.gateway.submit_guarded(CommandScope::Building, &source.l2,
            &auth, 100, Proposal { actor: a, task, revision: 1, domain: Domain::Production,
                action: order }, &mut TicketSend(ticket)), Submit::Submitted);
        let bytes = source.export_recovery(150).unwrap();
        let package = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(package.header.schema, RECOVERY_SCHEMA_VERSION);
        assert_eq!(package.obligations.len(), 1);
        assert_eq!(package.obligations[0].claims, claims);
        let check = |candidate: &ActorId| *candidate == a;
        let (mut target, _book) = fresh_target(&[a]);
        let report = target.import_recovery(&bytes, 150, 1000, &check).unwrap();
        assert_eq!(report.restored.len(), 1);
        assert_eq!(report.restored[0].claims, claims);
        assert_eq!(report.restored[0].ticket, Some(ticket));
        assert_eq!(target.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(target.l2.task_ids(), Vec::new(),
            "claims restore as metadata without reviving tasks/leases");
        assert!(target.l2.holder(&Resource::Shared("lane:alpha".into())).is_none());
        assert!(target.l2.holder(&Resource::Actor(a)).is_none());
        assert_eq!(target.recovered_claims(task, 1), Some(claims.as_slice()));
        assert_eq!(target.recovered_claims_all().len(), 1);
        // Re-export from the imported runtime remains lossless (claims fallback).
        let reexport = target.export_recovery(150).unwrap();
        let repkg = RecoveryPackage::decode(&reexport).unwrap();
        assert_eq!(repkg.obligations.len(), 1);
        assert_eq!(repkg.obligations[0].claims, claims);
        let (mut second, _book) = fresh_target(&[a]);
        let second_report = second.import_recovery(&reexport, 150, 1000, &check).unwrap();
        assert_eq!(second_report.restored[0].claims, claims);
        assert_eq!(second.recovered_claims(task, 1), Some(claims.as_slice()));

        // Detached suspension/archive retains captured task claims.
        let suspended = source.suspend_production();
        let mut archived = Runtime::new(100, 1, 2);
        archived.last = Some(100); // non-fresh -> archive detached
        archived.restore_production(suspended);
        assert_eq!(archived.detached_len(), 1);
        let detached_bytes = archived.export_recovery(150).unwrap();
        let detached_pkg = RecoveryPackage::decode(&detached_bytes).unwrap();
        assert_eq!(detached_pkg.obligations.len(), 1);
        assert_eq!(detached_pkg.obligations[0].kind, ObligationKind::Detached);
        assert_eq!(detached_pkg.obligations[0].claims, claims);
        let (mut detached_target, _book) = fresh_target(&[a]);
        let dreport = detached_target.import_recovery(&detached_bytes, 150, 1000, &check).unwrap();
        assert_eq!(dreport.restored.len(), 1);
        assert_eq!(dreport.restored[0].kind, ObligationKind::Detached);
        assert_eq!(dreport.restored[0].claims, claims);
        assert_eq!(detached_target.detached_len(), 1);
        assert_eq!(detached_target.recovered_claims(task, 1), Some(claims.as_slice()));
        let re_detached = detached_target.export_recovery(150).unwrap();
        let re_detached_pkg = RecoveryPackage::decode(&re_detached).unwrap();
        assert_eq!(re_detached_pkg.obligations.len(), 1);
        assert_eq!(re_detached_pkg.obligations[0].claims, claims);

        // Legacy schema v1 (no claims field) still decodes/imports safely.
        let mut legacy_pkg = RecoveryPackage::decode(&bytes).unwrap();
        legacy_pkg.header.schema = RECOVERY_LEGACY_SCHEMA_VERSION;
        for obligation in &mut legacy_pkg.obligations { obligation.claims.clear(); }
        let legacy_bytes = legacy_pkg.encode().unwrap();
        let legacy_decoded = RecoveryPackage::decode(&legacy_bytes).unwrap();
        assert_eq!(legacy_decoded.header.schema, RECOVERY_LEGACY_SCHEMA_VERSION);
        assert!(legacy_decoded.obligations.iter().all(|obligation| obligation.claims.is_empty()));
        let (mut legacy_target, _book) = fresh_target(&[a]);
        let legacy_report = legacy_target.import_recovery(&legacy_bytes, 150, 1000, &check).unwrap();
        assert_eq!(legacy_report.restored.len(), 1);
        assert!(legacy_report.restored[0].claims.is_empty());
        assert!(legacy_target.recovered_claims_all().is_empty());
        assert_eq!(legacy_target.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(legacy_target.l2.task_ids(), Vec::new());
    }

    #[test]
    fn imported_active_claims_survive_resuspend_restore_and_fresh_guard() {
        let a = actor(701, 1, 1);
        let b = actor(702, 1, 1);
        let auth_a = Authority { epoch: 2, allowed: [(a, Domain::Production)].into() };
        let claims = vec![
            Resource::Actor(a),
            Resource::Shared("lane:alpha".into()),
            Resource::Shared("lane:beta".into()),
        ];
        let order = Order::Queue(80);
        let mut source = Runtime::new(100, 1, 2);
        let task = source.l2.assign(TaskSpec { actor: a, domain: Domain::Production,
            goal: order, claims: claims.clone(), deadline: 900, no_progress_limit: 200 },
            &auth_a, 100).unwrap();
        let ticket = NativeTicket { owner: 7, key: 11_u64 << 32 };
        assert_eq!(source.gateway.submit_guarded(CommandScope::Building, &source.l2,
            &auth_a, 100, Proposal { actor: a, task, revision: 1,
                domain: Domain::Production, action: order }, &mut TicketSend(ticket)),
            Submit::Submitted);
        let bytes = source.export_recovery(150).unwrap();
        let check = |candidate: &ActorId| *candidate == a;
        // Import restores active obligations with no L2 TaskSpec (claims only
        // in recovered_claims + ledger metadata).
        let (mut imported, _book) = fresh_target(&[a]);
        let report = imported.import_recovery(&bytes, 150, 1000, &check).unwrap();
        assert_eq!(report.restored[0].claims, claims);
        assert_eq!(imported.recovered_claims(task, 1), Some(claims.as_slice()));
        assert!(imported.l2.task_ids().is_empty());
        assert!(imported.recovered.has_task_claims());
        // Suspend must merge recovered_claims (no L2 task) into the archive;
        // compatible restore must preserve both runtime and ledger metadata.
        let suspended = imported.suspend_production();
        let (mut restored, _book) = fresh_target(&[a]);
        restored.restore_production(suspended);
        assert_eq!(restored.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(restored.l2.task_ids(), Vec::new());
        assert_eq!(restored.recovered_claims(task, 1), Some(claims.as_slice()));
        assert!(restored.recovered.has_task_claims());
        let after_cycle = RecoveryPackage::decode(&restored.export_recovery(150).unwrap()).unwrap();
        assert_eq!(after_cycle.obligations.len(), 1);
        assert_eq!(after_cycle.obligations[0].claims, claims);
        let (mut reimported, _book) = fresh_target(&[a]);
        let rreport = reimported.import_recovery(&restored.export_recovery(150).unwrap(),
            150, 1000, &check).unwrap();
        assert_eq!(rreport.restored[0].claims, claims);
        // Repeat suspend/restore once more; both metadata maps survive.
        let suspended2 = restored.suspend_production();
        let (mut restored2, _book) = fresh_target(&[a]);
        restored2.restore_production(suspended2);
        assert_eq!(restored2.recovered_claims(task, 1), Some(claims.as_slice()));
        let after_cycle2 = RecoveryPackage::decode(&restored2.export_recovery(150).unwrap()).unwrap();
        assert_eq!(after_cycle2.obligations[0].claims, claims);

        // Detached-only import metadata makes a Runtime non-fresh for
        // restore_production even though gateway/l2/last are empty.
        let auth_b = Authority { epoch: 2, allowed: [(b, Domain::Production)].into() };
        let det_claims = vec![Resource::Actor(b), Resource::Shared("det:lane".into())];
        let det_order = Order::Queue(81);
        let mut det_source = Runtime::new(100, 1, 2);
        let det_task = det_source.l2.assign(TaskSpec { actor: b, domain: Domain::Production,
            goal: det_order, claims: det_claims.clone(), deadline: 900, no_progress_limit: 200 },
            &auth_b, 100).unwrap();
        let det_ticket = NativeTicket { owner: 7, key: 22_u64 << 32 };
        assert_eq!(det_source.gateway.submit_guarded(CommandScope::Building, &det_source.l2,
            &auth_b, 100, Proposal { actor: b, task: det_task, revision: 1,
                domain: Domain::Production, action: det_order }, &mut TicketSend(det_ticket)),
            Submit::Submitted);
        let det_suspended = det_source.suspend_production();
        let mut archive = Runtime::new(100, 1, 2);
        archive.last = Some(100); // non-fresh -> detached archive
        archive.restore_production(det_suspended);
        let det_bytes = archive.export_recovery(150).unwrap();
        let (mut detached_only, _book) = fresh_target(&[a, b]);
        let det_check = |candidate: &ActorId| *candidate == a || *candidate == b;
        let det_report = detached_only.import_recovery(&det_bytes, 150, 1000, &det_check).unwrap();
        assert_eq!(det_report.restored[0].claims, det_claims);
        assert_eq!(detached_only.detached_len(), 1);
        assert!(!detached_only.gateway.has_attempts());
        assert!(detached_only.l2.task_ids().is_empty());
        assert_eq!(detached_only.recovered_claims(det_task, 1), Some(det_claims.as_slice()));
        // New suspended active attempts with same origin must not be promoted
        // into this runtime (fresh guard includes recovered_claims) and must
        // not overwrite existing recovered claims metadata.
        let mut new_source = Runtime::new(100, 1, 2);
        // Consume the first coordinator id so new_task cannot numerically equal
        // det_task from the detached-import fixture.
        let _dummy = new_source.l2.assign(TaskSpec { actor: b, domain: Domain::Production,
            goal: Order::Queue(99), claims: vec![], deadline: 900, no_progress_limit: 200 },
            &auth_b, 100).unwrap();
        let new_task = new_source.l2.assign(TaskSpec { actor: a, domain: Domain::Production,
            goal: Order::Queue(82), claims: vec![Resource::Actor(a),
                Resource::Shared("new:lane".into())], deadline: 900, no_progress_limit: 200 },
            &auth_a, 100).unwrap();
        let new_ticket = NativeTicket { owner: 7, key: 33_u64 << 32 };
        assert_eq!(new_source.gateway.submit_guarded(CommandScope::Building, &new_source.l2,
            &auth_a, 100, Proposal { actor: a, task: new_task, revision: 1,
                domain: Domain::Production, action: Order::Queue(82) },
            &mut TicketSend(new_ticket)), Submit::Submitted);
        let new_suspended = new_source.suspend_production();
        detached_only.restore_production(new_suspended);
        assert_eq!(detached_only.detached_len(), 2,
            "non-fresh restored runtime archives new suspended record");
        assert!(!detached_only.gateway.has_attempts(),
            "new suspended active attempts must not enter a runtime with imported detached metadata");
        assert!(detached_only.l2.task_ids().is_empty());
        assert_eq!(detached_only.recovered_claims(det_task, 1), Some(det_claims.as_slice()));
        assert_eq!(detached_only.recovered_claims_all().len(), 1,
            "existing recovered claims metadata is not overwritten or extended by archived record");
    }

    #[test]
    fn recovery_snapshot_bridge_roundtrips_rejects_metadata_tamper_and_legacy_v1() {
        let (source, a, _task, _ticket) = source_with_active(Order::Queue(80));
        let snapshot = source.save_recovery_snapshot(150).unwrap();
        assert_eq!(snapshot.schema, RECOVERY_SCHEMA_VERSION);
        assert_eq!(snapshot.session, 1);
        assert_eq!(snapshot.grant, 2);
        assert_eq!(snapshot.epoch, 2);
        assert_eq!(snapshot.namespace, source.l2.namespace());
        assert_eq!(snapshot.started, 100);
        assert_eq!(snapshot.now, 150);
        let check = |candidate: &ActorId| *candidate == a;
        let (mut target, _book) = fresh_target(&[a]);
        let report = target.load_recovery_snapshot(&snapshot, 150, 1000, &check).unwrap();
        assert_eq!(report.restored.len(), 1);
        assert_eq!(report.restored[0].action, Order::Queue(80));
        assert_eq!(target.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(target.l2.task_ids(), Vec::new());
        assert_eq!(target.gateway.recovery_attempts().len(), 1);
        // Stored metadata must match the embedded canonical header exactly.
        let mut bad = snapshot.clone();
        bad.session += 1;
        let (mut bad_target, _book) = fresh_target(&[a]);
        assert_eq!(bad_target.load_recovery_snapshot(&bad, 150, 1000, &check).err(),
            Some(RecoveryError::OriginMismatch));
        assert!(!bad_target.gateway.has_attempts());
        assert!(bad_target.l2.task_ids().is_empty());
        let mut bad = snapshot.clone();
        bad.now = 151;
        assert_eq!(bad_target.load_recovery_snapshot(&bad, 150, 1000, &check).err(),
            Some(RecoveryError::OriginMismatch));
        // Corrupt embedded package remains typed and leaves the fresh runtime empty.
        let mut bad = snapshot.clone();
        bad.bytes[WIRE_HEADER_BYTES] ^= 0x40;
        assert!(matches!(bad_target.load_recovery_snapshot(&bad, 150, 1000, &check),
            Err(RecoveryError::ChecksumMismatch { .. })));
        assert!(!bad_target.gateway.has_attempts());
        // Legacy schema v1 snapshot bridge remains accepted with empty claims.
        let mut legacy_pkg = RecoveryPackage::decode(&snapshot.bytes).unwrap();
        legacy_pkg.header.schema = RECOVERY_LEGACY_SCHEMA_VERSION;
        for obligation in &mut legacy_pkg.obligations { obligation.claims.clear(); }
        let legacy_bytes = legacy_pkg.encode().unwrap();
        let legacy_snapshot = RecoverySnapshot {
            schema: legacy_pkg.header.schema,
            session: legacy_pkg.header.session,
            grant: legacy_pkg.header.grant,
            epoch: legacy_pkg.header.epoch,
            namespace: legacy_pkg.header.namespace,
            started: legacy_pkg.header.started,
            now: legacy_pkg.header.now,
            bytes: legacy_bytes,
        };
        let (mut legacy_target, _book) = fresh_target(&[a]);
        let legacy_report = legacy_target.load_recovery_snapshot(&legacy_snapshot,
            150, 1000, &check).unwrap();
        assert_eq!(legacy_report.restored.len(), 1);
        assert!(legacy_report.restored[0].claims.is_empty());
        assert_eq!(legacy_target.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(legacy_target.l2.task_ids(), Vec::new());
    }

    fn fallback_cell(post: &Post) -> i64 { post.cell.0 }

    #[test]
    fn export_import_active_fallback_obligation_restores_sent_without_submission() {
        let fallback = Order::FallBack { ty: 1, post: Post { cell: CellKey(2), xy: (3, 4) } };
        let (source, a, _task, ticket) = source_with_active(fallback);
        let bytes = source.export_recovery(150).unwrap();
        let package = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(package.obligations.len(), 1);
        assert_eq!(RuntimeOrderCodec.decode(&package.obligations[0].action).unwrap(), fallback);
        let (mut target, _book) = fresh_target(&[a]);
        let check = |candidate: &ActorId| *candidate == a;
        let report = target.import_recovery(&bytes, 150, 1000, &check).unwrap();
        assert_eq!(report.restored.len(), 1);
        assert_eq!(report.restored[0].action, fallback);
        assert_eq!(report.restored[0].ticket, Some(ticket));
        assert_eq!(target.gateway.last(a).unwrap().state, AttemptState::Sent);
        assert_eq!(target.gateway.recovery_attempts().len(), 1);
        assert_eq!(target.l2.task_ids(), Vec::new(), "import never replays or revives tasks");
    }

    #[test]
    fn export_import_same_context_restores_exact_active_obligation_without_submission() {
        let (source, a, task, ticket) = source();
        let bytes = source.export_recovery(150).unwrap();
        let package = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(package.header.session, 1);
        assert_eq!(package.header.grant, 2);
        assert_eq!(package.header.epoch, 2);
        assert_eq!(package.header.namespace, source.l2.namespace());
        assert_eq!(package.header.started, 100);
        assert_eq!(package.header.now, 150);
        assert_eq!(package.obligations.len(), 1);
        let obligation = &package.obligations[0];
        assert_eq!(obligation.kind, ObligationKind::Active);
        assert_eq!(obligation.actor, a);
        assert_eq!(obligation.task_id, task);
        assert_eq!(obligation.revision, 1);
        assert_eq!(obligation.domain, Domain::Production);
        assert_eq!(RuntimeOrderCodec.decode(&obligation.action).unwrap(), Order::Queue(80));
        assert_eq!(obligation.scope, Some(CommandScope::Building));
        assert_eq!(obligation.ticket, Some(ticket));
        assert_eq!(obligation.attempt_id, 1);
        assert_eq!(obligation.epoch, 2);
        assert_eq!(obligation.reserve, 1200);
        assert_eq!(obligation.debt, 300);
        assert_eq!(obligation.facts, vec![FactKey::new(FactKind::Sale, 7),
            FactKey::new(FactKind::Repair, 4), FactKey::new(FactKind::Cancel, 9)]);
        assert_eq!(obligation.origin, GatewayOrigin { session: 1, grant: 2, started: 100,
            namespace: source.l2.namespace() });
        assert_eq!(obligation.origin_ts, 100);

        let (mut target, _book) = fresh_target(&[a]);
        let before = snapshot(&target, a);
        let check = |candidate: &ActorId| *candidate == a;
        let report = target.import_recovery(&bytes, 150, 1000, &check).unwrap();
        assert_eq!(report.restored.len(), 1);
        assert!(report.refused.is_empty());
        assert_eq!(report.total_reserve, 1200);
        assert_eq!(report.total_debt, 300);
        assert_eq!(report.restored[0].kind, ObligationKind::Active);
        assert_eq!(report.restored[0].action, Order::Queue(80));
        assert_eq!(report.restored[0].ticket, Some(ticket));
        assert_eq!(before.0, false);
        assert!(target.active_pending(CommandScope::Building));
        let restored = target.gateway.last(a).unwrap();
        assert_eq!(restored.id, 1);
        assert_eq!(restored.task, task);
        assert_eq!(restored.native_ticket, Some(ticket));
        assert_eq!(restored.state, AttemptState::Sent);
        assert_eq!(restored.epoch, 2);
        assert!(restored.dispatch.is_none());
        assert_eq!(restored.domain, Domain::Production);
        assert!(target.l2.task_ids().is_empty());
        assert_eq!(target.detached_len(), 0);
        assert_eq!(target.committed(), 1500);
        assert_eq!(target.recovered.reserved(None), 1500);
        assert_eq!(target.recovered.recovery_accounting().0, 1200);
        assert_eq!(target.recovered.recovery_accounting().1, 300);
        // No new command was submitted; exact attempt identity survived.
        assert_eq!(target.gateway.recovery_attempts().len(), 1);
        // Re-export from imported Runtime remains canonical/mappable.
        let reexported = target.export_recovery(150).unwrap();
        let repackage = RecoveryPackage::decode(&reexported).unwrap();
        assert_eq!(repackage.obligations.len(), 1);
        assert_eq!(repackage.obligations[0].reserve, 1200);
        assert_eq!(repackage.obligations[0].debt, 300);
        assert_eq!(repackage.obligations[0].ticket, Some(ticket));
        assert_eq!(repackage.obligations[0].facts, obligation.facts);
    }
    #[test]
    fn export_import_detached_same_origin_and_isolate_foreign_history() {
        let a = actor(701, 1, 1);
        let (mut source, _, _, _) = source_with_active(Order::Queue(80));
        source.recovered.absorb_recovery_accounting(1200, 300,
            vec![FactKey::new(FactKind::Sale, 7)]);
        let suspended = source.suspend_production();
        let mut fresh = Runtime::new(100, 1, 2);
        // Force non-fresh restore so the same-origin record lands in detached.
        fresh.last = Some(100);
        fresh.restore_production(suspended);
        assert_eq!(fresh.detached_len(), 1);

        let foreign_actor = actor(702, 9, 1);
        let foreign_auth = Authority { epoch: 9,
            allowed: [(foreign_actor, Domain::Production)].into() };
        let mut foreign = Runtime::new(100, 9, 9);
        let foreign_task = foreign.l2.assign(TaskSpec { actor: foreign_actor,
            domain: Domain::Production, goal: Order::Queue(81), claims: vec![],
            deadline: 900, no_progress_limit: 200 }, &foreign_auth, 100).unwrap();
        let foreign_ticket = NativeTicket { owner: 9, key: 99_u64 << 32 };
        assert_eq!(foreign.gateway.submit_guarded(CommandScope::Building, &foreign.l2,
            &foreign_auth, 100, Proposal { actor: foreign_actor, task: foreign_task,
                revision: 1, domain: Domain::Production, action: Order::Queue(81) },
            &mut TicketSend(foreign_ticket)), Submit::Submitted);
        let foreign_suspended = foreign.suspend_production();
        fresh.restore_production(foreign_suspended);
        assert_eq!(fresh.detached_len(), 2);

        let bytes = fresh.export_recovery(150).unwrap();
        let package = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(package.obligations.len(), 1, "foreign origin history must not mix in");
        let obligation = &package.obligations[0];
        assert_eq!(obligation.kind, ObligationKind::Detached);
        assert_eq!(obligation.actor, a);
        assert_eq!(obligation.origin, GatewayOrigin { session: 1, grant: 2, started: 100,
            namespace: fresh.l2.namespace() });
        assert_eq!(obligation.reserve, 1200);
        assert_eq!(obligation.debt, 300);
        assert_eq!(obligation.facts, vec![FactKey::new(FactKind::Sale, 7)]);

        let (mut target, _book) = fresh_target(&[a]);
        let check = |candidate: &ActorId| *candidate == a;
        let report = target.import_recovery(&bytes, 150, 1000, &check).unwrap();
        assert_eq!(report.restored.len(), 1);
        assert_eq!(report.restored[0].kind, ObligationKind::Detached);
        assert_eq!(target.detached_len(), 1);
        assert_eq!(target.detached_attempt_state(a), Some(AttemptState::Sent));
        assert!(target.detached_pending(CommandScope::Building));
        assert!(!target.active_pending(CommandScope::Building));
        assert!(!target.gateway.has_attempts());
        assert_eq!(target.detached_reserved(), 1500);
        assert!(target.l2.task_ids().is_empty());
    }

    #[test]
    fn import_errors_are_whole_package_typed_and_leave_runtime_unchanged() {
        let (source, a, task, _ticket) = source();
        let bytes = source.export_recovery(150).unwrap();
        let check = |candidate: &ActorId| *candidate == a;
        let reject = |candidate: &ActorId| *candidate != a;

        let (mut target, _book) = fresh_target(&[a]);
        let before = snapshot(&target, a);
        // Actor generation mismatch (closure false).
        assert_eq!(target.import_recovery(&bytes, 150, 1000, &reject).err(),
            Some(RecoveryError::ActorGenerationRejected(a)));
        assert_eq!(snapshot(&target, a), before);
        // Expired obligation deadline and package age expiry.
        assert_eq!(target.import_recovery(&bytes, 950, 1000, &check).err(),
            Some(RecoveryError::ObligationExpired(task)));
        assert_eq!(snapshot(&target, a), before);
        assert_eq!(target.import_recovery(&bytes, 1600, 1000, &check).err(),
            Some(RecoveryError::Expired));
        assert_eq!(snapshot(&target, a), before);
        // Future package timestamp (header.now > context.now) rejects whole.
        assert_eq!(target.import_recovery(&bytes, 100, 1000, &check).err(),
            Some(RecoveryError::FutureTimestamp));
        assert_eq!(snapshot(&target, a), before);
        // Namespace mismatch rejects whole without mutation.
        let package_namespace = RecoveryPackage::decode(&bytes).unwrap().header.namespace;
        let wrong_namespace = package_namespace.wrapping_add(1);
        let mut ns_target = Runtime::new(100, 1, 2);
        ns_target.l2 = Coordinator::with_namespace(wrong_namespace);
        assert_eq!(ns_target.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::NamespaceMismatch { expected: wrong_namespace,
                found: package_namespace }));
        assert!(!ns_target.gateway.has_attempts());
        // Old schema and old wire version.
        let mut old_schema = bytes.clone();
        old_schema[10..12].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(target.import_recovery(&old_schema, 150, 1000, &check).err(),
            Some(RecoveryError::UnsupportedSchema(0)));
        assert_eq!(snapshot(&target, a), before);
        let mut old_wire = bytes.clone();
        old_wire[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(target.import_recovery(&old_wire, 150, 1000, &check).err(),
            Some(RecoveryError::UnsupportedWireVersion(0)));
        assert_eq!(snapshot(&target, a), before);
        // Unknown action tag and malformed/trailing action payload: whole reject.
        let mut unknown_action = RecoveryPackage::decode(&bytes).unwrap();
        unknown_action.obligations[0].action = EncodedAction::new(999, vec![1, 2]);
        let unknown_bytes = unknown_action.encode().unwrap();
        assert_eq!(target.import_recovery(&unknown_bytes, 150, 1000, &check).err(),
            Some(RecoveryError::UnknownActionTag(999)));
        assert_eq!(snapshot(&target, a), before);
        let mut malformed_action = RecoveryPackage::decode(&bytes).unwrap();
        malformed_action.obligations[0].action = EncodedAction::new(ORDER_TAG_QUEUE,
            vec![0; 9]);
        let malformed_bytes = malformed_action.encode().unwrap();
        assert_eq!(target.import_recovery(&malformed_bytes, 150, 1000, &check).err(),
            Some(RecoveryError::InvalidActionPayload("trailing payload")));
        assert_eq!(snapshot(&target, a), before);
        // Truncated / trailing wire envelope rejects without changes.
        assert_eq!(target.import_recovery(&bytes[..bytes.len() - 2], 150, 1000, &check).err(),
            Some(RecoveryError::Truncated));
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(target.import_recovery(&trailing, 150, 1000, &check).err(),
            Some(RecoveryError::TrailingBytes));
        assert_eq!(snapshot(&target, a), before);
        // Valid package still imports after all rejected attempts on same fresh Runtime.
        assert!(target.import_recovery(&bytes, 150, 1000, &check).is_ok());

        // Session/grant/epoch mismatches.
        let mut wrong_session = Runtime::new(100, 2, 2);
        assert_eq!(wrong_session.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::SessionMismatch { expected: 2, found: 1 }));
        let mut wrong_grant = Runtime::new(100, 1, 3);
        assert_eq!(wrong_grant.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::GrantMismatch { expected: 3, found: 2 }));
        let mut wrong_epoch_pkg = RecoveryPackage::decode(&bytes).unwrap();
        wrong_epoch_pkg.header.epoch = 3;
        wrong_epoch_pkg.obligations[0].epoch = 3;
        let wrong_epoch_bytes = wrong_epoch_pkg.encode().unwrap();
        let (mut epoch_target, _) = fresh_target(&[a]);
        assert_eq!(epoch_target.import_recovery(&wrong_epoch_bytes, 150, 1000, &check).err(),
            Some(RecoveryError::EpochMismatch { expected: 2, found: 3 }));
        assert!(!epoch_target.gateway.has_attempts());

        // Origin started mismatch (different Runtime start/namespace context).
        let mut wrong_origin = Runtime::new(101, 1, 2);
        assert_eq!(wrong_origin.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::OriginMismatch));
        assert!(!wrong_origin.gateway.has_attempts());

        // Authority book unavailable or revoked/manual-held actor.
        let mut no_book = Runtime::new(100, 1, 2);
        assert_eq!(no_book.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::ImportAuthorityUnavailable));
        let (mut revoked, book) = fresh_target(&[a]);
        let revoked_before = snapshot(&revoked, a);
        {
            let mut held = ManualHolds::default();
            assert!(held.reserve(hand(), a));
            book.borrow_mut().observe_actor(101, &delegation(),
                ActorFacts::owned(a, hand()), &held);
        }
        assert_eq!(revoked.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::ImportAuthorityDenied(a)));
        assert_eq!(snapshot(&revoked, a), revoked_before);

        // Not-fresh Runtime with an active lease/task rejects whole import.
        let (mut busy, _) = fresh_target(&[a]);
        let auth = Authority { epoch: 2, allowed: [(a, Domain::Forces)].into() };
        let _lease = busy.l2.assign(TaskSpec { actor: a, domain: Domain::Forces,
            goal: Order::Queue(80), claims: vec![], deadline: 900, no_progress_limit: 200 },
            &auth, 100).unwrap();
        let busy_before = snapshot(&busy, a);
        assert_eq!(busy.import_recovery(&bytes, 150, 1000, &check).err(),
            Some(RecoveryError::ImportRuntimeNotEmpty));
        assert_eq!(snapshot(&busy, a), busy_before);
    }

    #[test]
    fn export_rejects_unrepresentable_accounting_without_mutating_runtime() {
        // DR-05: all Order variants are codec-supported; typed non-mutating
        // rejection is still exercised through an unrepresentable reserve
        // (one active obligation exceeds the per-obligation recovery bound).
        let (mut source, a, _task, _ticket) = source_with_active(Order::Queue(80));
        source.recovered.absorb_recovery_accounting(MAX_OBLIGATION_AMOUNT + 1, 0, vec![]);
        let before = snapshot(&source, a);
        assert_eq!(source.export_recovery(150).err(),
            Some(RecoveryError::UnrepresentableObligation(
                "reserve exceeds per-obligation recovery bound")));
        assert_eq!(snapshot(&source, a), before);
        assert!(source.active_pending(CommandScope::Building));
        assert_eq!(source.gateway.last(a).unwrap().state, AttemptState::Sent);
    }

    #[test]
    fn import_scope_conflict_rejects_entire_package_and_keeps_runtime_fresh() {
        let a = actor(701, 1, 1);
        let b = actor(702, 1, 1);
        let (source, _, _, _) = source_with_active(Order::Queue(80));
        let bytes = source.export_recovery(150).unwrap();
        let mut package = RecoveryPackage::decode(&bytes).unwrap();
        let mut second = package.obligations[0].clone();
        second.actor = b;
        second.claims = second.claims.into_iter().map(|claim| match claim {
            Resource::Actor(_) => Resource::Actor(b),
            other => other,
        }).collect();
        second.attempt_id = 2;
        second.task_id = crate::core::TaskId(999);
        second.ticket = Some(NativeTicket { owner: 8, key: 12_u64 << 32 });
        second.action = RuntimeOrderCodec.encode(&Order::Queue(81)).unwrap();
        package.obligations.push(second);
        let conflict_bytes = package.encode().unwrap();
        let (mut target, _book) = fresh_target(&[a, b]);
        let before = snapshot(&target, a);
        let check = |_: &ActorId| true;
        assert_eq!(target.import_recovery(&conflict_bytes, 150, 1000, &check).err(),
            Some(RecoveryError::ImportConflict("scope already pending")));
        assert_eq!(snapshot(&target, a), before);
        assert!(!target.gateway.has_attempts());
        assert!(target.l2.task_ids().is_empty());
        assert!(target.detached_len() == 0);
    }
}
