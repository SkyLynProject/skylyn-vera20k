# AP022 → standard-player WASM Bot / source migration ledger

Status: round 20 source handoff candidate (2026-12-28); build and runtime acceptance pending. The maintainer authorized
the independent standard-player Bot only. Copilot/player takeover UI, cheat
configurations, formal qualification, publishing and gameplay/performance
claims are outside this stage. The local Agent owns build, test, real game
acceptance and performance tuning. This is not a new SkyLyn contract.

## Pinned inputs and working layout

| Input | Identity and role |
|---|---|
| SkyLyn specification | 49a03e6ddeeb82467ad4485127b56bb3079d37e6, frozen v2.0 with applicable confirmed decisions |
| Native AP022 | original archive SHA-256 `3bf9d9e815dde8ed1ce1e237823d0f92e7f4e455b53de62885021d4d4f44c71d`; recorded upstream tip `deba49cf56e331b8f012960c86539d642d02708f`; archive has no .git; 117 key files compared byte-exact |
| VERA20K host | `26a28fd2b20ecd9aab83aa98c4c3809b833ecae4`, shallow completion-draft checkout |
| SDK | `62ff7101f489691dc89c7961472f24f6eb2dd4bd`, Rust source same as old adapter pin before local edits |
| SkyLyn VERA20K | `e5fe9d4c4e2271822b701b07db284e4972e51262` plus the supplied Dec-26 reorganized working tree, NOT a clean checkout of HEAD |
| port/ap022-wasm | clean `e5fe9d4`; no Batch 1 source delta recovered |
| wasm-ai/module-dev | `e5fe9d4` + historical experimental changes; 8 modified files, recorded build used absolute external core path; old traces and patches are evidence, not active code |

Use sibling directories `development/{vera20k,wasm-sdk,skylyn-vera20k}`.
Original extracted archives under `audit/` stay read-only by convention.
The reorganized working tree is the selected base because the maintainer
explicitly preserved its layout and expected old behavior to be redeveloped.
Do not replace it with an older clean clone or indiscriminately apply the
module-dev experiment (especially its zero-budget-to-unlimited conversion).
Do not publish a path-pinned SDK or repoint Copilot. Use the existing domain
layout; do not create five mandatory processes.

## Actual starting paths

* Native default is `src/sim/strategy/assist/mod.rs::AssistBrain::think`;
  `src/app/in_game_dispatch/autoplay_controls.rs` selects it unless
  `VERA20K_BRAIN=v2`. The standalone `autoplay/src/` crate is the older
  comparison implementation, not the behavior target. Native `Brain`
  receives rules and legal Observation, writes Outbox; ControlBoard/Host
  admit and native simulation executes. Native admission and execution
  callbacks in AssistBrain are distinct from the decision.
* Guest `adapters/vera20k-bot/src/lib.rs::tick` sees its seat/grant, calls
  shared `host::tick` → `survey` → `Runtime::advance` → Gateway →
  `Port::submit` → Bot `send`. Shared adapters own projection, not policy.
* Host selects StandardPlayer, loads `SimModule::load_copilot` with the
  additive provisional `vera:copilot@1.0` namespace. It applies
  `StandardSeatView` and admits through `queue_order_at`, normal
  `SimHost::order`, pending native queue and receiver. No extra simulation
  write channel. Only synchronous seat in the first stage.

AP022 L3 strategic purpose → SkyLyn L1; AP022 L2 task/coordination → L2;
AP022 L1 local choice and realization → L3/L4; shared rule/spatial knowledge
→ L0 plus L2-owned dynamic observation as appropriate. Host owns actual
authority and native effects. L0 does not become a scheduler or veto chain.

## Capability migration inventory

This is a **source coverage map**, not parity or a list of passed tests.
`REFERENCE` = AP022 retained; `CANDIDATE` = target has related code but no
AP022 behavior closure established; `IMPLEMENTED-SOURCE` = this round
attached a specific real source path, tests yet unrun. All capability rows
below have native reference and are CANDIDATE/UNTESTED in the new Bot.
The file list covers all 67 Rust files under native AssistBrain (including
4 nested advance, 3 order/test, and 2 other test files). Cross-family
dependencies are expected; each source appears once for coverage.

| Family / responsibility | AP022 AssistBrain files (under `src/sim/strategy/assist/`) | Current candidate owner in SkyLyn | Required real result / key boundary |
|---|---|---|---|
| Runtime, collections, lifecycle (L2/L4) | mod.rs, census.rs, tasks.rs, tracked.rs, capability_receipt.rs, task_receipt.rs, perf.rs | core/{coordination,gateway,snapshot,migration_trace}.rs; ra2/runtime.rs, shared/census.rs, adapters/shared/host.rs | complete lawful own census, current intentions, pending task identity, actual outcomes and bounded cost; partial page ≠ empty roster |
| Economy and production (L1/L2/L0) | economy.rs, ore.rs, build.rs, build/tests.rs, investment.rs, expand.rs, regional_production.rs, factory_handoff.rs, asset_recovery.rs, recycle.rs | l0/{economy,finance,mining,ore,opening,placement,investment,build_candidates,technology}.rs; operations/{investment,expansion,expansion_funding,recovery,regional}.rs; runtime/{service,reinforce,economy_ops,aux_production,maintenance,expansion,long_game}.rs | deploy, build refinery/power/tech, mine and expand; native owner price, spent/balance, real paid/ready identities and factory ownership, repair/sell/rebuild only when beneficial |
| Organizational force and production composition (L1/L2/L0) | composition.rs, composition/tests.rs, army.rs, squads.rs, readiness.rs, mobilization.rs | shared/{composition,team}.rs; l0/{roles,role_table,combat,naval_purchase}.rs, l0/policy/{army,mobilization,readiness}_policy.rs; runtime/{reinforce,campaign,front}.rs, front/formation.rs | actually deliver main force, screen, fire support, AA as viable needs; no undelivered member counted |
| Strategy, theater and operational continuity (L1/L2) | plan.rs, doctrine.rs, strategy.rs, strategic_board.rs, campaign.rs, operations.rs, mission.rs, convergence.rs | l0/policy/{plan,doctrine,strategy,strategic_board,campaign,convergence}_policy.rs; runtime/{campaign,theater,long_game,front}.rs; operations/{joint,regional}.rs | objectives and continuing campaigns use actual resources and observable progress; reconsider valid opportunities without thrashing |
| Reconnaissance and safe movement (L0/L1/L3/L4) | recon.rs, intelligence.rs, frontier.rs, terrain.rs, navigation.rs, threats.rs, site_risk.rs, safety.rs, avoidance.rs, unstuck.rs | l0/{frontier,graph,navigation,site_risk,tactical}.rs; l0/policy/{recon,intelligence,terrain,safety}_policy.rs; operations/{walk,recovery}.rs; runtime/{front,ground_ops,mobility}.rs | legal explored/current-visible split, last-observed memory, risk and reachability, recovery without omniscient route/hidden object reads |
| Ground fire and action selection (L0/L3/L4) | advance.rs, advance/ordinary.rs, advance/targets.rs, advance/assault.rs, advance/fire_support.rs, tactics.rs, micro.rs, dodge.rs, kite.rs, fallback.rs, siege_counter.rs, pilots.rs | l0/{combat,tactical,siege_counter}.rs; operations/{micro,screen,breach,native_orders}.rs; runtime/front/{engagement,tactical,formation,rotation}.rs; runtime/ground_ops.rs | legal compatible weapon and target, attack/move/retreat/kite/dodge continuous as appropriate, do not replace a productive native action with repetitive orders |
| Specialist mission, access and capture (L1/L2/L3/L4) | orders.rs, orders/common.rs, orders/mining.rs, orders/tests.rs, asset_ops.rs, capture_access.rs, escort.rs, joint_ops.rs | operations/{capture,raid,special,transport,joint}.rs; runtime/{specialist,economy_ops,hospital,mobility}.rs; specialist/group.rs, mobility/joint.rs | engineer capture/repair, spy, garrison, transport delivery and real ownership, miner jobs; exact target and actor authority; partial delivery persists |
| Local abilities, combinations and defense (L0/L2/L3/L4) | advanced.rs, combinations.rs, fortifications.rs, walls.rs | l0/{fortification,walls,special_buildings,super_area}.rs; l0/policy/combination_policy.rs; operations/{ability,shield_ops,breach,special}.rs; runtime/{ability,defense,ground_ops,hospital,specialist}.rs | native IFV/open-topped/passenger mechanisms, deployment and useful support; recognize actual rule modes, neither assume nor activate unknown special effects |
| Naval / aircraft / super weapons (L1/L2/L3/L4) | naval.rs, super_ops.rs | l0/{naval,naval_purchase,super_area,chrono}.rs; operations/{chrono_ops,super_ops,transport}.rs; runtime/{mobility,theater,ability}.rs | real route, cargo, fuel/ammo/pad/launch and safe delivery/attack; native discharge & effect not proposal |

