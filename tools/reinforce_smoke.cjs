#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises SkyLynReinforce:
// buildable Vehicle/Infantry type scans, shared host Session QueueProduction
// orders, and the host-side mobile delivery lifecycle. The current
// non-autonomous TicketlessObserved path cannot settle a mobile purchase
// (delivery_pending has no native receipt); the script asserts that real
// timeout outcome instead of pretending TakeProduct/collect orders exist.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, MISSION, ORDER_KIND, houseRef, cellRef, typeRef,
  decodeTypeRef, assertHotkeys, J, querySignature,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node reinforce_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const REINFORCE = 'SkyLynReinforce';
const DELEGATED = 'SkyLyn: economy and ground production delegated. Ctrl+Alt+X cancels';
const MOBILE_TIMEOUT = 'SkyLyn: mobile production changed or timed out';

function reinforceWorld({ withMiner = true, cash = 10000, busyVehicle = false, busyInfantry = false } = {}) {
  const w = standardWorld();
  w.house(0).money = cash;
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  w.addObject({ raw: 72, type: 'GAPOWR', x: 12, y: 10 });
  w.addObject({ raw: 73, type: 'GAREFN', x: 14, y: 10 });
  if (withMiner) w.addObject({ raw: 74, type: 'HARV', x: 15, y: 12, mission: MISSION.Guard });
  w.addObject({ raw: 75, type: 'GAWEAP', x: 16, y: 10 });
  w.addObject({ raw: 76, type: 'GAPILE', x: 18, y: 10 });
  w.addObject({ raw: 77, type: 'HTNK', x: 17, y: 12, mission: MISSION.Guard });
  w.addObject({ raw: 78, type: 'E1', x: 19, y: 12, mission: MISSION.Guard });
  if (busyVehicle) w.setFactory(0, 'Vehicle', 'HTNK', { queued: 1, ready: 0 });
  if (busyInfantry) w.setFactory(0, 'Infantry', 'E1', { queued: 1, ready: 0 });
  const state = { pending: {}, delivered: [], spawnRaw: 100 };
  w.onOrder = (order) => {
    if (order.kind === ORDER_KIND.QueueProduction) {
      const td = decodeTypeRef(order.value);
      assert(td, 'QueueProduction must carry a TypeRef value, got ' + order.value);
      const t = w.getType(td.kind, td.id);
      assert(t, 'QueueProduction names an unknown type ' + order.value);
      const kind = t.category === CATEGORY.Infantry ? 'Infantry' : t.category === CATEGORY.Vehicle ? 'Vehicle' : null;
      assert(kind, 'reinforce must queue a ground unit, got category ' + t.category);
      assert.strictEqual(w.house(0).factories[kind].product, 0n, kind + ' line was already busy in the fixture');
      // Host effect: the native factory reports Busy for the queued unit.
      w.setFactory(0, kind, t.name, { queued: 1, ready: 0 });
      state.pending[kind] = { product: order.value, typeName: t.name, deliverAt: order.frame + 16, kind };
    } else if (order.kind === ORDER_KIND.TakeProduct) {
      // Non-autonomous Runtime never emits Collect/TakeProduct; if a future
      // runtime starts to, validate its factory index and clear the line.
      const kind = order.value === 2n ? 'Infantry' : order.value === 3n ? 'Vehicle' : null;
      assert(kind, 'TakeProduct value must be native factory index 2/3, got ' + order.value);
      const pending = state.pending[kind];
      assert(pending, 'TakeProduct for a line with no queued product');
      w.setFactory(0, kind, null);
      delete state.pending[kind];
      state.delivered.push({ kind, typeName: pending.typeName, via: 'TakeProduct', frame: order.frame });
    }
  };
  state.advance = (frame) => {
    for (const [kind, entry] of Object.entries(state.pending)) {
      if (frame < entry.deliverAt) continue;
      // Host effect: native mobile production completes and auto-delivers the
      // unit: factory line returns Empty and a new own object appears.
      w.setFactory(0, kind, null);
      delete state.pending[kind];
      w.addObject({ raw: state.spawnRaw++, type: entry.typeName, x: 10 + state.delivered.length, y: 15, mission: MISSION.Guard });
      state.delivered.push({ kind, typeName: entry.typeName, via: 'native-delivery', frame });
    }
  };
  return { w, state };
}

