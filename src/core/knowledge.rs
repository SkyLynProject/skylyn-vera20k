//! AP-013 core knowledge model: immutable unit capability profiles plus
//! identity-scoped semantic hints. Hints never change normalized strength,
//! seats, weapons, rules or permissions. The JSON hint loader is dependency
//! free and strictly bounded; native RuleSet/RoleTable compilation maps into
//! UnitSpec records through the Host/L0 adapter (see HOOK-12H-08).

use std::collections::BTreeMap;

pub const MAX_KNOWLEDGE_BYTES: usize = 65_536;
pub const MAX_HINTS: usize = 256;

/// Normalized strike-intel access received from the Host. Core does NOT
/// define, read or elevate the Host-owned knowledge tier: this is only the
/// already-authorised boundary. Normal/Assistant/old Host/guest feature paths
/// default to delayed public warnings; only an explicit Host authorization
/// permits immediate launch-target consumption. Never derive this from an SDK
/// feature, environment variable, guest message, or control role.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrikeIntelAccess {
    #[default]
    DelayedPublicWarnings,
    ImmediateHostGranted,
}

impl StrikeIntelAccess {
    pub const fn from_host_authorization(host_immediate_granted: bool) -> Self {
        if host_immediate_granted {
            Self::ImmediateHostGranted
        } else {
            Self::DelayedPublicWarnings
        }
    }

    pub const fn allows_immediate_target(self) -> bool {
        matches!(self, Self::ImmediateHostGranted)
    }

    /// Public, legally visible warning data is always the delayed baseline.
    pub const fn allows_public_warning(self) -> bool {
        true
    }

    /// Future immediate-channel consumption boundary: return a Host-supplied
    /// launch target only when Host authorized it; otherwise fail closed to
    /// None. Core never manufactures an immediate target.
    pub fn immediate_target<T>(self, host_supplied: Option<T>) -> Option<T> {
        if self.allows_immediate_target() { host_supplied } else { None }
    }
}

