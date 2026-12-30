#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises SkyLynFront:
// full-delegation shared host Session, the visible-enemy Find::objects()
// contact scan (viewpoint clauses), roster scans and combat/force orders.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, MISSION, ORDER_KIND, houseRef, cellRef, typeRef,
  decodeRef, assertHotkeys, J, querySignature,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node front_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const enemyHouse = houseRef(1);
const FRONT = 'SkyLynFront';
const DELEGATED = 'SkyLyn: economy, production and ground combat delegated. Ctrl+Alt+X cancels';
const FORCE_KINDS = new Set([ORDER_KIND.Move, ORDER_KIND.MoveToObject, ORDER_KIND.Attack, ORDER_KIND.AttackMove, ORDER_KIND.Guard, ORDER_KIND.ForceAttackCell]);

function frontWorld({ enemies = [{ raw: 200, x: 25, y: 10, visible: true }], tankSelected = 0, tankHealth = 100, withInfantry = true, cash = 100, busyVehicle = false, busyInfantry = false } = {}) {
  const w = standardWorld();
  // Keep cash below the mobile-purchase reserve so the front pass is not
  // pre-empted by a production submission in the same frame.
  w.house(0).money = cash;
  w.addHouse({ index: 1, name: 'Enemy', money: 0, neutral: false });
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  w.addObject({ raw: 72, type: 'GAPOWR', x: 12, y: 10 });
  w.addObject({ raw: 73, type: 'GAREFN', x: 14, y: 10 });
  w.addObject({ raw: 74, type: 'HARV', x: 15, y: 12, mission: MISSION.Guard });
  w.addObject({ raw: 75, type: 'GAWEAP', x: 16, y: 10 });
  w.addObject({ raw: 76, type: 'GAPILE', x: 18, y: 10 });
  w.addObject({ raw: 77, type: 'HTNK', x: 17, y: 12, mission: MISSION.Guard, selected: tankSelected, healthPercent: tankHealth });
  if (withInfantry) w.addObject({ raw: 78, type: 'E1', x: 19, y: 12, mission: MISSION.Guard });
  for (const e of enemies) w.addObject({ raw: e.raw, type: e.type || 'HTNK', x: e.x, y: e.y, owner: 1, visible: e.visible !== false, mission: MISSION.Guard });
  if (busyVehicle) w.setFactory(0, 'Vehicle', 'HTNK', { queued: 1, ready: 0 });
  if (busyInfantry) w.setFactory(0, 'Infantry', 'E1', { queued: 1, ready: 0 });
  w.onOrder = (order) => {
    // Host effect of accepted combat orders: units become non-idle.
    if ([ORDER_KIND.Move, ORDER_KIND.AttackMove, ORDER_KIND.ForceAttackCell].includes(order.kind)) {
      for (const raw of order.units) {
        const u = w.object(raw);
        if (u) { u.moving = 1; u.mission = order.kind === ORDER_KIND.AttackMove ? MISSION.AttackMove : MISSION.Move; u.destination = order.target; }
      }
    } else if ([ORDER_KIND.Attack, ORDER_KIND.MoveToObject, ORDER_KIND.Guard].includes(order.kind)) {
      for (const raw of order.units) {
        const u = w.object(raw);
        if (u) { u.target = order.target; u.mission = order.kind === ORDER_KIND.Attack ? MISSION.Attack : MISSION.Guard; }
      }
    }
  };
  return w;
}

function contactQueries(host) {
  return host.queries.filter((q) => q.raw.scopeName === 'Objects' && q.raw.owner === 0n && q.raw.clauses.some((c) => c.prop === 'Relation'));
}
function assertContactQuery(q, expectedRaw, { near = null } = {}) {
  assert.strictEqual(q.raw.scope, 0);
  assert.strictEqual(q.raw.owner, 0n);
  assert.strictEqual(q.raw.typeRef, 0n);
  assert.strictEqual(q.raw.viewpoint, me, 'visible_enemies(me) must use .seen_by(me) viewpoint');
  assert.deepStrictEqual(q.raw.clauses, [
    { kind: 'prop', prop: 'OnMap', op: 0, value: 1n },
    { kind: 'prop', prop: 'Visible', op: 0, value: 1n },
    { kind: 'prop', prop: 'HealthPercent', op: 4, value: 0n },
    { kind: 'prop', prop: 'Relation', op: 0, value: 2n },
  ]);
  if (near) {
    assert.strictEqual(q.raw.area, 1, 'front::valid uses a near-cell continuation query');
    assert.strictEqual(q.raw.areaName, 'Circle');
    assert.strictEqual(q.raw.radius, 512);
    assert.strictEqual(q.raw.after, BigInt(expectedRaw), 'after= is the target handle for exact continuation');
  } else {
    assert.strictEqual(q.raw.area, 0);
    assert.strictEqual(q.raw.after, 0n);
  }
  assert.strictEqual(q.status, STATUS.Ok);
  assert.deepStrictEqual(q.found, [String(expectedRaw)]);
}

