//! Keep attributed simulation effects distinct from actions actually recorded
//! by seat zero. In particular, a cast or cooldown does not prove a hit.
use super::HeroCoverage;
use halcyon_data::CombatChildTemplate;
use halcyon_protocol::{
    BuffApplication, CancelAbilityBody, ClearAbilityOverrideBody, DestroyEntityBody,
    EntitySpawnBody, Fields, HeroSpawnBody, Message, ModifyAbilityChargesBody, Opcode,
    OverrideAbilityBody, PlayPointAbilityBody, PlayTargetAbilityBody, ProjectileAction, ZoneAction,
};
use halcyon_sim::{
    AbilitySlot, CombatEvent, Event, ForcedMoveKind, HeroAbilityEvent, ProgressionEvent,
    ProjectileDefinition, SimBuffKind, World,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, PartialEq, Serialize)]
struct Observation<T> {
    event: T,
    first_tick: u64,
    count: u64,
}

fn record<T: PartialEq>(rows: &mut Vec<Observation<T>>, event: T, tick: u64) {
    if let Some(row) = rows.iter_mut().find(|row| row.event == event) {
        row.count += 1;
    } else {
        rows.push(Observation {
            event,
            first_tick: tick,
            count: 1,
        });
    }
}

#[derive(Debug, PartialEq, Serialize)]
enum Effect {
    Buff(SimBuffKind),
    Child(CombatChildTemplate),
    ForcedMove {
        kind: ForcedMoveKind,
        moves_self: bool,
    },
    AbilityProjectile(AbilitySlot),
    Projectile {
        slot: Option<AbilitySlot>,
        definition: Option<ProjectileDefinition>,
    },
    Override {
        slot: AbilitySlot,
        stage: u8,
    },
    ChannelPulse(AbilitySlot),
    CastCancelled(AbilitySlot),
    Bloodrage,
    SecondaryResource,
}

#[derive(Debug, PartialEq, Serialize)]
enum Action {
    Target(u8),
    Point(u8),
    Override { key: u32, replacement: u32 },
    ClearOverride(u32),
    Charges(u32),
    Cancel(u32),
    Buff(u16),
    BuffDuration(u16),
    BuffStack(u16),
    BuffCancelled(u16),
    BuffTimeout(u16),
    Child(CombatChildTemplate),
    ChildRemoved(CombatChildTemplate),
    Tracked(u16),
    Directed(u16),
    Ground(u16),
    Pfx(u32),
    Circle,
    Segment,
    ZoneRemoved,
}

