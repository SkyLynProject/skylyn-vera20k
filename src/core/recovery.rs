//! P0-03 REC-01/02 portable recovery package (core, dependency-free).
//!
//! This is a canonical, bounded, non-secret envelope for the minimal generic
//! obligations needed to rebuild recovery state after a restart. It carries
//! only own-command bookkeeping: session/grant/epoch, runtime start/export
//! ticks, namespace, exact task/revision/actor identity, encoded command
//! label/payload supplied by a caller codec, ticket/attempt identity,
//! deadline/no-progress bounds, reserve/debt accounting, sale/repair/cancel
//! fact keys and GatewayOrigin/timestamps. It never stores hidden world,
//! enemy/contact/vision data, map/cash snapshots or credentials.
//!
//! Validation is all-or-nothing: decoding rejects malformed or unknown
//! fields, and RestoreContext validation rejects schema/session/grant/epoch/
//! actor-generation/time-window/ticket-attempt-uniqueness/budget failures
//! before returning obligations. Callers must still recheck live authority
//! and current Host facts; the package is never a permission or a blind
//! replay command.
//!
//! Mapping to existing structures:
//! - GatewayOrigin { session, grant, started, namespace } maps to the header
//!   session/grant/started/namespace and each RecoveryObligation.origin plus
//!   obligation.origin_ts (attempt tick / fact time).
//! - RecoveryHeader.epoch is the Runtime grant/auth epoch; obligation.epoch is
//!   the exact Attempt.epoch / task grant_epoch expected at restore.
//! - Attempt { task, revision, action, tick, epoch, native_ticket, id } maps
//!   to obligation task_id/revision/EncodedAction/origin_ts/epoch/ticket/
//!   attempt_id. Attempt state, effect success and dispatch results are
//!   intentionally NOT persisted: restored obligations start unconfirmed and
//!   must be rechecked against live dispatch/world evidence.
//! - ObligationKind::Active corresponds to current Gateway unresolved/last
//!   attempts (or live L2 obligations); Detached corresponds to suspended
//!   historical Gateway/detached archive entries. Nested/different-origin
//!   records cannot be mixed into one context package; adapters must export
//!   only records whose GatewayOrigin matches the current session/grant/epoch
//!   and keep foreign-origin history isolated (validation rejects mismatches).
//! - reserve/debt correspond to the domain's reserved/confirmed obligation
//!   ledger (never hidden enemy economy); facts carry only own sale/repair/
//!   cancel exact fact keys. Domain-specific state not representable by these
//!   fields (for example Chronosphere members or hospital manifests) must be
//!   handled by the owning domain adapter or refused, never silently dropped.
//! - Schema v2 appends bounded L2 Resource/TaskSpec claims (Actor or bounded
//!   UTF-8 Shared key) after each obligation's facts; schema v1 packages remain
//!   decodable/validatable/re-encodable with empty claims. Restored claims are
//!   read-only metadata for revalidation/re-export (never reacquired as L2
//!   leases and never used to revive tasks); callers still recheck live
//!   authority and current Host facts.
//! - EncodedAction is a caller-tagged bounded command payload. The runtime
//!   adapter supplies a codec for Order; core does not guess command shapes
//!   and never serializes untrusted world state inside action bytes.

use super::gateway::{CommandScope, GatewayOrigin, NativeTicket};
use super::model::{ActorId, Domain, Resource, TaskId, Tick};
use std::collections::BTreeSet;

pub const RECOVERY_MAGIC: &[u8; 8] = b"SKYRECOV";
pub const RECOVERY_WIRE_VERSION: u16 = 1;
/// Current portable recovery payload schema. v2 appends bounded L2
/// Resource/TaskSpec claims after each obligation's facts; v1 packages remain
/// decodable/validatable/re-encodable with empty claims (claims field absent).
pub const RECOVERY_SCHEMA_VERSION: u16 = 2;
pub const RECOVERY_LEGACY_SCHEMA_VERSION: u16 = 1;
pub fn recovery_schema_supported(schema: u16) -> bool {
    schema == RECOVERY_LEGACY_SCHEMA_VERSION || schema == RECOVERY_SCHEMA_VERSION
}
pub const MAX_CLAIMS_PER_OBLIGATION: usize = 32;
pub const MAX_CLAIM_SHARED_BYTES: usize = 256;
pub const MAX_PACKAGE_BYTES: usize = 512 * 1024;
pub const WIRE_HEADER_BYTES: usize = 8 + 2 + 2 + 4;
pub const WIRE_TRAILER_BYTES: usize = 4;
pub const MAX_PAYLOAD_BYTES: usize = MAX_PACKAGE_BYTES - WIRE_HEADER_BYTES - WIRE_TRAILER_BYTES;
pub const MAX_OBLIGATIONS: usize = 256;
pub const MAX_FACTS_PER_OBLIGATION: usize = 16;
pub const MAX_ENCODED_ACTION_BYTES: usize = 512;
pub const MAX_TICKS: Tick = 10_000_000_000;
pub const MAX_OBLIGATION_AMOUNT: i64 = 1_000_000_000;
pub const MAX_TOTAL_AMOUNT: i64 = 1_500_000_000;