/// Caller-owned L0 query work budget (native knowledge_query.rs). Charge
/// before work; an unaffordable cost is rejected without partial spending.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryBudget {
    remaining: usize,
}
impl QueryBudget {
    pub fn new(limit: usize) -> Self { Self { remaining: limit } }
    pub fn remaining(&self) -> usize { self.remaining }
    pub fn take(&mut self, cost: usize) -> bool {
        if cost > self.remaining { return false; }
        self.remaining -= cost;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintKind {
    StandOffSupport,
    Screening,
    AirCover,
    TransportSupport,
    CompositeService,
}

impl HintKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "stand_off_support" => Some(Self::StandOffSupport),
            "screening" => Some(Self::Screening),
            "air_cover" => Some(Self::AirCover),
            "transport_support" => Some(Self::TransportSupport),
            "composite_service" => Some(Self::CompositeService),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintCondition {
    Any,
    Loaded,
    Deployed,
    LoadedAndDeployed,
}

impl HintCondition {
    pub fn applies(self, loaded: bool, deployed: bool) -> bool {
        match self {
            Self::Any => true,
            Self::Loaded => loaded,
            Self::Deployed => deployed,
            Self::LoadedAndDeployed => loaded && deployed,
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "any" => Some(Self::Any),
            "loaded" => Some(Self::Loaded),
            "deployed" => Some(Self::Deployed),
            "loaded_and_deployed" => Some(Self::LoadedAndDeployed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticHint {
    pub type_key: String,
    pub kind: HintKind,
    pub condition: HintCondition,
    pub evidence: String,
}

/// Static seat facts copied from native rules; a hint can never change them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitProfile {
    pub seats: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityProfile {
    pub strength: i32,
    pub cost: i32,
    pub speed: i32,
    pub service: UnitProfile,
    pub unknown_weapon_records: usize,
}

/// Core-side input for Knowledge::compile. The L0/Host adapter fills this
/// from rule object types without exposing native rule internals to core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitSpec {
    pub type_key: String,
    pub strength: i32,
    pub cost: i32,
    pub speed: i32,
    pub seats: u32,
    pub unknown_weapon_records: usize,
}

impl UnitSpec {
    pub fn new(type_key: &str, strength: i32) -> Self {
        Self {
            type_key: type_key.to_string(),
            strength,
            cost: 0,
            speed: 0,
            seats: 0,
            unknown_weapon_records: 0,
        }
    }
    pub fn with_seats(mut self, seats: u32) -> Self {
        self.seats = seats;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Knowledge {
    pub rule_identity: u64,
    profiles: BTreeMap<String, CapabilityProfile>,
    hints: BTreeMap<String, SemanticHint>,
}

impl Knowledge {
    /// Compile absolute rule facts. Strength is preserved verbatim and is
    /// never normalized against another unit or role weight.
    pub fn compile(rule_identity: u64, units: impl IntoIterator<Item = UnitSpec>) -> Self {
        let mut profiles = BTreeMap::new();
        for unit in units {
            let key = unit.type_key.to_ascii_uppercase();
            profiles.entry(key).or_insert_with(|| CapabilityProfile {
                strength: unit.strength,
                cost: unit.cost,
                speed: unit.speed,
                service: UnitProfile { seats: unit.seats },
                unknown_weapon_records: unit.unknown_weapon_records,
            });
        }
        Self { rule_identity, profiles, hints: BTreeMap::new() }
    }
    pub fn profile(&self, key: &str) -> Option<&CapabilityProfile> {
        self.profiles.get(&key.to_ascii_uppercase())
    }
    pub fn hint(&self, key: &str) -> Option<&SemanticHint> {
        self.hints.get(&key.to_ascii_uppercase())
    }
    pub fn profile_count(&self) -> usize { self.profiles.len() }
    pub fn hint_count(&self) -> usize { self.hints.len() }
    pub fn unknown_records(&self) -> usize {
        self.profiles.values().map(|profile| profile.unknown_weapon_records).sum()
    }

    /// Atomic replacement: malformed/foreign/unknown fields or a hint that
    /// would require a missing native seat reject the entire file and leave
    /// the previous hints and every profile untouched.
    pub fn load_hints(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if bytes.len() > MAX_KNOWLEDGE_BYTES {
            return Err("knowledge size limit".to_string());
        }
        let value = JsonParser::parse(bytes)?;
        let Json::Obj(mut file) = value else {
            return Err("hint file must be an object".to_string());
        };
        reject_unknown(&file, &["schema_version", "mod_id", "rule_identity", "hints"])?;
        let schema_version = take_i64(&mut file, "schema_version")?;
        let mod_id = take_string(&mut file, "mod_id")?;
        let rule_identity = take_string(&mut file, "rule_identity")?;
        let hints_value = file.remove("hints").ok_or_else(|| "missing hints".to_string())?;
        if schema_version != 1 {
            return Err("unsupported schema or different effective rule identity".to_string());
        }
        if rule_identity != format!("{:016x}", self.rule_identity) {
            return Err("unsupported schema or different effective rule identity".to_string());
        }
        if mod_id.trim().is_empty() || mod_id.len() > 128 {
            return Err("invalid MOD id or hint count".to_string());
        }
        let Json::Arr(entries) = hints_value else {
            return Err("hints must be an array".to_string());
        };
        if entries.len() > MAX_HINTS {
            return Err("invalid MOD id or hint count".to_string());
        }
        let mut next = BTreeMap::new();
        for entry in entries {
            let Json::Obj(mut hint_obj) = entry else {
                return Err("hint must be an object".to_string());
            };
            reject_unknown(&hint_obj, &["type_key", "kind", "condition", "evidence"])?;
            let type_key = take_string(&mut hint_obj, "type_key")?;
            let kind_raw = take_string(&mut hint_obj, "kind")?;
            let condition_raw = take_string(&mut hint_obj, "condition")?;
            let evidence = take_string(&mut hint_obj, "evidence")?;
            if type_key.len() > 128 || evidence.trim().is_empty() || evidence.len() > 512 {
                return Err("invalid hint key/evidence".to_string());
            }
            let kind = HintKind::parse(&kind_raw).ok_or_else(|| "unknown hint kind".to_string())?;
            let condition = HintCondition::parse(&condition_raw)
                .ok_or_else(|| "unknown hint condition".to_string())?;
            let key = type_key.to_ascii_uppercase();
            let profile = self.profiles.get(&key).ok_or_else(|| "unknown type".to_string())?;
            if matches!(condition, HintCondition::Loaded | HintCondition::LoadedAndDeployed)
                && profile.service.seats == 0
            {
                return Err("loaded hint on a type without a native seat".to_string());
            }
            let hint = SemanticHint { type_key, kind, condition, evidence };
            if next.insert(key, hint).is_some() {
                return Err("duplicate type hint".to_string());
            }
        }
        self.hints = next;
        Ok(self.hints.len())
    }
}

fn reject_unknown(map: &BTreeMap<String, Json>, allowed: &[&str]) -> Result<(), String> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown field {}", key));
        }
    }
    Ok(())
}
fn take_i64(map: &mut BTreeMap<String, Json>, key: &str) -> Result<i64, String> {
    match map.remove(key) {
        Some(Json::Num(value)) => Ok(value),
        Some(_) => Err(format!("{} must be an integer", key)),
        None => Err(format!("missing {}", key)),
    }
}
fn take_string(map: &mut BTreeMap<String, Json>, key: &str) -> Result<String, String> {
    match map.remove(key) {
        Some(Json::Str(value)) => Ok(value),
        Some(_) => Err(format!("{} must be a string", key)),
        None => Err(format!("missing {}", key)),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> JsonParser<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Json, String> {
        std::str::from_utf8(bytes).map_err(|_| "invalid utf8".to_string())?;
        let mut parser = Self { bytes, pos: 0 };
        parser.ws();
        let value = parser.value(0)?;
        parser.ws();
        if parser.pos != parser.bytes.len() {
            return Err("trailing json".to_string());
        }
        Ok(value)
    }
    fn ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t')
        {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> { self.bytes.get(self.pos).copied() }
    fn bump(&mut self, expected: u8) -> Result<(), String> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err("unexpected json token".to_string())
        }
    }
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > 16 {
            return Err("json nesting limit".to_string());
        }
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => {
                self.literal(b"true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok(Json::Bool(false))
            }
            Some(b'n') => {
                self.literal(b"null")?;
                Ok(Json::Null)
            }
            Some(b'-') | Some(b'0'..=b'9') => Ok(Json::Num(self.number()?)),
            _ => Err("unexpected json value".to_string()),
        }
    }
    fn literal(&mut self, expected: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Ok(())
        } else {
            Err("bad json literal".to_string())
        }
    }
    fn object(&mut self, depth: usize) -> Result<Json, String> {
        self.bump(b'{')?;
        let mut map = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(map));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            self.bump(b':')?;
            let value = self.value(depth + 1)?;
            if map.insert(key, value).is_some() {
                return Err("duplicate json field".to_string());
            }
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("bad json object".to_string()),
            }
        }
        Ok(Json::Obj(map))
    }
    fn array(&mut self, depth: usize) -> Result<Json, String> {
        self.bump(b'[')?;
        let mut values = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(values));
        }
        loop {
            values.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("bad json array".to_string()),
            }
        }
        Ok(Json::Arr(values))
    }
    fn string(&mut self) -> Result<String, String> {
        self.bump(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self.peek().ok_or_else(|| "unterminated json string".to_string())?;
            if byte == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if byte == b'\\' {
                self.pos += 1;
                let escape = self.peek().ok_or_else(|| "bad json escape".to_string())?;
                self.pos += 1;
                match escape {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.hex4()?;
                        let ch = char::from_u32(u32::from(code))
                            .ok_or_else(|| "bad unicode escape".to_string())?;
                        out.push(ch);
                    }
                    _ => return Err("bad json escape".to_string()),
                }
                continue;
            }
            if byte < 0x20 {
                return Err("control char in json string".to_string());
            }
            let rest = std::str::from_utf8(&self.bytes[self.pos..])
                .map_err(|_| "invalid utf8".to_string())?;
            let ch = rest.chars().next().ok_or_else(|| "unterminated json string".to_string())?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
    }
    fn hex4(&mut self) -> Result<u16, String> {
        let mut value = 0u16;
        for _ in 0..4 {
            let byte = self.peek().ok_or_else(|| "bad unicode escape".to_string())?;
            self.pos += 1;
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err("bad unicode escape".to_string()),
            };
            value = (value << 4) | u16::from(digit);
        }
        Ok(value)
    }
    fn number(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err("bad json number".to_string());
        }
        if matches!(self.peek(), Some(b'.') | Some(b'e') | Some(b'E')) {
            return Err("non-integer json number".to_string());
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid utf8".to_string())?;
        text.parse::<i64>().map_err(|_| "bad json number".to_string())
    }
}

