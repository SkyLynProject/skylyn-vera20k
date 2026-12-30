'use strict';
// Shared client-host emulator for the SkyLyn Copilot WASM smoke tests.
//
// It implements the current vera:client@1.0 ABI (SDK 2026-12-30) and the Host
// find semantics: the 64-byte Query header, 16-byte Clause records, scope /
// area / type / owner / viewpoint / after fields, clause evaluation through
// the current property table, and FindResult pagination. The old hand-written
// scope arrays and pre-current prop map are deliberately gone; every query the
// module sends is parsed and validated, and concrete effects (hotkey lookups,
// orders, messages, found rows) are asserted by the scripts.
const fs = require('fs');
const path = require('path');
const PROPS = require('./smoke_sdk_props.cjs');

const P = PROPS.nameToId;
const STATUS = { Ok: 0, Gone: 1, NotFound: 2, Refused: 3, Unsupported: 4 };
const NAME_KIND = {
  TechnoType: 0, Weapon: 1, Warhead: 2, Projectile: 3, Anim: 4, VoxelAnim: 5,
  ParticleSystem: 6, SuperWeapon: 7, Armor: 8, Overlay: 9, Sound: 10, Country: 11,
  TeamType: 12, ScriptType: 13, AiTrigger: 14, Variable: 15, Notify: 16,
  ModuleAction: 17, String: 18, Property: 19, EventKind: 20, ActionKind: 21,
  Hotkey: 22, VeraEffect: 23, ModuleEvent: 24,
};
const CLIENT_EVENT = { Click: 0, Hover: 1, Hotkey: 2, Dismiss: 3, MapClick: 4, SelectionChanged: 5, Notify: 6, SimEvent: 7, PlacementEnded: 8, ArtEnded: 9 };
const CLIENT_ACTION = { PlaySound: 0, PlaySpeech: 1, CenterCamera: 2, JumpCamera: 3, HomeCamera: 4, Select: 5, FlashObject: 6, ShowMessage: 7, RegisterHotkey: 8, BeginPlacement: 9 };
const ORDER_KIND = {
  Move: 0, MoveToObject: 1, Stop: 2, Attack: 3, AttackMove: 4, Guard: 5, DeployMcv: 6,
  UndeployBuilding: 7, SetRally: 8, QueueProduction: 9, SuspendProduction: 10,
  CancelProductionByType: 11, PlaceReadyBuilding: 12, SellBuilding: 13, ToggleRepair: 14,
  EjectBunker: 15, UnloadPassengers: 16, CaptureBuilding: 17, PlantC4: 18,
  LaunchSuperWeapon: 19, ToggleInfantryDeploy: 20, ForceAttackCell: 21,
  SellWallAtCell: 22, Scatter: 23, TogglePrimaryFactory: 24, Enter: 25, Harvest: 26,
  TakeProduct: 27, PlanWaypoint: 28, PlanConnect: 29, PlanCommit: 30,
};
const CATEGORY = { Infantry: 0, Vehicle: 1, Aircraft: 2, Building: 3, Projectile: 4 };
const MISSION = { Sleep: 0, Attack: 1, Move: 2, QMove: 3, Retreat: 4, Guard: 5, Sticky: 6, Enter: 7, Capture: 8, Eaten: 9, Harvest: 10, AreaGuard: 11, Return: 12, Stop: 13, Ambush: 14, Hunt: 15, Unload: 16, Sabotage: 17, Construction: 18, Selling: 19, Repair: 20, Rescue: 21, Missile: 22, Harmless: 23, Open: 24, Patrol: 25, ParadropApproach: 26, ParadropOverfly: 27, Deliberate: 28, AttackMove: 29, SpyplaneApproach: 30, SpyplaneOverfly: 31, None: 255 };
const OP = { Eq: 0, Ne: 1, Lt: 2, Le: 3, Gt: 4, Ge: 5 };
const SCOPES = { Objects: 0, Houses: 1, Cells: 2, Types: 3, Teams: 4, Triggers: 5, Tags: 6, Modifiers: 7, SuperWeapons: 8, Projectiles: 9 };
const SCOPE_NAMES = ['Objects','Houses','Cells','Types','Teams','Triggers','Tags','Modifiers','SuperWeapons','Projectiles'];
const AREA_NAMES = ['Map','Circle','Rect'];
const SIM_SCOPES = new Set([4,5,6,7,9]);
const GLOBAL = 4n << 48n;
const SETTINGS = (6n << 48n) | 2n;
const CAMERA = (6n << 48n) | 1n;
const CURSOR = (6n << 48n) | 3n;
const HOUSE_BIT = 1n << 47n;
const KIND_SHIFT = 48n;
const NO_HANDLE = 0n;

// Guard against stale constants: when the sibling SDK source is present, its
// props.rs must match the embedded snapshot exactly.
function verifyPropSnapshot() {
  const candidates = [
    process.env.SMOKE_SDK_PROPS,
    path.resolve(__dirname, '..', '..', '..', 'wasm-sdk', 'rust', 'vera20k-sdk', 'src', 'props.rs'),
    path.resolve(__dirname, '..', '..', 'wasm-sdk', 'rust', 'vera20k-sdk', 'src', 'props.rs'),
  ].filter(Boolean);
  const file = candidates.find((p) => fs.existsSync(p));
  if (!file || process.env.SMOKE_SKIP_SDK_PROPS_CHECK === '1') return null;
  const seen = new Map();
  for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
    const m = line.match(/^\s*pub const (\w+): Prop = Prop\((\d+)\);/);
    if (m) seen.set(m[1], Number(m[2]));
  }
  if (seen.size === 0) return null;
  const diffs = [];
  for (const [name, id] of seen) {
    if (P[name] !== id) diffs.push(name + ': sdk=' + id + ' snapshot=' + P[name]);
  }
  for (const name of Object.keys(P)) {
    if (!seen.has(name)) diffs.push(name + ': missing from sdk props.rs');
  }
  if (diffs.length) {
    throw new Error('tools/smoke_sdk_props.cjs is stale against ' + file + ': ' + diffs.slice(0, 8).join('; '));
  }
  return file;
}

function houseRef(index) { return HOUSE_BIT | BigInt(index); }
function houseIndex(ref) {
  if ((ref & HOUSE_BIT) === 0n || (ref >> KIND_SHIFT) !== 0n) return null;
  return Number(ref & ~HOUSE_BIT);
}
function cellRef(x, y) { return (2n << 48n) | (BigInt(x) << 16n) | BigInt(y); }
function decodeCellRef(ref) {
  if (((ref >> 48n) & 0x1fn) !== 2n) return null;
  return { x: Number((ref >> 16n) & 0xffffn), y: Number(ref & 0xffffn) };
}
function typeRef(kind, id) { return ((1n << 48n) | (BigInt(kind) << 32n) | (BigInt(id) & 0xffffffffn)); }
function decodeTypeRef(ref) {
  if (((ref >> 48n) & 0x1fn) !== 1n) return null;
  const kind = Number((ref >> 32n) & 0xffn);
  const id = Number(ref & 0xffffffffn);
  return { kind, id };
}
function decodeRef(ref) {
  const kind = Number((ref >> 48n) & 0x1fn);
  if (kind === 0) {
    if ((ref & HOUSE_BIT) !== 0n) return { kind: 'house', index: houseIndex(ref) };
    return { kind: 'object', raw: ref };
  }
  if (kind === 1) { const td = decodeTypeRef(ref); return { kind: 'type', typeKind: td.kind, id: td.id }; }
  if (kind === 2) return { kind: 'cell', ...decodeCellRef(ref) };
  if (kind === 3) return { kind: 'waypoint', number: Number(ref & 0xffffffffn) };
  if (kind === 4) return { kind: 'global' };
  if (kind === 6) {
    const p = Number(ref & 0xffffn);
    return { kind: p === 1 ? 'camera' : p === 2 ? 'settings' : p === 3 ? 'cursor' : 'client-global', payload: p };
  }
  if (ref === GLOBAL) return { kind: 'global' };
  return { kind: 'unknown', kindBits: kind };
}

function propName(id) { return PROPS.idToName[id] || ('#' + id); }
function normalizePropMap(obj) {
  const out = {};
  if (!obj) return out;
  for (const [key, value] of Object.entries(obj)) {
    let id = P[key];
    if (id === undefined && /^\d+$/.test(key)) id = Number(key);
    if (id === undefined && P[key.replace(/\./g, '_')] !== undefined) id = P[key.replace(/\./g, '_')];
    out[id === undefined ? key : id] = value;
  }
  return out;
}

function compareOp(op, a, b) {
  switch (op) {
    case OP.Eq: return a === b;
    case OP.Ne: return a !== b;
    case OP.Lt: return a < b;
    case OP.Le: return a <= b;
    case OP.Gt: return a > b;
    case OP.Ge: return a >= b;
    default: throw new Error('invalid Op ' + op);
  }
}