/// A tagged, bounded command payload. The tag/payload encoding is defined by
/// the caller-supplied ActionCodec; core stores/verifies only its bounds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct EncodedAction {
    pub tag: u16,
    pub payload: Vec<u8>,
}
impl EncodedAction {
    pub fn new(tag: u16, payload: Vec<u8>) -> Self { Self { tag, payload } }
}
/// Caller-provided command codec used by the runtime adapter when exporting
/// and decoding EncodedAction. Core never inspects command semantics.
pub trait ActionCodec<A> {
    fn encode(&self, action: &A) -> Result<EncodedAction, RecoveryError>;
    fn decode(&self, encoded: &EncodedAction) -> Result<A, RecoveryError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationKind { Active, Detached }
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FactKind { Sale, Repair, Cancel }
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FactKey { pub kind: FactKind, pub id: u64 }
impl FactKey {
    pub fn new(kind: FactKind, id: u64) -> Self { Self { kind, id } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryHeader {
    pub schema: u16,
    pub session: u64,
    pub grant: u64,
    pub epoch: u64,
    pub namespace: u32,
    pub started: Tick,
    /// Export/snapshot tick ("now" when saved); validated against context.now.
    pub now: Tick,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryObligation {
    pub kind: ObligationKind,
    pub task_id: TaskId,
    pub revision: u64,
    pub actor: ActorId,
    pub domain: Domain,
    pub action: EncodedAction,
    pub scope: Option<CommandScope>,
    pub ticket: Option<NativeTicket>,
    pub attempt_id: u64,
    pub epoch: u64,
    pub deadline: Tick,
    pub no_progress_limit: Tick,
    pub reserve: i64,
    pub debt: i64,
    /// Sorted (strictly ascending by (kind,id)); duplicates/out-of-order are
    /// rejected so recovery cannot double-count sale/repair/cancel facts.
    pub facts: Vec<FactKey>,
    /// L2 TaskSpec claims preserved losslessly in schema v2 (bounded/validated).
    /// Older schema v1 packages decode with an empty vec. Claims are read-only
    /// restoration metadata/owner-query data; import never reacquires leases or
    /// revives tasks, and the current Host/authority must be rechecked.
    pub claims: Vec<Resource>,
    pub origin: GatewayOrigin,
    pub origin_ts: Tick,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPackage {
    pub header: RecoveryHeader,
    pub obligations: Vec<RecoveryObligation>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedRecovery {
    pub header: RecoveryHeader,
    pub obligations: Vec<RecoveryObligation>,
}

/// Exact validation context. No field is optional: schema, session, grant,
/// epoch, current time, max age and actor-generation predicate must all match.
pub struct RestoreContext<'a> {
    pub current_session: u64,
    pub grant: u64,
    pub epoch: u64,
    pub now: Tick,
    pub min_schema: u16,
    pub max_age: Tick,
    pub actor_generation_ok: &'a dyn Fn(&ActorId) -> bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryError {
    BadMagic,
    UnsupportedWireVersion(u16),
    UnsupportedSchema(u16),
    Truncated,
    TrailingBytes,
    TrailingPayload,
    ChecksumMismatch { expected: u32, actual: u32 },
    PackageTooLarge(usize),
    PayloadTooLarge(usize),
    TooManyObligations(usize),
    TooManyFacts(usize),
    TooManyClaims(usize),
    InvalidClaimTag(u8),
    InvalidClaimShared,
    ActionTooLarge(usize),
    InvalidObligationKind(u8),
    InvalidDomain(u8),
    InvalidScopeTag(u8),
    InvalidPresence(u8),
    InvalidFactKind(u8),
    InvalidActor(ActorId),
    InvalidAttemptId,
    InvalidTicket,
    DuplicateTicket(NativeTicket),
    DuplicateAttempt(u64),
    InvalidTimestamp,
    FutureTimestamp,
    Expired,
    ObligationExpired(TaskId),
    SessionMismatch { expected: u64, found: u64 },
    GrantMismatch { expected: u64, found: u64 },
    EpochMismatch { expected: u64, found: u64 },
    OriginMismatch,
    NamespaceMismatch { expected: u32, found: u32 },
    ActorGenerationRejected(ActorId),
    InvalidDeadline,
    InvalidNoProgressLimit,
    UnknownActionTag(u16),
    FieldOutOfRange(&'static str),
    ReserveOutOfRange,
    DebtOutOfRange,
    TotalBudgetExceeded,
    FactsOutOfOrderOrDuplicate,
    UnsupportedAction(&'static str),
    InvalidActionPayload(&'static str),
    UnrepresentableObligation(&'static str),
    ImportAuthorityUnavailable,
    ImportAuthorityDenied(ActorId),
    ImportRuntimeNotEmpty,
    ImportConflict(&'static str),
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

struct Writer { bytes: Vec<u8> }
impl Writer {
    fn new() -> Self { Self { bytes: Vec::new() } }
    fn u8(&mut self, value: u8) { self.bytes.push(value); }
    fn u16(&mut self, value: u16) { self.bytes.extend_from_slice(&value.to_le_bytes()); }
    fn u32(&mut self, value: u32) { self.bytes.extend_from_slice(&value.to_le_bytes()); }
    fn u64(&mut self, value: u64) { self.bytes.extend_from_slice(&value.to_le_bytes()); }
    fn i64(&mut self, value: i64) { self.bytes.extend_from_slice(&value.to_le_bytes()); }
    fn raw(&mut self, bytes: &[u8]) { self.bytes.extend_from_slice(bytes); }
}
struct Reader<'a> { bytes: &'a [u8], pos: usize }
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { bytes, pos: 0 } }
    fn take(&mut self, count: usize) -> Result<&'a [u8], RecoveryError> {
        let end = self.pos.checked_add(count).ok_or(RecoveryError::Truncated)?;
        if end > self.bytes.len() { return Err(RecoveryError::Truncated); }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, RecoveryError> { Ok(self.take(1)?[0]) }
    fn u16(&mut self) -> Result<u16, RecoveryError> {
        let b = self.take(2)?; Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, RecoveryError> {
        let b = self.take(4)?; Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, RecoveryError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
    fn i64(&mut self) -> Result<i64, RecoveryError> { Ok(self.u64()? as i64) }
    fn remaining(&self) -> usize { self.bytes.len().saturating_sub(self.pos) }
}

fn domain_tag(domain: Domain) -> u8 {
    match domain {
        Domain::Production => 0,
        Domain::Forces => 1,
        Domain::Abilities => 2,
    }
}
fn domain_from_tag(tag: u8) -> Result<Domain, RecoveryError> {
    match tag {
        0 => Ok(Domain::Production),
        1 => Ok(Domain::Forces),
        2 => Ok(Domain::Abilities),
        other => Err(RecoveryError::InvalidDomain(other)),
    }
}
fn scope_tag(scope: CommandScope) -> (u8, Option<i64>) {
    match scope {
        CommandScope::Building => (1, None),
        CommandScope::Vehicle => (2, None),
        CommandScope::Infantry => (3, None),
        CommandScope::Defense => (4, None),
        CommandScope::Naval => (5, None),
        CommandScope::Aircraft => (6, None),
        CommandScope::Deployment(value) => (7, Some(value)),
        CommandScope::SpecialistTransport => (8, None),
        CommandScope::SpecialistCapture => (9, None),
        CommandScope::SpecialistRepair => (10, None),
        CommandScope::SpecialistSpy => (11, None),
        CommandScope::SpecialistGarrison => (12, None),
        CommandScope::SpecialistConvoy => (13, None),
        CommandScope::StrategicAbility => (14, None),
        CommandScope::HospitalService => (15, None),
        CommandScope::VehicleRepair => (16, None),
        CommandScope::InfantryPose(value) => (17, Some(value)),
        CommandScope::ManualMove => (18, None),
    }
}
fn scope_from_tag(tag: u8, value: Option<i64>) -> Result<CommandScope, RecoveryError> {
    match (tag, value) {
        (1, None) => Ok(CommandScope::Building),
        (2, None) => Ok(CommandScope::Vehicle),
        (3, None) => Ok(CommandScope::Infantry),
        (4, None) => Ok(CommandScope::Defense),
        (5, None) => Ok(CommandScope::Naval),
        (6, None) => Ok(CommandScope::Aircraft),
        (7, Some(value)) => Ok(CommandScope::Deployment(value)),
        (8, None) => Ok(CommandScope::SpecialistTransport),
        (9, None) => Ok(CommandScope::SpecialistCapture),
        (10, None) => Ok(CommandScope::SpecialistRepair),
        (11, None) => Ok(CommandScope::SpecialistSpy),
        (12, None) => Ok(CommandScope::SpecialistGarrison),
        (13, None) => Ok(CommandScope::SpecialistConvoy),
        (14, None) => Ok(CommandScope::StrategicAbility),
        (15, None) => Ok(CommandScope::HospitalService),
        (16, None) => Ok(CommandScope::VehicleRepair),
        (17, Some(value)) => Ok(CommandScope::InfantryPose(value)),
        (18, None) => Ok(CommandScope::ManualMove),
        _ => Err(RecoveryError::InvalidScopeTag(tag)),
    }
}

impl RecoveryPackage {
    pub fn new(header: RecoveryHeader, obligations: Vec<RecoveryObligation>) -> Self {
        Self { header, obligations }
    }
    /// Canonical wire encoding: magic | wire_version | schema | payload_len |
    /// payload | crc32(header prefix + payload). No padding, little-endian.
    pub fn encode(&self) -> Result<Vec<u8>, RecoveryError> {
        self.validate_structure()?;
        let mut payload = Writer::new();
        payload.u64(self.header.session);
        payload.u64(self.header.grant);
        payload.u64(self.header.epoch);
        payload.u32(self.header.namespace);
        payload.u64(self.header.started);
        payload.u64(self.header.now);
        payload.u16(u16::try_from(self.obligations.len()).map_err(|_| RecoveryError::TooManyObligations(self.obligations.len()))?);
        for obligation in &self.obligations {
            payload.u8(match obligation.kind { ObligationKind::Active => 0, ObligationKind::Detached => 1 });
            payload.u64(obligation.task_id.0);
            payload.u64(obligation.revision);
            payload.u64(obligation.actor.session);
            payload.i64(obligation.actor.native);
            payload.u64(obligation.actor.incarnation);
            payload.u8(domain_tag(obligation.domain));
            payload.u16(obligation.action.tag);
            payload.u16(u16::try_from(obligation.action.payload.len())
                .map_err(|_| RecoveryError::ActionTooLarge(obligation.action.payload.len()))?);
            payload.raw(&obligation.action.payload);
            match obligation.scope {
                None => payload.u8(0),
                Some(scope) => {
                    let (tag, value) = scope_tag(scope);
                    payload.u8(tag);
                    if let Some(value) = value { payload.i64(value); }
                }
            }
            match obligation.ticket {
                None => payload.u8(0),
                Some(ticket) => {
                    payload.u8(1);
                    payload.i64(ticket.owner);
                    payload.u64(ticket.key);
                }
            }
            payload.u64(obligation.attempt_id);
            payload.u64(obligation.epoch);
            payload.u64(obligation.deadline);
            payload.u64(obligation.no_progress_limit);
            payload.i64(obligation.reserve);
            payload.i64(obligation.debt);
            payload.u64(obligation.origin.session);
            payload.u64(obligation.origin.grant);
            payload.u64(obligation.origin.started);
            payload.u32(obligation.origin.namespace);
            payload.u64(obligation.origin_ts);
            payload.u8(obligation.facts.len() as u8);
            for fact in &obligation.facts {
                payload.u8(match fact.kind { FactKind::Sale => 0, FactKind::Repair => 1, FactKind::Cancel => 2 });
                payload.u64(fact.id);
            }
            if self.header.schema == RECOVERY_SCHEMA_VERSION {
                payload.u16(u16::try_from(obligation.claims.len())
                    .map_err(|_| RecoveryError::TooManyClaims(obligation.claims.len()))?);
                for claim in &obligation.claims {
                    match claim {
                        Resource::Actor(actor) => {
                            payload.u8(0);
                            payload.u64(actor.session);
                            payload.i64(actor.native);
                            payload.u64(actor.incarnation);
                        }
                        Resource::Shared(key) => {
                            payload.u8(1);
                            payload.u16(u16::try_from(key.len())
                                .map_err(|_| RecoveryError::InvalidClaimShared)?);
                            payload.raw(key.as_bytes());
                        }
                    }
                }
            }
        }
        let payload = payload.bytes;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(RecoveryError::PayloadTooLarge(payload.len()));
        }
        let mut wire = Writer::new();
        wire.raw(RECOVERY_MAGIC);
        wire.u16(RECOVERY_WIRE_VERSION);
        wire.u16(self.header.schema);
        wire.u32(u32::try_from(payload.len()).map_err(|_| RecoveryError::PayloadTooLarge(payload.len()))?);
        wire.raw(&payload);
        let checksum = crc32(&wire.bytes);
        wire.u32(checksum);
        if wire.bytes.len() > MAX_PACKAGE_BYTES {
            return Err(RecoveryError::PackageTooLarge(wire.bytes.len()));
        }
        Ok(wire.bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, RecoveryError> {
        if bytes.len() > MAX_PACKAGE_BYTES {
            return Err(RecoveryError::PackageTooLarge(bytes.len()));
        }
        let mut reader = Reader::new(bytes);
        let magic = reader.take(8)?;
        if magic != RECOVERY_MAGIC { return Err(RecoveryError::BadMagic); }
        let wire_version = reader.u16()?;
        if wire_version != RECOVERY_WIRE_VERSION {
            return Err(RecoveryError::UnsupportedWireVersion(wire_version));
        }
        let schema = reader.u16()?;
        if !recovery_schema_supported(schema) {
            return Err(RecoveryError::UnsupportedSchema(schema));
        }
        let payload_len = reader.u32()? as usize;
        if payload_len > MAX_PAYLOAD_BYTES {
            return Err(RecoveryError::PayloadTooLarge(payload_len));
        }
        let expected_total = WIRE_HEADER_BYTES
            .checked_add(payload_len).and_then(|v| v.checked_add(WIRE_TRAILER_BYTES))
            .ok_or(RecoveryError::PayloadTooLarge(payload_len))?;
        if bytes.len() < expected_total { return Err(RecoveryError::Truncated); }
        if bytes.len() > expected_total { return Err(RecoveryError::TrailingBytes); }
        let crc_start = WIRE_HEADER_BYTES;
        let crc_end = WIRE_HEADER_BYTES + payload_len;
        let expected_crc = u32::from_le_bytes([
            bytes[crc_end], bytes[crc_end + 1], bytes[crc_end + 2], bytes[crc_end + 3],
        ]);
        let actual_crc = crc32(&bytes[..crc_end]);
        if expected_crc != actual_crc {
            return Err(RecoveryError::ChecksumMismatch { expected: expected_crc, actual: actual_crc });
        }
        let payload = &bytes[crc_start..crc_end];
        let mut payload_reader = Reader::new(payload);
        let session = payload_reader.u64()?;
        let grant = payload_reader.u64()?;
        let epoch = payload_reader.u64()?;
        let namespace = payload_reader.u32()?;
        let started = payload_reader.u64()?;
        let now = payload_reader.u64()?;
        let count = payload_reader.u16()? as usize;
        if count > MAX_OBLIGATIONS { return Err(RecoveryError::TooManyObligations(count)); }
        let mut obligations = Vec::with_capacity(count);
        for _ in 0..count {
            let kind = match payload_reader.u8()? {
                0 => ObligationKind::Active,
                1 => ObligationKind::Detached,
                other => return Err(RecoveryError::InvalidObligationKind(other)),
            };
            let task_id = TaskId(payload_reader.u64()?);
            let revision = payload_reader.u64()?;
            let actor = ActorId { session: payload_reader.u64()?,
                native: payload_reader.i64()?, incarnation: payload_reader.u64()? };
            let domain = domain_from_tag(payload_reader.u8()?)?;
            let action_tag = payload_reader.u16()?;
            let action_len = payload_reader.u16()? as usize;
            if action_len > MAX_ENCODED_ACTION_BYTES {
                return Err(RecoveryError::ActionTooLarge(action_len));
            }
            let action_payload = payload_reader.take(action_len)?.to_vec();
            let scope_tag_value = payload_reader.u8()?;
            let scope = if scope_tag_value == 0 {
                None
            } else {
                let value = if scope_tag_value == 7 || scope_tag_value == 17 {
                    Some(payload_reader.i64()?)
                } else {
                    None
                };
                Some(scope_from_tag(scope_tag_value, value)?)
            };
            let ticket_present = payload_reader.u8()?;
            let ticket = match ticket_present {
                0 => None,
                1 => Some(NativeTicket { owner: payload_reader.i64()?, key: payload_reader.u64()? }),
                other => return Err(RecoveryError::InvalidPresence(other)),
            };
            let attempt_id = payload_reader.u64()?;
            let obligation_epoch = payload_reader.u64()?;
            let deadline = payload_reader.u64()?;
            let no_progress_limit = payload_reader.u64()?;
            let reserve = payload_reader.i64()?;
            let debt = payload_reader.i64()?;
            let origin = GatewayOrigin { session: payload_reader.u64()?, grant: payload_reader.u64()?,
                started: payload_reader.u64()?, namespace: payload_reader.u32()? };
            let origin_ts = payload_reader.u64()?;
            let fact_count = payload_reader.u8()? as usize;
            if fact_count > MAX_FACTS_PER_OBLIGATION {
                return Err(RecoveryError::TooManyFacts(fact_count));
            }
            let mut facts = Vec::with_capacity(fact_count);
            for _ in 0..fact_count {
                let fact_kind = match payload_reader.u8()? {
                    0 => FactKind::Sale,
                    1 => FactKind::Repair,
                    2 => FactKind::Cancel,
                    other => return Err(RecoveryError::InvalidFactKind(other)),
                };
                facts.push(FactKey { kind: fact_kind, id: payload_reader.u64()? });
            }
            let mut claims = Vec::new();
            if schema == RECOVERY_SCHEMA_VERSION {
                let claim_count = payload_reader.u16()? as usize;
                if claim_count > MAX_CLAIMS_PER_OBLIGATION {
                    return Err(RecoveryError::TooManyClaims(claim_count));
                }
                claims.reserve(claim_count);
                for _ in 0..claim_count {
                    match payload_reader.u8()? {
                        0 => {
                            claims.push(Resource::Actor(ActorId {
                                session: payload_reader.u64()?,
                                native: payload_reader.i64()?,
                                incarnation: payload_reader.u64()?,
                            }));
                        }
                        1 => {
                            let len = payload_reader.u16()? as usize;
                            if len > MAX_CLAIM_SHARED_BYTES {
                                return Err(RecoveryError::InvalidClaimShared);
                            }
                            let bytes = payload_reader.take(len)?;
                            let key = std::str::from_utf8(bytes)
                                .map_err(|_| RecoveryError::InvalidClaimShared)?.to_string();
                            claims.push(Resource::Shared(key));
                        }
                        other => return Err(RecoveryError::InvalidClaimTag(other)),
                    }
                }
            }
            obligations.push(RecoveryObligation { kind, task_id, revision, actor, domain,
                action: EncodedAction { tag: action_tag, payload: action_payload }, scope,
                ticket, attempt_id, epoch: obligation_epoch, deadline, no_progress_limit,
                reserve, debt, facts, claims, origin, origin_ts });
        }
        if payload_reader.remaining() != 0 { return Err(RecoveryError::TrailingPayload); }
        let package = RecoveryPackage { header: RecoveryHeader { schema, session, grant,
            epoch, namespace, started, now }, obligations };
        package.validate_structure()?;
        Ok(package)
    }
    /// Structural/canonical checks independent of a RestoreContext. Called by
    /// encode and decode; enforces bounds, identity/epoch/origin consistency,
    /// ticket/attempt uniqueness, sorted unique facts and budget limits.
    pub fn validate_structure(&self) -> Result<(), RecoveryError> {
        let header = &self.header;
        if !recovery_schema_supported(header.schema) {
            return Err(RecoveryError::UnsupportedSchema(header.schema));
        }
        if header.started > MAX_TICKS { return Err(RecoveryError::FieldOutOfRange("started")); }
        if header.now > MAX_TICKS { return Err(RecoveryError::FieldOutOfRange("now")); }
        if header.started > header.now { return Err(RecoveryError::InvalidTimestamp); }
        if self.obligations.len() > MAX_OBLIGATIONS {
            return Err(RecoveryError::TooManyObligations(self.obligations.len()));
        }
        let mut tickets = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        let mut total_budget: i64 = 0;
        for obligation in &self.obligations {
            if obligation.actor.session != header.session
                || obligation.actor.native <= 0 || obligation.actor.incarnation == 0
            {
                return Err(RecoveryError::InvalidActor(obligation.actor));
            }
            if obligation.action.payload.len() > MAX_ENCODED_ACTION_BYTES {
                return Err(RecoveryError::ActionTooLarge(obligation.action.payload.len()));
            }
            if obligation.attempt_id == 0 { return Err(RecoveryError::InvalidAttemptId); }
            if let Some(ticket) = obligation.ticket {
                if ticket.owner <= 0 { return Err(RecoveryError::InvalidTicket); }
                if !tickets.insert(ticket) {
                    return Err(RecoveryError::DuplicateTicket(ticket));
                }
            }
            let attempt_key = (obligation.origin.session, obligation.origin.grant,
                obligation.origin.started, obligation.origin.namespace, obligation.attempt_id);
            if !attempts.insert(attempt_key) {
                return Err(RecoveryError::DuplicateAttempt(obligation.attempt_id));
            }
            if obligation.epoch != header.epoch {
                return Err(RecoveryError::EpochMismatch { expected: header.epoch, found: obligation.epoch });
            }
            if obligation.origin.session != header.session {
                return Err(RecoveryError::SessionMismatch { expected: header.session,
                    found: obligation.origin.session });
            }
            if obligation.origin.grant != header.grant {
                return Err(RecoveryError::GrantMismatch { expected: header.grant,
                    found: obligation.origin.grant });
            }
            if obligation.origin.namespace != header.namespace {
                return Err(RecoveryError::NamespaceMismatch { expected: header.namespace,
                    found: obligation.origin.namespace });
            }
            if obligation.origin.started > header.now || obligation.origin.started < 1 {
                return Err(RecoveryError::InvalidTimestamp);
            }
            if obligation.origin_ts > MAX_TICKS { return Err(RecoveryError::FieldOutOfRange("origin_ts")); }
            if obligation.origin_ts > header.now || obligation.origin_ts > MAX_TICKS {
                return Err(RecoveryError::FutureTimestamp);
            }
            if obligation.origin_ts < obligation.origin.started {
                return Err(RecoveryError::InvalidTimestamp);
            }
            if obligation.deadline > MAX_TICKS {
                return Err(RecoveryError::FieldOutOfRange("deadline"));
            }
            if obligation.deadline <= obligation.origin_ts {
                return Err(RecoveryError::InvalidDeadline);
            }
            if obligation.no_progress_limit == 0 {
                return Err(RecoveryError::InvalidNoProgressLimit);
            }
            if obligation.no_progress_limit > MAX_TICKS {
                return Err(RecoveryError::FieldOutOfRange("no_progress_limit"));
            }
            if obligation.reserve < 0 || obligation.reserve > MAX_OBLIGATION_AMOUNT {
                return Err(RecoveryError::ReserveOutOfRange);
            }
            if obligation.debt < 0 || obligation.debt > MAX_OBLIGATION_AMOUNT {
                return Err(RecoveryError::DebtOutOfRange);
            }
            let amount = obligation.reserve.checked_add(obligation.debt)
                .ok_or(RecoveryError::TotalBudgetExceeded)?;
            total_budget = total_budget.checked_add(amount)
                .ok_or(RecoveryError::TotalBudgetExceeded)?;
            if obligation.facts.len() > MAX_FACTS_PER_OBLIGATION {
                return Err(RecoveryError::TooManyFacts(obligation.facts.len()));
            }
            if obligation.facts.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(RecoveryError::FactsOutOfOrderOrDuplicate);
            }
            if obligation.claims.len() > MAX_CLAIMS_PER_OBLIGATION {
                return Err(RecoveryError::TooManyClaims(obligation.claims.len()));
            }
            if header.schema == RECOVERY_LEGACY_SCHEMA_VERSION
                && !obligation.claims.is_empty()
            {
                return Err(RecoveryError::UnsupportedSchema(header.schema));
            }
            for claim in &obligation.claims {
                match claim {
                    Resource::Actor(claim_actor) => {
                        if *claim_actor != obligation.actor
                            || claim_actor.session != header.session
                            || claim_actor.native <= 0
                            || claim_actor.incarnation == 0
                        {
                            return Err(RecoveryError::InvalidActor(*claim_actor));
                        }
                    }
                    Resource::Shared(key) => {
                        if key.len() > MAX_CLAIM_SHARED_BYTES {
                            return Err(RecoveryError::InvalidClaimShared);
                        }
                    }
                }
            }
        }
        if total_budget > MAX_TOTAL_AMOUNT {
            return Err(RecoveryError::TotalBudgetExceeded);
        }
        Ok(())
    }
    /// Validate against exact restore context. Any mismatch is typed and
    /// all-or-nothing; success still requires caller live authority/Host
    /// recheck and never authorizes blind replay.
    pub fn validate(&self, context: &RestoreContext<'_>) -> Result<ValidatedRecovery, RecoveryError> {
        if !recovery_schema_supported(self.header.schema) {
            return Err(RecoveryError::UnsupportedSchema(self.header.schema));
        }
        if context.min_schema > RECOVERY_SCHEMA_VERSION
            || self.header.schema < context.min_schema
        {
            return Err(RecoveryError::UnsupportedSchema(self.header.schema));
        }
        if self.header.session != context.current_session {
            return Err(RecoveryError::SessionMismatch { expected: context.current_session,
                found: self.header.session });
        }
        if self.header.grant != context.grant {
            return Err(RecoveryError::GrantMismatch { expected: context.grant,
                found: self.header.grant });
        }
        if self.header.epoch != context.epoch {
            return Err(RecoveryError::EpochMismatch { expected: context.epoch,
                found: self.header.epoch });
        }
        if self.header.now > context.now {
            return Err(RecoveryError::FutureTimestamp);
        }
        if self.header.started > context.now {
            return Err(RecoveryError::FutureTimestamp);
        }
        if context.now.saturating_sub(self.header.now) > context.max_age {
            return Err(RecoveryError::Expired);
        }
        for obligation in &self.obligations {
            if obligation.deadline <= context.now {
                return Err(RecoveryError::ObligationExpired(obligation.task_id));
            }
            if obligation.origin_ts > context.now {
                return Err(RecoveryError::FutureTimestamp);
            }
        }
        self.validate_structure()?;
        for obligation in &self.obligations {
            if !(context.actor_generation_ok)(&obligation.actor) {
                return Err(RecoveryError::ActorGenerationRejected(obligation.actor));
            }
        }
        Ok(ValidatedRecovery { header: self.header.clone(),
            obligations: self.obligations.clone() })
    }
}

/// Decode and validate in one step; malformed/unknown bytes, wrong schema/
/// context/generation/time or budget violations return typed errors and no
/// partial obligations are returned.
pub fn restore_from_bytes(bytes: &[u8], context: &RestoreContext<'_>)
    -> Result<ValidatedRecovery, RecoveryError>
{
    RecoveryPackage::decode(bytes)?.validate(context)
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn origin(session: u64, grant: u64, started: Tick, namespace: u32) -> GatewayOrigin {
        GatewayOrigin { session, grant, started, namespace }
    }
    fn actor(n: i64, incarnation: u64) -> ActorId {
        ActorId { session: 1, native: n, incarnation }
    }
    fn header() -> RecoveryHeader {
        RecoveryHeader { schema: RECOVERY_SCHEMA_VERSION, session: 1, grant: 2, epoch: 3,
            namespace: 42, started: 100, now: 500 }
    }
    fn base_obligation(actor: ActorId, task: u64, attempt: u64) -> RecoveryObligation {
        RecoveryObligation {
            kind: ObligationKind::Active,
            task_id: TaskId(task),
            revision: 1,
            actor,
            domain: Domain::Production,
            action: EncodedAction::new(77, vec![1, 2, 3, 4]),
            scope: Some(CommandScope::Deployment(9)),
            ticket: Some(NativeTicket { owner: 1, key: 100 + attempt }),
            attempt_id: attempt,
            epoch: 3,
            deadline: 900,
            no_progress_limit: 200,
            reserve: 1200,
            debt: 800,
            facts: vec![FactKey::new(FactKind::Sale, 7),
                FactKey::new(FactKind::Repair, 4),
                FactKey::new(FactKind::Cancel, 9)],
            claims: vec![Resource::Actor(actor), Resource::Shared("lane:7".into())],
            origin: origin(1, 2, 100, 42),
            origin_ts: 300,
        }
    }
    fn package() -> RecoveryPackage {
        let a = actor(701, 1);
        let b = actor(702, 2);
        let mut second = base_obligation(b, 8, 2);
        second.kind = ObligationKind::Detached;
        second.ticket = None;
        second.scope = None;
        second.action = EncodedAction::new(9, vec![]);
        second.reserve = 300;
        second.debt = 0;
        second.facts = vec![FactKey::new(FactKind::Sale, 55)];
        RecoveryPackage::new(header(), vec![base_obligation(a, 7, 1), second])
    }
    fn context<'a>(ok: &'a dyn Fn(&ActorId) -> bool) -> RestoreContext<'a> {
        RestoreContext { current_session: 1, grant: 2, epoch: 3, now: 600,
            min_schema: 1, max_age: 1000, actor_generation_ok: ok }
    }
    fn reseal(bytes: &mut Vec<u8>) {
        let len = bytes.len();
        let crc = crc32(&bytes[..len - 4]);
        bytes[len - 4..].copy_from_slice(&crc.to_le_bytes());
    }

    #[derive(Default)]
    struct TestCodec;
    impl ActionCodec<u32> for TestCodec {
        fn encode(&self, action: &u32) -> Result<EncodedAction, RecoveryError> {
            Ok(EncodedAction::new(77, action.to_le_bytes().to_vec()))
        }
        fn decode(&self, encoded: &EncodedAction) -> Result<u32, RecoveryError> {
            if encoded.tag != 77 || encoded.payload.len() != 4 {
                return Err(RecoveryError::UnknownActionTag(encoded.tag));
            }
            Ok(u32::from_le_bytes([encoded.payload[0], encoded.payload[1],
                encoded.payload[2], encoded.payload[3]]))
        }
    }

    #[test]
    fn roundtrip_and_validate_positive_preserves_exact_identity_and_codec() {
        let pkg = package();
        let bytes = pkg.encode().unwrap();
        let decoded = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(decoded, pkg);
        // Re-encode is canonical byte-identical.
        assert_eq!(decoded.encode().unwrap(), bytes);
        let ok = |_: &ActorId| true;
        let ctx = context(&ok);
        let restored = restore_from_bytes(&bytes, &ctx).unwrap();
        assert_eq!(restored.header, pkg.header);
        assert_eq!(restored.obligations, pkg.obligations);
        // Full ActorId (session/native/incarnation), domain, action tag/bytes,
        // ticket/attempt, origin/timestamps and facts survive exactly.
        let first = &restored.obligations[0];
        assert_eq!(first.actor, ActorId { session: 1, native: 701, incarnation: 1 });
        assert_eq!(first.ticket, Some(NativeTicket { owner: 1, key: 101 }));
        assert_eq!(first.attempt_id, 1);
        assert_eq!(first.kind, ObligationKind::Active);
        assert_eq!(first.origin, origin(1, 2, 100, 42));
        assert_eq!(first.claims, vec![Resource::Actor(ActorId { session: 1, native: 701, incarnation: 1 }),
            Resource::Shared("lane:7".into())]);
        assert_eq!(restored.obligations[1].claims, pkg.obligations[1].claims);
        assert_eq!(restored.obligations[1].kind, ObligationKind::Detached);
        let codec = TestCodec;
        let action = codec.decode(&first.action).unwrap();
        assert_eq!(action, 0x04030201);
        assert_eq!(codec.encode(&action).unwrap(), first.action);
        // Structural validation also passes standalone; generation predicate
        // receives exact full ActorId.
        pkg.validate_structure().unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let check = |a: &ActorId| { seen.borrow_mut().push(*a); a.incarnation <= 2 };
        let ctx2 = RestoreContext { actor_generation_ok: &check, ..ctx };
        let restored2 = pkg.validate(&ctx2).unwrap();
        assert_eq!(restored2.obligations.len(), 2);
        assert_eq!(*seen.borrow(), restored2.obligations.iter().map(|o| o.actor).collect::<Vec<_>>());
    }

    #[test]
    fn truncated_trailing_bad_checksum_and_oversized_payload_are_rejected() {
        let pkg = package();
        let bytes = pkg.encode().unwrap();
        let ok = |_: &ActorId| true;
        let ctx = context(&ok);
        // Truncations at header, payload, checksum and mid-package boundaries.
        for cut in [0usize, 4, 8, 12, 16, bytes.len() / 2, bytes.len() - 1] {
            assert!(matches!(restore_from_bytes(&bytes[..cut], &ctx), Err(RecoveryError::Truncated)));
        }
        // Trailing bytes after exact wire envelope.
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(restore_from_bytes(&trailing, &ctx).err(), Some(RecoveryError::TrailingBytes));
        // Bad checksum (flip payload byte and trailer).
        let mut bad_payload = bytes.clone();
        bad_payload[WIRE_HEADER_BYTES + 5] ^= 0x40;
        assert!(matches!(restore_from_bytes(&bad_payload, &ctx),
            Err(RecoveryError::ChecksumMismatch { .. })));
        let mut bad_crc = bytes.clone();
        let last = bad_crc.len() - 1;
        bad_crc[last] ^= 0x01;
        assert!(matches!(restore_from_bytes(&bad_crc, &ctx),
            Err(RecoveryError::ChecksumMismatch { .. })));
        // Declared oversized payload length rejected before truncation logic.
        let mut oversized = bytes.clone();
        oversized[12..16].copy_from_slice(&u32::try_from(MAX_PAYLOAD_BYTES + 1).unwrap().to_le_bytes());
        assert_eq!(RecoveryPackage::decode(&oversized).err(),
            Some(RecoveryError::PayloadTooLarge(MAX_PAYLOAD_BYTES + 1)));
        // Whole input exceeding package upper bound rejected first.
        let mut huge = vec![0u8; MAX_PACKAGE_BYTES + 1];
        assert_eq!(RecoveryPackage::decode(&huge).err(),
            Some(RecoveryError::PackageTooLarge(MAX_PACKAGE_BYTES + 1)));
        huge.clear();
        // Bad magic / old wire format / old schema all typed and explicit.
        let mut bad_magic = bytes.clone();
        bad_magic[0] ^= 0xff;
        reseal(&mut bad_magic);
        assert_eq!(RecoveryPackage::decode(&bad_magic).err(), Some(RecoveryError::BadMagic));
        let mut old_wire = bytes.clone();
        old_wire[8..10].copy_from_slice(&0u16.to_le_bytes());
        reseal(&mut old_wire);
        assert_eq!(RecoveryPackage::decode(&old_wire).err(), Some(RecoveryError::UnsupportedWireVersion(0)));
        let mut old_schema = bytes.clone();
        old_schema[10..12].copy_from_slice(&0u16.to_le_bytes());
        reseal(&mut old_schema);
        assert_eq!(RecoveryPackage::decode(&old_schema).err(), Some(RecoveryError::UnsupportedSchema(0)));
        // Context min_schema newer than supported schema is also rejected.
        let mut future = package();
        future.header.schema = RECOVERY_SCHEMA_VERSION;
        let min_ctx = RestoreContext { min_schema: RECOVERY_SCHEMA_VERSION + 1, ..ctx };
        assert_eq!(future.validate(&min_ctx).err(),
            Some(RecoveryError::UnsupportedSchema(RECOVERY_SCHEMA_VERSION)));
    }

    #[test]
    fn unknown_and_trailing_payload_fields_are_rejected_without_partial_restore() {
        let pkg = package();
        let bytes = pkg.encode().unwrap();
        let payload_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let payload_start = WIRE_HEADER_BYTES;
        // First obligation starts after 8+8+8+4+8+8+2 = 46 payload bytes; first field is kind.
        let first_kind_offset = payload_start + 46;
        let mut bad_kind = bytes.clone();
        bad_kind[first_kind_offset] = 9;
        reseal(&mut bad_kind);
        assert_eq!(RecoveryPackage::decode(&bad_kind).err(),
            Some(RecoveryError::InvalidObligationKind(9)));
        // Inject an extra payload field byte at the end and update wire length+CRC.
        let mut extra_payload = Vec::with_capacity(bytes.len() + 1);
        extra_payload.extend_from_slice(&bytes[..payload_start + payload_len]);
        extra_payload.push(0xee);
        let new_len = u32::try_from(payload_len + 1).unwrap();
        extra_payload[12..16].copy_from_slice(&new_len.to_le_bytes());
        let crc = crc32(&extra_payload);
        extra_payload.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(RecoveryPackage::decode(&extra_payload).err(),
            Some(RecoveryError::TrailingPayload));
        // Invalid domain/scope/presence/fact discriminants are also typed.
        let mut bad_domain = bytes.clone();
        bad_domain[first_kind_offset + 1 + 8 + 8 + 8 + 8 + 8] = 6; // domain byte after kind+task+rev+actor
        reseal(&mut bad_domain);
        assert!(matches!(RecoveryPackage::decode(&bad_domain),
            Err(RecoveryError::InvalidDomain(6))));
    }

    #[test]
    fn context_session_grant_epoch_schema_time_and_generation_fail_all_or_nothing() {
        let pkg = package();
        let ok = |_: &ActorId| true;
        let base = context(&ok);
        assert_eq!(RecoveryPackage::decode(&pkg.encode().unwrap()).unwrap().validate(&base).unwrap().obligations.len(), 2);
        let session = RestoreContext { current_session: 99, ..context(&ok) };
        assert_eq!(pkg.validate(&session).err(), Some(RecoveryError::SessionMismatch { expected: 99, found: 1 }));
        let grant = RestoreContext { grant: 77, ..context(&ok) };
        assert_eq!(pkg.validate(&grant).err(), Some(RecoveryError::GrantMismatch { expected: 77, found: 2 }));
        let epoch = RestoreContext { epoch: 88, ..context(&ok) };
        assert_eq!(pkg.validate(&epoch).err(), Some(RecoveryError::EpochMismatch { expected: 88, found: 3 }));
        let min_schema = RestoreContext { min_schema: RECOVERY_SCHEMA_VERSION + 1, ..context(&ok) };
        assert_eq!(pkg.validate(&min_schema).err(),
            Some(RecoveryError::UnsupportedSchema(RECOVERY_SCHEMA_VERSION)));
        let mut legacy_schema = pkg.clone();
        legacy_schema.header.schema = RECOVERY_LEGACY_SCHEMA_VERSION;
        for obligation in &mut legacy_schema.obligations { obligation.claims.clear(); }
        let min_v2 = RestoreContext { min_schema: RECOVERY_SCHEMA_VERSION, ..context(&ok) };
        assert_eq!(legacy_schema.validate(&min_v2).err(),
            Some(RecoveryError::UnsupportedSchema(RECOVERY_LEGACY_SCHEMA_VERSION)));
        // Future header.now, package age expiry, and obligation deadline expiry.
        let future = RestoreContext { now: 400, ..context(&ok) };
        assert_eq!(pkg.validate(&future).err(), Some(RecoveryError::FutureTimestamp));
        let expired = RestoreContext { now: 1600, max_age: 1000, ..context(&ok) };
        assert_eq!(pkg.validate(&expired).err(), Some(RecoveryError::Expired));
        let deadline_ctx = RestoreContext { now: 950, max_age: 1000, ..context(&ok) };
        assert_eq!(pkg.validate(&deadline_ctx).err(), Some(RecoveryError::ObligationExpired(TaskId(7))));
        // Full actor generation rejection: even one bad actor rejects whole package.
        let bad_actor = |a: &ActorId| a.native != 702;
        let gen_ctx = RestoreContext { actor_generation_ok: &bad_actor, ..context(&ok) };
        assert_eq!(pkg.validate(&gen_ctx).err(),
            Some(RecoveryError::ActorGenerationRejected(actor(702, 2))));
        // Wrong actor session inside otherwise structurally invalid package.
        let mut wrong_actor = pkg.clone();
        let old_actor = wrong_actor.obligations[0].actor;
        let wrong = ActorId { session: 9, ..old_actor };
        wrong_actor.obligations[0].actor = wrong;
        assert_eq!(wrong_actor.validate_structure().err(),
            Some(RecoveryError::InvalidActor(wrong)));
        // Obligation epoch mismatch is explicit and cannot be ignored.
        let mut wrong_epoch = pkg.clone();
        wrong_epoch.obligations[0].epoch = 4;
        assert_eq!(wrong_epoch.validate_structure().err(),
            Some(RecoveryError::EpochMismatch { expected: 3, found: 4 }));
    }

    #[test]
    fn duplicate_ticket_attempt_oversized_reserve_invalid_bounds_and_unknown_fields_rejected() {
        let pkg = package();
        // Duplicate ticket across obligations.
        let mut dup_ticket = pkg.clone();
        dup_ticket.obligations[1].ticket = dup_ticket.obligations[0].ticket;
        assert!(matches!(dup_ticket.validate_structure(),
            Err(RecoveryError::DuplicateTicket(_))));
        assert!(matches!(dup_ticket.encode(), Err(RecoveryError::DuplicateTicket(_))));
        // Duplicate attempt within same origin.
        let mut dup_attempt = pkg.clone();
        dup_attempt.obligations[1].ticket = None;
        dup_attempt.obligations[1].origin = dup_attempt.obligations[0].origin;
        dup_attempt.obligations[1].attempt_id = dup_attempt.obligations[0].attempt_id;
        assert_eq!(dup_attempt.validate_structure().err(),
            Some(RecoveryError::DuplicateAttempt(1)));
        // Reserve/debt per-obligation bounds and total budget bound.
        let mut over_reserve = pkg.clone();
        over_reserve.obligations[0].reserve = MAX_OBLIGATION_AMOUNT + 1;
        assert_eq!(over_reserve.validate_structure().err(), Some(RecoveryError::ReserveOutOfRange));
        let mut negative = pkg.clone();
        negative.obligations[0].debt = -1;
        assert_eq!(negative.validate_structure().err(), Some(RecoveryError::DebtOutOfRange));
        let mut over_total = pkg.clone();
        over_total.obligations[0].reserve = MAX_OBLIGATION_AMOUNT;
        over_total.obligations[0].debt = 0;
        over_total.obligations[1].reserve = MAX_OBLIGATION_AMOUNT;
        over_total.obligations[1].debt = 0;
        assert_eq!(over_total.validate_structure().err(), Some(RecoveryError::TotalBudgetExceeded));
        // Facts strictly ascending and bounded count; invalid deadlines/bounds.
        let mut bad_facts = pkg.clone();
        bad_facts.obligations[0].facts = vec![FactKey::new(FactKind::Sale, 7),
            FactKey::new(FactKind::Sale, 7)];
        assert_eq!(bad_facts.validate_structure().err(),
            Some(RecoveryError::FactsOutOfOrderOrDuplicate));
        let mut too_many_facts = pkg.clone();
        too_many_facts.obligations[0].facts = (0..=MAX_FACTS_PER_OBLIGATION as u64)
            .map(|id| FactKey::new(FactKind::Cancel, id)).collect();
        assert_eq!(too_many_facts.validate_structure().err(),
            Some(RecoveryError::TooManyFacts(MAX_FACTS_PER_OBLIGATION + 1)));
        let mut no_progress_zero = pkg.clone();
        no_progress_zero.obligations[0].no_progress_limit = 0;
        assert_eq!(no_progress_zero.validate_structure().err(),
            Some(RecoveryError::InvalidNoProgressLimit));
        let mut bad_deadline = pkg.clone();
        bad_deadline.obligations[0].deadline = 50;
        assert_eq!(bad_deadline.validate_structure().err(), Some(RecoveryError::InvalidDeadline));
        let mut huge_action = pkg.clone();
        huge_action.obligations[0].action.payload = vec![0; MAX_ENCODED_ACTION_BYTES + 1];
        assert_eq!(huge_action.validate_structure().err(),
            Some(RecoveryError::ActionTooLarge(MAX_ENCODED_ACTION_BYTES + 1)));
        let mut too_many_obligations = pkg.clone();
        let one = pkg.obligations[0].clone();
        too_many_obligations.obligations = (0..=MAX_OBLIGATIONS as u64).map(|i| {
            let mut o = one.clone();
            o.task_id = TaskId(1000 + i);
            o.attempt_id = 10_000 + i;
            o.ticket = None;
            o.origin = origin(1, 2, 100, 42 + (i as u32 % 3));
            o
        }).collect();
        // Origin namespace differs from header -> namespace mismatch is checked
        // before count? count check is first in structure.
        assert_eq!(too_many_obligations.validate_structure().err(),
            Some(RecoveryError::TooManyObligations(MAX_OBLIGATIONS + 1)));
        // Origin mismatch (foreign namespace/grant/session/start) is explicit.
        let mut foreign = pkg.clone();
        foreign.obligations[0].origin.namespace = 7;
        assert_eq!(foreign.validate_structure().err(),
            Some(RecoveryError::NamespaceMismatch { expected: 42, found: 7 }));
    }

    #[test]
    fn claims_schema_v2_roundtrip_legacy_v1_and_malformed_claims() {
        let pkg = package();
        let bytes = pkg.encode().unwrap();
        let decoded = RecoveryPackage::decode(&bytes).unwrap();
        assert_eq!(decoded.obligations[0].claims, pkg.obligations[0].claims);
        assert_eq!(decoded.obligations[0].claims[0], Resource::Actor(actor(701, 1)));
        assert_eq!(decoded.obligations[0].claims[1], Resource::Shared("lane:7".into()));
        // Legacy schema v1 remains decode/validate/re-encode compatible.
        let mut legacy = pkg.clone();
        legacy.header.schema = RECOVERY_LEGACY_SCHEMA_VERSION;
        for obligation in &mut legacy.obligations { obligation.claims.clear(); }
        let legacy_bytes = legacy.encode().unwrap();
        let legacy_decoded = RecoveryPackage::decode(&legacy_bytes).unwrap();
        assert_eq!(legacy_decoded, legacy);
        assert!(legacy_decoded.obligations.iter().all(|o| o.claims.is_empty()));
        assert_eq!(legacy_decoded.encode().unwrap(), legacy_bytes);
        let ok = |_: &ActorId| true;
        let ctx = context(&ok);
        assert!(legacy_decoded.validate(&ctx).is_ok());
        let min_v2 = RestoreContext { min_schema: RECOVERY_SCHEMA_VERSION, ..ctx };
        assert_eq!(legacy_decoded.validate(&min_v2).err(),
            Some(RecoveryError::UnsupportedSchema(RECOVERY_LEGACY_SCHEMA_VERSION)));
        let mut bad_legacy = legacy.clone();
        bad_legacy.obligations[0].claims.push(Resource::Shared("x".into()));
        assert_eq!(bad_legacy.validate_structure().err(),
            Some(RecoveryError::UnsupportedSchema(RECOVERY_LEGACY_SCHEMA_VERSION)));
        // Structural claim validation: bounds, actor identity and shared bytes.
        let mut too_many = pkg.clone();
        too_many.obligations[0].claims = (0..=MAX_CLAIMS_PER_OBLIGATION)
            .map(|i| Resource::Shared(format!("claim:{i}"))).collect();
        assert_eq!(too_many.validate_structure().err(),
            Some(RecoveryError::TooManyClaims(MAX_CLAIMS_PER_OBLIGATION + 1)));
        let mut too_long = pkg.clone();
        too_long.obligations[0].claims =
            vec![Resource::Shared("x".repeat(MAX_CLAIM_SHARED_BYTES + 1))];
        assert_eq!(too_long.validate_structure().err(), Some(RecoveryError::InvalidClaimShared));
        let foreign_actor = ActorId { session: 9, native: 701, incarnation: 1 };
        let mut wrong_actor = pkg.clone();
        wrong_actor.obligations[0].claims = vec![Resource::Actor(foreign_actor)];
        assert_eq!(wrong_actor.validate_structure().err(),
            Some(RecoveryError::InvalidActor(foreign_actor)));
        // Malformed wire claims (tag/UTF-8/length/truncation) are typed.
        let base = RecoveryPackage::new(header(), vec![{
            let mut o = base_obligation(actor(701, 1), 7, 1);
            o.claims.clear();
            o
        }]);
        let valid = base.encode().unwrap();
        let plen = u32::from_le_bytes([valid[12], valid[13], valid[14], valid[15]]) as usize;
        let payload_prefix = valid[WIRE_HEADER_BYTES..WIRE_HEADER_BYTES + plen - 2].to_vec();
        let rewrap = |count: u16, raw: &[u8]| -> Vec<u8> {
            let mut payload = payload_prefix.clone();
            payload.extend_from_slice(&count.to_le_bytes());
            payload.extend_from_slice(raw);
            let mut wire = Writer::new();
            wire.raw(&valid[..12]);
            wire.u32(u32::try_from(payload.len()).unwrap());
            wire.raw(&payload);
            let crc = crc32(&wire.bytes);
            wire.u32(crc);
            wire.bytes
        };
        assert_eq!(RecoveryPackage::decode(&rewrap(1, &[9])).err(),
            Some(RecoveryError::InvalidClaimTag(9)));
        assert_eq!(RecoveryPackage::decode(&rewrap(MAX_CLAIMS_PER_OBLIGATION as u16 + 1, &[])).err(),
            Some(RecoveryError::TooManyClaims(MAX_CLAIMS_PER_OBLIGATION + 1)));
        let mut bad_utf8 = vec![1u8];
        bad_utf8.extend_from_slice(&2u16.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(RecoveryPackage::decode(&rewrap(1, &bad_utf8)).err(),
            Some(RecoveryError::InvalidClaimShared));
        let mut bad_len = vec![1u8];
        bad_len.extend_from_slice(&((MAX_CLAIM_SHARED_BYTES + 1) as u16).to_le_bytes());
        assert_eq!(RecoveryPackage::decode(&rewrap(1, &bad_len)).err(),
            Some(RecoveryError::InvalidClaimShared));
        assert!(matches!(RecoveryPackage::decode(&rewrap(1, &[0u8, 0, 0, 0])),
            Err(RecoveryError::Truncated)));
    }
}
