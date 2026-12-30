#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises the current
// non-autonomous shared-runtime rotation/withdrawal path through SkyLynFront:
// a damaged idle tank with a nearby visible enemy must receive a FallBack
// Move to a Host-vetted post closer to home and farther from the contact.
// The old transport/rotation synthetic scenarios were removed with the old
// adapter; these scenarios drive the surviving real Runtime rotation code.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, MISSION, ORDER_KIND, houseRef, cellRef, typeRef,
  decodeRef, decodeCellRef, assertHotkeys, J, querySignature,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node rotation_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const FRONT = 'SkyLynFront';
const DELEGATED = 'SkyLyn: economy, production and ground combat delegated. Ctrl+Alt+X cancels';

function rotationWorld({ tankHealth = 30, tankSelected = 0, enemyVisible = true, obstructPosts = false } = {}) {
  const w = standardWorld();
  // Below the 1400 harvester reserve: no production purchase competes with the
  // rotation/fallback orders this script verifies.
  w.house(0).money = 100;
  w.addHouse({ index: 1, name: 'Enemy', money: 0, neutral: false });
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  w.addObject({ raw: 72, type: 'GAPOWR', x: 12, y: 10 });
  w.addObject({ raw: 73, type: 'GAREFN', x: 14, y: 10 });
  w.addObject({ raw: 74, type: 'HARV', x: 15, y: 12, mission: MISSION.Guard });
  w.addObject({ raw: 75, type: 'GAWEAP', x: 16, y: 10 });
  w.addObject({ raw: 76, type: 'GAPILE', x: 18, y: 10 });
  w.addObject({ raw: 77, type: 'HTNK', x: 17, y: 12, mission: MISSION.Guard, healthPercent: tankHealth, selected: tankSelected });
  // E1 is healthy (no fallback posts) and carries no ground profile.
  w.addObject({ raw: 78, type: 'E1', x: 19, y: 12, mission: MISSION.Guard });
  // Enemy five cells east of the tank: within the 10-cell exposure radius.
  w.addObject({ raw: 200, type: 'HTNK', x: 22, y: 12, owner: 1, visible: enemyVisible, mission: MISSION.Guard });
  if (obstructPosts) {
    for (const [dx, dy] of [[4, 0], [-4, 0], [0, 4], [0, -4], [3, 3], [-3, 3], [-3, -3], [3, -3]]) {
      w.setCell(17 + dx, 12 + dy, { obstructed: 1 });
    }
  }
  w.onOrder = (order) => {
    // Host effect of an accepted Move: the unit starts moving to the cell.
    if (order.kind === ORDER_KIND.Move && order.units.length === 1) {
      const u = w.object(order.units[0]);
      if (u) { u.moving = 1; u.mission = MISSION.Move; u.destination = order.target; }
    }
  };
  return w;
}

function contactQueries(host) {
  return host.queries.filter((q) => q.raw.scopeName === 'Objects' && q.raw.owner === 0n && q.raw.clauses.some((c) => c.prop === 'Relation'));
}
function tankMoves(w) {
  return w.orders.filter((o) => o.kind === ORDER_KIND.Move && o.units.length === 1 && o.units[0] === 77n);
}
function assertContact(host) {
  const contacts = contactQueries(host);
  assert(contacts.length > 0, 'front contact query expected');
  const q = contacts[0];
  assert.strictEqual(q.raw.viewpoint, me);
  assert.deepStrictEqual(q.raw.clauses, [
    { kind: 'prop', prop: 'OnMap', op: 0, value: 1n },
    { kind: 'prop', prop: 'Visible', op: 0, value: 1n },
    { kind: 'prop', prop: 'HealthPercent', op: 4, value: 0n },
    { kind: 'prop', prop: 'Relation', op: 0, value: 2n },
  ]);
  return contacts;
}