function parseQuery(buffer) {
  const dv = new DataView(buffer.buffer, buffer.byteOffset, buffer.byteLength);
  if (buffer.byteLength < 64) throw new Error('Query: ' + buffer.byteLength + ' bytes, header is 64');
  const q = {
    scope: dv.getInt32(0, true),
    area: dv.getInt32(4, true),
    cell: dv.getBigInt64(8, true),
    radius: dv.getInt32(16, true),
    height: dv.getInt32(20, true),
    typeRef: dv.getBigInt64(24, true),
    owner: dv.getBigInt64(32, true),
    viewpoint: dv.getBigInt64(40, true),
    after: dv.getBigInt64(48, true),
    clauseCount: dv.getInt32(56, true),
    reserved: dv.getInt32(60, true),
    clauses: [],
  };
  if (!(q.scope >= 0 && q.scope < SCOPE_NAMES.length)) throw new Error('Query: unknown scope ' + q.scope);
  if (q.reserved !== 0) throw new Error('Query: reserved is not 0');
  if (q.after < 0n) throw new Error('Query: after ' + q.after + ' is negative');
  if (!(q.clauseCount >= 0 && q.clauseCount <= 16)) throw new Error('Query: ' + q.clauseCount + ' clauses');
  if (buffer.byteLength !== 64 + 16 * q.clauseCount) throw new Error('Query: ' + buffer.byteLength + ' bytes for ' + q.clauseCount + ' clauses');
  if (q.area === 0) { /* Map */ }
  else if (q.area === 1) { if (q.radius < 0) throw new Error('Query: area 1 radius ' + q.radius); }
  else if (q.area === 2) { if (q.radius < 0 || q.height < 0) throw new Error('Query: area 2 width/height invalid'); }
  else throw new Error('Query: area ' + q.area);
  for (let i = 0; i < q.clauseCount; i++) {
    const o = 64 + i * 16;
    const c = {
      subject: dv.getUint8(o), op: dv.getUint8(o + 1), scope: dv.getUint8(o + 2),
      reserved: dv.getUint8(o + 3), prop: dv.getInt32(o + 4, true), value: dv.getBigInt64(o + 8, true),
    };
    if (c.reserved !== 0) throw new Error('Clause: reserved is not 0');
    if (c.subject === 0) {
      if (c.scope !== 0) throw new Error('Clause: property ' + c.prop + ', scope ' + c.scope);
      if (PROPS.idToName[c.prop] === undefined) throw new Error('Clause: unknown property ' + c.prop);
    } else if (c.subject === 3) {
      if (!(c.scope === 0 || c.scope === 1)) throw new Error('Clause: variable scope ' + c.scope + ' in a query');
    } else if (c.subject === 1 || c.subject === 2) {
      throw new Error('Clause: Other and House clauses are not valid in a query');
    } else throw new Error('Clause: unknown subject ' + c.subject);
    if (!(c.op >= 0 && c.op <= 5)) throw new Error('Clause: invalid op ' + c.op);
    q.clauses.push(c);
  }
  return q;
}

function formatQuery(q) {
  const clauses = q.clauses.map((c) => c.subject === 0
    ? { kind: 'prop', prop: propName(c.prop), op: c.op, value: c.value }
    : { kind: 'var', var: c.prop, subject: !!c.scope, op: c.op, value: c.value });
  return {
    scope: q.scope, scopeName: SCOPE_NAMES[q.scope],
    area: q.area, areaName: AREA_NAMES[q.area],
    cell: q.cell, radius: q.radius, height: q.height,
    typeRef: q.typeRef, owner: q.owner, viewpoint: q.viewpoint, after: q.after,
    clauseCount: q.clauseCount, clauses,
  };
}

class World {
  constructor(options = {}) {
    this.width = options.width || 40;
    this.height = options.height || 40;
    this.frame = 0;
    this.viewerIndex = options.viewerIndex || 0;
    this.houses = new Map();
    this.types = new Map(); // key kind:id -> definition
    this.objects = new Map(); // raw BigInt -> object
    this.cells = new Map(); // 'x,y' -> cell
    this.rules = new Map(); // 'sec.key' -> string
    this.variables = new Map(); // name -> id
    this.storage = new Map();
    this.nodes = new Map();
    this.hotkeys = [];
    this.logs = [];
    this.messages = [];
    this.orders = [];
    this.actions = [];
    this.finds = [];
    this.gets = [];
    this.lookups = [];
    this.nameOfs = [];
    this.rulesReads = [];
    this.events = [];
    this.orderStatus = STATUS.Ok;
    this.budget = options.budget || 5_000_000;
    this.cursorCell = options.cursorCell || [20, 20];
    this.cameraCell = options.cameraCell || [20, 20];
    this.automationAllowed = options.automationAllowed === undefined ? 1 : options.automationAllowed;
    this.difficulty = options.difficulty === undefined ? 1 : options.difficulty;
    this.allied = new Set(); // house index pairs "a:b"
    this.onOrder = options.onOrder || null;
    this.addHouse({ index: this.viewerIndex, name: 'Viewer', money: 10000 });
  }

