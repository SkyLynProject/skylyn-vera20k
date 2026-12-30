#!/usr/bin/env node
// Node 24. Self-test for the shared smoke client host: builds real Query
// structs (64-byte header + 16-byte Clause records, current SDK prop IDs),
// checks Host find semantics and pagination, and verifies malformed queries
// are rejected instead of being treated as old scope arrays.
'use strict';
const assert = require('assert');
const H = require('./smoke_client_host.cjs');
const {
  World, standardWorld, P, PROPS, STATUS, NAME_KIND, CATEGORY, MISSION, OP, SCOPES,
  houseRef, cellRef, typeRef, parseQuery, findPage, verifyPropSnapshot, getProp, J,
} = H;

function buildQuery({ scope = SCOPES.Objects, area = 0, cell = 0n, radius = 0, height = 0, typeRef = 0n, owner = 0n, viewpoint = 0n, after = 0n, clauses = [] }) {
  const buf = Buffer.alloc(64 + 16 * clauses.length);
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  dv.setInt32(0, scope, true); dv.setInt32(4, area, true);
  dv.setBigInt64(8, BigInt(cell), true); dv.setInt32(16, radius, true); dv.setInt32(20, height, true);
  dv.setBigInt64(24, BigInt(typeRef), true); dv.setBigInt64(32, BigInt(owner), true);
  dv.setBigInt64(40, BigInt(viewpoint), true); dv.setBigInt64(48, BigInt(after), true);
  dv.setInt32(56, clauses.length, true); dv.setInt32(60, 0, true);
  clauses.forEach((c, i) => {
    const o = 64 + 16 * i;
    dv.setUint8(o, c.subject === undefined ? 0 : c.subject);
    dv.setUint8(o + 1, c.op);
    dv.setUint8(o + 2, c.scope === undefined ? 0 : c.scope);
    dv.setUint8(o + 3, 0);
    dv.setInt32(o + 4, c.prop, true);
    dv.setBigInt64(o + 8, BigInt(c.value), true);
  });
  return buf;
}
const clause = (prop, op, value) => ({ subject: 0, scope: 0, op, prop, value: BigInt(value) });

// 1. Snapshot verification (when the sibling SDK source is present).
const driftFile = verifyPropSnapshot();
assert.strictEqual(P.Relation, 32);
assert.strictEqual(P.Visible, 156);
assert.strictEqual(P.Owner, 1);
assert.strictEqual(P.Type, 0);
assert.strictEqual(P.Buildable, 100);
assert.strictEqual(P.Category, 2);
assert.strictEqual(P.Ore, 95);
assert.strictEqual(P.OnMap, 239);
assert.strictEqual(P.HealthPercent, 5);
assert.strictEqual(P.Factory_Vehicle_Type, 201);

// 2. Query layout validation.
const me = houseRef(0);
const q = parseQuery(buildQuery({ owner: me, typeRef: 0n, clauses: [] }));
assert.strictEqual(q.scope, 0);
assert.strictEqual(q.owner, me);
assert.strictEqual(q.clauseCount, 0);
const badHeader = buildQuery({ clauses: [] });
badHeader.writeInt32LE(1, 60);
assert.throws(() => parseQuery(badHeader), /reserved/, 'nonzero Query.reserved must be invalid');
const badClause = buildQuery({ clauses: [{ subject: 1, op: 0, prop: P.Owner, value: 1n }] });
assert.throws(() => parseQuery(badClause), /Other and House clauses/, 'query clauses may not use Subject Other');
const badScope = buildQuery({ scope: 42 });
assert.throws(() => parseQuery(badScope), /unknown scope/);
const badProp = buildQuery({ clauses: [{ subject: 0, op: 0, prop: 999999, value: 1n }] });
assert.throws(() => parseQuery(badProp), /unknown property/);
const badLen = buildQuery({ clauses: [clause(P.Owner, OP.Eq, me)] }).subarray(0, 70);
assert.throws(() => parseQuery(Buffer.from(badLen)), /bytes for 1 clauses/);

// 3. Host find semantics over a real standard world.
function world() {
  const w = standardWorld();
  w.addHouse({ index: 1, name: 'Enemy', money: 0, neutral: false });
  w.addObject({ raw: 71, type: 'GACNST', x: 10, y: 10 });
  w.addObject({ raw: 72, type: 'GAPOWR', x: 12, y: 10 });
  w.addObject({ raw: 77, type: 'HTNK', x: 17, y: 12, mission: MISSION.Guard });
  w.addObject({ raw: 200, type: 'HTNK', x: 22, y: 12, owner: 1, visible: true, mission: MISSION.Guard });
  w.addObject({ raw: 201, type: 'HTNK', x: 23, y: 12, owner: 1, visible: false, mission: MISSION.Guard });
  w.addOre(15, 11, 600); w.addOre(14, 12, 500); w.addOre(13, 13, 400);
  w.setCell(16, 12, { ore: 300, visible: false });
  return w;
}