function runFallback() {
  const w = rotationWorld();
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(FRONT);
  host.runFrames(240);
  assert.strictEqual(w.messages[0], DELEGATED);
  assert(!w.messages.some((m) => /outside grant|expired|incomplete|not confirmed|withdrawal refused|advance refused/i.test(m)),
    'rotation run stopped: ' + J(w.messages));
  const contacts = assertContact(host);
  assert.deepStrictEqual(contacts[0].found, ['200']);
  const moves = tankMoves(w);
  assert.strictEqual(moves.length, 1, 'damaged exposed tank must receive exactly one FallBack Move');
  assert.strictEqual(moves[0].target, cellRef(13, 12),
    'FallBack post is the candidate closer to the yard and farther from the enemy (13,12)');
  assert.strictEqual(w.object(77n).destination, cellRef(13, 12), 'host effect of Move applied');
  assert(moves[0].frame <= 16, 'fallback should be issued on the first survey after delegation, got frame ' + moves[0].frame);
  // After the Move is issued the rotation rest suppresses duplicate FallBack orders.
  assert.strictEqual(w.orders.filter((o) => o.kind === ORDER_KIND.Move).length, 1, 'one FallBack Move only');
  console.log('fallback', J({
    messages: w.messages, orders: w.orders.map((o) => ({ frame: o.frame, kind: o.kindName, target: o.target.toString(), units: o.units.map(String) })),
    queries: host.queries.length, queryShapes: [...new Set(host.queries.map(querySignature))],
  }));
}

function runBlocked() {
  const w = rotationWorld({ obstructPosts: true });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  const contacts = assertContact(host);
  assert.deepStrictEqual(contacts[0].found, ['200']);
  assert.strictEqual(tankMoves(w).length, 0, 'no legal fallback post means no FallBack Move');
  console.log('blocked', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), moves: 0 }));
}

function runHealthy() {
  const w = rotationWorld({ tankHealth: 100 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  assertContact(host);
  assert.strictEqual(tankMoves(w).length, 0, 'full-health tank does not rotate (hp=1000 is not <1000)');
  console.log('healthy', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), moves: 0 }));
}

function runSelected() {
  const w = rotationWorld({ tankSelected: 1 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  assertContact(host);
  assert.strictEqual(tankMoves(w).length, 0, 'selected tank is not interruptible; no fallback');
  console.log('selected', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), moves: 0 }));
}

function runHidden() {
  const w = rotationWorld({ enemyVisible: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(120);
  const contacts = assertContact(host);
  assert.deepStrictEqual(contacts[0].found, [], 'hidden enemy is not a contact');
  assert.strictEqual(tankMoves(w).length, 0, 'no visible threat/drop means no fallback');
  console.log('hidden', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), moves: 0 }));
}

function runDrop() {
  const w = rotationWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  const before = w.orders.length;
  host.runFrames(30);
  assert.strictEqual(tankMoves(w).length, 1, 'first survey issues fallback before the contact disappears');
  const enemy = w.object(200n);
  enemy.visible = false;
  host.runFrames(120);
  assert.strictEqual(tankMoves(w).length, 1, 'dropping the contact must not issue a second fallback for the resting tank');
  console.log('drop', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), moves: tankMoves(w).length }));
}

function runManual() {
  const w = rotationWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(FRONT);
  host.runFrames(1);
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 77 });
  const qAtCancel = host.queries.length;
  host.runFrames(90);
  assert(w.messages.includes('SkyLyn: player control'), 'manual COMMANDED must cancel rotation run');
  assert.strictEqual(host.queries.length, qAtCancel);
  assert(!tankMoves(w).some((o) => o.frame > 1), 'no fallback after manual takeover');
  console.log('manual', J({ messages: w.messages, moves: tankMoves(w).length }));
}

const runners = { fallback: runFallback, blocked: runBlocked, healthy: runHealthy, selected: runSelected, hidden: runHidden, drop: runDrop, manual: runManual };
const names = process.argv[3] ? [process.argv[3]] : Object.keys(runners);
for (const n of names) { assert(runners[n], 'unknown scenario ' + n); runners[n](); }
console.log('rotation_smoke: PASS (' + names.join(', ') + ')');
