#!/usr/bin/env node
// Node 24. Current client ABI + real Query layout (see smoke_client_host.cjs).
// Synthetic JS client host, no game simulation. Exercises SkyLynEconomy:
// buildable-building offer scan, owned scan, visible-ore Cells scan and the
// shared host Session's production/harvest submissions.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  standardWorld, SmokeHost, STATUS, CATEGORY, MISSION, ORDER_KIND, houseRef, cellRef, typeRef,
  assertHotkeys, J, querySignature,
} = H;

const wasm = process.argv[2];
if (!wasm) { console.error('usage: node economy_smoke.cjs <skylyn_ra2_copilot.wasm>'); process.exit(2); }

const me = houseRef(0);
const ECONOMY = 'SkyLynEconomy';
const DELEGATED = 'SkyLyn: opening, miner orders and replacement delegated. Ctrl+Alt+X cancels';
const ORE_CELLS = [[14, 12, 500], [15, 11, 600], [13, 13, 400]];

function economyWorld({ withOre = true, oreVisible = true, busyBuilding = false } = {}) {
  const w = standardWorld();
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  // No power plant / barracks: building offers (Power first) are needed.
  w.addObject({ raw: 73, type: 'GAREFN', x: 14, y: 10 });
  w.addObject({ raw: 74, type: 'HARV', x: 15, y: 12, mission: MISSION.Guard, storage: 0, deployed: 0 });
  w.addObject({ raw: 75, type: 'GAWEAP', x: 16, y: 10 });
  if (busyBuilding) w.setFactory(0, 'Building', 'GAPOWR', { queued: 1, ready: 0 });
  if (withOre) for (const [x, y, ore] of ORE_CELLS) w.setCell(x, y, { ore, visible: oreVisible });
  w.onOrder = (order) => {
    if (order.kind === ORDER_KIND.QueueProduction && order.value === typeRef(0, 11)) {
      // Host effect of an accepted QueueProduction: the factory reports Busy.
      w.setFactory(0, 'Building', 'GAPOWR', { queued: 1, ready: 0 });
    } else if (order.kind === ORDER_KIND.Harvest && order.units.length === 1) {
      // Host effect: the harvester enters its native Harvest mission on the target.
      const m = w.object(order.units[0]);
      assert(m, 'Harvest order names an unknown own object ' + order.units[0]);
      m.mission = MISSION.Harvest;
      m.moving = 1;
      m.destination = order.target;
    }
  };
  return w;
}

function extract(host) {
  return {
    objects: host.queries.filter((q) => q.raw.scopeName === 'Objects' && q.raw.owner === me),
    buildings: host.queries.filter((q) => q.raw.scopeName === 'Types' && q.raw.typeRef === typeRef(0, -1)),
    cells: host.queries.filter((q) => q.raw.scopeName === 'Cells'),
  };
}

function assertOwnedScan(q, expectHandle) {
  assert.strictEqual(q.raw.scope, 0);
  assert.strictEqual(q.raw.owner, me);
  assert.strictEqual(q.raw.typeRef, 0n);
  assert.strictEqual(q.raw.after, 0n);
  assert.strictEqual(q.effective.viewpoint, me);
  assert.deepStrictEqual(q.effective.clauses, [{ kind: 'prop', prop: 'Owner', op: 0, value: me }]);
  assert(q.found.includes(expectHandle), 'owned scan must find handle ' + expectHandle);
}

function runVisibleOre() {
  const w = economyWorld();
  const host = new SmokeHost(w, wasm).load();
  assertHotkeys(w);
  host.fireHotkey(ECONOMY);
  host.runFrames(240);
  assert.strictEqual(w.messages[0], DELEGATED, 'economy delegation announce: ' + J(w.messages));
  assert(!w.messages.some((m) => /outside grant|expired|incomplete|not confirmed|cannot assign/i.test(m)),
    'economy session stopped: ' + J(w.messages));
  const { objects, buildings, cells } = extract(host);
  assert(objects.length > 0, 'economy must scan owned objects');
  assertOwnedScan(objects[0], '74');
  assert(buildings.length > 0, 'economy must enumerate buildable building types for offers');
  const b = buildings[0];
  assert.strictEqual(b.raw.scope, 3);
  assert.strictEqual(b.raw.typeRef, typeRef(0, -1));
  assert.strictEqual(b.raw.viewpoint, me);
  assert.deepStrictEqual(b.raw.clauses, [
    { kind: 'prop', prop: 'Buildable', op: 0, value: 1n },
    { kind: 'prop', prop: 'Category', op: 0, value: 3n },
  ]);
  assert.deepStrictEqual(b.found, [11, 12, 13, 14].map((id) => typeRef(0, id).toString()));

  assert(cells.length > 0, 'economy must scan visible ore cells near the miner/refinery');
  const c = cells[0];
  assert.strictEqual(c.raw.scope, 2);
  assert.strictEqual(c.raw.area, 1, 'Cells query must be Find::cells().near(cell, 24*256)');
  assert.strictEqual(c.raw.areaName, 'Circle');
  assert.strictEqual(c.raw.cell, cellRef(15, 12), 'ore scan centre is the harvester cell');
  assert.strictEqual(c.raw.radius, 24 * 256);
  assert.strictEqual(c.raw.viewpoint, me, 'Find::cells().seen_by(me) must carry the viewer house');
  assert.strictEqual(c.raw.owner, 0n);
  assert.strictEqual(c.raw.typeRef, 0n);
  assert.deepStrictEqual(c.raw.clauses, [{ kind: 'prop', prop: 'Ore', op: 4, value: 0n }]);
  // Key order is cell index (y then x): (15,11), (14,12), (13,13).
  assert.deepStrictEqual(c.found, [cellRef(15, 11), cellRef(14, 12), cellRef(13, 13)].map(String));
  assert.strictEqual(c.next, 0n, 'all matching ore cells fit in the 24-entry page');

  const queue = w.orders.filter((o) => o.kind === ORDER_KIND.QueueProduction);
  const harvest = w.orders.filter((o) => o.kind === ORDER_KIND.Harvest);
  assert.strictEqual(queue.length, 1, 'economy must queue exactly one building (Power) once Busy is observed');
  assert.strictEqual(queue[0].value, typeRef(0, 11), 'first building must be Power Plant (GAPOWR)');
  assert.strictEqual(queue[0].count, 0);
  assert.strictEqual(harvest.length, 1, 'economy must dispatch the idle harvester once');
  assert.strictEqual(harvest[0].count, 1);
  assert.deepStrictEqual(harvest[0].units, [74n]);
  const oreRefs = new Set(ORE_CELLS.map(([x, y]) => cellRef(x, y)));
  assert(oreRefs.has(harvest[0].target), 'Harvest target must be one of the visible ore cells, got ' + harvest[0].target);
  assert.strictEqual(w.object(74n).mission, MISSION.Harvest, 'host effect applied: miner mission changed');
  console.log('visible-ore', J({
    messages: w.messages, orders: w.orders.map((o) => ({ frame: o.frame, kind: o.kindName, target: o.target.toString(), value: o.value.toString(), units: o.units.map(String) })),
    queries: host.queries.length, queryShapes: [...new Set(host.queries.map(querySignature))],
  }));
  return { w, host };
}

