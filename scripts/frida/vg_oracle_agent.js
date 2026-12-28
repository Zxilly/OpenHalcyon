'use strict';

/*
 * In-memory oracle for the Windows 4.13.0 (x86) client.
 *
 * Every address is an RVA in the build identified by CLIENT_SHA256 in
 * frida_client_oracle.py. The runner checks that hash before calling start().
 *
 * The scene is only read on the thread that runs DispatchWireMessage. Frida's
 * timer thread just raises a flag, because GetEntitiesByType would otherwise
 * race with actor destruction.
 */

const MODULE_NAME = 'Vainglory.exe';

const Rva = Object.freeze({
  DispatchWireMessage: 0x000CFEC0,
  GameActionQueueDispatch: 0x0052C240,
  FindActor: 0x00457970,
  GetEntitiesByType: 0x00D2AC50,
  ActorTypeId: 0x01A6EE20,
  ActionHeroSpawnExecute: 0x0054E170,
  ActionImpactHealthExecute: 0x0054E970,
  ActionModifyActorResourceExecute: 0x0054F210,
  ActionModifyActorAttributeExecute: 0x0054F1D0,
  ActionActorRespawnExecute: 0x0054C950,
  ActionLevelUpExecute: 0x0054F120,
  ActionCancelBuffExecute: 0x0054CF40,
  ActionTimeoutBuffExecute: 0x00550F80,
  ActionActorDieExecute: 0x0054C8F0,
  ActionActorDeadExecute: 0x0054C8B0,
  ActionStopActorExecute: 0x00550CF0,
  ActionMoveToCorrectionExecute: 0x0054FAD0,
});

const ActorOffset = Object.freeze({
  Stats: 0x020,
  Buffs: 0x030,
  PosX: 0x168,
  PosY: 0x16C,
  PosZ: 0x170,
  ActorId: 0x178,
  VisualHeight: 0x1D8,
  Flags: 0x1F8,
});
const ACTOR_READ_BYTES = 0x1FC;
const ACTOR_FLAG_USES_ALT_HP = 0x10;

const StatsOffset = Object.freeze({
  Base: 0x020,
  Flat: 0x0D4,
  Amp: 0x188,
  Pct: 0x23C,
  Hp: 0x2F0,
  AltHp: 0x2F4,
  Energy: 0x2F8,
  AltEnergy: 0x2FC,
  Barrier: 0x300,
  Fortified: 0x304,
  Gold: 0x308,
});
const STATS_READ_BYTES = 0x30C;
const StatIndex = Object.freeze({
  MaxHp: 0,
  MaxEnergy: 2,
  MoveSpeed: 18,
  Level: 40,
});

const BuffManagerOffset = Object.freeze({ Head: 0x014 });
const BuffOffset = Object.freeze({ InstanceId: 0x220, Next: 0x260 });
const MAX_BUFF_NODES = 128;

// Every hooked Execute except ActionHeroSpawn passes [this+0x10] to FindActor.
const ActionOffset = Object.freeze({ Vtable: 0x00, FromServer: 0x0C, ActorId: 0x10 });

// MSVC x86 RTTI: vtable[-1] -> CompleteObjectLocator -> TypeDescriptor -> name.
const RttiOffset = Object.freeze({ Locator: -4, TypeDescriptor: 0x0C, Name: 0x08 });

const Opcode = Object.freeze({
  HeroSpawn: 0x03F3,
  StopActor: 0x03FB,
  ModifyActorAttribute: 0x041C,
  ModifyActorResource: 0x041D,
  HealthImpact: 0x041E,
  MoveToCorrection: 0x042E,
  ActorDeath: 0x0430,
  ActorDead: 0x0431,
  ActorRespawn: 0x0432,
  LevelUp: 0x0434,
  ApplyBuffCompact: 0x043E,
  ApplyBuffExtended: 0x043F,
  CancelBuff: 0x0445,
  TimeoutBuff: 0x0446,
});
const PERIODIC_OPCODE = 0;
const OPCODE_BYTES = 2;
// Both ApplyBuff forms start with the same big-endian BuffPrefix.
const BuffPrefix = Object.freeze({ Target: 0, Instance: 10, Definition: 14, Size: 16 });
const HERO_TEMPLATE_OFFSET = 0;
const heroTemplates = new Map();
const buffDefinitions = new Map();

