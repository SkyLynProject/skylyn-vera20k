//! AP-018/AP-020-P1 core control-board pure models: manual-scope filtering of
//! proposed orders/intents/attachments/multi-actor commands and bounded order
//! history / issued-actor indexes. This module owns no lease or command queue;
//! runtime adapters map their Outbox/Action to these exact ActorId-keyed
//! helpers before native submission (see HOOK-12H-08).

use crate::core::{ActorId, Tick};
use std::collections::{BTreeMap, BTreeSet};

/// Exact cooldown used by both linear order history and its projection.
pub const ORDER_ISSUE_COOLDOWN: Tick = 15;
/// Native `board.rs::INTENT_ISSUE_COOLDOWN`: the board-held house-intent
/// debounce term. Only exact requests already admitted `Queued` consume it.
pub const INTENT_ISSUE_COOLDOWN: Tick = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardWork {
    Production,
    Forces,
    Abilities,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoPlayDomains {
    pub production: bool,
    pub forces: bool,
    pub abilities: bool,
}

impl AutoPlayDomains {
    pub const ALL: Self = Self { production: true, forces: true, abilities: true };
    pub const NONE: Self = Self { production: false, forces: false, abilities: false };
    pub const fn any(&self) -> bool {
        self.production || self.forces || self.abilities
    }
    pub fn admits_work(&self, work: BoardWork) -> bool {
        match work {
            BoardWork::Production => self.production,
            BoardWork::Forces => self.forces,
            BoardWork::Abilities => self.abilities,
        }
    }
    pub fn admits_command(&self, command: &BoardCommand) -> bool {
        self.admits_work(command.work())
    }
    pub fn admits_intent(&self, intent: &BoardIntent) -> bool {
        self.admits_work(intent.work())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardGoal {
    Guard,
    Move { cell: (u16, u16) },
    Attack { target: ActorId },
}
impl BoardGoal {
    pub fn work(self) -> BoardWork {
        match self {
            Self::Guard | Self::Move { .. } | Self::Attack { .. } => BoardWork::Forces,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardCommand {
    Stop { entity_id: ActorId },
    QueueProduction { type_id: u32 },
    Attack { attacker_id: ActorId, target_id: ActorId },
    SetRally { rx: u16, ry: u16, producer_ids: Vec<ActorId> },
    LaunchSuperWeapon { sw_type_id: u32, cell: (u16, u16) },
    /// Native GUI-owned selection/control-group/exit/destruct commands. A bot
    /// must never rewrite these; present so the pre-submit gate can deny them.
    Select { entity_ids: Vec<ActorId>, additive: bool },
    AssignControlGroup { group: u8, entity_ids: Vec<ActorId> },
    ExitMatch,
    Destruct,
    /// Native bot_command_allowed explicitly permits Cheer (no actor/domain
    /// side effect); it still passes through the common gate.
    Cheer,
}
impl BoardCommand {
    /// The exact issuing/authorizing actor. Attack target is only a reference
    /// and is never an issuing actor; house-scoped and GUI-scoped commands have
    /// no actor.
    pub fn actor_of(&self) -> Option<ActorId> {
        match self {
            Self::Stop { entity_id } => Some(*entity_id),
            Self::Attack { attacker_id, .. } => Some(*attacker_id),
            Self::QueueProduction { .. } | Self::SetRally { .. }
            | Self::LaunchSuperWeapon { .. } | Self::Select { .. }
            | Self::AssignControlGroup { .. } | Self::ExitMatch
            | Self::Destruct | Self::Cheer => None,
        }
    }
    pub fn work(&self) -> BoardWork {
        match self {
            Self::QueueProduction { .. } | Self::SetRally { .. } => BoardWork::Production,
            Self::LaunchSuperWeapon { .. } => BoardWork::Abilities,
            Self::Stop { .. } | Self::Attack { .. } | Self::Select { .. }
            | Self::AssignControlGroup { .. } | Self::ExitMatch
            | Self::Destruct | Self::Cheer => BoardWork::Forces,
        }
    }
}
/// Native command classification/filter helpers (board.rs). Kept as free
/// functions as well as BoardCommand methods for a direct native port.
pub fn actor_of(command: &BoardCommand) -> Option<ActorId> { command.actor_of() }
pub fn belongs_to_production(command: &BoardCommand) -> bool {
    matches!(command, BoardCommand::QueueProduction { .. } | BoardCommand::SetRally { .. })
}
pub fn belongs_to_abilities(command: &BoardCommand) -> bool {
    matches!(command, BoardCommand::LaunchSuperWeapon { .. })
}
/// Native bot_command_allowed: an actor-scoped command, production/abilities
/// work, or the explicit Cheer exception are allowed. Selection/control-group
/// rewrites, exit-match and destruct are denied.
pub fn bot_command_allowed(command: &BoardCommand) -> bool {
    actor_of(command).is_some() || belongs_to_production(command)
        || belongs_to_abilities(command) || matches!(command, BoardCommand::Cheer)
}
/// Pre-submit filter for bot-originated command queues: removes and returns
/// denied commands in original order. Preserve other outbox APIs untouched.
pub fn filter_bot_commands(commands: &mut Vec<BoardCommand>) -> Vec<BoardCommand> {
    let mut denied = Vec::new();
    commands.retain(|command| {
        if bot_command_allowed(command) {
            true
        } else {
            denied.push(command.clone());
            false
        }
    });
    denied
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardIntent {
    SellBuilding { entity_id: ActorId },
    QueueProduction { type_id: u32 },
    LaunchSuperWeapon { sw_type_id: u32, cell: (u16, u16) },
}
impl BoardIntent {
    pub fn actor(&self) -> Option<ActorId> {
        match self {
            Self::SellBuilding { entity_id } => Some(*entity_id),
            Self::QueueProduction { .. } | Self::LaunchSuperWeapon { .. } => None,
        }
    }
    pub fn work(&self) -> BoardWork {
        match self {
            Self::SellBuilding { .. } | Self::QueueProduction { .. } => BoardWork::Production,
            Self::LaunchSuperWeapon { .. } => BoardWork::Abilities,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardOrder {
    pub actor: ActorId,
    pub goal: BoardGoal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardAttachment {
    pub actor: ActorId,
    pub kind: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct ControlOutbox {
    pub orders: Vec<BoardOrder>,
    pub intents: Vec<BoardIntent>,
    pub attachments: Vec<BoardAttachment>,
    pub commands: Vec<BoardCommand>,
    /// Cohort membership is keyed by exact attack target ActorId and is kept
    /// intact by manual filtering: a manual supporter never lets remaining
    /// guns bypass all-or-none admission elsewhere.
    pub attack_cohorts: BTreeMap<ActorId, BTreeSet<ActorId>>,
}
/// Native-style aliases for the pure control outbox model.
pub type Outbox = ControlOutbox;
pub type Command = BoardCommand;
pub type Intent = BoardIntent;
impl ControlOutbox {
    pub fn order(&mut self, actor: ActorId, goal: BoardGoal) {
        self.orders.push(BoardOrder { actor, goal });
    }
    pub fn intent(&mut self, intent: BoardIntent) { self.intents.push(intent); }
    pub fn attach(&mut self, actor: ActorId, kind: &'static str) {
        self.attachments.push(BoardAttachment { actor, kind });
    }
    pub fn command(&mut self, command: BoardCommand) { self.commands.push(command); }
    pub fn require_attack_cohort(&mut self, target: ActorId, members: BTreeSet<ActorId>) {
        self.attack_cohorts.insert(target, members);
    }
    pub fn resolve(&mut self) {}
    /// Native ControlBoard command gate: drop denied bot commands before
    /// submission and return exactly what was refused.
    pub fn filter_bot_commands(&mut self) -> Vec<BoardCommand> {
        filter_bot_commands(&mut self.commands)
    }
}

/// Native PlayerAuthority input-priority leases: bound actor windows (90) and
/// house-domain windows (15) without creating commands or cancelling work.
pub const ACTOR_GRACE: Tick = 90;
pub const HOUSE_GRACE: Tick = 15;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerAuthority {
    reserved: BTreeSet<ActorId>,
    lease_until: BTreeMap<ActorId, Tick>,
    active: BTreeSet<ActorId>,
    /// Exclusive end ticks: production, forces, abilities.
    until: [Tick; 3],
    tick: Tick,
}
impl PlayerAuthority {
    pub fn active(&self) -> &BTreeSet<ActorId> { &self.active }
    pub fn reserved_count(&self) -> usize { self.reserved.len() }
    pub fn lease_count(&self) -> usize { self.lease_until.len() }
    pub fn tick(&self) -> Tick { self.tick }
    pub fn refresh(&mut self, tick: Tick, mut live_owned: impl FnMut(ActorId) -> bool) {
        self.tick = tick;
        self.reserved.retain(|id| live_owned(*id));
        self.lease_until.retain(|id, until| *until > tick && live_owned(*id));
        self.rebuild_active();
    }
    fn rebuild_active(&mut self) {
        self.active.clear();
        self.active.extend(self.reserved.iter().copied());
        self.active.extend(self.lease_until.keys().copied());
    }
    /// Mixed selection always reserves; only entirely reserved selection is
    /// handed back. Explicit release also clears that actor's short lease.
    pub fn toggle(&mut self, selected: &BTreeSet<ActorId>) -> Option<(bool, usize)> {
        if selected.is_empty() { return None; }
        let reserve = !selected.iter().all(|id| self.reserved.contains(id));
        for &id in selected {
            if reserve {
                self.reserved.insert(id);
            } else {
                self.reserved.remove(&id);
                self.lease_until.remove(&id);
            }
        }
        self.rebuild_active();
        Some((reserve, selected.len()))
    }
    pub fn effective(&self, requested: AutoPlayDomains) -> AutoPlayDomains {
        AutoPlayDomains {
            production: requested.production && self.tick >= self.until[0],
            forces: requested.forces && self.tick >= self.until[1],
            abilities: requested.abilities && self.tick >= self.until[2],
        }
    }
    fn actor(&mut self, id: ActorId) {
        let end = self.tick.saturating_add(ACTOR_GRACE);
        let old = self.lease_until.entry(id).or_default();
        *old = (*old).max(end);
    }
    fn domain(&mut self, slot: usize, ticks: Tick) {
        self.until[slot] = self.until[slot].max(self.tick.saturating_add(ticks));
    }
    /// Observe already-admitted own pending input. GUI presentation/selection
    /// commands do not reserve actors; Stop/Attack lease their exact actor;
    /// production/abilities/forces domains yield independently as in native.
    pub fn observe_pending(&mut self, command: &BoardCommand) {
        match command {
            BoardCommand::Select { .. } | BoardCommand::AssignControlGroup { .. } => return,
            BoardCommand::SetRally { producer_ids, .. } => {
                for &id in producer_ids { self.actor(id); }
                self.domain(0, HOUSE_GRACE);
            }
            BoardCommand::ExitMatch | BoardCommand::Destruct => {
                for slot in 0..3 { self.domain(slot, 1); }
            }
            _ => {
                if let Some(actor) = command.actor_of() { self.actor(actor); }
                if belongs_to_production(command) {
                    self.domain(0, HOUSE_GRACE);
                } else if belongs_to_abilities(command) {
                    self.domain(2, HOUSE_GRACE);
                } else if command.actor_of().is_none() {
                    self.domain(1, 1);
                }
            }
        }
    }
}

/// Pure core pending-input ControlBoard state machine. The host/Bot adapter
/// supplies live_owned facts and a think closure writing a ControlOutbox; this
/// model owns no Simulation/commands beyond filtering and notification.
#[derive(Clone, Debug, Default)]
pub struct ControlBoard {
    domains: AutoPlayDomains,
    authority: PlayerAuthority,
    authority_generation: u64,
}
impl ControlBoard {
    pub fn new(domains: AutoPlayDomains) -> Self {
        Self { domains, authority: PlayerAuthority::default(), authority_generation: 0 }
    }
    pub fn set_domains(&mut self, domains: AutoPlayDomains) { self.domains = domains; }
    pub fn domains(&self) -> AutoPlayDomains { self.domains }
    pub fn authority(&self) -> &PlayerAuthority { &self.authority }
    pub fn authority_generation(&self) -> u64 { self.authority_generation }
    pub fn effective_work(&self) -> AutoPlayDomains { self.authority.effective(self.domains) }
    pub fn manual_counts(&self) -> (usize, usize) {
        (self.authority.reserved_count(), self.authority.lease_count())
    }
    fn notify_new_manual_holds(&mut self, before: &BTreeSet<ActorId>,
        mut notify: impl FnMut(&[ActorId])) -> Vec<ActorId>
    {
        let handed: Vec<ActorId> = self.authority.active().difference(before)
            .copied().collect();
        if self.authority.active() != before {
            self.authority_generation = self.authority_generation.saturating_add(1);
        }
        if !handed.is_empty() { notify(&handed); }
        handed
    }
    pub fn toggle_manual_reservation(&mut self, tick: Tick,
        selected: &BTreeSet<ActorId>, mut live_owned: impl FnMut(ActorId) -> bool,
        mut notify: impl FnMut(&[ActorId])) -> Option<(bool, usize)>
    {
        self.authority.refresh(tick, &mut live_owned);
        let before = self.authority.active().clone();
        let result = self.authority.toggle(selected);
        self.authority.refresh(tick, &mut live_owned);
        self.notify_new_manual_holds(&before, &mut notify);
        result
    }
    /// Observe pending own commands, refresh active input guards, and notify
    /// only actors newly handed to the player (repeat observation is silent).
    pub fn respect_pending_input(&mut self, tick: Tick, pending: &[BoardCommand],
        mut live_owned: impl FnMut(ActorId) -> bool,
        mut notify: impl FnMut(&[ActorId])) -> Vec<ActorId>
    {
        self.authority.refresh(tick, &mut live_owned);
        let before = self.authority.active().clone();
        for command in pending { self.authority.observe_pending(command); }
        self.authority.refresh(tick, &mut live_owned);
        self.notify_new_manual_holds(&before, &mut notify)
    }
    /// One decision frame: refresh authority, yield completely when effective
    /// domains are paused, run think, filter manual/domain scope and denied bot
    /// commands, and return only submittable commands.
    pub fn step(&mut self, tick: Tick, mut live_owned: impl FnMut(ActorId) -> bool,
        think: impl FnOnce(&mut ControlOutbox)) -> Vec<BoardCommand>
    {
        self.authority.refresh(tick, &mut live_owned);
        let effective = self.authority.effective(self.domains);
        if !effective.any() { return Vec::new(); }
        let mut out = ControlOutbox::default();
        think(&mut out);
        let held = self.authority.active().clone();
        let _ = filter_manual_scope(&mut out, &held, self.domains, effective);
        let _ = filter_bot_commands(&mut out.commands);
        out.commands
    }
}

/// Filter temporary manual holds and requested-vs-effective domain yields
/// before the normal gate. Orders and intents removed are returned as
/// (suppressed, deferred, waiting) diagnostics; no native refusal is claimed.
pub fn filter_manual_scope(
    out: &mut ControlOutbox,
    held: &BTreeSet<ActorId>,
    requested: AutoPlayDomains,
    effective: AutoPlayDomains,
) -> (Vec<(ActorId, BoardGoal)>, Vec<(ActorId, BoardGoal)>, Vec<BoardIntent>) {
    let mut suppressed = Vec::new();
    let mut deferred = Vec::new();
    let mut waiting = Vec::new();
    if held.is_empty() && requested == effective {
        return (suppressed, deferred, waiting);
    }
    let yields = |work: BoardWork| requested.admits_work(work) && !effective.admits_work(work);
    out.orders.retain(|order| {
        if held.contains(&order.actor) {
            suppressed.push((order.actor, order.goal));
            false
        } else if yields(order.goal.work()) {
            deferred.push((order.actor, order.goal));
            false
        } else {
            true
        }
    });
    out.attachments.retain(|attachment| {
        !held.contains(&attachment.actor)
            && !(requested.forces && !effective.forces)
    });
    out.intents.retain(|intent| {
        let keep = !yields(intent.work())
            && intent.actor().is_none_or(|actor| !held.contains(&actor));
        if !keep {
            waiting.push(intent.clone());
        }
        keep
    });
    out.commands.retain_mut(|command| {
        if yields(command.work()) {
            return false;
        }
        if let BoardCommand::SetRally { producer_ids, .. } = command {
            producer_ids.retain(|actor| !held.contains(actor));
            return !producer_ids.is_empty();
        }
        command.actor_of().is_none_or(|actor| !held.contains(&actor))
    });
    (suppressed, deferred, waiting)
}

pub fn issued_actor_index(issued: &[BoardCommand]) -> BTreeSet<ActorId> {
    issued.iter().filter_map(BoardCommand::actor_of).collect()
}
pub fn issued_actor_lookup(
    issued: &[BoardCommand],
    index: Option<&BTreeSet<ActorId>>,
    actor: ActorId,
) -> bool {
    index.map_or_else(
        || issued.iter().any(|command| command.actor_of() == Some(actor)),
        |index| index.contains(&actor),
    )
}

pub fn order_history_contains(
    recent: &[(ActorId, BoardGoal, Tick)],
    tick: Tick,
    actor: ActorId,
    goal: &BoardGoal,
) -> bool {
    // A different intervening request supersedes the old duplicate window.
    recent
        .iter()
        .rev()
        .find(|entry| entry.0 == actor)
        .is_some_and(|entry| entry.1 == *goal
            && tick.saturating_sub(entry.2) < ORDER_ISSUE_COOLDOWN)
}

pub fn order_history_lookup(
    recent: &[(ActorId, BoardGoal, Tick)],
    tick: Tick,
    index: Option<&BTreeMap<ActorId, BoardGoal>>,
    actor: ActorId,
    goal: &BoardGoal,
) -> bool {
    index.map_or_else(
        || order_history_contains(recent, tick, actor, goal),
        |index| index.get(&actor) == Some(goal),
    )
}

pub fn remember_order(
    recent: &mut Vec<(ActorId, BoardGoal, Tick)>,
    index: Option<&mut BTreeMap<ActorId, BoardGoal>>,
    actor: ActorId,
    goal: BoardGoal,
    tick: Tick,
) {
    // The authoritative history and its insertion order stay unchanged.
    recent.push((actor, goal, tick));
    if let Some(index) = index {
        index.insert(actor, goal);
    }
}

pub fn order_history_index(
    recent: &[(ActorId, BoardGoal, Tick)],
    tick: Tick,
) -> BTreeMap<ActorId, BoardGoal> {
    let mut index = BTreeMap::new();
    for &(actor, goal, at) in recent {
        if tick.saturating_sub(at) < ORDER_ISSUE_COOLDOWN {
            index.insert(actor, goal);
        } else {
            index.remove(&actor);
        }
    }
    index
}

/// Native `control/board.rs::intent_on_cooldown` (also exposed to AI as
/// `Observation::intent_on_cooldown`): true when the exact same house intent
/// was already admitted `Queued` less than 15 ticks ago. This is only a
/// debounce query; it is not proof that native production completed.
pub fn intent_on_cooldown(
    recent: &[(BoardIntent, Tick)],
    tick: Tick,
    intent: &BoardIntent,
) -> bool {
    recent.iter().any(|(held, at)| {
        held == intent && tick.saturating_sub(*at) < INTENT_ISSUE_COOLDOWN
    })
}

/// Native board queued-intent bookkeeping order: append only after a
/// `Queued` receipt, then prune entries at the exclusive 15-tick boundary.
/// Deferred/refused requests must never be recorded here.
pub fn remember_queued_intent(
    recent: &mut Vec<(BoardIntent, Tick)>,
    intent: BoardIntent,
    tick: Tick,
) {
    recent.push((intent, tick));
    recent.retain(|(_, at)| tick.saturating_sub(*at) < INTENT_ISSUE_COOLDOWN);
}

#[cfg(test)]
mod control_board_tests {
    use super::*;

    fn actor(n: i64) -> ActorId {
        ActorId { session: 1, native: n, incarnation: 1 }
    }

    #[test]
    fn manual_filter_reaches_orders_intents_attachments_and_multi_actor_commands() {
        let a7 = actor(7);
        let a8 = actor(8);
        let target = actor(20);
        let mut out = ControlOutbox::default();
        out.order(a7, BoardGoal::Attack { target });
        out.order(a8, BoardGoal::Attack { target });
        out.require_attack_cohort(target, BTreeSet::from([a7, a8]));
        out.attach(a7, "retreat");
        out.intent(BoardIntent::SellBuilding { entity_id: a7 });
        out.command(BoardCommand::SetRally {
            rx: 20,
            ry: 20,
            producer_ids: vec![a7, a8],
        });
        out.resolve();
        let held = BTreeSet::from([a7]);
        let (suppressed, deferred, waiting) = filter_manual_scope(
            &mut out,
            &held,
            AutoPlayDomains::ALL,
            AutoPlayDomains::ALL,
        );
        assert_eq!(suppressed, vec![(a7, BoardGoal::Attack { target })]);
        assert!(deferred.is_empty());
        assert_eq!(waiting, vec![BoardIntent::SellBuilding { entity_id: a7 }]);
        assert!(out.attachments.is_empty());
        assert_eq!(out.orders.len(), 1);
        assert_eq!(out.orders[0].actor, a8);
        assert_eq!(out.attack_cohorts[&target], BTreeSet::from([a7, a8]));
        assert!(matches!(&out.commands[0],
            BoardCommand::SetRally { producer_ids, .. } if producer_ids == &vec![a8]));
    }

    #[test]
    fn manual_domain_yield_defers_without_claiming_native_refusal() {
        let a7 = actor(7);
        let mut out = ControlOutbox::default();
        out.order(a7, BoardGoal::Guard);
        out.intent(BoardIntent::LaunchSuperWeapon { sw_type_id: 1, cell: (20, 20) });
        out.intent(BoardIntent::QueueProduction { type_id: 2 });
        out.resolve();
        let effective = AutoPlayDomains {
            forces: false,
            abilities: false,
            ..AutoPlayDomains::ALL
        };
        let (suppressed, deferred, waiting) = filter_manual_scope(
            &mut out,
            &BTreeSet::new(),
            AutoPlayDomains::ALL,
            effective,
        );
        assert!(suppressed.is_empty());
        assert_eq!(deferred, vec![(a7, BoardGoal::Guard)]);
        assert_eq!(waiting.len(), 1);
        assert_eq!(out.intents.len(), 1);
        assert_eq!(out.intents[0], BoardIntent::QueueProduction { type_id: 2 });
    }

    #[test]
    fn order_index_preserves_exact_issued_actor_scope() {
        let a7 = actor(7);
        let a8 = actor(8);
        let a9 = actor(9);
        let a12 = actor(12);
        let a13 = actor(13);
        let mut issued = vec![
            BoardCommand::Stop { entity_id: a7 },
            BoardCommand::QueueProduction { type_id: 8 },
            BoardCommand::Attack { attacker_id: a9, target_id: a12 },
            BoardCommand::Stop { entity_id: a7 },
        ];
        let index = issued_actor_index(&issued);
        for actor in [a7, a8, a9, a12, a13] {
            assert_eq!(
                issued_actor_lookup(&issued, Some(&index), actor),
                issued_actor_lookup(&issued, None, actor)
            );
        }
        assert_eq!(index, BTreeSet::from([a7, a9]));
        issued.push(BoardCommand::Stop { entity_id: a13 });
        let next = issued_actor_index(&issued);
        assert!(issued_actor_lookup(&issued, Some(&next), a13));
        assert!(!next.contains(&a12), "attack target is never an issuing actor");
    }

    #[test]
    fn order_index_preserves_latest_attempt_and_expiry() {
        let a7 = actor(7);
        let a8 = actor(8);
        let a9 = actor(9);
        let a = BoardGoal::Guard;
        let b = BoardGoal::Move { cell: (5, 6) };
        // Nonmonotonic entries exercise the exact latest-record predicate.
        let mut recent = vec![(a7, a, 100), (a7, b, 80), (a8, b, 99)];
        let tick = 105;
        let mut index = order_history_index(&recent, tick);
        let assert_equal = |recent: &[(ActorId, BoardGoal, Tick)],
                            index: &BTreeMap<ActorId, BoardGoal>| {
            for actor in [a7, a8, a9] {
                for goal in [a, b] {
                    assert_eq!(
                        order_history_lookup(recent, tick, Some(index), actor, &goal),
                        order_history_lookup(recent, tick, None, actor, &goal)
                    );
                }
            }
        };
        assert_equal(&recent, &index);
        assert!(!order_history_lookup(&recent, tick, Some(&index), a7, &a));
        for (actor, goal) in [(a7, a), (a8, a), (a7, b), (a9, b), (a7, a)] {
            remember_order(&mut recent, Some(&mut index), actor, goal, tick);
            assert_equal(&recent, &index);
        }
        assert!(order_history_lookup(&recent, tick, Some(&index), a7, &a));
        assert!(!order_history_lookup(&recent, tick, Some(&index), a7, &b));
        let expiry = order_history_index(&recent, tick + ORDER_ISSUE_COOLDOWN);
        assert!(expiry.is_empty());
    }

    #[test]
    fn order_history_index_matches_linear_lookup_at_exact_cooldown_boundaries() {
        let a7 = actor(7);
        let a8 = actor(8);
        let a9 = actor(9);
        let a10 = actor(10);
        let guard = BoardGoal::Guard;
        let move_a = BoardGoal::Move { cell: (5, 6) };
        let move_b = BoardGoal::Move { cell: (6, 5) };
        let old = vec![
            (a7, guard, 1),
            (a7, move_a, 10),
            (a8, guard, 15),
            (a7, guard, 20),
            (a9, guard, 50),
        ];
        for tick in [0, 15, 16, 24, 25, 34, 35, 65] {
            let index = order_history_index(&old, tick);
            for actor in [a7, a8, a9, a10] {
                for goal in [guard, move_a, move_b] {
                    assert_eq!(
                        order_history_contains(&old, tick, actor, &goal),
                        index.get(&actor) == Some(&goal)
                    );
                }
            }
        }
    }

    #[test]
    fn player_authority_input_grace_is_bounded_and_independent_of_requested_switches() {
        let mut a = PlayerAuthority::default();
        a.refresh(10, |_| true);
        a.observe_pending(&BoardCommand::Stop { entity_id: actor(7) });
        a.observe_pending(&BoardCommand::QueueProduction { type_id: 1 });
        a.observe_pending(&BoardCommand::Select {
            entity_ids: vec![actor(8)],
            additive: false,
        });
        a.refresh(10, |_| true);
        assert_eq!(a.active(), &BTreeSet::from([actor(7)]));
        let requested = AutoPlayDomains::ALL;
        assert!(!a.effective(requested).production);
        assert!(a.effective(requested).forces && a.effective(requested).abilities);
        a.refresh(25, |_| true);
        assert_eq!(a.effective(requested), requested);
        a.refresh(99, |_| true);
        assert!(a.active().contains(&actor(7)));
        a.refresh(100, |_| true);
        assert!(a.active().is_empty());
        assert_eq!(a.effective(AutoPlayDomains::NONE), AutoPlayDomains::NONE);
        // Explicit reservation survives refresh; mixed selection reserves all.
        let mut auth = PlayerAuthority::default();
        auth.refresh(1, |_| true);
        assert_eq!(auth.toggle(&BTreeSet::new()), None);
        assert_eq!(auth.toggle(&BTreeSet::from([actor(7)])), Some((true, 1)));
        auth.refresh(10000, |_| true);
        assert_eq!(auth.active(), &BTreeSet::from([actor(7)]));
        assert_eq!(auth.toggle(&BTreeSet::from([actor(7), actor(8)])), Some((true, 2)));
        assert_eq!(auth.active(), &BTreeSet::from([actor(7), actor(8)]));
        assert_eq!(auth.toggle(&BTreeSet::from([actor(7)])), Some((false, 1)));
        assert_eq!(auth.active(), &BTreeSet::from([actor(8)]));
    }

    #[test]
    fn pending_input_notifies_once_and_paused_step_yields() {
        let a = actor(7);
        let b = actor(8);
        let mut board = ControlBoard::new(AutoPlayDomains::NONE);
        let mut notified: Vec<Vec<ActorId>> = Vec::new();
        let pending = [BoardCommand::Stop { entity_id: a }];
        let handed = board.respect_pending_input(10, &pending, |_| true, |actors| {
            notified.push(actors.to_vec());
        });
        assert_eq!(handed, vec![a]);
        assert_eq!(notified, vec![vec![a]]);
        assert_eq!(board.authority_generation(), 1);
        // Paused (domains NONE) step emits nothing.
        let issued = board.step(10, |_| true, |out| {
            out.command(BoardCommand::Stop { entity_id: a });
            out.command(BoardCommand::Stop { entity_id: b });
        });
        assert!(issued.is_empty());
        // Repeat pending observation must not notify again.
        board.respect_pending_input(10, &pending, |_| true, |actors| {
            notified.push(actors.to_vec());
        });
        assert_eq!(notified.len(), 1);
        assert_eq!(board.authority_generation(), 1);
        board.set_domains(AutoPlayDomains::ALL);
        let issued = board.step(10, |_| true, |out| {
            out.command(BoardCommand::Stop { entity_id: a });
            out.command(BoardCommand::Stop { entity_id: b });
            out.command(BoardCommand::Select {
                entity_ids: vec![b],
                additive: false,
            });
            out.command(BoardCommand::Cheer);
        });
        assert_eq!(issued, vec![
            BoardCommand::Stop { entity_id: b },
            BoardCommand::Cheer,
        ]);
    }

    #[test]
    fn bot_command_allowed_denies_selection_groups_exit_and_destruct() {
        let a7 = actor(7);
        let a8 = actor(8);
        assert!(!bot_command_allowed(&BoardCommand::AssignControlGroup {
            group: 0,
            entity_ids: vec![a7],
        }));
        assert!(!bot_command_allowed(&BoardCommand::Select {
            entity_ids: vec![a7],
            additive: false,
        }));
        assert!(!bot_command_allowed(&BoardCommand::ExitMatch));
        assert!(!bot_command_allowed(&BoardCommand::Destruct));
        // Native board.rs explicitly permits Cheer (no actor/domain side effect).
        assert!(bot_command_allowed(&BoardCommand::Cheer));
        assert!(bot_command_allowed(&BoardCommand::Stop { entity_id: a7 }));
        assert!(bot_command_allowed(&BoardCommand::QueueProduction { type_id: 1 }));
        assert!(bot_command_allowed(&BoardCommand::SetRally {
            rx: 1,
            ry: 2,
            producer_ids: vec![a7],
        }));
        assert!(bot_command_allowed(&BoardCommand::Attack {
            attacker_id: a7,
            target_id: a8,
        }));
        assert!(bot_command_allowed(&BoardCommand::LaunchSuperWeapon {
            sw_type_id: 1,
            cell: (2, 3),
        }));
        let denied_commands = vec![
            BoardCommand::Select { entity_ids: vec![a7], additive: false },
            BoardCommand::AssignControlGroup { group: 0, entity_ids: vec![a7] },
            BoardCommand::ExitMatch,
            BoardCommand::Destruct,
        ];
        let mut commands = vec![
            denied_commands[0].clone(),
            BoardCommand::Stop { entity_id: a7 },
            denied_commands[1].clone(),
            denied_commands[2].clone(),
            denied_commands[3].clone(),
            BoardCommand::Cheer,
            BoardCommand::QueueProduction { type_id: 1 },
        ];
        let denied = filter_bot_commands(&mut commands);
        assert_eq!(denied, denied_commands);
        assert_eq!(commands, vec![
            BoardCommand::Stop { entity_id: a7 },
            BoardCommand::Cheer,
            BoardCommand::QueueProduction { type_id: 1 },
        ]);
        let mut out = ControlOutbox::default();
        out.command(BoardCommand::ExitMatch);
        out.command(BoardCommand::Stop { entity_id: a8 });
        assert_eq!(out.filter_bot_commands(), vec![BoardCommand::ExitMatch]);
        assert_eq!(out.commands, vec![BoardCommand::Stop { entity_id: a8 }]);
    }

    #[test]
    fn intent_cooldown_matches_queued_history_and_exact_intent_identity() {
        let q1 = BoardIntent::QueueProduction { type_id: 7 };
        let q2 = BoardIntent::QueueProduction { type_id: 8 };
        let sw = BoardIntent::LaunchSuperWeapon { sw_type_id: 3, cell: (10, 12) };
        let sw_other_cell = BoardIntent::LaunchSuperWeapon { sw_type_id: 3, cell: (10, 13) };
        let sell = BoardIntent::SellBuilding { entity_id: actor(7) };
        let mut recent = Vec::new();
        assert!(!intent_on_cooldown(&recent, 100, &q1));
        remember_queued_intent(&mut recent, q1.clone(), 100);
        assert!(intent_on_cooldown(&recent, 100, &q1));
        assert!(intent_on_cooldown(&recent, 114, &q1));
        assert!(!intent_on_cooldown(&recent, 115, &q1),
            "15-frame term is exclusive");
        assert!(!intent_on_cooldown(&recent, 100, &q2),
            "type id is part of intent identity");
        remember_queued_intent(&mut recent, sw.clone(), 105);
        remember_queued_intent(&mut recent, sw_other_cell.clone(), 106);
        remember_queued_intent(&mut recent, sell.clone(), 110);
        assert!(intent_on_cooldown(&recent, 110, &q1));
        assert!(intent_on_cooldown(&recent, 110, &sw));
        assert!(intent_on_cooldown(&recent, 110, &sw_other_cell));
        assert!(!intent_on_cooldown(&recent, 110, &q2));
        // Prune on the next queued receipt drops entries whose age reached 15.
        remember_queued_intent(&mut recent, q2.clone(), 115);
        assert!(!intent_on_cooldown(&recent, 115, &q1));
        assert!(intent_on_cooldown(&recent, 115, &sw));
        assert!(intent_on_cooldown(&recent, 115, &sw_other_cell));
        assert!(intent_on_cooldown(&recent, 115, &sell));
        assert!(intent_on_cooldown(&recent, 115, &q2));
        // A future-stamped entry uses saturating elapsed zero, like native.
        assert!(intent_on_cooldown(&[(q1.clone(), 200)], 100, &q1));
        assert!(!intent_on_cooldown(&[(q1, 200)], 100, &q2));
    }
}