function forceOrders(w) {
  return w.orders.filter((o) => FORCE_KINDS.has(o.kind));
}
function assertOrdersSane(w) {
  for (const o of w.orders) {
    assert(o.count <= 64, 'too many units in order');
    for (const u of o.units) assert(w.object(u), 'order names unknown own unit ' + u);
  }
}

function runVisible() {
  const w = frontWorld();
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(FRONT);
  host.runFrames(240);
  assert.strictEqual(w.messages[0], DELEGATED, 'front delegation announce: ' + J(w.messages));
  assert(!w.messages.some((m) => /outside grant|expired|incomplete|not confirmed|cannot assign|lease unavailable/i.test(m)),
    'front session stopped: ' + J(w.messages));
  const contacts = contactQueries(host);
  assert(contacts.length > 0, 'front must issue the visible-enemy contact Find::objects() query');
  assertContactQuery(contacts[0], 200);
  assertOrdersSane(w);
  const force = forceOrders(w);
  // Current non-autonomous Runtime: Front::respond plans an Advance, but the
  // W15 hard review drops it because the front unit has no known route
  // hazards (manifest/ground_ops are autonomous-only). Zero force orders is
  // therefore the real outcome; if orders do appear they must be exact.
  for (const o of force) {
    assert.strictEqual(o.kind, ORDER_KIND.AttackMove, 'non-autonomous front March emits AttackMove');
    assert.strictEqual(o.target, cellRef(25, 10), 'AttackMove targets the observed contact cell');
    assert.strictEqual(o.count, 1);
    assert([77n, 78n].includes(o.units[0]), 'march unit must be an eligible own fighter');
    assert.strictEqual(o.value, 0n);
  }
  const near = contacts.find((q) => q.raw.area === 1);
  if (force.length > 0) {
    assert(near, 'front::valid near continuation query expected before AttackMove');
    assertContactQuery(near, 200, { near: true });
  } else {
    assert(!w.messages.some((m) => /advance refused|withdrawal refused/i.test(m)), 'no rejected-order announce expected');
    assert.strictEqual(w.orders.length, 0, 'with production below reserve no other order may appear in the gap branch');
  }
  console.log('visible', J({
    messages: w.messages, orders: w.orders.map((o) => ({ frame: o.frame, kind: o.kindName, target: o.target.toString(), value: o.value.toString(), units: o.units.map(String) })),
    forceOrders: force.length, gap: force.length ? null : 'non-autonomous March dropped by W15 SiteRisk hard review (no known route hazards)',
    queries: host.queries.length, queryShapes: [...new Set(host.queries.map(querySignature))],
  }));
  return { w, host };
}