function typesQueries(host) {
  return host.queries.filter((q) => q.raw.scopeName === 'Types' && q.raw.typeRef === typeRef(0, -1));
}
function assertTypeQuery(q, category, expectedIds) {
  assert.strictEqual(q.raw.scope, 3);
  assert.strictEqual(q.raw.area, 0);
  assert.strictEqual(q.raw.owner, 0n);
  assert.strictEqual(q.raw.viewpoint, me, 'Find::types(...).seen_by(me) must set viewpoint');
  assert.strictEqual(q.raw.after, 0n);
  assert.deepStrictEqual(q.raw.clauses, [
    { kind: 'prop', prop: 'Buildable', op: 0, value: 1n },
    { kind: 'prop', prop: 'Category', op: 0, value: BigInt(category) },
  ]);
  assert.strictEqual(q.status, STATUS.Ok);
  assert.deepStrictEqual(q.found, expectedIds.map((id) => typeRef(0, id).toString()));
}

function runMixed() {
  const { w, state } = reinforceWorld();
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(REINFORCE);
  host.runFrames(300, (frame) => state.advance(frame));
  assert.strictEqual(w.messages[0], DELEGATED, 'reinforce delegation announce: ' + J(w.messages));
  const objects = host.queries.filter((q) => q.raw.scopeName === 'Objects' && q.raw.owner === me);
  assert(objects.length > 0, 'reinforce must scan owned objects');
  assert(objects[0].found.includes('77'));
  const types = typesQueries(host);
  const vehicles = types.filter((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 1n));
  const infantry = types.filter((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 0n));
  assert(vehicles.length > 0, 'reinforce must scan Buildable Vehicle types');
  assert(infantry.length > 0, 'reinforce must scan Buildable Infantry types');
  assertTypeQuery(vehicles[0], 1, [15, 16, 18]);
  assertTypeQuery(infantry[0], 0, [17]);
  const buildings = types.filter((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 3n));
  assert.strictEqual(buildings.length, 0, 'all four opening buildings exist: building offers should not be scanned');

  const queues = w.orders.filter((o) => o.kind === ORDER_KIND.QueueProduction);
  assert(queues.length >= 1, 'reinforce must queue a ground unit');
  assert.strictEqual(queues[0].value, typeRef(0, 16), 'roster priority is Armor (HTNK) first');
  assert.strictEqual(queues[0].frame, 1, 'first reinforcement purchase is submitted on the first survey tick');
  assert.deepStrictEqual(queues[0].units, []);
  assert.strictEqual(queues[0].target, 0n);
  assert.strictEqual(queues[0].count, 0);
  assert(state.delivered.length >= 1 && state.delivered[0].kind === 'Vehicle',
    'host-side native delivery must have produced the queued vehicle');
  assert(!w.messages.some((m) => /outside grant|expired|incomplete|advance refused/i.test(m)));

  let status;
  if (w.orders.length === 1) {
    // Real current limitation: TicketlessObserved mobile purchases carry a
    // pending_token with no last_native_ok receipt, so the next survey sees
    // delivery_pending and aborts the run. Assert that concrete outcome.
    assert(w.messages.includes(MOBILE_TIMEOUT),
      'single purchase must end with the real mobile-production timeout message: ' + J(w.messages));
    assert.strictEqual(host.queries.length <= 8, true, 'timed-out run must stop surveying');
    status = 'known-gap: TicketlessObserved mobile purchase timeout on next survey';
  } else {
    // If runtime settlement is fixed, concrete progression must be real:
    assert(queues.length >= 2, 'progressed runtime must request a second unit after delivery');
    assert.strictEqual(queues[1].value, typeRef(0, 17), 'after armor count 2 > infantry 1 the next purchase is E1');
    const takes = w.orders.filter((o) => o.kind === ORDER_KIND.TakeProduct);
    for (const t of takes) assert([2n, 3n].includes(t.value), 'TakeProduct factory index must be 2 or 3');
    status = 'progressed: ' + w.orders.map((o) => o.kindName).join(' -> ');
  }
  console.log('mixed', J({
    status, messages: w.messages,
    orders: w.orders.map((o) => ({ frame: o.frame, kind: o.kindName, value: o.value.toString(), units: o.units.map(String) })),
    delivered: state.delivered,
    queries: host.queries.length, queryShapes: [...new Set(host.queries.map(querySignature))],
  }));
}