#[derive(Debug, PartialEq, Serialize)]
struct NamedEvent {
    tick: u64,
    event: HeroAbilityEvent,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub(super) struct HeroEvidence {
    named: Vec<NamedEvent>,
    simulation: Vec<Observation<Effect>>,
    replay: Vec<Observation<Action>>,
}

fn owner(event: &HeroAbilityEvent) -> u32 {
    use HeroAbilityEvent::*;
    match *event {
        // The source of the killing blow is not the owner of the reboot.
        RebootStarted { actor, .. } | RebootRecovered { actor, .. } => actor,
        IdrisContactLockout { target } => target,
        AlphaCoreChargeStarted { source, .. }
        | AlphaCoreRecovery { source, .. }
        | AbilityCooldownReduction { source, .. }
        | AttackRecoveryOnGrant { source, .. }
        | AlphaCoreChargeReduction { source, .. }
        | BloodForBloodReduction { source, .. }
        | VanguardHit { source, .. }
        | JuliasGift { source, .. }
        | ArdanStrikeRecovery { source, .. }
        | AlphaDash { source, .. }
        | AlphaScan { source, .. }
        | AlphaThruster { source, .. }
        | AlphaTerminationStarted { source, .. }
        | AlphaExplosionResolved { source }
        | AlphaSelfDestruct { source } => source,
        VaryaBasicHit { source, .. }
        | VaryaChainSpent { source, .. }
        | VaryaArcHit { source, .. }
        | VaryaBeamRefresh { source, .. }
        | VaryaFallenPrimary { source, .. }
        | VaryaSpeed { source, .. }
        | BaptisteMojoHit { source, .. }
        | BaptisteOrdained { source, .. }
        | BaptisteShadeHit { source, .. }
        | HellfireStarted { source, .. }
        | HellfireSight { source, .. }
        | VaryaSpearStarted { source, .. }
        | VaryaSpearHit { source, .. }
        | VaryaSpearBeam { source, .. }
        | VaryaStrikeHit { source, .. }
        | VaryaStormStarted { source, .. }
        | CelesteSupernova { source, .. }
        | LanceCombatRollReset { source }
        | CelesteHeliogenesisRecovery { source, .. }
        | CelesteImpact { source, .. }
        | RonaFortified { source, .. }
        | RonaGroundSlow { source, .. }
        | RonaRedMistLayer { source, .. }
        | GauntletContact { source, .. }
        | SkaarfPoolContact { source, .. }
        | ReimSpellSight { source, .. }
        | ReimFortified { source, .. }
        | ReimFrost { source, .. }
        | ReimValkyrieSlow { source, .. }
        | VaryaDash { source, .. }
        | TakedownCooldownReset { source, .. }
        | EffectCooldownStarted { source, .. }
        | SkyeVolleyStarted { source, .. }
        | SkyeVolleyHit { source, .. }
        | SkyeStrikeStarted { source, .. }
        | SkyeStrikeLanded { source }
        | SkyeMissileHit { source, .. }
        | SkyeBarrageCooldownReduced { source, .. }
        | Skedaddle { source, .. }
        | AmaelMeter { source, .. }
        | AmaelLunge { source, .. }
        | AmaelKick { source, .. }
        | BaronMortarSlow { source, .. }
        | LyraHeavySlow { source, .. }
        | LyraSigilCooldown { source, .. }
        | LyraSigilDrain { source, .. }
        | LyraSigilHeal { source, .. }
        | LyraSigilHarm { source, .. }
        | ChillWindsRoot { source, .. }
        | ChillWinds { source, .. }
        | DoubleDown { source, .. }
        | GwenBuckshotSight { source, .. }
        | CelesteJuliasLightSight { source, .. }
        | BanishingKickSight { source, .. }
        | GwenBoomstick { source, .. }
        | RingoBasicShot { source, .. }
        | YlvaPerkDetected { source, .. }
        | YlvaChargeShot { source, .. }
        | YlvaFangRecovery { source, .. }
        | YlvaMineAttack { source, .. }
        | YlvaMineHit { source, .. }
        | YlvaMineDetonated { source, .. }
        | LanceWallContact { source, .. }
        | LanceGuardImpact { source, .. }
        | LanceStrafeLost { source }
        | BloodsongStack { source, .. }
        | BloodsongSpent { source, .. }
        | BulwarkSlow { source, .. }
        | BulwarkHit { source, .. }
        | BulwarkPortalLock { source, .. }
        | MobileBulwarkStart { source, .. }
        | MobileBulwarkEnd { source, .. }
        | VoxDash { source, .. }
        | VoxPulse { source, .. }
        | MagnusCheck { source, .. }
        | MagnusMark { source, .. }
        | MagnusPerk { source, .. }
        | MagnusOblivion { source, .. }
        | VoxResonance { source, .. }
        | DashProjectile { source, .. }
        | TwisterDash { source, .. }
        | WinterSpireProjectile { source, .. }
        | ChakramLaunch { source, .. }
        | ChakramCatch { source, .. }
        | ChakramApplied { source, .. }
        | ChakramHit { source, .. }
        | GlaivePunt { source, .. }
        | IdrisBlink { source, .. }
        | IdrisAttach { source, .. }
        | IdrisHeal { source, .. }
        | AbilityHeal { source, .. }
        | IdrisLeapReady { source, .. }
        | IdrisDetach { source, .. }
        | IdrisSweep { source, .. }
        | LorelaiWaterSource { source, .. }
        | LorelaiSplashdownContact { source, .. }
        | WaterwallApplied { source, .. } => source,
    }
}

#[derive(Default)]
pub(super) struct SimulationWitness {
    children: HashSet<(u32, u64, CombatChildTemplate)>,
}

impl SimulationWitness {
    pub(super) fn observe(
        &self,
        rows: &mut [HeroCoverage],
        heroes: &[u32; 6],
        event: &Event,
        tick: u64,
    ) {
        use CombatEvent::*;
        let (actor, effect) = match event {
            Event::HeroAbility(event) => {
                if let Some(i) = heroes.iter().position(|&id| id == owner(event)) {
                    rows[i].special.named.push(NamedEvent {
                        tick,
                        event: event.clone(),
                    });
                }
                return;
            }
            Event::Combat(BuffApplied { buff, .. }) => (buff.source, Effect::Buff(buff.kind)),
            Event::Combat(ForcedMove {
                actor,
                source,
                kind,
                ..
            }) => (
                *source,
                Effect::ForcedMove {
                    kind: *kind,
                    moves_self: source == actor,
                },
            ),
            // Cast.projectiles is a projection of these same events.
            Event::Combat(AbilityProjectile { source, slot, .. }) => {
                (*source, Effect::AbilityProjectile(*slot))
            }
            Event::Combat(ProjectileSpawned {
                source,
                slot,
                def_override,
                ..
            }) => (
                *source,
                Effect::Projectile {
                    slot: *slot,
                    definition: *def_override,
                },
            ),
            Event::Combat(AbilityOverrideChanged {
                source,
                slot,
                stage,
                ..
            }) => (
                *source,
                Effect::Override {
                    slot: *slot,
                    stage: *stage,
                },
            ),
            Event::Combat(ChannelPulse { source, slot, .. }) => {
                (*source, Effect::ChannelPulse(*slot))
            }
            Event::Combat(CastCancelled { source, slot }) => {
                (*source, Effect::CastCancelled(*slot))
            }
            Event::Progression(ProgressionEvent::Bloodrage { id, .. }) => (*id, Effect::Bloodrage),
            Event::Progression(ProgressionEvent::SecondaryResource { id, .. }) => {
                (*id, Effect::SecondaryResource)
            }
            _ => return,
        };
        if let Some(i) = heroes.iter().position(|&id| id == actor) {
            record(&mut rows[i].special.simulation, effect, tick);
        }
    }