// Objects: owned_by(me) uses owner field, returns own handles sorted by serial.
{
  const w = world();
  const page = findPage(w, parseQuery(buildQuery({ scope: 0, owner: me })), 10);
  assert.strictEqual(page.status, STATUS.Ok);
  assert.deepStrictEqual(page.found, [71n, 72n, 77n]);
  assert.deepStrictEqual(page.effectiveQuery.clauses, [{ subject: 0, op: OP.Eq, scope: 0, reserved: 0, prop: P.Owner, value: me }]);
  assert.strictEqual(page.effectiveQuery.owner, 0n);
  assert.strictEqual(page.effectiveQuery.viewpoint, me);
  // Pagination: after is inclusive (sort key >= after), so after=72 returns 72 and 77.
  assert.deepStrictEqual(findPage(w, parseQuery(buildQuery({ scope: 0, owner: me, after: 72n })), 10).found, [72n, 77n]);
  const p1 = findPage(w, parseQuery(buildQuery({ scope: 0, owner: me })), 1);
  assert.deepStrictEqual(p1.found, [71n]);
  assert.strictEqual(p1.next, 72n);
  const p2 = findPage(w, parseQuery(buildQuery({ scope: 0, owner: me, after: p1.next })), 1);
  assert.deepStrictEqual(p2.found, [72n]); assert.strictEqual(p2.next, 73n);
  const p3 = findPage(w, parseQuery(buildQuery({ scope: 0, owner: me, after: p2.next })), 1);
  assert.deepStrictEqual(p3.found, [77n]); assert.strictEqual(p3.next, 78n, 'a full page always reports last+1');
  const p4 = findPage(w, parseQuery(buildQuery({ scope: 0, owner: me, after: p3.next })), 1);
  assert.deepStrictEqual(p4.found, []); assert.strictEqual(p4.next, 0n, 'the following empty page ends pagination');
}

// Objects: visible-enemy clauses must be evaluated with viewpoint semantics,
// not as stale fixed scope arrays. Hidden enemies are excluded.
{
  const w = world();
  const enemyClauses = [clause(P.OnMap, OP.Eq, 1), clause(P.Visible, OP.Eq, 1), clause(P.HealthPercent, OP.Gt, 0), clause(P.Relation, OP.Eq, 2)];
  const buf = buildQuery({ scope: 0, viewpoint: me, clauses: enemyClauses });
  const page = findPage(w, parseQuery(buf), 10);
  assert.deepStrictEqual(page.found, [200n]);
  assert.deepStrictEqual(page.found, [200n], 'fogged/hidden enemy 201 must not match Visible=1');
  // Wrong Relation value excludes everyone; wrong viewpoint no longer matters
  // because Host client_find forces the local player.
  const ally = findPage(w, parseQuery(buildQuery({ scope: 0, viewpoint: me, clauses: [clause(P.Visible, OP.Eq, 1), clause(P.Relation, OP.Eq, 1)] })), 10);
  assert.deepStrictEqual(ally.found, []);
  // The stale old smoke returned a fixed array regardless of after=; here after=201 yields nothing.
  const after = findPage(w, parseQuery(buildQuery({ scope: 0, viewpoint: me, after: 201n, clauses: enemyClauses })), 10);
  assert.deepStrictEqual(after.found, []);
  // The near continuation used by front::valid has area/radius/after enforced.
  const near = findPage(w, parseQuery(buildQuery({ scope: 0, area: 1, cell: cellRef(22, 12), radius: 512, after: 200n, viewpoint: me, clauses: enemyClauses })), 1);
  assert.deepStrictEqual(near.found, [200n]);
  const nearMiss = findPage(w, parseQuery(buildQuery({ scope: 0, area: 1, cell: cellRef(10, 10), radius: 512, after: 0n, viewpoint: me, clauses: enemyClauses })), 1);
  assert.deepStrictEqual(nearMiss.found, [], 'area circle radius 512 around (10,10) must exclude (22,12)');
  // Viewpoint props directly through getProp: own vs enemy.
  assert.deepStrictEqual(getProp(w, 200n, P.Relation, { viewpointIndex: 0 }), [2n, STATUS.Ok]);
  assert.deepStrictEqual(getProp(w, 77n, P.Relation, { viewpointIndex: 0 }), [0n, STATUS.Ok]);
  // An unseen foreign object is Gone for direct client_get; in a clause its
  // Visible read fails the clause and the object is skipped.
  assert.deepStrictEqual(getProp(w, 201n, P.Visible, { viewpointIndex: 0 }), [0n, STATUS.Gone]);
  assert.deepStrictEqual(getProp(w, 77n, P.Visible, { viewpointIndex: 0 }), [1n, STATUS.Ok]);
}