// Payload offsets of the actor in packets used to align clocks.
// Post-load runtime anchors (ActorRespawn, LevelUp) track the live simulation
// clock without the synchronous scene-load delay that separates HeroSpawn.
const ANCHOR_ACTOR_OFFSETS = new Map([
  [Opcode.HeroSpawn, OPCODE_BYTES + 8],
  [Opcode.ActorRespawn, OPCODE_BYTES],
  [Opcode.LevelUp, OPCODE_BYTES],
]);

// Immediate triggers always sample. The others can fire on every regeneration
// pulse, so they are rate limited and fall back to the next safe point.
const EXECUTE_TRIGGERS = Object.freeze([
  { tag: 'hero_spawn', rva: Rva.ActionHeroSpawnExecute, op: Opcode.HeroSpawn, immediate: true, namesActor: false },
  { tag: 'actor_respawn', rva: Rva.ActionActorRespawnExecute, op: Opcode.ActorRespawn, immediate: true, namesActor: true },
  { tag: 'level_up', rva: Rva.ActionLevelUpExecute, op: Opcode.LevelUp, immediate: true, namesActor: true },
  { tag: 'actor_die', rva: Rva.ActionActorDieExecute, op: Opcode.ActorDeath, immediate: true, namesActor: true },
  { tag: 'impact_health', rva: Rva.ActionImpactHealthExecute, op: Opcode.HealthImpact, immediate: true, namesActor: true },
  { tag: 'modify_resource', rva: Rva.ActionModifyActorResourceExecute, op: Opcode.ModifyActorResource, immediate: false, namesActor: true },
  { tag: 'modify_attribute', rva: Rva.ActionModifyActorAttributeExecute, op: Opcode.ModifyActorAttribute, immediate: false, namesActor: true },
  { tag: 'cancel_buff', rva: Rva.ActionCancelBuffExecute, op: Opcode.CancelBuff, immediate: false, namesActor: true },
  { tag: 'timeout_buff', rva: Rva.ActionTimeoutBuffExecute, op: Opcode.TimeoutBuff, immediate: false, namesActor: true },
  { tag: 'actor_dead', rva: Rva.ActionActorDeadExecute, op: Opcode.ActorDead, immediate: false, namesActor: true },
  { tag: 'stop_actor', rva: Rva.ActionStopActorExecute, op: Opcode.StopActor, immediate: false, namesActor: true },
  { tag: 'move_correction', rva: Rva.ActionMoveToCorrectionExecute, op: Opcode.MoveToCorrection, immediate: false, namesActor: true },
]);
const PERIODIC_TAG = 'tick';

const MAX_ACTORS = 200;
const POINTER_BYTES = 4;
const HEX_HEAD_BYTES = 32;
const DEFAULT_INTERVAL_MS = 250;
const MIN_INTERVAL_MS = 20;
const DEFERRED_TRIGGER_INTERVAL_MS = 100;

// One-shot dump used to locate definition_id, stacks and remaining_duration,
// whose offsets in Buff are not confirmed yet.
const KNOWN_BUFF_DEFINITION = 174; // Buff_Shop_AllowStorePurchase
const DIAGNOSTIC_START = 0x1E0;
const DIAGNOSTIC_BYTES = 0x84;

let base = null;
let getEntitiesByType = null;
let actorBuffer = null;
let gameThreadId = null;
let periodicTimer = null;
let started = false;
let dumping = false;
let pendingDump = null;
let buffDiagnosticSent = false;
let wrongThreadReported = false;
let rxSeq = 0;
let rxErrors = 0;
let readFaults = 0;
const opcodeCounts = Object.create(null);
const actionCounts = Object.create(null);
const actionNames = new Map();
const lastTriggerAt = new Map();

function increment(counts, key) {
  counts[key] = (counts[key] || 0) + 1;
}