  addHouse({ index, name = 'House' + index, money = 0, isDefeated = 0, isSpectator = 0, isHuman = 1, side = 0, neutral = false, props = {} }) {
    const h = {
      index, name, money, isDefeated, isSpectator, isHuman, side, neutral,
      factories: {}, props: normalizePropMap(props), visible: true,
    };
    for (const kind of ['Building','Defense','Infantry','Vehicle','Naval','Aircraft']) {
      h.factories[kind] = { product: 0n, queued: 0n, ready: 0n, progress: 0n, exists: 0n, generation: 0n, balanceOwed: 0n, suspended: 0n, onHold: 0n, waiting: 0n };
    }
    this.houses.set(index, h);
    return h;
  }
  house(index = this.viewerIndex) { 

    const h = this.houses.get(index);
    if (!h) throw new Error('no house ' + index);
    return h;
  }
  viewerHouse() { return houseRef(this.viewerIndex); }
  addType(kind, def) {
    const id = def.id;
    const type = {
      kind, id, name: def.name,
      category: def.category === undefined ? (kind === 0 ? CATEGORY.Building : undefined) : def.category,
      buildable: def.buildable === undefined ? false : def.buildable,
      props: normalizePropMap(def.props || {}),
      rules: Object.assign({}, def.rules || {}),
      buildableByHouse: def.buildableByHouse || null,
    };
    const extra = Object.assign({}, def);
    for (const k of ['id','name','category','buildable','props','rules','buildableByHouse','kind']) delete extra[k];
    Object.assign(type.props, normalizePropMap(extra)); // shorthand scalar props, e.g. Cost, Power, Speed
    this.types.set(kind + ':' + id, type);
    for (const [key, value] of Object.entries(type.rules)) {
      this.setRule(type.name, key, value);
    }
    Object.defineProperty(type, '_nameKey', { value: type.name.toLowerCase(), enumerable: false, configurable: true });
    return type;
  }
  addTechnoType(def) {
    const merged = Object.assign({ category: CATEGORY.Building }, def);
    if (merged.buildable === undefined) {
      const bp = merged.props && (merged.props.Buildable !== undefined ? merged.props.Buildable : merged.props.buildable);
      merged.buildable = bp === undefined ? false : !!bp;
    }
    return this.addType(NAME_KIND.TechnoType, merged);
  }
  addWeapon(def) { return this.addType(NAME_KIND.Weapon, Object.assign({ category: undefined, buildable: false }, def)); }
  addWarhead(def) { return this.addType(NAME_KIND.Warhead, Object.assign({ category: undefined, buildable: false }, def)); }
  getType(kind, id) { return this.types.get(kind + ':' + id); }
  findTypeByName(kind, name) {
    const lower = String(name).toLowerCase();
    for (const t of this.types.values()) if (t.kind === kind && t.name.toLowerCase() === lower) return t;
    return null;
  }
  setRule(section, key, value) { this.rules.set(String(section).toLowerCase() + '.' + String(key).toLowerCase(), String(value)); }
  rule(section, key) { return this.rules.get(String(section).toLowerCase() + '.' + String(key).toLowerCase()); }
  addObject(def) {
    let type = def.type;
    if (typeof type === 'string') type = this.findTypeByName(NAME_KIND.TechnoType, type);
    else if (typeof type === 'number') type = this.getType(NAME_KIND.TechnoType, type);
    if (!type) throw new Error('addObject: unknown type ' + def.type);
    const raw = BigInt(def.raw);
    const x = def.x === undefined ? 10 : def.x;
    const y = def.y === undefined ? 10 : def.y;
    const category = type.category;
    const obj = {
      raw, typeId: type.id, typeKind: type.kind, ownerIndex: def.owner === undefined ? this.viewerIndex : def.owner,
      x, y, onMap: def.onMap === undefined ? 1 : def.onMap,
      healthPercent: def.healthPercent === undefined ? 100 : def.healthPercent,
      health: def.health, selected: def.selected === undefined ? 0 : def.selected,
      controlGroup: def.controlGroup === undefined ? -1 : def.controlGroup,
      moving: def.moving === undefined ? 0 : def.moving,
      destination: def.destination === undefined ? 0n : BigInt(def.destination),
      target: def.target === undefined ? 0n : BigInt(def.target),
      mission: def.mission === undefined ? (category === CATEGORY.Building ? MISSION.None : MISSION.Guard) : def.mission,
      deployed: def.deployed === undefined ? 0 : def.deployed,
      storage: def.storage === undefined ? 0 : def.storage,
      onBridge: def.onBridge === undefined ? 0 : def.onBridge,
      underConstruction: def.underConstruction === undefined ? 0 : def.underConstruction,
      passengerCount: def.passengerCount === undefined ? 0 : def.passengerCount,
      layer: def.layer === undefined ? (category === CATEGORY.Aircraft ? 3 : category === CATEGORY.Building ? 1 : 2) : def.layer,
      visible: def.visible === undefined ? false : def.visible,
      props: normalizePropMap(def.props || {}),
    };
    // allow computed extra props / overrides to be present on the object
    for (const [k, v] of Object.entries(def)) {
      if (k in obj || ['type','raw','owner','visible'].includes(k)) continue;
      const pk = P[k] !== undefined ? P[k] : k; obj.props[pk] = v;
    }
    this.objects.set(raw, obj);
    return obj;
  }
  object(raw) { return this.objects.get(BigInt(raw)); }
  objectType(obj) { return this.getType(NAME_KIND.TechnoType, obj.typeId); }
  setCell(x, y, props = {}) {
    const key = x + ',' + y;
    const norm = {}; for (const [k, v] of Object.entries(props)) { if (k === 'props') norm.props = normalizePropMap(v); else norm[k] = v; }
    const c = Object.assign({ ore: 0, obstructed: 0, bridgeDeck: 0, visible: true, revealed: 1, placeable: 1, landType: 0, height: 0, waypoint: -1 }, this.cells.get(key) || {}, norm);
    this.cells.set(key, c);
    return c;
  }
  cell(x, y) {
    const key = x + ',' + y;
    if (!this.cells.has(key)) this.setCell(x, y, {});
    return this.cells.get(key);
  }
  addOre(x, y, ore) { return this.setCell(x, y, { ore }); }
  setFactory(houseIndex, kind, product, opts = {}) {
    const h = this.house(houseIndex);
    const f = h.factories[kind];
    if (!f) throw new Error('unknown factory kind ' + kind);
    let productRef = 0n;
    if (product !== null && product !== undefined) {
      if (typeof product === 'bigint') productRef = product;
      else if (typeof product === 'string') {
        const t = this.findTypeByName(NAME_KIND.TechnoType, product);
        if (!t) throw new Error('setFactory: unknown type ' + product);
        productRef = typeRef(NAME_KIND.TechnoType, t.id);
      } else {
        productRef = typeRef(NAME_KIND.TechnoType, product);
      }
    }
    f.product = productRef;
    const busy = productRef !== 0n;
    f.queued = BigInt(opts.queued !== undefined ? opts.queued : (busy ? 1 : 0));
    f.ready = BigInt(opts.ready !== undefined ? opts.ready : 0);
    f.progress = BigInt(opts.progress !== undefined ? opts.progress : 0);
    f.exists = BigInt(opts.exists !== undefined ? opts.exists : (busy ? 1 : 0));
    f.generation = BigInt(opts.generation !== undefined ? opts.generation : 0);
    f.balanceOwed = BigInt(opts.balanceOwed !== undefined ? opts.balanceOwed : 0);
    f.suspended = BigInt(opts.suspended !== undefined ? opts.suspended : 0);
    f.onHold = BigInt(opts.onHold !== undefined ? opts.onHold : 0);
    f.waiting = BigInt(opts.waiting !== undefined ? opts.waiting : 0);
    return f;
  }
  setVariable(name, id) { this.variables.set(String(name), id); }
  isAllied(a, b) { return a === b || this.allied.has(a + ':' + b) || this.allied.has(b + ':' + a); }
  relationOf(viewpointIndex, ownerIndex) {
    if (viewpointIndex === ownerIndex) return 0;
    if (this.isAllied(viewpointIndex, ownerIndex)) return 1;
    const owner = this.houses.get(ownerIndex);
    if (owner && owner.neutral) return 3;
    return 2;
  }
  canSeeObject(viewpointIndex, obj) {
    if (obj.ownerIndex === viewpointIndex) return obj.healthPercent > 0 || obj.onMap === 1;
    if (!obj.visible) return false;
    if (Array.isArray(obj.visibleTo)) return obj.visibleTo.includes(viewpointIndex);
    return true;
  }
  canSeeCell(viewpointIndex, x, y) {
    const c = this.cell(x, y);
    return c.visible !== false;
  }
  onMap(x, y) { return x >= 0 && y >= 0 && x < this.width && y < this.height; }
  isBuildable(typeId, viewpointIndex) {
    const t = this.getType(NAME_KIND.TechnoType, typeId);
    if (!t) return false;
    if (this.buildableByHouse && this.buildableByHouse[viewpointIndex]) return this.buildableByHouse[viewpointIndex].includes(typeId);
    if (t.buildableByHouse) return !!t.buildableByHouse[viewpointIndex];
    if (t.props[P.Buildable] !== undefined) return !!t.props[P.Buildable];
    return !!t.buildable;
  }
}

const SEEN_OBJECT = new Set([
  'Type','Owner','Category','Health','Strength','HealthPercent','X','Y','Z','Cell','OnMap',
  'OnBridge','UnderConstruction','DoorOpen','Animating','TintColor','TintIntensity',
  'LaserTrailType','ImageOverride','Relation','Visible',
]);
const PUBLIC_HOUSE = new Set(['Name','Country','Side','Index','IsDefeated','IsHuman','IsCivilian','Relation','Difficulty']);
const PUBLIC_CELL = new Set(['LandType','Height','Waypoint','Cell']);
const CUSTOM_FACTORY_FIELDS = {
  Type: 'product', Queued: 'queued', Ready: 'ready', Progress: 'progress', Exists: 'exists',
  Generation: 'generation', BalanceOwed: 'balanceOwed', Suspended: 'suspended', OnHold: 'onHold', Waiting: 'waiting',
};

function viewpointHouseIndex(world, viewpointRef, fallbackIndex) {
  if (viewpointRef === undefined || viewpointRef === null || viewpointRef === 0n) return fallbackIndex;
  const d = decodeRef(BigInt(viewpointRef));
  if (d.kind === 'house') return d.index;
  if (d.kind === 'object') {
    const o = world.object(d.raw);
    return o ? o.ownerIndex : fallbackIndex;
  }
  if (d.kind === 'global' || d.kind === 'settings' || d.kind === 'unknown') return fallbackIndex;
  return fallbackIndex;
}

