#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises SkyLynOpening
// (shared host Session, production delegation) through the real WASM/ABI.
'use strict';
const assert = require('assert');
const path = require('path');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, ORDER_KIND, houseRef, cellRef, typeRef,
  assertHotkeys, J, querySignature, P,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node opening_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const OPENING = 'SkyLynOpening';
const CANCEL = 'SkyLynCancelProbe';
const DELEGATED = 'SkyLyn: MCV and building queue delegated. Ctrl+Alt+X cancels';

function openingWorld() {
  const w = standardWorld();
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  w.onOrder = (order) => {
    // Host effect of an accepted building QueueProduction: factory reports Busy.
    if (order.kind === ORDER_KIND.QueueProduction) {
      const td = H.decodeTypeRef(order.value);
      const t = td && w.getType(td.kind, td.id);
      if (t) w.setFactory(0, 'Building', t.name, { queued: 1, ready: 0 });
    }
  };
  return w;
}

function findQueries(host, scopeName, pred = () => true) {
  return host.queries.filter((q) => q.raw.scopeName === scopeName && pred(q));
}

function runOpening() {
  const w = openingWorld();
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  assert.strictEqual(w.logs[0], 'SkyLyn: disarmed', 'on_start must log disarmed');
  host.fireHotkey(OPENING);
  host.runFrames(180);
  const messages = w.messages.slice();
  const orders = w.orders.slice();
  const objs = findQueries(host, 'Objects', (q) => q.raw.owner === me && q.raw.typeRef === 0n && q.raw.clauseCount === 0);
  assert(objs.length > 0, 'opening must scan owned objects with Find::objects().owned_by(me)');
  for (const q of objs) {
    assert.strictEqual(q.raw.scope, 0);
    assert.strictEqual(q.raw.area, 0);
    assert.strictEqual(q.raw.viewpoint, 0n);
    assert.strictEqual(q.raw.after, 0n);
    assert.strictEqual(q.status, STATUS.Ok);
    assert.strictEqual(q.raw.owner, me);
    assert(q.found.includes('71'), 'owned scan must return the construction yard handle 71');
    // Host find semantics: owner/type filters become leading Owner/Type clauses and
    // the client viewpoint is always the local player's house.
    assert.strictEqual(q.effective.viewpoint, me);
    assert.strictEqual(q.effective.owner, 0n);
    assert.strictEqual(q.effective.typeRef, 0n);
    assert.deepStrictEqual(q.effective.clauses, [
      { kind: 'prop', prop: 'Owner', op: 0, value: me },
    ]);
  }
  const types = findQueries(host, 'Types', (q) => q.raw.typeRef === typeRef(0, -1));
  assert(types.length > 0, 'opening must enumerate buildable building types with Find::types(TechnoType wildcard)');
  for (const q of types) {
    assert.strictEqual(q.raw.area, 0);
    assert.strictEqual(q.raw.viewpoint, me);
    assert.strictEqual(q.raw.owner, 0n);
    assert.strictEqual(q.raw.after, 0n);
    assert.strictEqual(q.raw.clauseCount, 2);
    assert.deepStrictEqual(q.raw.clauses, [
      { kind: 'prop', prop: 'Buildable', op: 0, value: 1n },
      { kind: 'prop', prop: 'Category', op: 0, value: 3n },
    ]);
    assert.strictEqual(q.status, STATUS.Ok);
    assert.deepStrictEqual(q.found, [11, 12, 13, 14].map((id) => typeRef(0, id).toString()));
  }
  assert.strictEqual(messages[0], DELEGATED);
  assert(!messages.some((m) => /outside grant|expired|incomplete|not confirmed|cannot assign/i.test(m)),
    'opening must not stop with a grant/authority failure: ' + J(messages));
  assert(orders.length > 0, 'opening must submit a concrete production order');
  const first = orders[0];
  assert.strictEqual(first.kind, ORDER_KIND.QueueProduction);
  assert.strictEqual(first.kindName, 'QueueProduction');
  assert.strictEqual(first.count, 0);
  assert.strictEqual(first.target, 0n);
  assert.strictEqual(first.value, typeRef(0, 11), 'first opening purchase must be the Power Plant type (GAPOWR)');
  assert.strictEqual(orders.length, 1, 'once the factory reports Busy no duplicate opening purchase is sent');
  assert(first.frame <= 31, 'first purchase must happen on the first or second survey, got frame ' + first.frame);
  console.log('opening', J({
    messages, orders: orders.map((o) => ({ frame: o.frame, kind: o.kindName, value: o.value.toString(), units: o.units.map(String) })),
    queries: host.queries.length, queryShapes: [...new Set(host.queries.map(querySignature))],
  }));
}

function runBusy() {
  const w = openingWorld();
  w.setFactory(0, 'Building', 'GAPOWR', { queued: 1, ready: 0 });
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(OPENING);
  host.runFrames(120);
  assert.deepStrictEqual(w.orders, [], 'busy building queue must not be queued again');
  assert.strictEqual(findQueries(host, 'Types').length, 0, 'busy building line must not request building offers');
  assert(w.messages.includes(DELEGATED), 'delegation announce missing');
  assert(!w.messages.some((m) => /outside grant|expired/i.test(m)));
  console.log('busy', J({ messages: w.messages, orders: w.orders.length, queries: host.queries.length }));
}

function runDisabled() {
  const w = openingWorld();
  w.automationAllowed = 0;
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(OPENING);
  host.runFrames(30);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: automation not allowed');
  assert.strictEqual(w.orders.length, 0);
  assert.strictEqual(host.queries.length, 0, 'disabled automation must not scan');
  console.log('disabled', J({ messages: w.messages, orders: 0, queries: 0 }));
}

function runCancel() {
  const w = openingWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(OPENING);
  host.runFrames(2);
  const before = w.orders.length;
  host.fireHotkey(CANCEL);
  const qBefore = host.queries.length;
  host.runFrames(60);
  assert(w.messages.includes('SkyLyn: cancelled; no new orders'), 'cancel announce missing: ' + J(w.messages));
  const afterOrders = w.orders.slice(before);
  assert(!afterOrders.some((o) => o.frame > 2), 'cancel must stop new orders');
  assert.strictEqual(host.queries.length, qBefore, 'cancelled run must stop surveying');
  console.log('cancel', J({ messages: w.messages, orders: w.orders.length }));
}

function runManual() {
  const w = openingWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(OPENING);
  host.runFrames(1);
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 71 });
  const qAfterManual = host.queries.length;
  host.runFrames(60);
  assert(w.messages.includes('SkyLyn: player control'), 'player COMMANDED must cancel opening: ' + J(w.messages));
  assert.strictEqual(host.queries.length, qAfterManual, 'manual takeover must stop further surveys');
  console.log('manual', J({ messages: w.messages, queries: qAfterManual }));
}

const scenarios = process.argv[3] ? [process.argv[3]] : ['opening', 'busy', 'disabled', 'cancel', 'manual'];
const runners = { opening: runOpening, busy: runBusy, disabled: runDisabled, cancel: runCancel, manual: runManual };
for (const s of scenarios) {
  assert(runners[s], 'unknown scenario ' + s);
  runners[s]();
}
console.log('opening_smoke: PASS (' + scenarios.join(', ') + ')');