function hex(buffer) {
  return Array.from(new Uint8Array(buffer), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

function reportError(context, error) {
  send({ type: 'agent_error', ts: Date.now(), context, message: String(error) });
}

function statValue(view, index) {
  const at = (layer) => view.getFloat32(layer + index * 4, true);
  return (at(StatsOffset.Amp) + 1.0)
    * (at(StatsOffset.Base) + at(StatsOffset.Flat) * (at(StatsOffset.Pct) + 1.0));
}

function readBuffs(manager) {
  const instances = [];
  if (manager.isNull()) {
    return { instances, truncated: false };
  }
  const visited = new Set();
  let node = manager.add(BuffManagerOffset.Head).readPointer();
  while (!node.isNull()) {
    const key = node.toString();
    if (visited.has(key) || visited.size === MAX_BUFF_NODES) {
      return { instances, truncated: true };
    }
    visited.add(key);
    instances.push(node.add(BuffOffset.InstanceId).readU32());
    diagnoseBuff(node);
    node = node.add(BuffOffset.Next).readPointer();
  }
  return { instances, truncated: false };
}

function diagnoseBuff(node) {
  if (buffDiagnosticSent) {
    return;
  }
  const bytes = node.add(DIAGNOSTIC_START).readByteArray(DIAGNOSTIC_BYTES);
  const view = new DataView(bytes);
  const candidates = [];
  for (let at = 0; at + 4 <= DIAGNOSTIC_BYTES; at += 4) {
    if (view.getUint32(at, true) === KNOWN_BUFF_DEFINITION) {
      candidates.push(DIAGNOSTIC_START + at);
    }
  }
  if (candidates.length === 0) {
    return;
  }
  buffDiagnosticSent = true;
  send({
    type: 'buff_diagnostic',
    ts: Date.now(),
    definition: KNOWN_BUFF_DEFINITION,
    instance_id: node.add(BuffOffset.InstanceId).readU32(),
    window_offset: DIAGNOSTIC_START,
    definition_offsets: candidates,
    hex: hex(bytes),
  });
}

function readActor(actor) {
  const view = new DataView(actor.readByteArray(ACTOR_READ_BYTES));
  const float = (offset) => view.getFloat32(offset, true);
  const flags = view.getUint8(ActorOffset.Flags);
  const row = {
    actor_id: view.getUint32(ActorOffset.ActorId, true),
    pos: [float(ActorOffset.PosX), float(ActorOffset.PosY), float(ActorOffset.PosZ)],
    visual_height: float(ActorOffset.VisualHeight),
    uses_alt_hp: (flags & ACTOR_FLAG_USES_ALT_HP) !== 0,
    hp: null,
    max_hp: null,
    alt_hp: null,
    energy: null,
    max_energy: null,
    alt_energy: null,
    barrier: null,
    fortified: null,
    gold: null,
    level: null,
    move_speed: null,
    active_buffs: [],
    buffs_truncated: false,
  };
  const stats = ptr(view.getUint32(ActorOffset.Stats, true));
  if (!stats.isNull()) {
    const block = new DataView(stats.readByteArray(STATS_READ_BYTES));
    const pool = (offset) => block.getFloat32(offset, true);
    row.hp = pool(StatsOffset.Hp);
    row.max_hp = statValue(block, StatIndex.MaxHp);
    row.alt_hp = pool(StatsOffset.AltHp);
    row.energy = pool(StatsOffset.Energy);
    row.max_energy = statValue(block, StatIndex.MaxEnergy);
    row.alt_energy = pool(StatsOffset.AltEnergy);
    row.barrier = pool(StatsOffset.Barrier);
    row.fortified = pool(StatsOffset.Fortified);
    row.gold = pool(StatsOffset.Gold);
    row.level = Math.round(statValue(block, StatIndex.Level));
    row.move_speed = statValue(block, StatIndex.MoveSpeed);
  }
  const buffs = readBuffs(ptr(view.getUint32(ActorOffset.Buffs, true)));
  row.active_buffs = buffs.instances;
  row.buffs_truncated = buffs.truncated;
  row.template_id = heroTemplates.get(row.actor_id);
  // Memory determines membership. An attachment after a grant may know
  // only its instance, so never present a partial definition set as complete.
  const defs = buffs.instances.map((id) => buffDefinitions.get(row.actor_id + ':' + id));
  if (!buffs.truncated && !defs.includes(undefined)) {
    row.buff_defs = [...new Set(defs)].sort((a, b) => a - b);
  }
  return row;
}

function onGameThread() {
  return gameThreadId !== null && Process.getCurrentThreadId() === gameThreadId;
}

/* Game thread only. Sends nothing before a scene exists. */
function dumpAllActors(triggerTag, triggerOp, triggerActor) {
  if (dumping || !onGameThread()) {
    return;
  }
  dumping = true;
  try {
    const typeId = base.add(Rva.ActorTypeId).readU32();
    if (typeId === 0) {
      return;
    }
    const count = Math.min(getEntitiesByType(actorBuffer, MAX_ACTORS, typeId, 0), MAX_ACTORS);
    const actors = [];
    let faults = 0;
    for (let i = 0; i < count; i += 1) {
      const actor = actorBuffer.add(i * POINTER_BYTES).readPointer();
      if (actor.isNull()) {
        continue;
      }
      try {
        actors.push(readActor(actor));
      } catch (error) {
        faults += 1;
      }
    }
    readFaults += faults;
    send({
      type: 'snapshot',
      trigger: triggerTag,
      op: triggerOp,
      trigger_actor_id: triggerActor,
      ts: Date.now(),
      rx_seq: rxSeq,
      truncated: count === MAX_ACTORS,
      read_faults: faults,
      actors,
    });
  } catch (error) {
    reportError('dumpAllActors', error);
  } finally {
    dumping = false;
  }
}

function deferDump(tag, op, actor) {
  // A named action describes the sample better than the periodic tick.
  if (pendingDump === null || pendingDump.tag === PERIODIC_TAG) {
    pendingDump = { tag, op, actor };
  }
}

function flushPendingDump() {
  if (pendingDump === null || dumping || !onGameThread()) {
    return;
  }
  const { tag, op, actor } = pendingDump;
  pendingDump = null;
  dumpAllActors(tag, op, actor);
}

function hookDispatchWireMessage() {
  Interceptor.attach(base.add(Rva.DispatchWireMessage), {
    onEnter(args) {
      const threadId = Process.getCurrentThreadId();
      if (gameThreadId === null) {
        gameThreadId = threadId;
      } else if (gameThreadId !== threadId && !wrongThreadReported) {
        wrongThreadReported = true;
        reportError('DispatchWireMessage', `called on thread ${threadId}, expected ${gameThreadId}`);
      }
      rxSeq += 1;
      this.seq = rxSeq;
      this.ts = Date.now();
      this.len = args[1].toUInt32();
      this.op = null;
      this.head = '';
      this.anchorActor = null;
      this.grant = null;
      try {
        // The decoder may reuse the buffer, so keep the evidence now.
        const payload = args[0];
        this.head = hex(payload.readByteArray(Math.min(this.len, HEX_HEAD_BYTES)));
        if (this.len >= OPCODE_BYTES) {
          this.op = (payload.readU8() << 8) | payload.add(1).readU8();
          increment(opcodeCounts, this.op);
          const actorOffset = ANCHOR_ACTOR_OFFSETS.get(this.op);
          if (actorOffset !== undefined && this.len >= actorOffset + 4) {
            this.anchorActor = new DataView(payload.add(actorOffset).readByteArray(4)).getUint32(0, false);
            if (this.op === Opcode.HeroSpawn) {
              this.template = new DataView(payload.add(OPCODE_BYTES + HERO_TEMPLATE_OFFSET)
                .readByteArray(4)).getUint32(0, false);
            }
          } else if ((this.op === Opcode.ApplyBuffCompact || this.op === Opcode.ApplyBuffExtended)
              && this.len >= OPCODE_BYTES + BuffPrefix.Size) {
            const prefix = new DataView(payload.add(OPCODE_BYTES).readByteArray(BuffPrefix.Size));
            this.grant = {
              key: prefix.getUint32(BuffPrefix.Target) + ':' + prefix.getUint32(BuffPrefix.Instance),
              definition: prefix.getUint16(BuffPrefix.Definition),
            };
          }
        }
      } catch (error) {
        reportError('DispatchWireMessage', error);
      }
    },
    onLeave() {
      // DispatchWireMessage (0x000CFEC0) returns void (epilogue at 0x000D43E3
      // restores SEH and returns without writing EAX). Only a truncated frame
      // shorter than the 2-byte opcode header is a wire error here.
      if (this.len < OPCODE_BYTES) {
        rxErrors += 1;
        send({ type: 'rx_error', seq: this.seq, ts: this.ts, opcode: this.op, len: this.len, hex_head: this.head });
      } else if (this.anchorActor !== null) {
        if (this.op === Opcode.HeroSpawn) {
          heroTemplates.set(this.anchorActor, this.template);
        }
        send({ type: 'anchor', seq: this.seq, ts: this.ts, op: this.op, actor_id: this.anchorActor });
      } else if (this.grant !== null) {
        buffDefinitions.set(this.grant.key, this.grant.definition);
      }
      flushPendingDump();
    },
  });
}

function actionName(vtable) {
  const key = vtable.toString();
  let name = actionNames.get(key);
  if (name === undefined) {
    try {
      const descriptor = vtable.add(RttiOffset.Locator).readPointer()
        .add(RttiOffset.TypeDescriptor).readPointer();
      // ".?AVActionHeroSpawn@@"
      name = descriptor.add(RttiOffset.Name).readCString().replace(/^\.\?A[UV]/, '').replace(/@@$/, '');
    } catch (error) {
      name = `vtable_rva_${vtable.sub(base)}`;
    }
    actionNames.set(key, name);
  }
  return name;
}

function hookGameActionQueue() {
  Interceptor.attach(base.add(Rva.GameActionQueueDispatch), {
    onEnter(args) {
      try {
        const action = args[0];
        if (!action.isNull() && action.add(ActionOffset.FromServer).readU8() === 1) {
          increment(actionCounts, actionName(action.add(ActionOffset.Vtable).readPointer()));
        }
      } catch (error) {
        reportError('GameActionQueue::Dispatch', error);
      }
    },
  });
}

function hookExecute(trigger) {
  Interceptor.attach(base.add(trigger.rva), {
    onEnter() {
      this.actor = null;
      if (trigger.namesActor) {
        try {
          // __thiscall: the action is in ecx and may be freed by onLeave.
          this.actor = this.context.ecx.add(ActionOffset.ActorId).readU32();
        } catch (error) {
          reportError(trigger.tag, error);
        }
      }
    },
    onLeave() {
      const now = Date.now();
      const limited = !trigger.immediate
        && now - (lastTriggerAt.get(trigger.tag) || 0) < DEFERRED_TRIGGER_INTERVAL_MS;
      if (limited || dumping || !onGameThread()) {
        deferDump(trigger.tag, trigger.op, this.actor);
        return;
      }
      lastTriggerAt.set(trigger.tag, now);
      dumpAllActors(trigger.tag, trigger.op, this.actor);
    },
  });
}

function setSnapshotInterval(intervalMs) {
  if (!Number.isInteger(intervalMs) || intervalMs < MIN_INTERVAL_MS) {
    throw new Error(`interval must be an integer of at least ${MIN_INTERVAL_MS} ms`);
  }
  if (periodicTimer !== null) {
    clearInterval(periodicTimer);
  }
  // This runs on Frida's timer thread. It must not touch the scene.
  periodicTimer = setInterval(() => deferDump(PERIODIC_TAG, PERIODIC_OPCODE, null), intervalMs);
}

function counters() {
  return {
    type: 'counters',
    ts: Date.now(),
    rx_total: rxSeq,
    rx_errors: rxErrors,
    read_faults: readFaults,
    opcode_counts: opcodeCounts,
    action_counts: actionCounts,
  };
}

rpc.exports = {
  describe() {
    const module = Process.getModuleByName(MODULE_NAME);
    return { path: module.path, base: module.base.toString(), size: module.size, arch: Process.arch };
  },

  start(intervalMs) {
    if (started) {
      throw new Error('the oracle is already running');
    }
    if (Process.arch !== 'ia32') {
      throw new Error(`expected a 32-bit x86 client, found ${Process.arch}`);
    }
    base = Process.getModuleByName(MODULE_NAME).base;
    getEntitiesByType = new NativeFunction(
      base.add(Rva.GetEntitiesByType), 'uint32', ['pointer', 'uint32', 'uint32', 'uint32'], 'mscdecl',
    );
    actorBuffer = Memory.alloc(MAX_ACTORS * POINTER_BYTES);
    setSnapshotInterval(intervalMs === undefined ? DEFAULT_INTERVAL_MS : intervalMs);
    hookDispatchWireMessage();
    hookGameActionQueue();
    EXECUTE_TRIGGERS.forEach(hookExecute);
    started = true;
  },

  setInterval: setSnapshotInterval,

  counters,
};
