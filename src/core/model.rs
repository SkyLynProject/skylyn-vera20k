use std::collections::BTreeSet;

pub type Tick = u64;
/// Assigned by the adapter; a raw entity handle is not a lifetime guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorId {
    pub session: u64,
    pub native: i64,
    pub incarnation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(pub u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Domain {
    Production,
    Forces,
    Abilities,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupScope {
    Inside,
    Outside,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delegation {
    pub production: bool,
    pub forces: bool,
    pub abilities: bool,
    /// Native strategic super-weapon claim; independent of unit abilities.
    pub super_weapons: bool,
    pub group_scope: GroupScope,
}
impl Default for Delegation {
    fn default() -> Self {
        Self {
            production: false,
            forces: false,
            abilities: false,
            super_weapons: false,
            group_scope: GroupScope::Outside,
        }
    }
}
impl Delegation {
    pub fn domain_enabled(&self, domain: Domain) -> bool {
        match domain {
            Domain::Production => self.production,
            Domain::Forces => self.forces,
            Domain::Abilities => self.abilities,
        }
    }
    /// Unknown membership never expands the authorized set.
    pub fn allows_entity(&self, domain: Domain, grouped: Option<bool>) -> bool {
        self.domain_enabled(domain)
            && match (self.group_scope, grouped) {
                (GroupScope::Inside, Some(true)) | (GroupScope::Outside, Some(false)) => true,
                _ => false,
            }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Authority {
    pub epoch: u64,
    pub allowed: BTreeSet<(ActorId, Domain)>,
}
impl Authority {
    pub fn permits(&self, actor: ActorId, domain: Domain) -> bool {
        self.allowed.contains(&(actor, domain))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resource {
    Actor(ActorId),
    /// Game-defined resource identity; e.g. transport seat or a factory line.
    Shared(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact<T> {
    Known(T),
    Unknown,
    Stale(T),
}
impl<T> Fact<T> {
    pub fn known(&self) -> Option<&T> {
        if let Self::Known(v) = self {
            Some(v)
        } else {
            None
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    RouteSupport,
    ExternalResource(Resource),
    Observation,
}
/// L3 can decide how to act; it cannot mint resource leases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActorOutput<A> {
    Step(A),
    Need(Need),
    Wait,
}

/// Deployment role for the shared SkyLyn backend. The same core/runtime serves
/// both roles, but authorization and observation scope remain role-specific.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Host-selected StandardPlayer seat; uses ticketed synchronous orders.
    StandardPlayerBot,
    /// Client viewer delegation; uses TicketlessObserved client orders and
    /// requires room permission plus explicit user opt-in.
    ClientCopilot,
}

/// Source-level effective capability inputs. Authorization is the conjunction
/// of role admission, host capability, room/seat grant, explicit consent,
/// current actor generation/authority epoch, and legal observation. A single
/// `autonomous` switch is never a substitute for this conjunction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleCapability {
    pub role: Role,
    pub role_admitted: bool,
    pub host_capability: bool,
    pub room_or_seat_granted: bool,
    pub explicit_consent: bool,
    pub domain_grant: Delegation,
    pub actor_generation_current: bool,
    pub authority_epoch_current: bool,
    pub legal_observation: bool,
}
impl RoleCapability {
    /// True only when every independent admission axis and the exact domain/
    /// group grant are present. Unknown group membership fails closed.
    pub fn effective(&self, domain: Domain, grouped: Option<bool>) -> bool {
        self.role_admitted
            && self.host_capability
            && self.room_or_seat_granted
            && self.explicit_consent
            && self.actor_generation_current
            && self.authority_epoch_current
            && self.legal_observation
            && self.domain_grant.allows_entity(domain, grouped)
    }
}

#[cfg(test)]
mod role_capability_tests {
    use super::*;
    fn base(role: Role) -> RoleCapability {
        RoleCapability {
            role,
            role_admitted: true,
            host_capability: true,
            room_or_seat_granted: true,
            explicit_consent: true,
            domain_grant: Delegation {
                forces: true,
                ..Delegation::default()
            },
            actor_generation_current: true,
            authority_epoch_current: true,
            legal_observation: true,
        }
    }
    #[test]
    fn effective_capability_requires_every_axis_and_exact_domain_group() {
        let bot = base(Role::StandardPlayerBot);
        assert!(bot.effective(Domain::Forces, Some(false)));
        assert!(!bot.effective(Domain::Production, Some(false)));
        assert!(!bot.effective(Domain::Forces, Some(true)));
        assert!(!bot.effective(Domain::Forces, None));
        for mutate in [
            |c: &mut RoleCapability| c.role_admitted = false,
            |c: &mut RoleCapability| c.host_capability = false,
            |c: &mut RoleCapability| c.room_or_seat_granted = false,
            |c: &mut RoleCapability| c.explicit_consent = false,
            |c: &mut RoleCapability| c.actor_generation_current = false,
            |c: &mut RoleCapability| c.authority_epoch_current = false,
            |c: &mut RoleCapability| c.legal_observation = false,
            |c: &mut RoleCapability| c.domain_grant.forces = false,
        ] {
            let mut c = base(Role::ClientCopilot);
            mutate(&mut c);
            assert!(!c.effective(Domain::Forces, Some(false)));
        }
        assert!(base(Role::ClientCopilot).effective(Domain::Forces, Some(false)));
    }
}