function getProp(world, refIn, prop, ctx = {}) {
  const ref = BigInt(refIn);
  if (PROPS.idToName[prop] === undefined) throw new Error('unknown property ' + prop);
  const name = propName(prop);
  const fallbackViewer = ctx.viewpointIndex === undefined ? world.viewerIndex : ctx.viewpointIndex;
  const viewpointIndex = viewpointHouseIndex(world, ctx.viewpointRef, fallbackViewer);
  const direct = !!ctx.direct;
  const decoded = decodeRef(ref);

  if (decoded.kind === 'settings') {
    if (name === 'Viewer') return [world.viewerIndex === null ? 0n : houseRef(world.viewerIndex), STATUS.Ok];
    if (name === 'IsSpectator') return [BigInt(world.house(world.viewerIndex).isSpectator ? 1 : 0), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'camera') {
    if (name === 'Cell') return [cellRef(world.cameraCell[0], world.cameraCell[1]), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'cursor') {
    if (name === 'Cell') return [ctx.cursorOverride !== undefined && ctx.cursorOverride !== null ? cellRef(ctx.cursorOverride[0], ctx.cursorOverride[1]) : (ctx.cursorCell ? cellRef(ctx.cursorCell[0], ctx.cursorCell[1]) : cellRef(world.cursorCell[0], world.cursorCell[1])), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'global') {
    if (name === 'AutomationAllowed') return [BigInt(world.automationAllowed), STATUS.Ok];
    if (name === 'Difficulty') return [BigInt(world.difficulty), STATUS.Ok];
    if (world.globalProps && name in world.globalProps) return [BigInt(world.globalProps[name]), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'house') {
    const h = world.houses.get(decoded.index);
    if (!h) return [0n, STATUS.Gone];
    if (decoded.index !== viewpointIndex && !PUBLIC_HOUSE.has(name)) return [0n, STATUS.Refused];
    if (name === 'Money') return [BigInt(h.money), STATUS.Ok];
    if (name === 'IsDefeated') return [BigInt(h.isDefeated), STATUS.Ok];
    if (name === 'IsHuman') return [BigInt(h.isHuman), STATUS.Ok];
    if (name === 'IsSpectator') return [BigInt(h.isSpectator), STATUS.Ok];
    if (name === 'Index') return [BigInt(h.index), STATUS.Ok];
    if (name === 'Side') return [BigInt(h.side), STATUS.Ok];
    if (name === 'IsCivilian') return [BigInt(h.neutral ? 1 : 0), STATUS.Ok];
    if (name === 'Relation') return [BigInt(world.relationOf(viewpointIndex, h.index)), STATUS.Ok];
    if (name === 'Difficulty') return [BigInt(world.difficulty), STATUS.Ok];
    if (name === 'PowerOutput') return [BigInt(h.powerOutput ?? h.props.PowerOutput ?? 0), STATUS.Ok];
    if (name === 'PowerDrain') return [BigInt(h.powerDrain ?? h.props.PowerDrain ?? 0), STATUS.Ok];
    if (name === 'LowPower') return [BigInt(h.props.LowPower ?? 0), STATUS.Ok];
    if (name === 'BuildTimeMultiplier') return [BigInt(h.props.BuildTimeMultiplier ?? 100), STATUS.Ok];
    const fm = name.match(/^Factory_(Building|Defense|Infantry|Vehicle|Naval|Aircraft)_(\w+)$/);
    if (fm) {
      const f = h.factories[fm[1]];
      const field = CUSTOM_FACTORY_FIELDS[fm[2]];
      if (f && field) return [f[field], STATUS.Ok];
      return [0n, STATUS.Unsupported];
    }
    if (h.props && name in h.props) return [BigInt(h.props[name]), STATUS.Ok];
    if (name === 'Name' || name === 'Country') return [0n, STATUS.Unsupported];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'object') {
    const o = world.object(decoded.raw);
    if (!o) return [0n, STATUS.Gone];
    const own = o.ownerIndex === viewpointIndex;
    const seen = own ? (o.healthPercent > 0) : world.canSeeObject(viewpointIndex, o);
    if (!seen) return [0n, STATUS.Gone];
    if (!own && !SEEN_OBJECT.has(name)) return [0n, STATUS.Refused];
    const type = world.objectType(o);
    const ty = type || { props: {}, category: CATEGORY.Building };
    switch (name) {
      case 'Type': return [typeRef(NAME_KIND.TechnoType, o.typeId), STATUS.Ok];
      case 'Owner': return [houseRef(o.ownerIndex), STATUS.Ok];
      case 'Category': return [BigInt(ty.category ?? CATEGORY.Building), STATUS.Ok];
      case 'Health': {
        if (o.health !== undefined) return [BigInt(o.health), STATUS.Ok];
        const strength = ty.props[P.Strength] ?? 0;
        return [BigInt(Math.trunc((o.healthPercent * strength) / 100)), STATUS.Ok];
      }
      case 'Strength': return [BigInt(ty.props[P.Strength] ?? 0), STATUS.Ok];
      case 'HealthPercent': return [BigInt(o.healthPercent), STATUS.Ok];
      case 'X': return [BigInt(o.props[prop] !== undefined ? o.props[prop] : o.x * 256), STATUS.Ok];
      case 'Y': return [BigInt(o.props[prop] !== undefined ? o.props[prop] : o.y * 256), STATUS.Ok];
      case 'Z': return [BigInt(o.props[prop] !== undefined ? o.props[prop] : 0), STATUS.Ok];
      case 'Cell': return [cellRef(o.x, o.y), STATUS.Ok];
      case 'Layer': return [BigInt(o.layer), STATUS.Ok];
      case 'Mission': return [BigInt(o.mission), STATUS.Ok];
      case 'Moving': return [BigInt(o.moving), STATUS.Ok];
      case 'Destination': return [o.destination, STATUS.Ok];
      case 'Target': return [o.target, STATUS.Ok];
      case 'Selected': return [BigInt(o.selected), STATUS.Ok];
      case 'ControlGroup': return [BigInt(o.controlGroup), STATUS.Ok];
      case 'OnMap': return [BigInt(o.onMap), STATUS.Ok];
      case 'OnBridge': return [BigInt(o.onBridge), STATUS.Ok];
      case 'UnderConstruction': return [BigInt(o.underConstruction), STATUS.Ok];
      case 'Deployed': return [BigInt(o.deployed), STATUS.Ok];
      case 'Storage': return [BigInt(o.storage), STATUS.Ok];
      case 'PassengerCount': return [BigInt(o.passengerCount), STATUS.Ok];
      case 'TransportSpaceLeft': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Relation': return [BigInt(world.relationOf(viewpointIndex, o.ownerIndex)), STATUS.Ok];
      case 'Visible': return [world.canSeeObject(viewpointIndex, o) ? 1n : 0n, STATUS.Ok];
      case 'Engage': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Rank': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Experience': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Ammo': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Facing': return [BigInt(o.props[prop] ?? 0), STATUS.Ok];
      case 'Deployed': return [BigInt(o.deployed), STATUS.Ok];
      default: break;
    }
    if (prop in o.props) return [BigInt(o.props[prop]), STATUS.Ok];
    if (prop in ty.props) return [BigInt(ty.props[prop]), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'type') {
    const tkind = decoded.typeKind;
    const t = world.getType(tkind, decoded.id);
    if (!t) return [0n, STATUS.NotFound];
    if (name === 'Category') {
      if (tkind !== NAME_KIND.TechnoType) return [0n, STATUS.Unsupported];
      return [BigInt(t.category ?? CATEGORY.Building), STATUS.Ok];
    }
    if (name === 'Buildable') {
      if (tkind !== NAME_KIND.TechnoType) return [0n, STATUS.Unsupported];
      return [world.isBuildable(t.id, viewpointIndex) ? 1n : 0n, STATUS.Ok];
    }
    if (name === 'ProductionQueued') return [0n, STATUS.Ok];
    if (name === 'Sight' && t.props[prop] === undefined) return [BigInt(t.props.Sight ?? 0), STATUS.Ok];
    if (name === 'TechLevel' && t.props[prop] === undefined) return [BigInt(t.props.TechLevel ?? 0), STATUS.Ok];
    if (prop in t.props) return [BigInt(t.props[prop]), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'cell') {
    const { x, y } = decoded;
    if (!world.onMap(x, y)) return [0n, STATUS.NotFound];
    const c = world.cell(x, y);
    if (name === 'Cell') return [ref, STATUS.Ok];
    if (name === 'LandType') return [BigInt(c.landType ?? 0), STATUS.Ok];
    if (name === 'Height') return [BigInt(c.height ?? 0), STATUS.Ok];
    if (name === 'Waypoint') return [BigInt(c.waypoint ?? -1), STATUS.Ok];
    if (name.startsWith('Zone_')) {
      if (c.zones && name in c.zones) return [BigInt(c.zones[name]), STATUS.Ok];
      const defaults = { Zone_Crusher: 1, Zone_Normal: 1, Zone_Destroyer: 1, Zone_Water: 0 };
      return [BigInt(defaults[name] ?? 0), STATUS.Ok];
    }
    if (!world.canSeeCell(viewpointIndex, x, y) && !(ctx.ownCellForViewpoint && viewpointIndex === world.viewerIndex)) {
      return [0n, STATUS.Refused];
    }
    if (name === 'Ore') return [BigInt(c.ore ?? 0), STATUS.Ok];
    if (name === 'Obstructed') return [BigInt(c.obstructed ?? 0), STATUS.Ok];
    if (name === 'BridgeDeck') return [BigInt(c.bridgeDeck ?? 0), STATUS.Ok];
    if (name === 'Revealed') return [BigInt(c.revealed ?? 1), STATUS.Ok];
    if (name === 'Placeable') return [BigInt(c.placeable ?? 1), STATUS.Ok];
    if (name.startsWith('Passable_')) {
      if (c.passable && name in c.passable) return [BigInt(c.passable[name]), STATUS.Ok];
      return [1n, STATUS.Ok];
    }
    if (c.props && prop in c.props) return [BigInt(c.props[prop]), STATUS.Ok];
    if (prop in c) return [BigInt(c[prop]), STATUS.Ok];
    return [0n, STATUS.Unsupported];
  }
  if (decoded.kind === 'waypoint') {
    const entry = world.waypoints && world.waypoints.get(decoded.number);
    if (!entry) return [0n, STATUS.NotFound];
    return getProp(world, cellRef(entry[0], entry[1]), prop, ctx);
  }
  return [0n, STATUS.Unsupported];
}

function clausePasses(world, ref, q, viewpointIndex) {
  for (const c of q.clauses) {
    if (c.subject === 0) {
      const [v, st] = getProp(world, ref, c.prop, { viewpointIndex, clause: true, query: q });
      if (st !== STATUS.Ok) return false;
      if (!compareOp(c.op, v, c.value)) return false;
    } else if (c.subject === 3) {
      // Variable clauses: queries allow only global (scope 0) and subject (1).
      const value = c.scope === 0 ? (world.globalVariables && world.globalVariables.get(c.prop)) : (world.objectVariables && world.objectVariables.get(ref + ':' + c.prop));
      if (value === undefined) return false;
      if (!compareOp(c.op, BigInt(value), c.value)) return false;
    } else return false;
  }
  return true;
}

function findPage(world, q, cap) {
  const viewerIndex = world.viewerIndex;
  if (SIM_SCOPES.has(q.scope)) return { status: STATUS.Refused, found: [], next: 0n };
  // Host client_find validates viewpoint's shape, then uses the local player.
  if (q.viewpoint !== 0n) { const vd = decodeRef(q.viewpoint); if (vd.kind === 'unknown') throw new Error('Query: invalid viewpoint reference'); }
  const viewpointIndex = viewerIndex;
  if (q.scope === SCOPES.Objects) {
    if (q.typeRef !== 0n) {
      const td = decodeTypeRef(q.typeRef);
      if (!td || td.kind !== NAME_KIND.TechnoType || !world.getType(NAME_KIND.TechnoType, td.id)) {
        throw new Error('Query: ' + q.typeRef + ' is not a TechnoType for an Objects query');
      }
    }
    if (q.owner !== 0n) {
      const od = decodeRef(q.owner);
      if (od.kind !== 'house') throw new Error('Query: ' + q.owner + ' is not a house reference');
      if (!world.houses.has(od.index)) return { status: STATUS.Gone, found: [], next: 0n };
    }
    // Host seen_filters: owner/type become leading Owner=/Type= clauses.
    const effective = Object.assign({}, q, { clauses: q.clauses.slice() });
    if (q.owner !== 0n) effective.clauses.unshift({ subject: 0, op: OP.Eq, scope: 0, reserved: 0, prop: P.Owner, value: q.owner });
    if (q.typeRef !== 0n) effective.clauses.unshift({ subject: 0, op: OP.Eq, scope: 0, reserved: 0, prop: P.Type, value: q.typeRef });
    effective.owner = 0n; effective.typeRef = 0n; effective.viewpoint = houseRef(viewerIndex);
    let areaCell = null;
    if (q.area !== 0) {
      areaCell = decodeCellRef(q.cell);
      if (!areaCell) return { status: STATUS.NotFound, found: [], next: 0n };
    }
    const inArea = (o) => {
      if (q.area === 1) {
        const dx = (o.x - areaCell.x) * 256, dy = (o.y - areaCell.y) * 256;
        return dx * dx + dy * dy <= q.radius * q.radius;
      }
      if (q.area === 2) {
        return o.x >= areaCell.x && o.y >= areaCell.y && o.x < areaCell.x + q.radius && o.y < areaCell.y + q.height;
      }
      return true;
    };
    const rows = [];
    const objs = [...world.objects.values()].sort((a, b) => (a.raw < b.raw ? -1 : a.raw > b.raw ? 1 : 0));
    for (const o of objs) {
      if (!world.canSeeObject(viewerIndex, o)) continue;
      if (o.raw < q.after) continue;
      if (!inArea(o)) continue;
      if (!clausePasses(world, o.raw, effective, viewpointIndex)) continue;
      rows.push([o.raw, o.raw]);
      if (cap > 0 && rows.length === cap) break;
    }
    const found = rows.slice(0, cap);
    const next = (cap > 0 && found.length === cap) ? found[found.length - 1][0] + 1n : 0n;
    return { status: STATUS.Ok, found: found.map((r) => r[1]), next, effectiveQuery: effective };
  }
  if (q.scope === SCOPES.Types) {
    const td = decodeTypeRef(q.typeRef);
    if (!td) throw new Error('Query: ' + q.typeRef + ' is not a type for a Types query');
    if (![NAME_KIND.TechnoType, NAME_KIND.Weapon, NAME_KIND.Warhead].includes(td.kind)) return { status: STATUS.Unsupported, found: [], next: 0n };
    if (q.area !== 0 || q.owner !== 0n) return { status: STATUS.Unsupported, found: [], next: 0n };
    const all = [...world.types.values()].filter((t) => t.kind === td.kind).sort((a, b) => a.id - b.id);
    let ids;
    if (td.id === 0xffffffff) ids = all;
    else {
      const one = world.getType(td.kind, td.id);
      if (!one) throw new Error('Query: name kind ' + td.kind + ' has no ID ' + td.id);
      ids = [one];
    }
    const found = [];
    for (const t of ids) {
      if (BigInt(t.id) < q.after) continue;
      if (!clausePasses(world, typeRef(td.kind, t.id), q, viewpointIndex)) continue;
      found.push(typeRef(td.kind, t.id));
      if (cap > 0 && found.length === cap) break;
    }
    const next = (cap > 0 && found.length === cap) ? BigInt(world.getType(td.kind, Number(typeRef(td.kind, 0) & 0xffffffffn)) ? 0 : 0) : 0n;
    // Derive the key from the last found type reference.
    const lastId = found.length ? Number(found[found.length - 1] & 0xffffffffn) : 0;
    const nextKey = (cap > 0 && found.length === cap) ? BigInt(lastId + 1) : 0n;
    return { status: STATUS.Ok, found, next: nextKey };
  }
  if (q.scope === SCOPES.Cells) {
    if (q.owner !== 0n) return { status: STATUS.Unsupported, found: [], next: 0n };
    if (q.typeRef !== 0n) {
      const td = decodeTypeRef(q.typeRef);
      if (!td || ![NAME_KIND.TechnoType, NAME_KIND.SuperWeapon].includes(td.kind) || (td.kind === NAME_KIND.TechnoType && !world.getType(NAME_KIND.TechnoType, td.id))) {
        throw new Error('Query: ' + q.typeRef + ' is not a TechnoType or SuperWeapon type for a Cells query');
      }
    }
    let x0 = 0, y0 = 0, x1 = world.width, y1 = world.height, centre = null, radius = 0;
    if (q.area === 1) {
      const c = decodeCellRef(q.cell);
      if (!c) return { status: STATUS.NotFound, found: [], next: 0n };
      const cells = Math.floor(q.radius / 256) + 1;
      centre = c; radius = q.radius;
      x0 = c.x - cells; x1 = c.x + cells + 1; y0 = c.y - cells; y1 = c.y + cells + 1;
    } else if (q.area === 2) {
      const c = decodeCellRef(q.cell);
      if (!c) return { status: STATUS.NotFound, found: [], next: 0n };
      x0 = c.x; y0 = c.y; x1 = c.x + q.radius; y1 = c.y + q.height;
    }
    x0 = Math.max(0, x0); y0 = Math.max(0, y0); x1 = Math.min(world.width, x1); y1 = Math.min(world.height, y1);
    const afterY = Number(q.after >> 16n), afterX = Number(q.after & 0xffffn);
    const found = [];
    let lastKey = 0n;
    outer:
    for (let y = Math.max(y0, afterY); y < y1; y++) {
      const startX = y === afterY ? Math.max(x0, afterX) : x0;
      for (let x = startX; x < x1; x++) {
        const key = BigInt((y << 16) | x);
        if (key < q.after) continue;
        if (cap > 0 && found.length === cap) break outer;
        const ref = cellRef(x, y);
        if (!world.onMap(x, y) || !world.canSeeCell(viewerIndex, x, y)) continue;
        if (centre) {
          const dx = (x - centre.x) * 256, dy = (y - centre.y) * 256;
          if (dx * dx + dy * dy > radius * radius) continue;
        }
        if (!clausePasses(world, ref, q, viewpointIndex)) continue;
        found.push(ref);
        lastKey = key;
        if (cap > 0 && found.length === cap) break outer;
      }
    }
    const next = (cap > 0 && found.length === cap) ? lastKey + 1n : 0n;
    return { status: STATUS.Ok, found, next };
  }
  if (q.scope === SCOPES.Houses) {
    const found = [];
    for (const h of [...world.houses.values()].sort((a, b) => a.index - b.index)) {
      if (BigInt(h.index) < q.after) continue;
      const ref = houseRef(h.index);
      if (!clausePasses(world, ref, q, viewpointIndex)) continue;
      found.push(ref);
      if (cap > 0 && found.length === cap) break;
    }
    const next = (cap > 0 && found.length === cap) ? BigInt(world.viewerIndex) : 0n;
    // Recompute next from the last house index.
    const last = found.length ? Number(found[found.length - 1] & ~HOUSE_BIT) : 0;
    return { status: STATUS.Ok, found, next: (cap > 0 && found.length === cap) ? BigInt(last + 1) : 0n };
  }
  if (q.scope === SCOPES.SuperWeapons) return { status: STATUS.Ok, found: [], next: 0n };
  return { status: STATUS.Unsupported, found: [], next: 0n };
}

class SmokeHost {
  constructor(world, wasmPath, options = {}) {
    this.world = world;
    this.wasmPath = wasmPath;
    this.options = options;
    this.exports = null;
    this.w = null;
    this.queries = [];
    this.querySummaries = [];
    this.unknownGets = new Map();
    this.unknownLookups = [];
    this.sentMessages = [];
    this.importsTouched = new Set();
    this.propDriftFile = null;
  }
  load({ start = true } = {}) {
    this.propDriftFile = verifyPropSnapshot();
    if (!fs.existsSync(this.wasmPath)) throw new Error('WASM artifact not found: ' + this.wasmPath);
    const mod = new WebAssembly.Module(fs.readFileSync(this.wasmPath));
    const imports = WebAssembly.Module.imports(mod);
    for (const im of imports) {
      if (im.module !== 'vera:client@1.0') throw new Error('unexpected import module ' + im.module + '.' + im.name + ' (Copilot must import only vera:client@1.0)');
    }
    this.w = new WebAssembly.Instance(mod, { 'vera:client@1.0': this.importObject() });
    this.exports = this.w.exports;
    if (!this.w.exports.memory) throw new Error('module has no memory export');
    if (start) {
      if (typeof this.w.exports.client_on_start !== 'function') throw new Error('module has no client_on_start export');
      this.w.exports.client_on_start();
    }
    return this;
  }
  mem() { return new DataView(this.w.exports.memory.buffer); }
  u8(ptr, len) { return Buffer.from(this.w.exports.memory.buffer, Number(ptr), Number(len)); }
  str(ptr, len) { return this.u8(ptr, len).toString('utf8'); }
  writeString(str, ptr, cap, lenOut) {
    const bytes = Buffer.from(String(str), 'utf8');
    if (bytes.length > Number(cap)) return STATUS.Refused;
    new Uint8Array(this.w.exports.memory.buffer, Number(ptr), bytes.length).set(bytes);
    if (lenOut) this.mem().setInt32(Number(lenOut), bytes.length, true);
    return STATUS.Ok;
  }
  writeI64(ptr, value) { this.mem().setBigInt64(Number(ptr), BigInt(value), true); }
  writeI32(ptr, value) { this.mem().setInt32(Number(ptr), Number(value), true); }
  importObject() {
    const self = this;
    const w = this.world;
    function mark(name) { self.importsTouched.add(name); }
    return {
      client_frame() { mark('client_frame'); return w.frame | 0; },
      client_budget_left() { mark('client_budget_left'); return Math.max(0, Math.min(0x7fffffff, w.budget - self.queries.length)); },
      client_random(lo, hi, out) {
        mark('client_random');
        if (lo > hi) throw new Error('client_random lo > hi');
        const span = hi - lo + 1;
        w._rngState = ((w._rngState || 0x9e3779b9) * 1664525 + 1013904223) >>> 0;
        self.writeI32(out, lo + (w._rngState % span));
        return STATUS.Ok;
      },
      client_log(ptr, len) { mark('client_log'); w.logs.push(self.str(ptr, len)); },
      client_has_kind(table, id) {
        mark('client_has_kind');
        if (table === 2) return PROPS.idToName[id] !== undefined ? 1 : 0;
        if (table === 3) return id >= 0 && id <= 24 ? 1 : 0;
        if (table === 4) return id >= 0 && id < SCOPE_NAMES.length ? 1 : 0;
        if (table === 5) return id >= 0 && id <= 9 ? 1 : 0;
        if (table === 6) return id >= 0 && id <= 9 ? 1 : 0;
        if (table === 7) return id >= 0 && id <= 9 && id !== 4 ? 1 : 0;
        return 0;
      },
      client_lookup(kind, ptr, len, out) {
        mark('client_lookup');
        if (!(kind >= 0 && kind <= 24)) throw new Error('client_lookup: unknown name kind ' + kind);
        const name = self.str(ptr, len);
        let id = -1, status = STATUS.NotFound;
        if (kind === NAME_KIND.Hotkey) {
          const idx = w.hotkeys.findIndex((h) => h.name.toLowerCase() === name.toLowerCase());
          if (idx >= 0) { id = idx; status = STATUS.Ok; }
        } else if (kind === NAME_KIND.TechnoType || kind === NAME_KIND.Weapon || kind === NAME_KIND.Warhead) {
          const t = w.findTypeByName(kind, name);
          if (t) { id = t.id; status = STATUS.Ok; }
        } else if (kind === NAME_KIND.Property) {
          const direct = P[name];
          if (direct !== undefined) { id = direct; status = STATUS.Ok; }
          else {
            const alt = name.replace(/\./g, '_');
            if (P[alt] !== undefined) { id = P[alt]; status = STATUS.Ok; }
          }
        } else if (kind === NAME_KIND.Variable) {
          if (w.variables.has(name)) { id = w.variables.get(name); status = STATUS.Ok; }
          else status = STATUS.Unsupported;
        } else if (kind === NAME_KIND.Notify || kind === NAME_KIND.ModuleAction || kind === NAME_KIND.String || kind === NAME_KIND.Sound || kind === NAME_KIND.Country || kind === NAME_KIND.SuperWeapon || kind === NAME_KIND.Projectile) {
          const t = w.findTypeByName(kind, name);
          if (t) { id = t.id; status = STATUS.Ok; } else status = STATUS.NotFound;
        } else if (kind === NAME_KIND.Hotkey) {
          // handled above
        } else {
          status = STATUS.Unsupported;
        }
        w.lookups.push({ kind, name, id, status });
        self.writeI32(out, status === STATUS.Ok ? id : -1);
        return status;
      },
      client_name_of(kind, id, out, cap, lenOut) {
        mark('client_name_of');
        if (!(kind >= 0 && kind <= 24)) throw new Error('client_name_of: unknown name kind ' + kind);
        if (id === -1) return STATUS.NotFound;
        let name = null;
        if (kind === NAME_KIND.Property) name = PROPS.idToName[id] !== undefined ? PROPS.idToName[id].replace(/_/g, '.') : null;
        else {
          const t = w.getType(kind, id);
          if (t) name = t.name;
        }
        w.nameOfs.push({ kind, id, name });
        if (name === null) { if (lenOut) self.writeI32(lenOut, 0); return STATUS.NotFound; }
        return self.writeString(name, out, cap, lenOut);
      },
      client_rules_get(secPtr, secLen, keyPtr, keyLen, out, cap, lenOut) {
        mark('client_rules_get');
        const section = self.str(secPtr, secLen), key = self.str(keyPtr, keyLen);
        w.rulesReads.push({ section, key });
        if (['units','infantry','structures','aircraft','terrain','houses','triggers','events','actions','tags','teamtypes','tasksforces','scripttypes','aitriggertypes','aitriggertypesenable','variablenames','waypoints','digest'].includes(section.toLowerCase())) return STATUS.Refused;
        const value = w.rule(section, key);
        if (value === undefined) { if (lenOut) self.writeI32(lenOut, 0); return STATUS.NotFound; }
        return self.writeString(value, out, cap, lenOut);
      },
      client_get(ref, prop, out) {
        mark('client_get');
        if (PROPS.idToName[prop] === undefined) throw new Error('client_get: unknown property ' + prop);
        const [value, status] = getProp(w, ref, prop, { viewpointIndex: w.viewerIndex, direct: true });
        w.gets.push({ ref: BigInt(ref), prop, name: propName(prop), value, status });
        if (status !== STATUS.Ok) self.unknownGets.set(propName(prop), (self.unknownGets.get(propName(prop)) || 0) + 1);
        self.writeI64(out, status === STATUS.Ok ? value : 0n);
        return status;
      },
      client_get_many(refsPtr, n, propsPtr, m, out, countOut) {
        mark('client_get_many');
        const dv = self.mem();
        const refs = [], props = [];
        for (let i = 0; i < n; i++) refs.push(dv.getBigInt64(Number(refsPtr) + i * 8, true));
        for (let j = 0; j < m; j++) props.push(dv.getInt32(Number(propsPtr) + j * 4, true));
        let firstStatus = STATUS.Ok;
        for (let i = 0; i < n; i++) for (let j = 0; j < m; j++) {
          const [value, status] = getProp(w, refs[i], props[j], { viewpointIndex: w.viewerIndex, direct: true });
          if (status !== STATUS.Ok && firstStatus === STATUS.Ok) firstStatus = status;
          self.writeI64(Number(out) + (i * m + j) * 8, status === STATUS.Ok ? value : 0n);
        }
        if (countOut) self.writeI32(countOut, n * m);
        return firstStatus;
      },
      client_find(queryPtr, queryLen, out, cap, res) {
        mark('client_find');
        const bytes = self.u8(queryPtr, queryLen);
        const q = parseQuery(bytes);
        const page = findPage(w, q, Number(cap));
        const found = page.found.slice(0, Math.max(0, Number(cap)));
        for (let i = 0; i < found.length; i++) self.writeI64(Number(out) + i * 8, found[i]);
        self.writeI32(res, found.length);
        self.writeI32(Number(res) + 4, 0);
        self.writeI64(Number(res) + 8, page.next);
        const rawSummary = formatQuery(q);
        const entry = {
          frame: w.frame, raw: rawSummary, clauses: rawSummary.clauses,
          effective: page.effectiveQuery ? formatQuery(page.effectiveQuery) : null,
          count: found.length, next: page.next, status: page.status, found: found.map(String),
        };
        self.queries.push(entry);
        return page.status;
      },
      client_action(kind, target, ptr, len) {
        mark('client_action');
        if (len !== 72) throw new Error('client_action: ActionParams is 72 bytes, got ' + len);
        const dv = self.mem();
        const base = Number(ptr);
        const params = {
          id: dv.getInt32(base + 0, true), arg: dv.getInt32(base + 4, true), arg2: dv.getInt32(base + 8, true),
          reserved: dv.getInt32(base + 12, true), value: dv.getBigInt64(base + 16, true), value2: dv.getBigInt64(base + 24, true),
          cell: dv.getBigInt64(base + 32, true), house: dv.getBigInt64(base + 40, true), other: dv.getBigInt64(base + 48, true),
          textPtr: dv.getInt32(base + 56, true), textLen: dv.getInt32(base + 60, true),
          extraPtr: dv.getInt32(base + 64, true), extraLen: dv.getInt32(base + 68, true),
        };
        const text = params.textLen > 0 ? self.str(params.textPtr, params.textLen) : '';
        const extra = params.extraLen > 0 ? self.str(params.extraPtr, params.extraLen) : '';
        const action = { frame: w.frame, kind, target: BigInt(target), text, extra, params };
        w.actions.push(action);
        if (kind === CLIENT_ACTION.RegisterHotkey) {
          if (!text || text.length > 64) throw new Error('RegisterHotkey invalid name ' + JSON.stringify(text));
          const idx = w.hotkeys.findIndex((h) => h.name.toLowerCase() === text.toLowerCase());
          if (idx >= 0) w.hotkeys[idx].chord = extra;
          else w.hotkeys.push({ name: text, chord: extra });
          return STATUS.Ok;
        }
        if (kind === CLIENT_ACTION.ShowMessage) {
          if (!text) return STATUS.Refused;
          w.messages.push(text);
          return STATUS.Ok;
        }
        return STATUS.Ok;
      },
      client_send_order(ptr, len) {
        mark('client_send_order');
        const dv = self.mem();
        const base = Number(ptr);
        if (len < 24) throw new Error('Order: payload ' + len + ' bytes');
        const kind = dv.getInt32(base + 0, true);
        const count = dv.getInt32(base + 4, true);
        if (count < 0 || len !== 24 + count * 8) throw new Error('Order: ' + len + ' bytes for ' + count + ' units');
        if (kind < 0 || kind > 30) throw new Error('Order: unknown command kind ' + kind);
        const target = dv.getBigInt64(base + 8, true);
        const value = dv.getBigInt64(base + 16, true);
        const units = [];
        for (let i = 0; i < count; i++) units.push(dv.getBigInt64(base + 24 + i * 8, true));
        const order = { frame: w.frame, kind, kindName: Object.keys(ORDER_KIND).find((k) => ORDER_KIND[k] === kind) || ('kind' + kind), count, target, value, units };
        w.orders.push(order);
        if (w.orderStatus !== STATUS.Ok) return w.orderStatus;
        if (typeof w.onOrder === 'function') {
          const result = w.onOrder(order, w, self);
          if (result !== undefined && result !== STATUS.Ok) return result;
        }
        return STATUS.Ok;
      },
      client_send_message(ptr, len) {
        mark('client_send_message');
        self.sentMessages.push(self.u8(ptr, len));
        return STATUS.Ok;
      },
      client_storage_read(keyPtr, keyLen, out, cap, lenOut) {
        mark('client_storage_read');
        const key = self.str(keyPtr, keyLen);
        const value = w.storage.get(key);
        if (value === undefined) { if (lenOut) self.writeI32(lenOut, 0); return STATUS.NotFound; }
        const bytes = Buffer.from(value);
        if (bytes.length > cap) return STATUS.Refused;
        new Uint8Array(self.w.exports.memory.buffer, Number(out), bytes.length).set(bytes);
        if (lenOut) self.writeI32(lenOut, bytes.length);
        return STATUS.Ok;
      },
      client_storage_write(keyPtr, keyLen, dataPtr, dataLen) {
        mark('client_storage_write');
        const key = self.str(keyPtr, keyLen);
        w.storage.set(key, Buffer.from(self.u8(dataPtr, dataLen)));
        return STATUS.Ok;
      },
      client_status(ptr, len) {
        mark('client_status');
        return STATUS.Ok;
      },
      client_var_get(scope, variable, out) {
        mark('client_var_get');
        const v = w.variables.get(String(variable));
        self.writeI64(out, v === undefined ? 0n : BigInt(v));
        return v === undefined ? STATUS.Unsupported : STATUS.Ok;
      },
      client_set() { mark('client_set'); return STATUS.Refused; },
      client_set_bytes() { mark('client_set_bytes'); return STATUS.Refused; },
      client_node_create() { mark('client_node_create'); return STATUS.Unsupported; },
      client_node_remove() { mark('client_node_remove'); return STATUS.Unsupported; },
      client_node_find(namePtr, nameLen, out) { mark('client_node_find'); self.writeI64(out, 0n); return STATUS.NotFound; },
    };
  }

  q(scope, extra = {}) { return this.queries.filter((x) => x.raw.scopeName === scope && Object.entries(extra).every(([k, v]) => { if (k === 'clauses') return v.every((want) => x.raw.clauses.some((got) => got.kind === want.kind && got.prop === want.prop && (want.op === undefined || got.op === want.op) && (want.value === undefined || got.value === BigInt(want.value)))); return String(x.raw[k]) === String(v); })); }
  fireEvent(record = {}, payload = null) {
    const mem = this.mem();
    const base = 8;
    new Uint8Array(this.w.exports.memory.buffer, base, 32 + (payload ? payload.length : 0)).fill(0);
    mem.setInt32(base + 0, record.kind === undefined ? -1 : record.kind, true);
    mem.setInt32(base + 4, record.source === undefined ? 0 : record.source, true);
    mem.setBigInt64(base + 8, BigInt(record.ref === undefined ? 0 : record.ref), true);
    mem.setInt32(base + 16, record.id === undefined ? -1 : record.id, true);
    mem.setInt32(base + 20, record.value === undefined ? -1 : record.value, true);
    mem.setInt32(base + 24, record.data === undefined ? (payload ? base + 32 : 0) : record.data, true);
    mem.setInt32(base + 28, record.dataLen === undefined ? (payload ? payload.length : 0) : record.dataLen, true);
    if (payload) new Uint8Array(this.w.exports.memory.buffer, base + 32, payload.length).set(payload);
    const event = { frame: this.world.frame, ...record, payload: payload ? Buffer.from(payload) : null };
    this.world.events.push(event);
    this.w.exports.client_on_events(base, 1);
  }
  fireHotkey(nameOrId) {
    let idx;
    if (typeof nameOrId === 'number') idx = nameOrId;
    else idx = this.world.hotkeys.findIndex((h) => h.name.toLowerCase() === String(nameOrId).toLowerCase());
    if (idx < 0) throw new Error('hotkey not registered: ' + nameOrId + ' (registered: ' + this.world.hotkeys.map((h) => h.name).join(', ') + ')');
    this.fireEvent({ kind: CLIENT_EVENT.Hotkey, id: idx, value: -1 });
    return idx;
  }
  simEvent(fields = {}) {
    const buf = Buffer.alloc(120);
    const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    const setI64 = (off, v) => dv.setBigInt64(off, BigInt(v === undefined ? 0 : v), true);
    dv.setInt32(0, fields.key === undefined ? 0 : fields.key, true);
    dv.setInt32(4, fields.kind === undefined ? 0 : fields.kind, true);
    setI64(8, fields.trigger); dv.setBigInt64(16, BigInt(fields.holder === undefined ? 0 : fields.holder), true);
    dv.setBigInt64(24, BigInt(fields.subject === undefined ? 0 : fields.subject), true);
    dv.setBigInt64(32, BigInt(fields.other === undefined ? 0 : fields.other), true);
    dv.setBigInt64(40, BigInt(fields.house === undefined ? houseRef(this.world.viewerIndex) : fields.house), true);
    dv.setBigInt64(48, BigInt(fields.projectile === undefined ? 0 : fields.projectile), true);
    dv.setBigInt64(56, BigInt(fields.modifier === undefined ? 0 : fields.modifier), true);
    dv.setBigInt64(64, BigInt(fields.cell === undefined ? 0 : fields.cell), true);
    dv.setBigInt64(72, BigInt(fields.value === undefined ? 0 : fields.value), true);
    dv.setBigInt64(80, BigInt(fields.value2 === undefined ? 0 : fields.value2), true);
    dv.setInt32(88, fields.id === undefined ? 0 : fields.id, true);
    dv.setInt32(92, fields.frame === undefined ? this.world.frame : fields.frame, true);
    this.fireEvent({ kind: CLIENT_EVENT.SimEvent, source: 0, ref: 0, id: 0, value: 0, data: 8 + 32, dataLen: 120 }, buf);
  }
  render(dt = 0.016, alpha = 0) { this.w.exports.client_on_render(dt, alpha); }
  runFrames(count, onFrame) {
    const start = this.world.frame;
    for (let i = 1; i <= count; i++) {
      const frame = start + i;
      this.world.frame = frame;
      if (onFrame) onFrame(frame);
      this.render(0.016, 0);
    }
    return this.world.frame;
  }
  runUntil(predicate, maxFrames, onFrame) {
    const start = this.world.frame;
    for (let i = 1; i <= maxFrames; i++) {
      const frame = start + i;
      this.world.frame = frame;
      if (onFrame) onFrame(frame);
      this.render(0.016, 0);
      if (predicate(frame, this)) return frame;
    }
    return null;
  }
  lastMessage() { return this.world.messages[this.world.messages.length - 1]; }
  messagesMatching(re) { return this.world.messages.filter((m) => re.test(m)); }
  summary() {
    return {
      frame: this.world.frame,
      hotkeys: this.world.hotkeys,
      messages: this.world.messages,
      orders: this.world.orders,
      queries: this.queries.length,
      logs: this.world.logs,
    };
  }
}

function addStandardTypes(w) {
  const unitRules = {
    Naval: 'no', Suicide: 'no', Spawned: 'no', C4: 'no', Enslaves: '', DeploysInto: '',
    Engineer: 'no', Infiltrate: 'no', Harvester: 'no', ResourceGatherer: 'no',
    OpenTopped: 'no', Secondary: '', Primary: '', SpeedType: 'Track',
  };
  w.addTechnoType({ id: 10, name: 'GACNST', category: CATEGORY.Building, Cost: 3000, Power: 0, Strength: 1000, Passengers: 0, buildable: false, rules: { ConstructionYard: 'yes' } });
  w.addTechnoType({ id: 11, name: 'GAPOWR', category: CATEGORY.Building, Cost: 800, Power: 200, Strength: 750, Passengers: 0, buildable: true, rules: {} });
  w.addTechnoType({ id: 12, name: 'GAREFN', category: CATEGORY.Building, Cost: 2000, Power: -50, Strength: 900, Passengers: 0, buildable: true, rules: { Refinery: 'yes', ResourceDestination: 'yes' } });
  w.addTechnoType({ id: 13, name: 'GAWEAP', category: CATEGORY.Building, Cost: 2000, Power: -25, Strength: 1000, Passengers: 0, buildable: true, rules: { Factory: 'UnitType' } });
  w.addTechnoType({ id: 14, name: 'GAPILE', category: CATEGORY.Building, Cost: 500, Power: -10, Strength: 800, Passengers: 0, buildable: true, rules: { Factory: 'InfantryType' } });
  w.addTechnoType({ id: 15, name: 'HARV', category: CATEGORY.Vehicle, Cost: 1400, Speed: 4, Strength: 1000, Passengers: 0, buildable: true, rules: Object.assign({}, unitRules, { Harvester: 'yes', ResourceGatherer: 'yes', MovementZone: 'Normal', Primary: '' }) });
  w.addTechnoType({ id: 16, name: 'HTNK', category: CATEGORY.Vehicle, Cost: 900, Speed: 5, Strength: 400, Passengers: 0, buildable: true, rules: Object.assign({}, unitRules, { Primary: '105mm', MovementZone: 'Normal' }) });
  w.addTechnoType({ id: 17, name: 'E1', category: CATEGORY.Infantry, Cost: 200, Speed: 4, Strength: 125, Passengers: 0, buildable: true, rules: Object.assign({}, unitRules, { Primary: 'M60', MovementZone: 'Foot', SpeedType: 'Foot' }) });
  w.addTechnoType({ id: 18, name: 'AMCV', category: CATEGORY.Vehicle, Cost: 3000, Speed: 4, Strength: 1000, Passengers: 0, buildable: true, rules: Object.assign({}, unitRules, { DeploysInto: 'GACNST', MovementZone: 'Normal' }) });
  w.addWeapon({ id: 0, name: '105mm', Range: 150, Damage: 50, ROF: 40, Burst: 1 });
  w.addWeapon({ id: 1, name: 'M60', Range: 100, Damage: 15, ROF: 20, Burst: 1 });
  w.addWarhead({ id: 0, name: 'AP', Verses: '25%,25%,25%,75%,100%,100%,65%,45%,60%,60%,100%' });
  w.setRule('105mm', 'Warhead', 'AP');
  w.setRule('105mm', 'Projectile', 'InvisibleHigh');
  w.setRule('M60', 'Warhead', 'AP');
  w.setRule('M60', 'Projectile', 'InvisibleLow');
  w.setRule('AI', 'BuildRadar', '');
  w.setRule('AI', 'BuildTech', '');
  w.setRule('AI', 'BuildNavalYard', '');
  return w;
}

function standardWorld(options = {}) {
  return addStandardTypes(new World(options));
}

function standardTypeId(world, name) {
  const t = world.findTypeByName(NAME_KIND.TechnoType, name);
  if (!t) throw new Error('unknown standard type ' + name);
  return t.id;
}

const assert = require('assert');
const REQUIRED_HOTKEYS = [
  { name: 'SkyLynMoveProbe', chord: 'Ctrl+Alt+M' },
  { name: 'SkyLynCancelProbe', chord: 'Ctrl+Alt+X' },
  { name: 'SkyLynGroupScope', chord: 'Ctrl+Alt+G' },
  { name: 'SkyLynManualHold', chord: 'Ctrl+Alt+H' },
  { name: 'SkyLynEconomy', chord: 'Ctrl+Alt+E' },
  { name: 'SkyLynReinforce', chord: 'Ctrl+Alt+R' },
  { name: 'SkyLynFront', chord: 'Ctrl+Alt+F' },
  { name: 'SkyLynOpening', chord: 'Ctrl+Alt+B' },
];
function assertHotkeys(world) {
  assert.deepStrictEqual(
    world.hotkeys.map((h) => ({ name: h.name, chord: h.chord })),
    REQUIRED_HOTKEYS,
    'registered hotkeys/chords changed'
  );
}
function J(value) {
  return JSON.stringify(value, (k, v) => (typeof v === 'bigint' ? v.toString() : v));
}
function querySignature(entry) {
  const q = entry.effective || entry.raw;
  const clauses = (q.clauses || []).map((c) => c.kind === 'prop' ? c.prop + ':' + c.op + ':' + c.value : 'var' + c.var + ':' + c.op + ':' + c.value).join(',');
  return q.scopeName + '/' + q.areaName + ' view=' + q.viewpoint + ' owner=' + q.owner + ' type=' + q.typeRef + ' after=' + q.after + ' [' + clauses + '] -> ' + entry.count + '/' + entry.next;
}
module.exports = {
  PROPS, P, propName, STATUS, NAME_KIND, CLIENT_EVENT, CLIENT_ACTION, ORDER_KIND, CATEGORY, MISSION, OP, SCOPES,
  houseRef, cellRef, typeRef, decodeRef, decodeCellRef, decodeTypeRef, parseQuery, formatQuery,
  World, SmokeHost, getProp, findPage, verifyPropSnapshot, addStandardTypes, standardWorld, standardTypeId,
  REQUIRED_HOTKEYS, assertHotkeys, J, querySignature,
};

