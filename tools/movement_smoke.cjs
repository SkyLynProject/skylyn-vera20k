#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises the Ctrl+Alt+M
// movement probe through the real exported client protocol: hotkey lookup,
// the selected-unit Objects scan with its OnMap clause, Cursor::cell() and a
// real Order::move_to payload, plus the cancel/refuse/stuck edges.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, MISSION, ORDER_KIND, houseRef, cellRef, typeRef,
  decodeCellRef, assertHotkeys, J, querySignature,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node movement_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const TARGET = [15, 10];
const TARGET_CELL = cellRef(15, 10);

function probeWorld({ selected = 0, controlGroup = -1, selectedSecond = false, automation = 1, orderStatus = STATUS.Ok, moveHost = true } = {}) {
  const w = standardWorld();
  w.cursorCell = TARGET.slice();
  w.addObject({ raw: 71, type: 'HTNK', x: 10, y: 10, selected, controlGroup, mission: MISSION.Guard });
  if (selectedSecond) w.addObject({ raw: 72, type: 'HTNK', x: 11, y: 10, selected: 1, mission: MISSION.Guard });
  w.automationAllowed = automation;
  w.orderStatus = orderStatus;
  w.onOrder = (order) => {
    if (moveHost && order.kind === ORDER_KIND.Move && order.units.length === 1) {
      const u = w.object(order.units[0]);
      const c = decodeCellRef(order.target);
      if (u && c) { u.x = c.x; u.y = c.y; u.moving = 0; u.destination = 0n; u.mission = MISSION.Guard; }
    }
  };
  return w;
}

function assertSelectionQuery(q) {
  assert.strictEqual(q.raw.scope, 0);
  assert.strictEqual(q.raw.area, 0);
  assert.strictEqual(q.raw.owner, me);
  assert.strictEqual(q.raw.typeRef, 0n);
  assert.strictEqual(q.raw.after, 0n);
  assert.deepStrictEqual(q.raw.clauses, [{ kind: 'prop', prop: 'OnMap', op: 0, value: 1n }]);
  assert.strictEqual(q.effective.viewpoint, me);
  assert.deepStrictEqual(q.effective.clauses, [
    { kind: 'prop', prop: 'Owner', op: 0, value: me },
    { kind: 'prop', prop: 'OnMap', op: 0, value: 1n },
  ]);
}

function selectionQueries(host) {
  return host.queries.filter((q) => q.raw.scopeName === 'Objects' && q.raw.owner === me && q.raw.clauses.some((c) => c.prop === 'OnMap'));
}

function runMove() {
  const w = probeWorld({ selected: 1 });
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(120);
  const sel = selectionQueries(host);
  assert(sel.length > 0, 'arming must scan owned on-map units with Find::objects().owned_by(me).where_prop(OnMap, Eq, 1)');
  assertSelectionQuery(sel[0]);
  assert.deepStrictEqual(sel[0].found, ['71']);
  assert.strictEqual(w.messages[0], 'SkyLyn: move intent armed');
  assert(w.messages[w.messages.length - 1].includes('destination reached'), 'move success message: ' + J(w.messages));
  assert.strictEqual(w.orders.length, 1, 'one accepted Move, then arrival stops resubmission');
  const o = w.orders[0];
  assert.strictEqual(o.kind, ORDER_KIND.Move);
  assert.strictEqual(o.kindName, 'Move');
  assert.strictEqual(o.count, 1);
  assert.strictEqual(o.target, TARGET_CELL);
  assert.deepStrictEqual(o.units, [71n]);
  assert.strictEqual(o.value, 0n);
  console.log('move', J({ messages: w.messages, orders: w.orders.map((x) => ({ frame: x.frame, kind: x.kindName, target: x.target.toString(), units: x.units.map(String) })), queries: host.queries.length }));
}

function runMulti() {
  const w = probeWorld({ selected: 1, selectedSecond: true });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(30);
  const sel = selectionQueries(host);
  assert(sel.length > 0);
  assert.deepStrictEqual(sel[0].found, ['71', '72']);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: select exactly one own unit');
  assert.strictEqual(w.orders.length, 0);
  console.log('multi', J({ messages: w.messages, orders: 0 }));
}