// Types: wildcard + clauses on Buildable/Category, viewpoint used by Buildable, pagination.
{
  const w = world();
  const q = parseQuery(buildQuery({ scope: 3, typeRef: typeRef(NAME_KIND.TechnoType, -1), viewpoint: me, clauses: [clause(P.Buildable, OP.Eq, 1), clause(P.Category, OP.Eq, CATEGORY.Building)] }));
  const page = findPage(w, q, 10);
  assert.deepStrictEqual(page.found, [11, 12, 13, 14].map((id) => typeRef(0, id)));
  const cap2 = findPage(w, parseQuery(buildQuery({ scope: 3, typeRef: typeRef(0, -1), viewpoint: me, clauses: [clause(P.Buildable, OP.Eq, 1), clause(P.Category, OP.Eq, CATEGORY.Building)] })), 2);
  assert.strictEqual(cap2.found.length, 2); assert.strictEqual(cap2.next, 13n);
  const rest = findPage(w, parseQuery(buildQuery({ scope: 3, typeRef: typeRef(0, -1), viewpoint: me, after: cap2.next, clauses: [clause(P.Buildable, OP.Eq, 1), clause(P.Category, OP.Eq, CATEGORY.Building)] })), 2);
  assert.deepStrictEqual(rest.found, [13, 14].map((id) => typeRef(0, id))); assert.strictEqual(rest.next, 15n);
  assert.deepStrictEqual(findPage(w, parseQuery(buildQuery({ scope: 3, typeRef: typeRef(0, -1), viewpoint: me, after: 15n, clauses: [clause(P.Buildable, OP.Eq, 1), clause(P.Category, OP.Eq, CATEGORY.Building)] })), 2).found, []);
  // Buildable is viewpoint-dependent: a house with an empty buildable list sees none.
  w.buildableByHouse = { 0: [], 1: [] };
  const none = findPage(w, parseQuery(buildQuery({ scope: 3, typeRef: typeRef(0, -1), viewpoint: me, clauses: [clause(P.Buildable, OP.Eq, 1)] })), 10);
  assert.deepStrictEqual(none.found, []);
  w.buildableByHouse = null;
}

// Cells: area circle, visibility gate, key order (y<<16|x), clauses, pagination.
{
  const w = world();
  const q = parseQuery(buildQuery({ scope: 2, area: 1, cell: cellRef(15, 12), radius: 24 * 256, viewpoint: me, clauses: [clause(P.Ore, OP.Gt, 0)] }));
  const page = findPage(w, q, 24);
  assert.deepStrictEqual(page.found, [cellRef(15, 11), cellRef(14, 12), cellRef(13, 13)]);
  assert.strictEqual(page.next, 0n);
  const small = findPage(w, parseQuery(buildQuery({ scope: 2, area: 1, cell: cellRef(15, 12), radius: 24 * 256, viewpoint: me, clauses: [clause(P.Ore, OP.Gt, 0)] })), 2);
  assert.deepStrictEqual(small.found, [cellRef(15, 11), cellRef(14, 12)]);
  assert.strictEqual(small.next, BigInt((12 << 16) | 14) + 1n);
  const rest = findPage(w, parseQuery(buildQuery({ scope: 2, area: 1, cell: cellRef(15, 12), radius: 24 * 256, after: small.next, viewpoint: me, clauses: [clause(P.Ore, OP.Gt, 0)] })), 2);
  assert.deepStrictEqual(rest.found, [cellRef(13, 13)]);
  // Fogged cell (16,12 with ore) must be excluded by the client visibility gate.
  assert.deepStrictEqual(page.found.includes(cellRef(16, 12)), false);
  // Rectangle area width/height are honored.
  const rect = findPage(w, parseQuery(buildQuery({ scope: 2, area: 2, cell: cellRef(14, 12), radius: 1, height: 1, viewpoint: me, clauses: [clause(P.Ore, OP.Gt, 0)] })), 10);
  assert.deepStrictEqual(rect.found, [cellRef(14, 12)]);
}

// Invalid object query type (not TechnoType) is rejected like the Host does.
{
  const w = world();
  assert.throws(() => findPage(w, parseQuery(buildQuery({ scope: 0, typeRef: typeRef(NAME_KIND.Weapon, 0) })), 10), /not a TechnoType/);
  // Nonexistent owner house answers Gone with an empty page.
  const gone = findPage(w, parseQuery(buildQuery({ scope: 0, owner: houseRef(9) })), 10);
  assert.strictEqual(gone.status, STATUS.Gone);
  assert.deepStrictEqual(gone.found, []);
}

console.log(J({
  status: 'PASS',
  props: Object.keys(PROPS.nameToId).length,
  sdkPropsChecked: driftFile || 'not found (snapshot used)',
  checks: ['query layout validation', 'Host objects owner/type clause conversion', 'viewpoint Visibility/Relation clauses', 'near continuation area/radius/after', 'Types clauses + pagination', 'Cells ore query + visibility + key order', 'invalid query rejection'],
}));