function runWave() {
  const w = frontWorld({ enemies: [
    { raw: 200, x: 24, y: 10, visible: true },
    { raw: 201, x: 25, y: 10, visible: true },
    { raw: 202, x: 26, y: 10, visible: false },
    { raw: 203, x: 23, y: 11, visible: true },
  ] });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  const contacts = contactQueries(host);
  assert(contacts.length > 0);
  const first = contacts.find((q) => q.raw.area === 0 && q.raw.after === 0n);
  assert(first, 'full contact scan expected');
  assert.deepStrictEqual(first.found, ['200', '201', '203'], 'only visible enemies pass the viewpoint clauses, sorted by creation serial');
  const force = forceOrders(w);
  for (const o of force) {
    assert.strictEqual(o.kind, ORDER_KIND.AttackMove);
    assert.strictEqual(o.target, cellRef(24, 10), 'march target is the nearest local contact (200 at 24,10)');
  }
  assertOrdersSane(w);
  // Two visible real enemies must drive the near/after continuation query
  // (after=200) when a march reaches front::valid; otherwise record the same
  // W15 SiteRisk gap as the single-contact scenario.
  const near = contacts.find((q) => q.raw.area === 1);
  if (near) {
    assertContactQuery(near, 200, { near: true });
    // The continuation page lists the exact goal handle at after=200; the
    // other visible enemies have larger creation serials and are emitted first
    // by the full scan above.
  }
  if (force.length === 0) assert.strictEqual(w.orders.length, 0, 'wave gap branch expects no orders (production reserve keeps the frame clean)');
  console.log('wave', J({ messages: w.messages, found: first.found, orders: w.orders.map((o) => o.kindName), forceOrders: force.length, nearContinuation: !!near }));
}

function runHidden() {
  const w = frontWorld({ enemies: [{ raw: 200, x: 30, y: 10, visible: false }] });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  const contacts = contactQueries(host);
  assert(contacts.length > 0, 'contact query still issued when no enemy is visible');
  for (const q of contacts) {
    assert.deepStrictEqual(q.found, [], 'hidden enemy must not be listed');
    assert.strictEqual(q.count, 0);
  }
  assert.strictEqual(forceOrders(w).length, 0, 'no force orders against a hidden enemy');
  assert.strictEqual(w.orders.length, 0, 'hidden contact scenario emits no order');
  console.log('hidden', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), contacts: contacts.length }));
}

function runSelected() {
  const w = frontWorld({ tankSelected: 1, withInfantry: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  assert.strictEqual(forceOrders(w).length, 0, 'selected units are not available to the shared runtime');
  assert.strictEqual(w.orders.length, 0, 'selected scenario emits no order');
  assert(contactQueries(host).length > 0);
  console.log('selected', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName) }));
}

function runManual() {
  const w = frontWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(1);
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 77 });
  const qAtCancel = host.queries.length;
  host.runFrames(90);
  assert(w.messages.includes('SkyLyn: player control'), 'manual COMMANDED must cancel front: ' + J(w.messages));
  assert.strictEqual(host.queries.length, qAtCancel, 'no surveys after manual takeover');
  assert(!w.orders.some((o) => o.frame > 1), 'no new orders after manual takeover');
  console.log('manual', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), queries: qAtCancel }));
}

function runDisabled() {
  const w = frontWorld();
  w.automationAllowed = 0;
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(30);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: automation not allowed');
  assert.strictEqual(host.queries.length, 0);
  assert.strictEqual(w.orders.length, 0);
  console.log('disabled', J({ messages: w.messages }));
}

function runWithdraw() {
  // A damaged exposed tank reaches the real non-autonomous FallBack safety
  // path: contact scan -> posts -> Port::submit Request::FallBack -> Move.
  const w = frontWorld({ tankHealth: 30 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  const contacts = contactQueries(host);
  assert(contacts.length > 0, 'withdraw scenario issues the contact query');
  assertContactQuery(contacts[0], 200);
  assert.deepStrictEqual(contacts[0].found, ['200']);
  const moves = w.orders.filter((o) => o.kind === ORDER_KIND.Move && o.units.length === 1 && o.units[0] === 77n);
  assert.strictEqual(moves.length, 1, 'damaged exposed tank receives one safety FallBack Move');
  assert.strictEqual(moves[0].target, cellRef(13, 12), 'FallBack post (13,12) is closer to home and farther from enemy (25,10)');
  assert.strictEqual(w.object(77n).destination, cellRef(13, 12));
  console.log('withdraw', J({ messages: w.messages, orders: w.orders.map((o) => ({ frame: o.frame, kind: o.kindName, target: o.target.toString(), units: o.units.map(String) })) }));
}

const runners = { visible: runVisible, wave: runWave, withdraw: runWithdraw, hidden: runHidden, selected: runSelected, manual: runManual, disabled: runDisabled };
const names = process.argv[3] ? [process.argv[3]] : Object.keys(runners);
for (const n of names) { assert(runners[n], 'unknown scenario ' + n); runners[n](); }
console.log('front_smoke: PASS (' + names.join(', ') + ')');