#[cfg(test)]
mod knowledge_tests {
    use super::*;

    fn fixture_units() -> Vec<UnitSpec> {
        vec![
            UnitSpec::new("GUN", 300),
            UnitSpec::new("PLATE", 500),
            UnitSpec::new("SOFT", 100),
            UnitSpec::new("APC", 200).with_seats(5),
        ]
    }
    fn hint_json(rule_identity: u64, condition: &str) -> String {
        format!(
            "{{\"schema_version\":1,\"mod_id\":\"fixture\",\"rule_identity\":\"{:016x}\",\"hints\":[{{\"type_key\":\"gun\",\"kind\":\"stand_off_support\",\"condition\":\"{}\",\"evidence\":\"fixture\"}}]}}",
            rule_identity, condition
        )
    }

    #[test]
    fn query_budget_never_spends_partial_cost_or_underflows() {
        let mut budget = QueryBudget::new(3);
        assert!(!budget.take(4));
        assert_eq!(budget.remaining(), 3);
        assert!(!budget.take(usize::MAX));
        assert_eq!(budget.remaining(), 3);
        assert!(budget.take(3));
        assert!(!budget.take(1));
        assert_eq!(budget.remaining(), 0);
        assert!(budget.take(0));
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn compile_preserves_absolute_strength_and_seats() {
        let k = Knowledge::compile(0x1234, fixture_units());
        assert_eq!(k.profile_count(), 4);
        assert_eq!(k.profile("gun").unwrap().strength, 300);
        assert_eq!(k.profile("GUN").unwrap().service.seats, 0);
        assert_eq!(k.profile("apc").unwrap().service.seats, 5);
        assert_eq!(k.unknown_records(), 0);
        assert!(k.profile("missing").is_none());
    }

    #[test]
    fn hints_are_identity_scoped_atomic_and_cannot_grant_seats() {
        let mut k = Knowledge::compile(0xfeed, fixture_units());
        let valid = hint_json(k.rule_identity, "any");
        assert_eq!(k.load_hints(valid.as_bytes()).unwrap(), 1);
        assert_eq!(k.hint("GUN").unwrap().kind, HintKind::StandOffSupport);
        assert_eq!(k.hint_count(), 1);
        // Loaded hint on a type with zero native seats is rejected.
        let loaded = hint_json(k.rule_identity, "loaded");
        assert!(k.load_hints(loaded.as_bytes()).is_err());
        // Foreign rule identity is rejected.
        let foreign = hint_json(0xbeef, "any");
        assert!(k.load_hints(foreign.as_bytes()).is_err());
        // Rejections were atomic: prior hint and native seats unchanged.
        assert_eq!(k.hint_count(), 1);
        assert_eq!(k.hint("gun").unwrap().condition, HintCondition::Any);
        assert_eq!(k.profile("GUN").unwrap().service.seats, 0);
        assert_eq!(k.profile("apc").unwrap().service.seats, 5);
        // LoadedAndDeployed requires both facts.
        assert!(!HintCondition::LoadedAndDeployed.applies(true, false));
        assert!(!HintCondition::LoadedAndDeployed.applies(false, true));
        assert!(HintCondition::LoadedAndDeployed.applies(true, true));
        assert!(HintCondition::Loaded.applies(true, false));
    }

    #[test]
    fn hints_reject_unknown_duplicate_oversized_and_malformed_fields_atomically() {
        let mut k = Knowledge::compile(7, fixture_units());
        let valid = hint_json(7, "any");
        assert_eq!(k.load_hints(valid.as_bytes()).unwrap(), 1);
        let duplicate = format!(
            "{{\"schema_version\":1,\"mod_id\":\"mod\",\"rule_identity\":\"{:016x}\",\"hints\":[{{\"type_key\":\"gun\",\"kind\":\"screening\",\"condition\":\"any\",\"evidence\":\"a\"}},{{\"type_key\":\"GUN\",\"kind\":\"air_cover\",\"condition\":\"any\",\"evidence\":\"b\"}}]}}",
            7u64
        );
        assert!(k.load_hints(duplicate.as_bytes()).is_err());
        let unknown = format!(
            "{{\"schema_version\":1,\"mod_id\":\"mod\",\"rule_identity\":\"{:016x}\",\"extra\":1,\"hints\":[]}}",
            7u64
        );
        assert!(k.load_hints(unknown.as_bytes()).is_err());
        let unknown_hint_field = format!(
            "{{\"schema_version\":1,\"mod_id\":\"mod\",\"rule_identity\":\"{:016x}\",\"hints\":[{{\"type_key\":\"gun\",\"kind\":\"screening\",\"condition\":\"any\",\"evidence\":\"a\",\"extra\":true}}]}}",
            7u64
        );
        assert!(k.load_hints(unknown_hint_field.as_bytes()).is_err());
        assert!(k.load_hints(&vec![b' '; MAX_KNOWLEDGE_BYTES + 1]).is_err());
        assert!(k.load_hints(b"{\"schema_version\":1}").is_err());
        assert_eq!(k.hint_count(), 1);
        assert_eq!(k.hint("GUN").unwrap().kind, HintKind::StandOffSupport);
    }

    #[test]
    fn strike_intel_access_defaults_to_delayed_and_requires_explicit_host_grant() {
        assert_eq!(StrikeIntelAccess::default(), StrikeIntelAccess::DelayedPublicWarnings);
        assert!(StrikeIntelAccess::default().allows_public_warning());
        assert!(!StrikeIntelAccess::default().allows_immediate_target());
        assert_eq!(StrikeIntelAccess::default().immediate_target(Some((10u16, 20u16))), None);
        assert_eq!(
            StrikeIntelAccess::from_host_authorization(false),
            StrikeIntelAccess::DelayedPublicWarnings
        );
        assert!(!StrikeIntelAccess::from_host_authorization(false).allows_immediate_target());
        assert_eq!(
            StrikeIntelAccess::from_host_authorization(true),
            StrikeIntelAccess::ImmediateHostGranted
        );
        assert!(StrikeIntelAccess::from_host_authorization(true).allows_immediate_target());
        assert_eq!(
            StrikeIntelAccess::from_host_authorization(true).immediate_target(Some((10u16, 20u16))),
            Some((10u16, 20u16))
        );
        assert_eq!(
            StrikeIntelAccess::from_host_authorization(true).immediate_target::<(u16, u16)>(None),
            None
        );
    }
}