### Native dependency surface (not copies into the Bot)

| Source | Owner to preserve / work needed |
|---|---|
| control/{brain,board,budget,intent,mod,external,player_authority}.rs | Guest L2/L4 contracts and native Host admission; no engine imports into core; player interaction not first-stage scope |
| control/{observation,perception,knowledge_query,placement,spatial_field}.rs | Host legal read and L0 query semantics; L2 dynamic observations; separate observed / estimated / missing; actual version and completeness |
| control/micro.rs; behavior/{engagement,goal,order,view,mod}.rs | L3/L4 native goal, command execution and macro/micro; investigate ordinary player-equivalent routes before adding mechanisms |
| behavior/managed/{mod,kite,spy_approach,air_split,retreat}.rs | reusable ordinary legal native action where exposed; otherwise equivalent Guest logic with native feedback; explicitly unsupported if not possible |
| sim/command_feedback.rs, sim/world/command_schedule.rs, sim/world/autoplay_compat.rs | original first-hand admission/execution/effect hooks; Host retains authority and may expose narrowly scoped facts/receipts |
| sim/autoplay/*, app/match_runtime/autoplay_session.rs, app/in_game_dispatch/autoplay_controls.rs | native installation, stepping and player scope reference; independent Bot uses its authenticated simulation seat, does not reproduce UI |
| autoplay/src/* | historical v2 comparator; not a second strategy to merge |
| autoplay/docs/{coverage,spec,architecture,skylyn-ap022-native}.md, autoplay/benchmarks/v41.json, tools/autoplay_candidate_check.py and tools/autoplay_test_plan.json | original requirements, candidate source identity and comparison provenance; local Agent owns execution |

## Round 1 — actual changed chain

Source implemented, runtime UNTESTED (no Rust toolchain in the workspace).
Static checks PASS: 67/67 unique native Assist files in the ledger; host/SDK
303 property IDs and all six admission codes align; provisional event ID
1056 aligns; Bot's SDK path/feature and lock TOML parse; no old `.order(`
call in Bot source. Host/SDK tracked diff whitespace check PASS. The supplied
repository layout guard already reports 2864 problems (Windows absolute
archive paths and missing historical match files); development and untouched
input give identical normalized diagnostics. Do not repair or rewrite that
legacy evidence during behavior migration.

* Host already has `order_at` and tests for deduplication, stale frame,
  backpressure, save/restore and receiver dispatch. Reuse its queue instead
  of adding a second command path. Add regressions for mixed own/foreign
  units, unseen target, available ordinal after refusal, and compatibility
  mode unchanged. No production host rule change this round.
* SDK opt-in `standard-player` adds the exact provisional i32/i32/pointer/
  length/out-i64 import and typed admission codes, same Order layout.
  Also add the 60 appended property constants (243..302) and the provisional
  receiver event 1056. Host property name/id parity is a source check only;
  constants neither authorize reads nor prove they are implemented.
* Bot points to the sibling SDK and uses a single per-frame cursor for
  all real Port submissions. Only QUEUED is a fresh acceptance; refusal
  and backpressure leave the ordinal available, duplicate/mismatch stops
  guessing this frame, new frame starts at zero. No fallback to legacy.
  Historic Gateway sink still returns bool; richer unknown/dispatch state
  and exact attempt correlation are NOT complete. A duplicate is not a
  new submission, but it remains an already queued order to reconcile.
* Existing event hints carry `command_id: 0`, because host command serials
  and guest attempt IDs are not interchangeable. Neither admission nor
  generic OrderSucceeded proves production/delivery/arrival. Do not match
  house-order success to a guessed product. Copilot entry is untouched;
  shared NativeReceipt initialization now satisfies existing core type.

## Round 2 — native purchase quotes and shared factory admission evidence

Source implemented; compile, tests, benchmark and runtime UNTESTED.
Static source checks PASS: 303 unique SDK property IDs; all six exact factory
property groups; 15 purchase-price call sites; residual base-price-only
reads; unchanged legacy adapter routing; original checkpoint hashes and
added-line whitespace. Round 2 changes 12 files, cumulative 24 files.
The original Host's standard read gate already supports BuildCost and exact
factory metadata; no new privilege, property ID or engine rule change.

* Trace the existing native production receiver: ordinary QueueProduction
  takes the shared enqueue path when UsesPerFactoryQueues is false. The
  rules PerFactoryQueues flag alone is not the effective route for a
  computer seat. Legacy House Factory.Type/Queued/Ready/Progress selects
  owner_view (house slot first, then building holders); Exists/Generation/
  BalanceOwed select the exact House holder. Never join the two when the
  exact holder is absent.
* SDK standard_player::build_cost reads actual seat BuildCost only; unknown
  or negative is an error, not a fallback to Cost. Point all 15 price checks
  used by the shared production adapter (opening and defense, ground/
  mineral/MCV, expansion, sea/air, specialists, held purchase-price tiers
  and final writer/recheck) at the selected adapter's purchase_cost. The
  two held-price tier counts use the same price basis as the candidate
  bands. Keep rule Cost for theater asset value, repair-bound policy and
  ability/target valuation. Existing positive-price requirements persist;
  zero-cost products remain an unsupported policy case rather than a
  missing quote interpreted as free.
* SDK shared_factory reads six categories, actual command route, presence,
  product type, queue count, progress, generation, remaining debt,
  suspension and cash hold. Returns a typed absence, different-holder
  work, per-factory route, or exact House factory. Non-Ok/invalid values
  propagate as unknown. Standard Bot projects these facts into the
  existing SkyLyn Line contract for both planning and native recheck:
  other-holder work is OpaqueDebt, independent route is Contested, an
  incomplete/stalled product remains Busy, multiple products or an
  inconsistent ready/debt tuple cannot authorize a place/collect. A
  completed factory can legitimately have suspended=true.
* Money was traced to HouseEconomy::available_money (the native spendable
  wallet), already read by the adapter. Keep the existing conservative
  reservation until native dispatch/product correlation is done. Current
  BalanceOwed is remaining payment, not the historical cost or amount
  paid; factory generation identifies a holder lifetime, not a unit.
  Partial payment is not yet netted from in-flight commitments, and
  Ready still does not prove placement or delivery.
* The Copilot adapter forwards the SAME previous Cost and tuple reads
  through two small adapter-specific functions because shared source
  compiles against both SDK pins. No Copilot feature or dependency change.
  Native bridge is untouched. The standard-player-only feature remains
  confined to the standalone Bot and compatible host.
* Add pure SDK regressions for all category mappings, no holder alias,
  precise route, failure propagation, exact debt/generation; pure Bot
  projection regression for held/stalled/ready/multiple/opaque states;
  extend host exact-holder fixture with the other-seat owner_view
  fallback. Existing Host native quote fixture covers a 1000 -> 750
  modifier while raw Cost remains 1000. These are test sources, not runs.

## Round 3 — exact native command-drain correlation

Source implemented; Rust compilation, actual guest delivery, save/restore,
replay/lockstep behavior and benchmark remain UNTESTED.
Static source checks PASS: event ID/name and SDK parity; seat-scoped canonical
publication and no diagnostic-journal read; ticket/Port/Service path and
legacy isolation; wire packing arithmetic; previous manifest and added-line
whitespace. Round 3 changes 23 files, cumulative 37 files.

* Native `OrderTicket` uses source/house/submit frame/ordinal. Existing
  `recent_receipts` is a runtime-only owner diagnostic, not deterministic
  guest state; do NOT expose that journal as a guest-readable property or
  import. Instead the canonical `run_ext_module_orders` ReceiptEnd
  publishes a new local provisional `OrderDispatched` event 1057 through
  the existing saved/hashed trigger event queue. No change to command
  receiver, scheduling, ordinal rules or execution authority. Authenticate
  the still-assigned seat and house; no client forwarding, other seat or
  compatibility event. No existing event renumbered. The exact wire is
  documented in Host status and SDK README. Diagnostic cancellations for
  disabled slots remain diagnostic; they do not become guest callbacks.
* SDK typed OrderTicket and DispatchReceipt decoder: submission frame
  and ordinal, actual dispatch frame, dispatch state, requested/applied/
  refused counts. Invalid/foreign records remain errors. Count mismatches,
  partially applied orders, cancelled and not-dispatched are not full
  application. Event delivery time is not the dispatch time.
* The Bot admission cursor returns a ticket only for QUEUED. Port forwards
  that exact token alongside bool acceptance through the existing
  CommandSink default extension; the Copilot adapter forwards the old
  bool with None, preserving its existing behavior. Core Gateway indexes
  ticket -> retained actor/attempt (not actor guessed from a legacy
  event), rejects duplicate/unknown/superseded or stale receipts, keeps
  ambiguous collisions unattributed, and retains guarded tickets on
  same-house suspension. It stores receiver outcomes distinctly from
  EffectObserved. No native dispatch outcome releases a guarded scope or
  grants new authority. Runtime still uses the actual in-world effect
  checks to settle tasks. No old Commanded/OrderRefused subscription used
  by the standard Bot; it requires the matching exact feed before writing.
* Connect actual complete receiver application to existing mobile
  Train/Collect purchase records by Gateway attempt ID. No receipt credit
  for partial/refused. Prevent the numbered path's old synthetic
  admission-time native_ok and future sent timestamp; exact Collect is now
  eligible for credit, but still needs actual delivery evidence. Legacy
  untracked behavior is intentionally left unchanged. Rewind clears the
  run/ticket scope; same-house detached obligations can record exact
  receipts without retaining old task leases.
* Test sources: wire ID, SDK decode including foreign and malformed
  payload, cursor ticket, actual two-seat WAT guest drain with ordinals 0
  and 1, duplicate admission, partially refused rally, other-seat
  isolation and compatibility denial; Gateway exact/late/partial/refused/
  cancelled/duplicate outcomes and retained guard; Service Train/Collect
  credit and unchanged baseline. All are unrun. Bounded delivery and
  restore behavior require the local Agent's real test; there is no
  guaranteed durable terminal receipt if a slot stops or a record is lost.

### Round 4 — exact production object, remaining debt and settlement (IMPLEMENTED-SOURCE / UNTESTED)

* VERA20K appends seven own-seat product identity properties (303–309),
  covering the six house-holder categories and the building native holder.
  Existing holder with no held product returns zero; a missing holder,
  missing limbo entity or non-own entity is not a positive identity.
  At the ordinary command drain, a single fully applied shared Queue from
  an empty holder may identify the newly created limbo entity; append and
  resume cannot claim the prior entity. Place/Collect captures the selected
  completed held entity before the receiver. `OrderDispatched.other` carries
  that serial only for a full single-command outcome. This is selected
  identity, not proof that placement/delivery occurred.
* SDK decoding rejects malformed positive product witnesses on partial,
  refused or cancelled results; native factory read fails closed when a
  positive product has no materialized entity. Matching provisional host
  and SDK are required. No new imports or event ID renumbering.
* SkyLyn runtime/production.rs owns six exact observations and a per-lane
  native ticket/action/entity book. The adapter reads the primary six
  factories once per snapshot. Unwitnessed positive work is opaque; an
  untracked legitimate paid Ready product can be adopted in an exclusive
  standard seat. Current exact held identity plus native BalanceOwed is
  used by planner and writer; an unknown or changed identity retains the
  full outstanding quote. New admissions in the same callback retain full
  quotes. Compare payment and on-map delivery independently. Train/Collect
  and construction/defense placement require the exact serial in the fresh
  complete own on-map census (and the exact site for buildings). Same type,
  generation or count alone is insufficient. Preserve the book across
  same-house in-process runtime suspension/recovery. Legacy non-native
  snapshots keep their existing policy and never fabricate identity.
* Full one-command native refusal plus a complete fresh unchanged strip
  releases the exact Gateway guard as refused, not EffectObserved; unpaid
  quotes and corresponding jobs are cleared. Refused Place/Collect must
  still see the same completed held product; only that exact entity may
  be retried. Missing, partial, cancelled, changed or opaque results do
  not release guards on elapsed time.
* Scope limitations: product lifetime provenance for queued tails, independent
  building routes, upgrades replacing entities, explicit abandon/destruction
  after a successful start, and lost/replayed guest events remain conservative
  unresolved cases. In-process suspension is not proof of cross-save guest
  state persistence. Native spent/refunded historical counters and lawful
  mineral/ore observation remain future work. No claim of a fully tested
  economy, victory rate or complete AP022 feature parity.
* Added pure bookkeeping/SDK regressions and a real host WAT fixture for
  single Queue witness versus a second same-type command, with owner read
  isolation. All Rust tests, actual wasm integration, save/restore,
  deterministic replay and performance still need local execution.

### Next source slice (round 5)

Restore lawful ore/mineral and mining-efficiency observations and attach
the AP022 economy/expansion funding policies to SkyLyn L0/L1/L2 contracts.
Resolve remaining explicit production cancellation/refund/destruction
evidence without guessing from a missing object. This can be staged
separately from tactical port work; no hidden-information access or
changes to native rules.

## Local Agent verification (handoff, not run)

Keep all three matching checkouts as siblings. Build with local stable Rust
and wasm32-unknown-unknown target; use actual Cargo lock, do not change
dependencies or permission gates to force a green result. A path-source
lockfile update removes old Git source only (SDK version/deps unchanged);
verify with `--locked` locally. Tests:

* SDK: `cd wasm-sdk/rust/vera20k-sdk`; `cargo test --no-default-features --features standard-player --lib`
  checks admission, dispatch wire and shared-factory decoding. Test linking on native may require a host
  test target; record actual status, do not bypass real wasm verification.
* Host: `cd vera20k`; `python -m tools.cargo_run -- test --locked -p vera20k-sim-ext --lib --features test-focus,tests-sim-ext standard_order_at`;
  separately run `compatibility_order_at_is_unsupported_without_changing_legacy_orders`,
  `standard_factory_properties_distinguish_exact_holders_and_effective_routing`,
  `standard_build_cost_quotes_native_own_price_in_get_and_find`, and
  `standard_dispatch_receipt_delivery_is_exact_seat_scoped_and_partial`,
  `standard_numbered_queue_witness_matches_native_held_entity_not_appended_copy`.
* Guest: `cd skylyn-vera20k/adapters/vera20k-bot`;
  `cargo build --release --locked` builds the wasm32 artifact; use local native
  target override for pure cursor tests (`cargo test --lib --target <native-triple> ingress::tests`),
  also run `factory_projection_tests` with the same native target override,
  or isolate pure tests from FFI on unsupported linkers. No tests are claimed run.
* SkyLyn core: `cd skylyn-vera20k`; `cargo test --test gateway_attempt_v2`;
  `cargo test --lib exact_train_and_collect_credit_only_current_full_result_and_keep_sent`;
  `cargo test --lib ra2::runtime::production::tests`. Run the actual
  six-strip lifecycle including native refusal, append/hold, partial balance
  decrement, building placement, mobile delivery and recovery. Check that
  a same-type replacement never satisfies the old obligation.
  Run actual host save/restore with pending order and queued receipt, and
  lockstep/replay state-hash comparisons before asserting determinism.
* Run actual `sim-bench --bot N=<skylyn_bot.wasm> --standard-bot N` against
  normal native skirmish and local retail assets, not compatibility
  Bot mode or offline async worker. Record exact host/guest build hash,
  game rules, map, seed, permissions, native effects and CPU/memory separately.
  This is not the maintainer's formal Dev120 performance gate.

Historical AP022 dev120: 96 wins, 21 losses, 3 timeouts; source
`data/matches/autoplay/ap022-native-candidate-20261218/REPORT.md`. This is
a historical reference only. The 2026-12-25 old guest build / 1800-tick
logs are not evidence of the current Bot or this SDK revision.

Rule routes: EXEC-01/02/03, EFFECT-01/02, ASYNC-02, FAIR-01,
CAP-07/ENG-19. Sources: pinned umbrella architecture, invariants, development
skill/workflow/testing; native AssistBrain/Brain/coverage; actual
host ABI/order/standard-seat tests; Rust SDK; local Gateway and adapters.
No normative SkyLyn changes, no Copilot/cheat authorization, no publish/commit.

### Round 5 — seat-safe native mineral stock (IMPLEMENTED-SOURCE / UNTESTED)

* Reconstructed from the round-04 cumulative checkpoint. StandardPlayer-only
  `OreStock` (ABI 310) is native `OverlayData + 1` for a rules-recognized
  Tiberium cell, zero only for an observable non-mineral cell. Unknown,
  out-of-map, unavailable overlays or invalid rule ownership are not zero.
  Both get and find clauses use the existing StandardSeatView sight gate;
  the ungated Reader does not implement this property.
* Rust SDK capability probe uses the existing simulation has_kind import.
  Bot projection fails closed on old/compatibility hosts. The shared client
  adapter retains its old Ore property and does not link the new SDK import.
* Restore existing bounded mining dispatch, regional refinery, expansion
  site and longitudinal panel projections via the new capability.
  AP022 density and stage-weighted nearest-bay haul now drive the existing
  ore capacity heuristic. Duplicate sampled cells count once. Regional
  stock uses real native units, not currency. Expansion-site richness
  retains the existing minimum distinct-cell witness (not stage units).
* This remains a bounded current-sight sample, not AP022's map-wide
  last-seen ore memory or multi-zone survey. No complete global depletion
  inference; a longitudinal panel is only a local sample. Opening fallback
  and mandatory miner recovery remain; no new refund/cancellation protocol,
  cross-region income attribution or new mining combat behavior.
* Local verification: run
  `standard_ore_stock_is_current_sight_only_and_never_a_compatibility_property`
  on the same host test target as round 4; add live resource fixtures
  (stage 0, high stage, gem, zero-value mod, hidden and visible depletion,
  forged viewpoint, positive and zero find clauses), compare weighted
  stock/haul and refinery demand to AP022. Run
  `cargo test --lib ap022_round05_tests` and `cargo test --test runtime_production_lanes`,
  then build the matching guest and measure actual budget/ore/harvest throughput.
  No Rust compilation, host tests or game runs were performed here.

### Round 6 — last-seen ore and miner progress (IMPLEMENTED-SOURCE / UNTESTED)

* Recover the exact round-05 cumulative overlay. AP022 reference:
  `src/sim/strategy/assist/ore.rs` (last-seen resources and survey),
  `src/sim/strategy/assist/orders/mining.rs` (`MineSample` progress).
* L0 `OreMemory` accepts current-frame OreStock observations, removes a
  cell only after a successful zero read, ignores missing/conflicting
  observations, expires stale hints after 1800 ticks, caps storage at 4096
  cells and ingestion at 512 rows per frame. No stale amount contributes
  to a new spending or order quote. No new native ABI or SDK revision.
* Adapter supplies current-sight samples from existing ore queries and a
  rotating 24-cell refresh. Local mining candidate selection includes up
  to 24 remembered coordinates per considered miner, but freshly re-reads
  ore, obstruction, bridge and movement-zone facts before use. Existing
  local haul limit, command authority and native legality checks remain.
  This is not a full-map scout or a cross-fog live query.
* A bounded local capacity survey rotates among existing ready bays that
  have a nearby miner. It uses that bay's haul distance and the miner's
  native zone; multiple bays do not masquerade as an exhaustive survey.
  The runtime accepts a normal mixed-role own census with fresh stamps
  and matching identities; it no longer rejects power/barracks/factories
  or demands that every miner be non-stalled to accept valid mineral facts.
* Fix the preexisting adapter/core MinerSample mismatch and references to
  the nonexistent SDK Factory_Miner_Type property and Frame.ore member.
  Owned miner progress now tracks real cargo and closest approach to a
  stable destination. Changed destination by itself is not progress.
  Missing samples, changed incarnation and observation gaps restart the
  continuity witness. Recovery retains the preexisting strict continuous
  empty/no-destination Harvest gate and native recheck. A retry settles
  only on a later exact target approach or cargo at the requested cell,
  not arbitrary displacement. These observations do not prove earned cash.
* New pure tests: `round06_memory_tests`, `round06_progress_tests`.
  Integration fixtures in `tests/runtime_m13.rs`: mixed-base ore intake,
  current-frame memory and zero handling; adapt existing stall fixture.
  Run `cargo test --lib round06_memory_tests`, `cargo test --lib
  round06_progress_tests`, `cargo test --test runtime_m13`,
  `cargo test --test runtime_production_lanes`, `cargo test --test runtime_m19`,
  then actual standard Bot build and budget/cargo/arrival traces.
* Limits: memory is session-local and not a save-restored module ledger;
  hidden cells are hints only. A rotating one-region sample is not a
  combined independently measured income/production census. No native
  income attribution, cancellation, refund, destroyed-product closure,
  or independent factory scheduling is implemented here. Those require
  exact host-side effects and separate regression work. No Rust compiler
  or game execution was available; only source and package checks ran.

### Round 7 — construction priorities and productive capacity (IMPLEMENTED-SOURCE / UNTESTED)

* Baseline: exact round-06 cumulative overlay. AP022 references:
  `assist/plan.rs`, `assist/build.rs` (power_short, research_generator,
  answer_where_available), `assist/investment.rs` (LineWork, native duration
  comparison and funded_capacity), and original production/factory_world.rs.
* Append standard-only properties 311–314: PowerBlackout (native timer),
  SpentCredits (native cumulative signed Spend_Money statistic),
  BuildDuration and ExtraFactoryDuration (native shared ground factory
  frame estimate using current inputs and count+1). The latter two use
  the actual production owner's step-rate math, not a duplicated SDK
  formula. Reject absent contributor, unsupported category and effective
  independent queue routing. No new simulation writes or counters.
* Read both ground-line observations from the same six exact house-holder
  reads already used by the Bot. Suspended/on-hold/Ready are not active
  work; product progress compares exact entity IDs. Convert the existing
  native floor percentage to its 54-step stage. Extra duration and actual
  cost quotes are optional bounded reads; unknown evidence cannot fund a
  new producer. Copilot keeps the pinned SDK and returns no investment
  projection.
* L0 CapacitySurvey retains AP022 30-tick sampling, 600-tick window,
  minimum 300-tick evidence, >=75% busy and >=2 steps of real progress.
  Native spend rate uses the original 900-tick/minute convention and
  resets on missing/wrapped/decreased counters. It is a spending
  statistic, not earned income. Use AP022 running_cost and
  funded_capacity with no income credit: >=10% native benefit, cash
  for the exact candidate, one actual unit and two minutes of unfunded
  operations. L1 permits one additional barracks/vehicle producer only
  with current positive evidence, operating economy, no recovery/raid,
  projected grid reserve and a freshly quoted legal offer. Re-evaluate
  after each build; no independent-queue throughput promise.
* Apply Director permits_build before choosing ordered plan entries.
  Existing but incomplete core buildings still count for duplicate
  prevention, not as ready productive capacity. Do not treat temporary
  power blackout as a permanent brownout; optional new construction
  and new defense orders wait, while paid placement/settlement keep
  their existing paths. Positive generators only. Account for pending
  construction in the projected grid; if an optional consumer needs
  more power, choose a legal generator covering the deficit and require
  current cash for generator + consumer before committing. This is a
  funded prerequisite, not a persistent optional research appointment.
  Keep essential recovery and last-miner reserves; do not book an
  optional saving promise as native debt.
* New source tests: host
  `standard_investment_house_facts_are_native_and_seat_private`,
  `standard_shared_duration_quotes_use_native_factory_count`;
  core `cargo test --lib round07_capacity_tests`; integration
  `cargo test --test runtime_production_lanes` (round07 blackout and
  generator cases). Also rerun round06 memory and production lifecycle
  tests. Validate actual build duration against native completed products,
  modifier/per-factory routing, power outage expiration, budget use and
  optional capacity investments during actual local matches.
* Limits: no gross native earned-income counter, exact cancellation/
  refund/destruction terminal witness, complete research banking,
  multi-region production assignment, or repair/air-pad extra capacity
  enabled by this round. Duration is a current counterfactual for the
  shared slot; actual producer eligibility, buildability and placement
  remain native. Stats can wrap; no forecast is spendable cash. Native
  compilation, regression execution and match performance are UNTESTED.

### Round 8 — strategic evidence and emergency base restoration (IMPLEMENTED-SOURCE / UNTESTED)

* Exact round-07 cumulative baseline. Reference AP022 `assist/strategy.rs`,
  `assist/expand.rs` (`yard_maker`, `affordable_yard_maker`, `yard_is_ours`),
  `assist/build.rs` and `assist/frontier.rs`.
* Reject stale, incomplete or foreign autonomous own-asset snapshots before
  strategic observation and spending. Missing own census is not proof that
  a yard or the income chain was destroyed. A gap greater than 60 ticks
  interrupts the continuous income restoration witness; this is an initial
  WASM sampling policy, not a new native timing rule.
* Preserve the original first-core opening order. Once an operational
  income chain has been witnessed, recovery of a missing refinery outranks
  missing barracks/vehicle production (power remains first). The same
  priority controls the essential saving appointment and actual selection.
  Do not duplicate incomplete owned core structures. Provide read-only
  Runtime strategic objective for diagnostics.
* Add `RecoveryMaker` separate from an expansion `Recruit`: require a fresh
  complete own on-map census with no existing yard or maker, a ready
  authorized vehicle producer, an empty shared Vehicle lane and a current
  native legal maker quote. Existing complete buildable-type scan may
  return makers even when the miner fleet is absent. Check that its target
  is a construction yard with a conservative explicit seat-country Owner
  match and no conflicting RequiredHouses/ForbiddenHouses. No fixed 7000
  expansion floor for this emergency replacement; exact price, current
  wallet minus existing commitments, native buildability, order identity
  and guarded production scope still apply. Paid delivery and deployment
  continue through existing Product::Maker / initial-deployment paths.
  A quote that cannot be funded blocks optional service purchases, but
  does not suppress existing paid collection or last-miner recovery.
* This is recovery of the last construction yard using an available
  legal producer, not arbitrary foreign/captured-yard retrieval. On-map
  census cannot prove absence of every transported/limbo maker; local
  verification must cover those cases, native Owner aliases and mod
  country gates, blocked exits and initial deployment. No new ABI.
* The regional refinery projection remains the round-07 path. AP022
  frontier power/vehicle facility localization is still incomplete.
* Native cancellation investigation: `production/factory_lifecycle.rs`
  `settle_abandoned` resolves `AbandonedObject` and calls
  `refund_abandoned`, which uses native `cost_of` minus remaining balance
  and calls `credit_income::add_credits`; its subsequent follow-up handles
  actual entity disposal. The refund is not an order dispatch refusal,
  and neither a missing product nor a net wallet increase proves it.
  Existing event/ledger does not expose one exact terminal cancellation
  witness bound to original entity and owning factory. Do not release debt,
  clear the lane or report refunded cash based on those heuristics.
  Follow-up: add deterministic owner-scoped terminal records from the
  actual settlement/disposal path (entity, factory generation/category,
  disposition, actual refund, frame); verify save/load, repeat delivery
  and replacement holder. This round intentionally does not implement
  cancellation, refund or destruction closure.
* Tests authored: `cargo test --lib round08_strategy_tests`;
  `cargo test --test runtime_production_lanes round08_`. Verify the
  native adapter's no-yard/no-miner quote, shared-lane payment and exact
  delivery, no duplicate replacement, invalid snapshot, recovery order,
  and actual deploy on local StandardPlayer matches. Native Rust/WASM
  compilation, all new and prior regression tests and gameplay remain
  unexecuted.

### Round 9 — ordinary production stock and native unit census (IMPLEMENTED-SOURCE / UNTESTED)

* Exact round-08 cumulative base. References: AP022 `assist/census.rs`
  (`fight_points`, `price_tier`, available stock), `assist/composition.rs`,
  and `control/observation.rs::running_ground_product`.
* Keep native rule Strength and monetary Cost separate in the modeled
  theater Fighter. Reuse existing L0 `census::fight_points` with observed
  health permille; theater and campaign material points now share the
  AP022 strength scale. Update all existing Fighter fixtures, including
  a distinct-strength/price test. The modeled cohort is not an exhaustive
  AP022 native roster and its existing bounds and ownership checks remain.
* Ordinary ground type projection distinguishes unreadable rule facts
  from known exclusions. Cache only resolved facts, not failed reads.
  Standard Bot recognizes supported positive Primary or Secondary slots;
  Copilot retains Primary-only selection. The current subset excludes
  existing specialist, worker, maker and other unsupported roles.
  Missing ordinary profile data suppresses discretionary ordinary offers,
  but retains essential miner/maker quotes and delivery classifications.
  Incomplete profile evidence cannot declare a complete theater cohort.
  No complete eight-slot/gunner/special-effects role migration is claimed.
* Append ABI 315 `Factory.Infantry.RunningProduct` and 316
  `Factory.Vehicle.RunningProduct`: exact own shared holder's live limbo
  entity with native running rate, no suspension/cash hold, unfinished
  stage, matching owner/type and non-dying positive health. Zero means
  not running; missing holder or unresolved material identity is an
  error. No foreign or compatibility access. SDK wrapper reads the
  corresponding property; round-07 investment observations use this
  witness rather than inferring running solely from Ready/Suspended.
* Runtime incoming supply uses the same current native holder identity,
  ordinary type witness, current sample, active state and stages 27..53
  (AP022 half-progress window). Ready is separately handled as a paid
  delivery obligation; early, paused, stale, mismatched or already
  on-map products do not increase incoming stock. It is a hint, not
  delivery or cash evidence. Native ordinary roster rows also require
  unique own handles and exact own types. Legacy untracked fixtures keep
  their previous interpretation.
* Native quote scan runs on its existing bounded 30-tick cadence when
  either ground strip is empty, instead of requiring Vehicle empty.
  Actual native path evaluates per-lane retry/guard/lease availability
  without the redundant other-lane pending gate. Global unresolved debt
  quarantine, current prices, one new mobile purchase per callback,
  paid deliveries, miner/yard restoration and shared budget remain.
* Regression source: host existing numbered production dispatch fixture
  now checks RunningProduct against actual holder and foreign denial;
  `cargo test --test runtime_theater_m08`,
  `cargo test --test runtime_production_lanes round09_`;
  rerun round07 capacity, other Fighter fixtures, and native/SDK tests.
  Validate actual Bot fuel, both ground strips, income recovery, and
  strength-scaled strategic thresholds on local matches.
* Limits: no exhaustive all-slot unit-role projection, full AP022
  composition strategy, independent per-building queue scheduler,
  terminal cancellation/refund evidence, or new Copilot functionality.
  Rust/WASM compilation, all tests, and actual game execution remain
  unperformed. Additional rule reads and native property calls may affect
  callback budget; incomplete profile inputs can suppress discretionary
  purchases. Local Agent must validate those effects.

### Round 10 — L2 task continuity and L3 observation gaps (IMPLEMENTED-SOURCE / UNTESTED)

* Exact round-09 cumulative baseline. AP022 references:
  `assist/tasks.rs` (cross-frame task identity, progress and terminal
  observations), `assist/tracked.rs` and `assist/task_receipt.rs`.
  Reuse SkyLyn Coordinator/Gateway rather than creating another owner.
* The autonomous runtime distinguishes a complete own on-map scan from
  a bounded optional per-domain projection. On the native-production path,
  validate uniqueness of raw handles and live identity rows, the latter's
  session and membership in the scan. Raw handles may contain dying
  objects filtered out of live rows; their absence from live rows is not
  proof of destruction. Invalid duplicate/foreign live rows do not
  advance strategy or the Gateway frame.
* A previously held L3 ground-unit lease omitted by the bounded local
  projector keeps its exact task/revision when positive current live own
  identity and lease ownership remain and there is no production claim.
  Observe Unknown, clear the old activity sample, retain review priority,
  and do not refresh progress or emit actions from absent local evidence.
  When the task expires or its observed no-progress term elapses, release
  the lease using the existing domain cleanup. Preserve applicable
  history/unverified/resting rows across a single omitted projection.
  The old untracked/Copilot behavior is unchanged.
* Coordinator::reconcile_lifetimes runs after domain processing on valid
  autonomous native snapshots. It releases expired active leases and
  cancels old task identities when a positively observed same-session
  incarnation replaced them (or grant epoch changed). The current
  domain observation gets first opportunity to record its effect or
  domain-specific recovery. An absent on-map actor alone does not assert
  death/capture or cause a general forced release. No fresh authority is
  manufactured from a retained lease. Paused tasks retain existing
  explicit resume/revision rules.
* Gateway frame watermark is advanced for validated native Runtime
  snapshots, even frames without new orders. A delayed submission
  older than the latest observed Gateway frame is denied, including a
  previously unused actor. Existing duplicate, interval, authority,
  guarded scopes and exact receipts remain. L2 cleanup never removes
  native irreversible attempts or resolves payment/collection debt.
* Tests authored: `cargo test --test ownership round10_`;
  `cargo test --test gateway_attempt_v2 round10_`;
  `cargo test --lib round10_bounded_review_omission_is_not_actor_loss`.
  Include deadline, incarnation replacement, stale proposal, exact
  retained scope, partial projector omission, duplicate live identity
  and no-progress release. Re-run all prior Runtime, gateway and
  ownership tests. Static reference and cumulative installer checks
  are not Rust compilation or game tests.
* Limits: no new ABI, no Copilot feature, no exhaustive AP022 specialist
  task/role migration, no new native destruction/cancellation/refund
  terminal witness, no global no-progress timeout in the absence of
  all domain observations (only hard deadline in that case), and no
  claim that on-map absence proves destruction. Existing domain
  protocols still own their independent receipt, retry, restoration and
  effect rules. Local Agent must assess extra map/set CPU allocation,
  optional projection gaps, and task behavior with production or
  transportation in flight. Native compile/test/game execution remains
  unperformed.

### Round 11 — native service-link evidence and service task reconciliation (IMPLEMENTED-SOURCE / UNTESTED)

* Exact round-10 cumulative base. References: AP022 `assist/census.rs`
  (`in_service`, `nearest_repair_site`), `assist/tasks.rs` (task-bound
  terminal observations), native `sim/radio/contacts.rs`,
  `sim/world/unit_repair_seek.rs` and `sim/docking/hospital.rs`.
  Extend the existing SkyLyn maintenance/hospital owners, not another
  service scheduler.
* Append StandardPlayer-only ABI 317 `ServiceLinkClear`. On the seat's
  own active on-map object, it reports a positive clear witness only
  when all native radio contact slots are empty, no tether partner
  exists and no queued mission remains. It exposes no contact partner
  identity or foreign state, and missing/limbo/dying entities cannot
  establish clearance. Rust SDK provides `service_link_clear`; use the
  matching host/SDK/guest versions. This is not native admission or a
  proof that a previous command caused an effect.
* Ordinary hospital/repair quote and final admission recheck require
  positive clear service links; existing ownership, rule, occupancy,
  price and other service-specific guards remain.
* A current own on-map repair observation now records the two endpoints'
  positive clear-link state. A fully refused single-receiver exact
  native ticket can release an original continuous repair obligation
  only with no previous service contact/heal witness, original patient
  and depot identity, no current Enter/directed intent, and clear
  links. Release the matching Gateway scope, cancel the task, release
  its monetary reserve; never mark it satisfied. Native successful
  repair still needs the old contact/healing/full-health/departure
  evidence plus positive link clearance. The reserve remains an upper
  estimate, not a real native debit/refund accounting record.
* Hospital outside observation now includes positive cleared service
  state. No prior Inside witness + unchanged continuous patient and
  facility + current complete census + exact full refusal permits
  retirement of the old hospital obligation, with retry delay.
  Absence of boarding by itself is not refusal. Native completion
  still requires prior Inside and full-health return plus cleared
  links; retain the existing distinct returned incarnation after limbo
  and require the continuous facility lifetime unless restored.
* Hospital approach uses an explicitly separate Approaching observation
  for a currently witnessed native Move to the original apron;
  closer distance can update the existing task progress baseline.
  Even a moving sample at the final cell is not the idle arrival
  witness and cannot become a hospital Enter quote. The bounded
  existing single leg and 240-tick deadline remain.
* Four new regression functions cover own-only native property/occupied
  link, exact refusal vs unknown or linked repair, exact refusal vs
  unknown or linked hospital, and moving-at-destination vs idle
  arrival. Existing observation fixtures updated for new fields.
  Run `cargo test --test runtime_m09 round11_`, `cargo test --test
  runtime_m10 round11_`, `cargo test --test runtime_m13 round11_`
  in SkyLyn; run the VERA20K host `round11_service_link_clear` test
  using the local test target/features. Re-run older M09/M10/M13
  fixtures and StandardPlayer conformance.
* Limits: no new Copilot behavior; no general transportation/boarding
  scheduler migration, complete native hospital capacity oracle,
  detached refusal recovery, interrupted/abandoned service terminal
  witness, or cancellation/refund/destruction closure. Clear-link
  evidence is conservative; legitimate unrelated contact/queued
  activity can postpone admission or settlement. Native property cost,
  current service timing, Rust/WASM compilation, tests and actual
  runtime behavior require local verification. No such tests executed
  in this source-only environment.

### Round 12 — transport observation and admission hardening (IMPLEMENTED-SOURCE / UNTESTED)

* Exact round-11 cumulative overlay (81 payload hashes verified). The full
  original repositories and AP022 source archives were not available this
  round. Reverse-applied the existing cumulative review patches and verified
  all 81 original-file hashes/absences. This recovers only the covered
  original files, not full repositories or unchanged specialist/group code.
  This is a targeted hardening of the existing SkyLyn M06/M07 pipeline,
  not a verified port of the complete AP022 transport scheduler.
* Preserve the on-map own census and IdentityLedger contract: a boarded
  passenger is not a fresh on-map actor, and a returned passenger can have
  a new on-map incarnation. Specialist projection pins tracked passenger
  and carrier raw handles before other interests for observation, including
  observation-only frames; the carrier's full Identity (session,
  incarnation, native handle and type) must match the tracked trip before
  the old passenger manifest is reported. Never synthesize authority for
  an off-map passenger. A raw handle alone is not a lifetime witness.
* M06 exact cargo enumeration and last-mile cargo_matches now require a
  live on-map own carrier, current native count, nonzero distinct passenger
  handles (not merely distinct handle/type pairs), valid types, positive
  off-map transport linkage, health and delegated control. The bounded
  count remains 1..8; zero cargo is handled by the existing empty path.
  Retain unknown cargo on incomplete enumeration; do not infer an empty
  hold or move/unload from an unverified manifest.
* Distinguish object count from size slots: M07 read_carrier requires
  plausible native free space and count relative to rule Passengers
  capacity; count + free space cannot exceed the capacity under the
  supported ordinary positive-size cargo assumption. This is a
  consistency guard, not a general capacity oracle or exact multi-size
  admission calculation. Single-infantry Board quotes and last-mile
  checks require round-11 positive ServiceLinkClear at both on-map
  endpoints, plus the existing native idle/space/route/identity guards.
  Blocked passengers cannot receive a new single Board quote. This
  new clear-link condition is not applied to loaded carriers or off-map
  passengers during unload, or to the group boarding path.
* Observe existing M06 tasks, pinned committed ferries/watch rows and
  fresh candidates using separate quotas (6 active successful reads,
  6 pinned attempts, 3 fresh successful reads / 32 fresh candidates).
  Prioritize active tasks, exact tracked carrier, committed ferry goals
  and group sites, watch rows, then rotated ordinary rows. Observation-only
  frames can include pinned rows even without an active movement task;
  no new choice is generated in those frames. Full tactical projection
  still quotes at most three non-active candidates. Survey schedules
  bounded mobility observation when a tracked manifest, committed goal
  or travelling ferry plan exists, subject to the existing fuel floor.
* Bot transfer ingress rejects future event ticks, absent/equal handles,
  unsupported event forms and negative garrison counts. Preserve size-one
  ordinary transport and garrison form semantics and existing seat/owner
  filtering. Delayed past events remain hints subject to existing Runtime
  correlation and positive state evidence, not standalone completion.
  Native events documentation explicitly excludes cargo removed by
  destruction/uninit from normal TransportExited; no inferred delivery.
* Four adapter regression functions authored: manifest uniqueness/count,
  observation-only quota separation, capacity consistency, event shape.
  Try `cargo test --manifest-path adapters/vera20k-bot/Cargo.toml round12_`
  from the SkyLyn checkout (use the local SDK host-import test setup if
  required). Re-run Runtime `runtime_specialist_m07` and
  `runtime_mobility_m06`, group fixtures, prior ownership/service tests,
  then native/WASM build and real ferry trials.
* No new ABI: 318 property IDs (0..317). No new Copilot behavior.
  No generic multi-size or air/land transport planner, no full group
  admission changes, no off-map native generation proof, no complete
  refusal/destroyed-carrier/abandoned-trip terminal settlement, and no
  detached/restored trip rebinding. Stricter carrier identity may leave a
  restored ambiguous trip blocked; do not silently rebind on raw handle.
  Additional native queries and pinned observation can consume fuel and
  reduce fresh discovery; clear-link and capacity guards can defer valid
  native operations on unusual rules. Actual Rust/WASM compilation,
  adapter regression execution and game performance remain unverified.


### Round 13 — detached refusal and task-token isolation (IMPLEMENTED-SOURCE / UNTESTED)

* Recover same-house hospital and vehicle-repair obligations after Runtime
  rearm using the retained exact single-receiver full refusal and a fresh
  complete census with positive outside/clear service evidence. Live
  obligations still require full endpoint identities. Detached obligations
  compare raw/type with current-session identities for negative settlement
  only; this does not regrant an old actor, restore its task, credit healing,
  or prove continuous object lifetime. Prior Inside/contact/healing evidence,
  uncertain or future receipts, missing observations and uncleared links
  do not release the obligation via refusal.
* Repair refusal releases its outstanding estimate, not a native refund.
  Hospital refusal clears its pending service and applies the existing
  retry delay. Neither detached branch cancels a fresh Coordinator task.
* Production refusal settlement now checks retained issuer identity and
  revision before cancelling L2. Numeric task IDs restart on rearm; an old
  obligation may have the same task ID as an unrelated new task. Job
  cleanup also checks the issuer. The exact native scope and debt can
  settle independently of the retired lease.
* Three regressions authored: detached hospital receipt during suspension
  with future-tick/uncleared-link rejection; detached repair receipt after
  restoration with old identity/uncleared-link rejection; production
  refusal with a reused numeric task ID.
* No new ABI; no native cancellation/refund implementation, destruction
  witness, specialist transport refusal/loss settlement, or AP022 source
  migration outside the available overlay. Full original repositories
  remain unavailable. Rust/WASM compilation, regression execution and
  game behavior not verified.


### Round 14 — own-object lifecycle feed and ordinary transport loss (IMPLEMENTED-SOURCE / UNTESTED)

* All three supplied baseline archives match the round-13 manifest's
  original covered file hashes/absences. Inspect actual original AP022
  autoplay transport fixture (`autoplay/src/transport_tests.rs`), military
  manager, job module, SkyLyn specialist runtime and VERA20K native
  passenger/kill publication. Original AP022 fixture checks a native click
  boards infantry and the passenger names its carrier; it is not itself a
  general ferry scheduler or destruction-settlement proof.
* Found an integration blocker: StandardPlayer trigger creation and
  delivery previously whitelist only command outcomes. The Bot's
  unbound ordinary TransportEntered/Exited subscriptions therefore cannot
  receive their intended native evidence. Add StandardPlayer-only global
  scope for Killed and ordinary TransportEntered/Exited, both at creation
  and emission routing. Keep Compatibility/native object/type scopes
  unchanged. Gate Killed on victim's current native owner and cargo on
  both native endpoint owners, nonzero size and ordinary form. Garrison
  forms and foreign pairs remain excluded. Sanitize the StandardPlayer
  Killed event before filters/delivery: own subject and house only, no
  killer, weapon, damage or position. No new property ID or wire layout.
* Bot subscribes to Killed and checks authenticated current seat, event
  kind, positive subject, sanitized other, nonfuture frame and no rewind.
  An old host may refuse subscription; missing event is unknown, not death.
  Route to current or same-house suspended Runtime. Retain loss evidence
  only for the tracked ordinary single transport pair and only after
  submission/boarding. Confirm a later complete raw own census with the
  victim absent. A pending Board/Unload additionally requires its exact
  single receiver fully applied/refused drain receipt. Release the guarded
  scope as ObjectiveLost, never EffectObserved or successful delivery.
  Cancel live L2 leases only, clear ferry goal and apply existing-style
  cooldown. Loaded trips without pending orders can terminate on the
  corresponding death witness. Do not infer that surviving or unobserved
  passengers are dead, or credit an exit. Missing typed rows alone no
  longer terminate a trip if the carrier remains in the raw census.
* Authored focused native subscription/redaction test and three Runtime
  regressions (pending board loss and exact drain, loaded passenger loss,
  suspended trip death witness). No Cargo or native/WASM execution in
  authoring environment. Full source access does not imply compiled tests.
* Scope deliberately limited to ordinary single transport loss and enabling
  its ordinary event feed; no general group/garrison loss, spy/ability
  event permission expansion, sale/ownership loss, repair/hospital death,
  production cancellation/refund, or full detached carrier rebind. No
  new ABI property; 318 IDs remain unchanged. Native event budget,
  ACL regression, actual kill/cargo emission timing and real gameplay
  require local verification with matching host/guest.


### Round 15 — exact shared-factory abandonment settlement (IMPLEMENTED-SOURCE / UNTESTED)

* Design authority: supplied SkyLyn v2.0 ARCHITECTURE and CONTRACTS,
  particularly §§1.2, 4.2–4.4, 7.2, 8 and 11.5. Keep Host wallet and
  actual effects authoritative; L2 owns task/resource reconciliation.
  An execution failure is neither delivery nor a new strategic decision.
  No frozen design principle is changed. The main design repo is reference
  only, not modified by this domain overlay.
* Native source inspection: factory_lifecycle::settle_abandoned calls
  refund_abandoned (current native Cost_Of less balance, possibly negative);
  then reset_for_abandon and CallFollowUp::AbandonTail discard the concrete
  held limbo object and clear the factory's held identity. A destroyed
  producer alone does not prove that the shared product was abandoned.
* Add provisional StandardPlayer-only event FactoryProductAbandoned (1058).
  Use the canonical AbandonTail, gated to an exact own shared-house
  holder/product, positive limbo precondition, successful discard and
  absence after discard. Do not change native refund or factory semantics.
  Event subject is the exact product creation serial; house and frame
  authenticate the record. No foreign events, killer, refund amount or
  normal delivery credit. Existing RFC ProductionCancelled (1025) remains
  unimplemented; do not conflate the new narrow witness with that broader
  type/refund event. Existing 318 property IDs and record layout unchanged;
  Rust SDK adds a named event constant only.
* Route through existing Bot seat guard and same-house SuspendedProduction.
  Book records only the currently bound/expected exact product identity.
  Require a complete current census, absent product, positively empty
  native shared lane and exact fully applied (or exact expected collection
  fully refused) receipt before releasing. Pending Gateway uses ObjectiveLost.
  The already-acknowledged Queue/Train path also reconciles the retained
  Book, quote and live service/job record. Never clear a fresh same-ID
  task after rearm. Release estimate, not money; the host already owns
  refunds and spending. Existing mobile lane retry delay retained.
* Authored three Runtime regressions (pending loss, acknowledged loss
  after rearm, pending loss after rearm) and two Host regressions (own-house
  ACL and actual native cancellation fixture). Rust/WASM build and tests
  not executed: no Rust toolchain. Full-source archive and overlay hash
  checks do not establish conformance or game performance.
* Explicitly out of scope: issuing cancellation/sale orders, cancelled
  waiting copies without a held product, per-factory queues, foreign
  ownership transfer, actual refund attribution/accounting, receipt-less
  abandoned products, and replacement/unknown lanes. The conservative
  empty-lane gate can prolong quarantine; an event received before a
  purchase's exact receipt is not matched. Service destruction (hospital
  and repair), general transport group loss and final AP022 strategic
  behavior migration still require work. No new Copilot behavior.


### Round 16 — standing L1 ground-production purpose (SOURCE CANDIDATE / UNTESTED)

* Design reference: supplied SkyLyn v2.0 CONTRACTS §§3, 4, 7, 11.1 and
  INVARIANTS DEC-02/DEC-04. A standing purpose directs new work; it
  is not another Task, grant, or native command. No frozen design changes.
* AP022 source reference: autoplay/src/manager/military.rs ordinary
  role-gap ranking and MAIN_BATTLE_FLOOR. The original explicitly
  distinguishes its backbone floor from the subsequent role ranking;
  the native constant 12 is not copied into this port. The existing
  SkyLyn armor classification and miner-dependent floor remain unchanged.
* Existing Director publishes a small GroundDirective with BuildForce,
  RestoreEconomy, DefendBase or RebuildForce purpose. Its Runtime-local
  revision changes only on first observation or a changed purpose, not
  each callback. Broken economy and missing yard favor restoration;
  a positive raid with a functioning income chain favors defense even
  during startup stability dwell. Force recovery uses existing samples.
  The existing strategic objective timing is not replaced.
* Runtime service passes the current purpose into the real Roster::plan
  purchase ranking. Defense may prioritize a current, uncovered nearby
  direct-fire matchup over an ordinary armor floor, even below four
  fighters. Rebuild keeps the backbone floor and considers only local
  counters; restore retains the ordinary ground fallback without special
  counter demand. Normal preparation keeps the existing ranking.
  `near` is the host's existing proximity cohort (not a new proof that
  the specific target attacks a base). Stale or unknown coverage does
  not grant the override. All existing eligibility, cash/reserve,
  lane, lease, cooldown and native admission checks remain.
* The directive applies to new discretionary ground ranking only.
  Existing paid deliveries, purchases, recovery, miners and other
  production branches are unchanged; no forced cancellation or new
  strategic task queue. Expose diagnostic ground_directive() from Runtime.
  Revisions are local to a Runtime and are not a durable Decision ID
  or a cross-session policy history. This is not full v2.0 Policy/OA.
* Four test functions authored: two Director tests and two Runtime
  integration fixtures exercising the actual Train selection and
  continuation of a pending purchase. No Rust toolchain; uncompiled,
  unexecuted, no native effect or game-performance validation.
* No Host/SDK changes; 318 property IDs and previous event extensions
  retained. Auxiliary/naval/air, specialist, construction and campaign
  policy are not unified into this directive. Existing cooldown and
  narrow host direct-fire evidence may delay useful defense counters.


### Round 17 — bounded active cohort member replacement (SOURCE CANDIDATE / UNTESTED)

* Design reference: SkyLyn v2.0 CONTRACTS §§4, 5, 11.1–11.2 and
  INVARIANTS RES-01 / ACTOR-01. Team membership is distinct from actor
  ability, native orders, and task leases. Observed casualties do not
  erase prior accomplishments or prove target destruction. No frozen
  design changes.
* Source review: generic shared/team.rs TeamBook and the actual standalone
  Bot front/formation.rs / engagement.rs path are separate implementations.
  This round changes the latter only; no new TeamBook or task scheduler,
  and no claim that the two are unified. AP022 military manager inspected;
  not a direct port of its entire job/organization system.
* The existing wave retains original typed objective, start, desired
  headcount, rally anchor, deadline, member join ticks, confirmed casualty
  count and replacement count. Read-only combat_cohorts() exposes current
  wave state, not a persistent organization ID or effect receipt.
* Route existing own Killed feed to the active formation board as well as
  ordinary transport tracking. Match a tracked member and event strictly
  after its join tick; confirm on a later valid complete own census with
  both raw handle and typed rows absent, and a complete front review.
  No new ABI or global event log. Omitted rows, off-map status alone,
  contradictory census or stale events do not establish death.
* While assembling only, keep a depleted surviving cohort within the
  existing deadline/stall window when confirmed losses create vacancies.
  Fill only up to original headcount, from free authorized idle actors
  with current raw census, no actor lease, no other wave/scout membership
  or home reserve, and within existing FRONT_SEPARATION of the anchor.
  Deterministic ranking by distance, health, identity. Existing campaign
  permissions and reserve gates stay authoritative. No refill once
  advancing, no deadline reset or progress credit for merely assigning a
  replacement. Individual execution still requires L2 and Gateway/native
  admission; the board is not an additional lease owner.
* Three Runtime regression functions authored: exact casualty and refill,
  omission/partial front, bounded understrength wait and original expiry.
  Tests not compiled/executed (no Rust toolchain).
* Scope limits: active ground cohort only. Membership counts are current
  organization records, not a full OA history, permanent task/Team ID,
  production accomplishment ledger or verified battle outcome. Cohort
  state and loss witnesses are not restored across Runtime replacement.
  Existing disband conditions, authority changes, missing front/campaign
  evidence, active advance losses and loss of all members remain subject
  to original conservative behavior. No automatic purchase of replacements,
  global member transfer, forced cancellation or generic TeamBook integration.
  Existing native 318 property IDs and event interfaces unchanged.


### Round 18 — bounded post-kite intent continuity and advance execution (SOURCE CANDIDATE / UNTESTED)

* Design reference: SkyLyn v2.0 CONTRACTS §§5–6, 11.1–11.3 and
  ACTOR-04 / EXEC-01 / EXEC-02. Temporary movement is not acceptance
  of the strategic objective; continuing it needs current authorization.
  AP022 autoplay/src/job/mod.rs owns at most one Job per unit and records
  a term for reconsideration; military.rs discusses stuck assault.
  Do not introduce a separate job allocator or change frozen design.
* Existing active engagement path lacked a distinct continuation record
  after a successful Kite step. Attach an advisory expiry to a Kite
  replacing the confirmed same-target Engage lease, capped by the old
  task deadline and 240 ticks from Kite submission. Require a separately
  observed Move with exact nonzero NavCom and cleared TarCom, followed by
  arrival at the exact post, clear Idle, healthy controllable actor and
  current same typed victim. Zero NavCom alone cannot confirm Kite.
  No change to other reversible movement matching.
* Retain a short post-kite hint while the actor remains idle at that
  post, authorized, healthy, same identity/type, and without another
  lease. Reconcile current formation assignment and protected targets;
  without assignment require current local-defense contact. Rank the
  matching target ahead of otherwise comparable ready choices, after
  locality, self-defense and overcommitment rules. Current tactical pair
  and native readiness, fresh L2 claim and Gateway/native admission remain
  mandatory. Expiry, identity mismatch, changed assignment, foreign order
  or new assignment retire the hint. No authority, task resurrection,
  damage credit, duplicate command, or invented progress. Resume is a
  fresh actor-local execution lease, not a persistent generic Intent ID.
* Fixed active formation Advance branch: a legal witnessed Close post
  previously reached the proposal branch but only Defense could issue it.
  Allow an assigned Advance actor with no current managed lease, using
  existing occupancy, hazard, post claim, and native checks, and no
  specialist-protected target. Muster and existing support paths remain.
* Four Runtime regression functions authored: confirmed kite/reload
  continuation, zero NavCom, expiry/foreign command/type/auth invalidation,
  and non-local Advance with a current unoccupied post. No Rust toolchain:
  not compiled or executed. Existing test suite must be run locally.
* Scope limits: no full v2.0 durable Mission/Intent/ExecutionInstance
  system, generic retreat or evade resume, cross-Runtime persistence,
  pathfinding expansion, or new risk policy. Missing victim/actor
  observations can conservatively drop hints; same-frame arrival without
  separately confirmed Move cannot create a hint. No Host/SDK changes;
  318 property IDs and previous events retained.


### Round 19 — L4 interface audit and order-independent abandonment evidence (SOURCE CANDIDATE / UNTESTED)

* Verified the exact round-18 overlay and all 85 original covered-file
  baselines, plus the frozen SkyLyn design archive hash. Static registry
  audit confirms 318 unique Host/Rust SDK property names and IDs,
  and event registry/Host/SDK alignment for Killed (1004),
  TransportEntered (1012), TransportExited (1013), OrderDispatched (1057)
  and FactoryProductAbandoned (1058). The Bot references all five.
  The packaged audit script repeats these checks; it is not a Rust
  compiler, a native ACL proof or a complete ABI-layout verifier.
* Review scope: native AbandonTail, StandardPlayer event routing, SDK
  receipt decoder, seat-guarded Bot callback, Gateway, production Book,
  suspended Runtime and settlement ledger. Existing receipt counts,
  ingress, native command semantics and Host/SDK layouts unchanged.
  No new permission or property IDs. Add registry name/ID unit test
  for the previously added provisional event 1058.
* Fix actual callback-order gap in production Book: an authenticated own
  discard received before the exact receipt was previously lost. Stage
  up to eight distinct (raw serial, frame) candidates per unresolved
  ticketed purchase. Candidates are not a product binding, delivery,
  reserve release, or refund. Bind only after a matching receipt
  identifies the exact product, with a discard frame no earlier than
  its successful application frame. Clear staging after the receipt;
  a new attempt does not inherit candidates. No eviction or unbounded
  global event log. If the buffer fills, evidence can still be lost.
  A known selected collection product may record a discard before a
  fully refused collection receipt. Reject discard preceding a fully
  applied receipt. The current complete empty native lane and absence
  from both raw and typed own census, strictly after discard, remain
  required. Unknown/replacement strips remain quarantined.
* Keep early evidence in the existing Book across same-house suspension,
  not by restoring old authority. During settlement do not rewrite
  finished tasks as cancelled or cancel a task resumed after the old
  command was sent. The original pending-attempt revision check remains.
  Actual wallet remains Host-owned. These changes do not solve all
  task revision or persistence concerns.
* Five focused regression functions authored: three Book tests (early
  receipt order, bounded staging and temporal isolation, refused
  collection); one suspended Runtime test; one native event-registry
  test. No Rust compiler/test runner available, so not executed.
* Design trace: AUTH-04/AUTH-05, RES-03/RES-04, EXEC-03, CONTRACTS
  §§4, 7, 11.2 and 11.5. No frozen design changes or new task scheduler.
  Source audit is targeted, not whole-system proof. Remaining major
  gaps: native cancellation without exact held-product witness,
  replacement lane accounting, independent factory queues, service
  facility loss, group transport loss, host event coverage for spy/
  abilities, generic TeamBook/OA/Intent integration, persistence beyond
  same-match suspension, all compile/regression and game benchmarks.


### Round 20 — final source handoff (SOURCE CANDIDATE / UNTESTED)

* Original agreement: independent StandardPlayer WASM Bot; AP022 native
  AssistBrain is the behavioral reference, not the older autoplay/src
  comparison brain. Host/SDK completion and source refactoring into
  SkyLyn v2.0 proceed together. This is the end of the planned twenty
  source-development rounds, not a declaration of full migration parity.
  All 67 native AssistBrain Rust paths are accounted for in the coverage
  map (not 67 verified ports). Later rounds also consulted the older
  policy comparator; those changes require native AssistBrain comparison.
* Final consistency fixes: ordinary single transport explicit death
  evidence now requires a strictly later complete census, absent raw
  AND typed rows, matching the production/cohort negative-evidence
  boundary. Pending guard scopes must reject stale proposals before
  reporting a current scope conflict. Neither change creates authority
  or settles unresolved native work without existing domain evidence.
  Two focused regression functions added; one prior transport fixture
  now advances to a later frame. Not compiled or run.
* Cross-repo static audit: original covered-file hashes, previous
  payload, 318 property names/IDs, five selected event names/IDs,
  Bot sibling SDK dependency and relevant TOML parsing verified.
  SkyLyn main design archive unchanged. No added ABI or dependencies.
* Maintainer explicitly authorizes local Agent to fix small compilation
  errors (imports, type/borrow/lifetime/signature adaptation, missing
  feature declarations or fixture construction preserving semantics),
  recording every change. No broad architecture rewrite, weakening
  tests or authorization, unsupported behavior promotion, native rules
  changes, automatic merge/push, or hidden scope expansion. Escalate
  semantic fixes and major gaps to maintainer. Maintainer performs merge.
* Handoff package contains executable source-overlay installer, cumulative
  and incremental patches, ABI audit, native-reference coverage index,
  source test inventory, acceptance checklist, scenario test matrix,
  baseline hashes and handoff instructions. No actual Rust/WASM or
  gameplay test was run here. All earlier restrictions and open gaps
  remain, including per-factory, specialist/ability event coverage,
  service destruction, group transport, generic Team/OA/Intent,
  and AP022 performance/behavior parity.