function runOccupied() {
  const { w, state } = reinforceWorld({ busyVehicle: true, busyInfantry: true });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(REINFORCE);
  host.runFrames(120, (frame) => state.advance(frame));
  assert.strictEqual(w.orders.length, 0, 'both mobile lines busy: no production order');
  // d.vehicle is Busy, so the non-autonomous roster select condition is false.
  assert.strictEqual(typesQueries(host).length, 0, 'busy vehicle line skips the reinforcement roster type scans');
  assert(preciseMessages(w.messages), true);
  assert(w.messages.includes(DELEGATED));
  console.log('occupied', J({ messages: w.messages, orders: 0, queries: host.queries.length }));
  function preciseMessages(msgs) { return msgs.length === 1; }
}

function runBudget() {
  const { w, state } = reinforceWorld({ cash: 100 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(REINFORCE);
  host.runFrames(120, (frame) => state.advance(frame));
  assert.strictEqual(w.orders.length, 0, 'cash below the 1400 harvester reserve must not buy ground units');
  assert(typesQueries(host).some((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 1n)),
    'type scans still run when cash is low');
  assert.strictEqual(w.messages[w.messages.length - 1], DELEGATED, 'no production timeout when nothing was purchased');
  console.log('budget', J({ messages: w.messages, orders: 0, queries: host.queries.length }));
}

function runNoMiner() {
  const { w, state } = reinforceWorld({ withMiner: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(REINFORCE);
  host.runFrames(120, (frame) => state.advance(frame));
  const types = typesQueries(host);
  // Without a truck, the reinforce roster select is skipped (no Infantry
  // choice scan); the district still quotes a replacement harvester.
  assert(!types.some((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 0n)),
    'no Infantry roster type scan without a harvester/truck');
  const vehicle = types.find((q) => q.raw.clauses.some((c) => c.prop === 'Category' && c.value === 1n));
  assert(vehicle, 'district harvester candidate scan expected');
  assertTypeQuery(vehicle, 1, [15, 16, 18]);
  assert.strictEqual(w.orders.length, 1, 'last-miner recovery submits one QueueProduction');
  assert.strictEqual(w.orders[0].kind, ORDER_KIND.QueueProduction);
  assert.strictEqual(w.orders[0].value, typeRef(0, 15), 'last-miner recovery buys the harvester (HARV)');
  assert(w.messages.includes(MOBILE_TIMEOUT), 'current mobile purchase timeout expected: ' + J(w.messages));
  console.log('no-miner', J({ messages: w.messages, orders: w.orders.map((o) => ({ kind: o.kindName, value: o.value.toString() })), queries: host.queries.length }));
}

function runManual() {
  const { w, state } = reinforceWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(REINFORCE);
  host.runFrames(1);
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 77 });
  const qAtCancel = host.queries.length;
  host.runFrames(90, (frame) => state.advance(frame));
  assert(w.messages.includes('SkyLyn: player control'), 'manual COMMANDED must cancel reinforce: ' + J(w.messages));
  assert.strictEqual(host.queries.length, qAtCancel, 'no surveys after manual takeover');
  assert(!w.orders.some((o) => o.frame > 1), 'no new orders after manual takeover');
  console.log('manual', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), queries: qAtCancel }));
}

function runDisabled() {
  const { w, state } = reinforceWorld();
  w.automationAllowed = 0;
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(REINFORCE);
  host.runFrames(30, (frame) => state.advance(frame));
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: automation not allowed');
  assert.strictEqual(host.queries.length, 0);
  assert.strictEqual(w.orders.length, 0);
  console.log('disabled', J({ messages: w.messages }));
}

const runners = { mixed: runMixed, occupied: runOccupied, budget: runBudget, 'no-miner': runNoMiner, manual: runManual, disabled: runDisabled };
const names = process.argv[3] ? [process.argv[3]] : Object.keys(runners);
for (const n of names) { assert(runners[n], 'unknown scenario ' + n); runners[n](); }
console.log('reinforce_smoke: PASS (' + names.join(', ') + ')');