function runHiddenOre() {
  const w = economyWorld({ oreVisible: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(ECONOMY);
  host.runFrames(120);
  const { buildings, cells } = extract(host);
  assert(buildings.length > 0, 'building offers still occur with fogged ore');
  assert(cells.length > 0, 'economy still issues the Cells ore query');
  for (const c of cells) {
    assert.deepStrictEqual(c.raw.clauses, [{ kind: 'prop', prop: 'Ore', op: 4, value: 0n }]);
    assert.deepStrictEqual(c.found, [], 'fogged cells must not be listed by client_find');
    assert.strictEqual(c.count, 0);
  }
  assert.strictEqual(w.orders.filter((o) => o.kind === ORDER_KIND.Harvest).length, 0,
    'fogged ore must not produce a Harvest order');
  assert(w.orders.some((o) => o.kind === ORDER_KIND.QueueProduction), 'production still proceeds');
  console.log('hidden-ore', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), cells: cells.length }));
}

function runNoOre() {
  const w = economyWorld({ withOre: false });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(ECONOMY);
  host.runFrames(120);
  const { cells } = extract(host);
  assert(cells.length > 0, 'ore query still issued without ore');
  for (const c of cells) assert.deepStrictEqual(c.found, []);
  assert.strictEqual(w.orders.filter((o) => o.kind === ORDER_KIND.Harvest).length, 0);
  console.log('no-ore', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName) }));
}

function runBusyBuilding() {
  const w = economyWorld({ busyBuilding: true });
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(ECONOMY);
  host.runFrames(120);
  assert.strictEqual(w.orders.length, 0, 'a player-reserved busy building queue blocks new economy orders');
  assert(w.messages.includes('SkyLyn: existing queue reserved for player'),
    'busy queue outcome message expected: ' + J(w.messages));
  assert.strictEqual(host.queries.filter((q) => q.raw.scopeName === 'Types').length, 0,
    'busy building line must skip the building offer scan');
  const { cells } = extract(host);
  assert(cells.length > 0, 'survey still issues the ore Cells query while the building line is busy');
  assert.deepStrictEqual(cells[0].found, [cellRef(15, 11), cellRef(14, 12), cellRef(13, 13)].map(String));
  console.log('busy', J({ messages: w.messages, orders: 0, cells: cells.length, gap: 'busy building queue reserves the runtime step; no harvest dispatch this run' }));
}

function runManualCancel() {
  const w = economyWorld();
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(ECONOMY);
  host.runFrames(1);
  host.simEvent({ kind: 1016, id: 0, house: me, subject: 74 });
  const qAtCancel = host.queries.length;
  host.runFrames(60);
  assert(w.messages.includes('SkyLyn: player control'), 'manual COMMANDED must cancel economy: ' + J(w.messages));
  assert.strictEqual(host.queries.length, qAtCancel, 'no surveys after manual takeover');
  assert(!w.orders.some((o) => o.frame > 1), 'no new orders after manual takeover');
  console.log('manual', J({ messages: w.messages, orders: w.orders.map((o) => o.kindName), queries: qAtCancel }));
}

function runDisabled() {
  const w = economyWorld();
  w.automationAllowed = 0;
  const host = new SmokeHost(w, wasm).load();
  host.fireHotkey(ECONOMY);
  host.runFrames(30);
  assert.strictEqual(w.messages[w.messages.length - 1], 'SkyLyn: automation not allowed');
  assert.strictEqual(host.queries.length, 0);
  assert.strictEqual(w.orders.length, 0);
  console.log('disabled', J({ messages: w.messages }));
}

const runners = {
  'visible-ore': runVisibleOre, 'hidden-ore': runHiddenOre, 'no-ore': runNoOre,
  'busy': runBusyBuilding, 'manual': runManualCancel, 'disabled': runDisabled,
};
const names = process.argv[3] ? [process.argv[3]] : Object.keys(runners);
for (const n of names) { assert(runners[n], 'unknown scenario ' + n); runners[n](); }
console.log('economy_smoke: PASS (' + names.join(', ') + ')');