    pub(super) fn observe_children(
        &mut self,
        rows: &mut [HeroCoverage],
        heroes: &[u32; 6],
        world: &World,
    ) {
        for child in world.active_combat_children() {
            if self
                .children
                .insert((child.owner, child.id, child.template))
                && let Some(i) = heroes.iter().position(|&id| id == child.owner)
            {
                record(
                    &mut rows[i].special.simulation,
                    Effect::Child(child.template),
                    world.tick,
                );
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ReplayWitness {
    // Projectile sources are connection-local slots. Reconstruct them from
    // this recording, never from the final simulation or a stale slot.
    slots: BTreeMap<u8, u32>,
    children: BTreeMap<u32, (u32, CombatChildTemplate)>,
    buffs: BTreeMap<(u32, u32), (u32, u16)>,
    zones: BTreeMap<u32, u32>,
}

impl ReplayWitness {
    fn action(&mut self, message: &Message) -> Option<(u32, Action)> {
        let opcode = message.known_opcode()?;
        let body = &message.body;
        Some(match opcode {
            Opcode::HeroSpawn => {
                let hero = HeroSpawnBody::read_unpadded_or_padded(body).unwrap();
                self.slots.retain(|_, actor| *actor != hero.actor);
                self.slots.insert(hero.slot, hero.actor);
                return None;
            }
            Opcode::DestroyEntity => {
                let (destroy, _) = DestroyEntityBody::read_with_padding(body).unwrap();
                self.slots.retain(|_, actor| *actor != destroy.actor);
                let (owner, child) = self.children.remove(&destroy.actor)?;
                (owner, Action::ChildRemoved(child))
            }
            Opcode::EntitySpawn => {
                let (spawn, _) = EntitySpawnBody::read_padded(body).unwrap();
                self.slots.remove(&spawn.slot);
                self.children.remove(&spawn.actor);
                let child = CombatChildTemplate::from_raw(u16::try_from(spawn.template).ok()?)?;
                let owner = spawn.owner_actor()?;
                self.children.insert(spawn.actor, (owner, child));
                (owner, Action::Child(child))
            }
            Opcode::PlayTargetAbility => {
                let play = PlayTargetAbilityBody::read_exact_or_padded(body).unwrap();
                (play.actor, Action::Target(play.selector))
            }
            Opcode::PlayPointAbility => {
                let play = PlayPointAbilityBody::read_exact_or_padded(body).unwrap();
                (play.actor, Action::Point(play.selector))
            }
            Opcode::OverrideAbility => {
                let change = OverrideAbilityBody::read_exact_or_padded(body).unwrap();
                (
                    change.actor,
                    Action::Override {
                        key: change.key,
                        replacement: change.replacement,
                    },
                )
            }
            Opcode::ClearAbilityOverride => {
                let change = ClearAbilityOverrideBody::read_exact_or_padded(body).unwrap();
                (change.actor, Action::ClearOverride(change.key))
            }
            Opcode::ModifyAbilityCharges => {
                let change = ModifyAbilityChargesBody::read_exact_or_padded(body).unwrap();
                (change.owner, Action::Charges(change.ability_slot))
            }
            Opcode::CancelAbility => {
                let change = CancelAbilityBody::read_exact_or_padded(body).unwrap();
                if change.is_item != 0 {
                    return None;
                }
                (change.actor, Action::Cancel(change.reference))
            }
            Opcode::FireProjectile
            | Opcode::FirePointProjectile
            | Opcode::FireDirectedProjectile => {
                let (source, fire) = match ProjectileAction::read_body(opcode, body).unwrap() {
                    ProjectileAction::FireTracked(p) => (p.slots[0], Action::Tracked(p.operand)),
                    ProjectileAction::FirePoint(p) => (p.slots[0], Action::Ground(p.operand)),
                    ProjectileAction::FireDirected(p) => (p.slots[0], Action::Directed(p.operand)),
                    ProjectileAction::Detonate { .. } => unreachable!(),
                };
                (*self.slots.get(&source)?, fire)
            }
            Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => {
                let Fields::BuffApplication(BuffApplication { prefix, .. }) =
                    message.fields().unwrap()
                else {
                    panic!("invalid buff prefix for {opcode:?}");
                };
                self.buffs.insert(
                    (prefix.target, prefix.instance),
                    (prefix.source, prefix.definition),
                );
                (prefix.source, Action::Buff(prefix.definition))
            }
            Opcode::ModifyBuffStack => {
                let update = message.buff_stack().unwrap();
                let &(source, definition) = self.buffs.get(&(update.target, update.instance))?;
                (source, Action::BuffStack(definition))
            }
            Opcode::ModifyBuffDuration | Opcode::CancelBuff | Opcode::TimeoutBuff => {
                let update = message.buff_mutation().unwrap();
                let key = (update.target, update.instance);
                let &(source, definition) = self.buffs.get(&key)?;
                let action = match update.change {
                    halcyon_protocol::BuffChange::Duration(_) => Action::BuffDuration(definition),
                    halcyon_protocol::BuffChange::Cancel => Action::BuffCancelled(definition),
                    halcyon_protocol::BuffChange::Timeout => Action::BuffTimeout(definition),
                };
                if opcode != Opcode::ModifyBuffDuration {
                    self.buffs.remove(&key);
                }
                (source, action)
            }
            Opcode::PlayPfxAtLocation => {
                let effect = message.play_pfx_at_location().unwrap();
                (effect.actor, Action::Pfx(effect.effect_key))
            }
            Opcode::CreateZoneOfControl
            | Opcode::CreateRectZoneOfControl
            | Opcode::DestroyZoneOfControl => match message.zone_action().unwrap() {
                ZoneAction::Create { id, source, .. } => {
                    self.zones.insert(id, source);
                    (source, Action::Circle)
                }
                ZoneAction::Rectangle { id, owner, .. } => {
                    self.zones.insert(id, owner);
                    (owner, Action::Segment)
                }
                ZoneAction::Destroy { id, .. } => (self.zones.remove(&id)?, Action::ZoneRemoved),
            },
            _ => return None,
        })
    }

    pub(super) fn observe(&mut self, rows: &mut [HeroCoverage], message: &Message, tick: u64) {
        if message.known_opcode() == Some(Opcode::HeroSpawn) {
            let hero = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
            if let Some(row) = rows.iter().find(|row| row.wire_actor == hero.actor) {
                assert_eq!(
                    u32::from(row.template),
                    hero.template,
                    "wrong hero at tick {tick}"
                );
            }
        }
        if let Some((actor, action)) = self.action(message)
            && let Some(row) = rows.iter_mut().find(|row| row.wire_actor == actor)
        {
            record(&mut row.special.replay, action, tick);
        }
    }
}

#[test]
fn zone_removal_is_attributed_once_to_the_original_source() {
    let mut replay = ReplayWitness::default();
    let circle = ZoneAction::Create {
        id: 199,
        source: 1501,
        anchor: 1518,
        parameters: [0; 3],
        flag: 0,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let remove = ZoneAction::Destroy {
        id: 199,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    assert_eq!(replay.action(&circle), Some((1501, Action::Circle)));
    assert_eq!(replay.action(&remove), Some((1501, Action::ZoneRemoved)));
    assert_eq!(replay.action(&remove), None);
}

#[test]
fn attribution_follows_live_slots_and_uses_the_rebooting_actor() {
    let mut replay = ReplayWitness::default();
    let tracked = Message::known(
        Opcode::FireProjectile,
        [
            0x00, 0x00, 0x08, 0x9b, 0x3e, 0x32, 0x70, 0xa0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x75,
            0x10, 0x13, 0x11,
        ],
    );
    for (actor, slot) in [(1500, 0x10), (1501, 0x13), (1502, 0x11)] {
        replay.action(&HeroSpawnBody::new(243, 0, actor, 1, slot).encode());
    }
    assert_eq!(replay.action(&tracked), Some((1500, Action::Tracked(117))));
    replay.action(&DestroyEntityBody { actor: 1500 }.encode_padded());
    assert_eq!(replay.action(&tracked), None);
    replay.action(&HeroSpawnBody::new(260, 0, 1503, 1, 0x10).encode());
    assert_eq!(replay.action(&tracked), Some((1503, Action::Tracked(117))));
    assert_eq!(
        owner(&HeroAbilityEvent::RebootStarted {
            actor: 42,
            source: 25,
            instance: 77,
            cooldown_seconds: 30.,
        }),
        42
    );
}