function runDisabled() {
  const w = probeWorld({ selected: 1, automation: 0 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(30);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: automation not allowed');
  assert.strictEqual(host.queries.length, 0);
  assert.strictEqual(w.orders.length, 0);
  console.log('disabled', J({ messages: w.messages }));
}

function runCancel() {
  const w = probeWorld({ selected: 1 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.fireHotkey('SkyLynCancelProbe');
  host.runFrames(60);
  assert(w.messages.includes('SkyLyn: cancelled; no new orders'), 'cancel message: ' + J(w.messages));
  assert.strictEqual(w.orders.length, 0, 'cancel before first render must not send an order');
  console.log('cancel', J({ messages: w.messages, orders: 0 }));
}

function runManual() {
  const w = probeWorld({ selected: 1 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 71 });
  host.runFrames(60);
  assert.strictEqual(w.orders.length, 0, 'player COMMANDED cancels the armed probe');
  assert(!w.messages.some((m) => m.includes('destination reached')));
  console.log('manual', J({ messages: w.messages, orders: 0 }));
}

function runGrouped() {
  const w = probeWorld({ selected: 1, controlGroup: 2 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(30);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: unit not authorized or mobility unknown');
  assert.strictEqual(w.orders.length, 0, 'grouped unit excluded by default delegation scope');
  console.log('grouped', J({ messages: w.messages, orders: 0 }));
}

function runToggle() {
  const w = probeWorld({ selected: 1, controlGroup: 2 });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynGroupScope');
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(120);
  assert.strictEqual(w.messages[0], 'SkyLyn: grouped only', 'scope toggle announce: ' + J(w.messages));
  assert.strictEqual(w.orders.length, 1, 'after scope toggle the grouped unit is authorized and moves');
  assert.strictEqual(w.orders[0].kind, ORDER_KIND.Move);
  assert.deepStrictEqual(w.orders[0].units, [71n]);
  assert.strictEqual(w.orders[0].target, TARGET_CELL);
  assert(w.messages[w.messages.length - 1].includes('destination reached'));
  console.log('toggle', J({ messages: w.messages, orders: w.orders.length }));
}

function runRefuse() {
  const w = probeWorld({ selected: 1, orderStatus: STATUS.Refused });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(600);
  assert(w.orders.length >= 1, 'refused Move is attempted at least once');
  assert(w.orders.every((o) => o.kind === ORDER_KIND.Move && o.target === TARGET_CELL && o.units[0] === 71n));
  assert(!w.messages.some((m) => m.includes('destination reached')), 'refused orders must never claim destination reached');
  assert(/not confirmed|cannot assign|rejected|refused|unconfirmed/i.test(w.messages[w.messages.length - 1]),
    'refusal must end in a failure message: ' + J(w.messages));
  console.log('refuse', J({ messages: w.messages, orders: w.orders.map((o) => o.frame) }));
}

function runStuck() {
  const w = probeWorld({ selected: 1, moveHost: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey('SkyLynMoveProbe');
  host.runFrames(600);
  assert(w.orders.length >= 1, 'Move sent at least once');
  assert(!w.messages.some((m) => m.includes('destination reached')), 'stuck unit must not be reported as arrived');
  assert(/not confirmed|deadline|progress/i.test(w.messages[w.messages.length - 1]), 'stuck must time out: ' + J(w.messages));
  console.log('stuck', J({ messages: w.messages, orders: w.orders.map((o) => o.frame) }));
}

const runners = { move: runMove, multi: runMulti, disabled: runDisabled, cancel: runCancel, manual: runManual, grouped: runGrouped, toggle: runToggle, refuse: runRefuse, stuck: runStuck };
const names = process.argv[3] ? [process.argv[3]] : Object.keys(runners);
for (const n of names) { assert(runners[n], 'unknown scenario ' + n); runners[n](); }
console.log('movement_smoke: PASS (' + names.join(', ') + ')');
