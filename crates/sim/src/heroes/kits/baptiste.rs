//! Reap uses a persistent counter. A ranged fragment is collected on
//! arrival, whereas an ordinary attack collects it at the melee impact.
use crate::heroes::engine::{
    HeroKitContext, HeroKitState, HomingImpact, KitEffect, KitEffectKind, marks,
};
use crate::heroes::talents::TalentSpecial;
use crate::{
    CombatEvent, DamageSchool, Event, HealKind, Kind, ProjectileDefinition, Room, TICK_HZ,
};
use serde::{Deserialize, Serialize};

// ARAL 06 0415 -> 043f at +495, +490 and +416 ms. One 20 Hz
// release at the half-second boundary, with the aim locked to the actor.
const ORDAINED_DELAY: u64 = TICK_HZ / 2;

pub(super) fn ordained(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: crate::AbilitySlot,
    rank: u8,
    target: crate::CastTarget,
) -> Result<bool, &'static str> {
    let Some(index) = ctx.resolve_target_idx(target) else {
        return Err("missing Ordained target");
    };
    let enemy = &ctx.room.entities[index];
    if enemy.team == ctx.caster_team() || ctx.room.entities.hp(index) <= 0. {
        return Err("invalid Ordained target");
    }
    let target_id = enemy.id;
    let origin = ctx.caster_pos();
    let end = ctx.room.entities.position(index);
    let impact_tick = ctx.tick + ORDAINED_DELAY;
    ctx.room.entities.status_mut(ctx.caster).channel_until = impact_tick;
    let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
    clock.next_attack = clock.next_attack.max(impact_tick);
    ctx.spawn_effect(
        KitEffectKind::BaptisteOrdained {
            target_id,
            rank,
            impact_tick,
        },
        origin,
        end,
    );
    Ok(true)
}

pub(crate) fn place_prison(ctx: &mut HeroKitContext<'_, '_>, target: u32, rank: u8) {
    use crate::heroes::engine::seconds_to_ticks;
    use crate::{AbilitySlot, SimBuffKind};
    let Some(index) = ctx.room.index(target) else {
        return;
    };
    if ctx.room.entities.hp(index) <= 0.
        || ctx.room.entities[index].team == ctx.caster_team()
        || ctx.room.is_untargetable(index)
    {
        return;
    }
    let vars = ctx.vars("Ability__Baptiste__B", rank);
    let multiplier = ctx.talent_dmg_mult(AbilitySlot::B);
    let initial = vars.var_cp("Damage", [45., 75., 105., 135., 195.], 0.45) * multiplier;
    let exit = vars.var_cp("TetherBreakDamage", [60., 100., 140., 180., 260.], 0.6) * multiplier;
    let duration = vars.var("TETHER_DURATION", [2.5; 5]);
    let ticks = seconds_to_ticks(duration);
    let radius = vars.var("TETHER_RADIUS", [4.; 5]);
    let stun = seconds_to_ticks(vars.var("StunDuration", [1.2, 1.2, 1.2, 1.2, 1.5]));
    let center = ctx.room.entities.position(index);
    let source = ctx.caster_id();
    let reveal = ctx.room.state.next_id;
    ctx.room.state.next_id += 2;
    ctx.add_mark_ticks(index, marks::ORDAINED_TETHER, 1, 1, ticks);
    ctx.events.push(
        crate::HeroAbilityEvent::BaptisteOrdained {
            source,
            target,
            instance: crate::ecs::world::sim_buff_instance(
                target,
                SimBuffKind::BaptisteOrdainedTether,
            ),
            reveal,
            center,
            duration,
        }
        .into(),
    );
    ctx.spawn_effect(
        KitEffectKind::marked_tether(
            marks::ORDAINED_TETHER,
            AbilitySlot::B.idx() as u8,
            target,
            center,
            (radius, exit, stun),
            0.,
            (ctx.tick, ctx.tick + ticks),
        ),
        center,
        center,
    );
    ctx.deal_damage(index, initial, DamageSchool::Crystal, 0., false);
}

impl Room<'_> {
    pub fn ordained_center(&self, source: u32, target: u32) -> Option<crate::Position> {
        self.entities
            .spells::<KitEffect>()
            .find_map(|e| match e.kind {
                KitEffectKind::Tether {
                    required_mark: Some(marks::ORDAINED_TETHER),
                    target_id,
                    anchor_pos,
                    end_tick,
                    ..
                } if e.owner_id == source && target_id == target && end_tick > self.tick => {
                    Some(anchor_pos)
                }
                _ => None,
            })
    }
}

pub(crate) fn throw_mojo(
    ctx: &mut HeroKitContext<'_, '_>,
    shot: KitEffectKind,
    origin: crate::Position,
    goal: crate::Position,
) {
    // ARAL 06 #9641..9672: the flask and barrier fit between play and
    // launch (97 ms). Lock the form and aim on play, start the 10 Hz
    // flight clock at the actual launch.
    let definition = if ctx.mark_stacks(ctx.caster, marks::BAPTISTE_EMPOWERED) > 0 {
        ProjectileDefinition::BaptisteBadMojoEmpowered
    } else {
        ProjectileDefinition::BaptisteBadMojo
    };
    let delay = if ctx.room.is_aral_lane() {
        TICK_HZ / 10
    } else {
        0
    };
    let release_tick = ctx.tick + delay;
    let shot = shot.with_impact(crate::heroes::engine::ProjectileImpact::BaptisteBadMojo {
        launch_tick: release_tick,
    });
    if delay == 0 {
        ctx.spawn_effect_with_projectile(shot, origin, goal, Some(definition));
    } else {
        ctx.spawn_effect(
            KitEffectKind::ScheduledProjectile {
                release_tick,
                shot: Box::new(shot),
                definition,
            },
            origin,
            goal,
        );
    }
}

pub(crate) fn bad_mojo(
    ctx: &mut HeroKitContext<'_, '_>,
    index: usize,
    raw: f32,
    slow: f32,
    slow_ticks: u64,
) {
    let kind = ctx.room.entities[index].kind;
    let target = ctx.room.entities[index].id;
    let source = ctx.caster_id();
    // ARAL 06: victim and caster sight, the slow and a short-lived
    // fragment sender on hero impacts. The IDs are never reused.
    let reveal = ctx.room.state.next_id;
    ctx.room.state.next_id += 4;
    ctx.deal_damage_with_effect(
        index,
        raw,
        DamageSchool::Crystal,
        0.,
        false,
        crate::ImpactEffect::BaptisteBadMojo { reveal },
    );
    let structure = matches!(kind, Kind::Tower | Kind::Crystal | Kind::Armory);
    let slowed = !structure && ctx.try_slow_ticks(index, slow, slow_ticks);
    ctx.events.push(
        crate::HeroAbilityEvent::BaptisteMojoHit {
            source,
            target,
            instance: reveal + 2,
            movement_instance: slowed
                .then(|| crate::ecs::world::sim_buff_instance(target, crate::SimBuffKind::Slow)),
            seconds: if slowed || structure {
                slow_ticks as f32 / TICK_HZ as f32
            } else {
                0.
            },
            sends_soul: kind == Kind::Hero && can_collect(ctx),
        }
        .into(),
    );
}

pub(crate) fn mojo_splash(
    ctx: &mut HeroKitContext<'_, '_>,
    point: crate::Position,
    exclude: Option<usize>,
    radius: f32,
    damage: f32,
    minion_mult: f32,
) {
    for victim in ctx.enemies_in_radius(point, radius, false) {
        if Some(victim) == exclude {
            continue;
        }
        let raw = if matches!(ctx.room.entities[victim].kind, Kind::Minion | Kind::Neutral) {
            damage * minion_mult
        } else {
            damage
        };
        ctx.deal_damage(victim, raw, DamageSchool::Crystal, 0., false);
    }
}

pub(super) fn shade(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: crate::AbilitySlot,
    rank: u8,
    target: crate::CastTarget,
) -> Result<bool, &'static str> {
    use crate::heroes::engine::{ProjectileImpact, seconds_to_ticks};
    use halcyon_data::baptiste::{SHADE_LAUNCH_SECONDS, SHADE_SPEED};

    let vars = ctx.vars("Ability__Baptiste__C", rank);
    let range = super::eval_native_range(ctx, "Ability__Baptiste__C", rank)
        + ctx.talent_mod("RANGE").unwrap_or_default();
    let speed = vars.var3("PROJECTILE_SPEED", [SHADE_SPEED; 3]);
    let damage = vars.var3_cp("DAMAGE_PER_SECOND", [120., 160., 200.], 0.65);
    let fear = vars.var3("DEBUFF_DURATION", [1., 1.3, 1.6]);
    let recovery = seconds_to_ticks(super::eval_native_startup(
        ctx,
        "Ability__Baptiste__C",
        rank,
    ));
    let (origin, (x, z), _) = ctx.aim_ray(target, range);
    let goal = crate::Position {
        x: origin.x + x * range,
        y: origin.y + z * range,
    };
    // ARAL 06: payment and 0416 precede the wave by half a second.
    // CAST_DELAY also includes the time before the next basic attack.
    let until = ctx.tick + recovery;
    ctx.room.entities.status_mut(ctx.caster).channel_until = until;
    let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
    clock.next_attack = clock.next_attack.max(until);
    let army = ctx.talent_special() == TalentSpecial::BaptisteArmyDualWave;
    let wave = KitEffectKind::projectile(
        slot.idx() as u8,
        rank,
        speed / TICK_HZ as f32,
        0.,
        damage,
        DamageSchool::Crystal,
    )
    .with_piercing()
    .with_impact(ProjectileImpact::BaptisteShade {
        fear,
        army,
        direction: [x, z],
    });
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick: ctx.tick + seconds_to_ticks(SHADE_LAUNCH_SECONDS),
            shot: Box::new(wave),
            definition: ProjectileDefinition::BaptisteFearsomeShade,
        },
        origin,
        goal,
    );
    Ok(true)
}

/// Sweep the individual shade lanes. The first contact group carries
/// separate 942 / 941 pairs, but it damages each victim only once.
pub(crate) fn shade_contacts(
    target: &crate::Entity,
    position: crate::Position,
    prev: crate::Position,
    next: crate::Position,
    direction: [f32; 2],
    army: bool,
) -> u8 {
    use crate::Position;
    use crate::ecs::world::basic_attack_collision_radius;
    use crate::heroes::engine::point_to_segment_dist;
    const SHADE_RADIUS: f32 = 0.25;
    let radius = basic_attack_collision_radius(target) + SHADE_RADIUS;
    halcyon_data::baptiste::shade_offsets(direction, army)
        .filter(|&[x, z]| {
            let local = Position {
                x: position.x - x,
                y: position.y - z,
            };
            point_to_segment_dist(local, prev, next) <= radius
        })
        .count() as u8
}

pub const REAP_CAPACITY: u8 = 4;
const SOUL_SPEED: f32 = 6.;
pub const REAP_TICKS: u64 = 4 * TICK_HZ;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Reap {
    Fragment { instance: u32, heal: f32 },
    Empowered { instance: u32 },
    Expired { instance: u32 },
    Death,
}

pub(crate) fn shade_hit(
    ctx: &mut HeroKitContext<'_, '_>,
    target: u32,
    direction: [f32; 2],
    seconds: f32,
    first: bool,
) {
    let instance = ctx.room.state.next_id;
    // Each contact has a CC and a damage timer. Only the first reveals the victim.
    ctx.room.state.next_id += if first { 3 } else { 2 };
    ctx.events.push(
        crate::HeroAbilityEvent::BaptisteShadeHit {
            source: ctx.caster_id(),
            target,
            instance,
            direction,
            seconds,
            first,
        }
        .into(),
    );
}

impl Room<'_> {
    pub fn baptiste_army(&self, actor: u32) -> bool {
        self.entities
            .gameplay_index(actor)
            .and_then(|i| self.entities.hero_kit(i))
            .and_then(|kit| kit.talent.as_ref())
            .and_then(|t| crate::heroes::talents::find_talent(&t.id))
            .is_some_and(|t| t.special == TalentSpecial::BaptisteArmyDualWave)
    }

    pub fn baptiste_souls(&self, actor: u32) -> u8 {
        // Consumed charges cannot carry over to the next window. The
        // native meter stays full until the explicit reset.
        if self.reap_empowerment(actor).is_some() {
            REAP_CAPACITY
        } else {
            self.kit_mark_stacks(actor, marks::SOUL_FRAGMENT)
        }
    }

    pub fn reap_empowerment(&self, actor: u32) -> Option<(u32, u64)> {
        let kit = self
            .entities
            .hero_kit(self.entities.gameplay_index(actor)?)?;
        let until = kit.marks.get(&marks::BAPTISTE_EMPOWERED)?.until;
        (until > self.tick).then_some((kit.reap_instance?, until))
    }

    pub(crate) fn record_soul(&mut self, actor: u32, heal: f32, events: &mut Vec<Event>) {
        let instance = self.state.next_id;
        self.state.next_id += 1;
        events.push(
            CombatEvent::BaptisteReap {
                actor,
                change: Reap::Fragment { instance, heal },
            }
            .into(),
        );
    }
}

pub(crate) fn clear(
    kit: &mut HeroKitState,
    actor: u32,
    tick: u64,
    death: bool,
    events: &mut Vec<Event>,
) {
    let change = if death {
        if kit.marks.remove(&marks::SOUL_FRAGMENT).is_none() && kit.reap_instance.is_none() {
            return;
        }
        Reap::Death
    } else if let Some(instance) = kit.reap_instance
        && kit
            .marks
            .get(&marks::BAPTISTE_EMPOWERED)
            .is_some_and(|m| m.until <= tick)
    {
        Reap::Expired { instance }
    } else {
        return;
    };
    kit.reap_instance = None;
    kit.marks.remove(&marks::BAPTISTE_EMPOWERED);
    events.push(CombatEvent::BaptisteReap { actor, change }.into());
}

fn can_collect(ctx: &HeroKitContext<'_, '_>) -> bool {
    ctx.room.entities.hp(ctx.caster) > 0.
        && (ctx.mark_stacks(ctx.caster, marks::BAPTISTE_EMPOWERED) == 0
            || ctx.talent_special() == TalentSpecial::BaptisteReaperOverflowSouls)
}

pub(crate) fn collect(ctx: &mut HeroKitContext<'_, '_>) {
    let actor = ctx.caster_id();
    let tick = ctx.tick;
    if let Some(kit) = ctx.room.entities.hero_kit_mut(ctx.caster) {
        clear(kit, actor, tick, false, ctx.events);
    }
    if !can_collect(ctx) {
        return;
    }
    let level = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    // Slot 1 level 1: 38 * .45 = 17.1 at level 4. Extra fragments heal
    // throughout Reap, without extending the four-second window.
    let heal = (20. + 6. * level + 0.30 * ctx.eval_inputs().cp)
        * ctx.talent_mod("HEAL_MODIFIER").unwrap_or(1.);
    ctx.heal_unit_with_kind(ctx.caster, heal, HealKind::SoulFragment);
    if ctx.mark_stacks(ctx.caster, marks::BAPTISTE_EMPOWERED) > 0 {
        return;
    }
    let stacks = ctx.add_mark_ticks(
        ctx.caster,
        marks::SOUL_FRAGMENT,
        1,
        REAP_CAPACITY,
        u64::MAX - tick,
    );
    if stacks == REAP_CAPACITY {
        ctx.consume_mark(ctx.caster, marks::SOUL_FRAGMENT);
        ctx.add_mark_ticks(ctx.caster, marks::BAPTISTE_EMPOWERED, 1, 1, REAP_TICKS);
        let instance = ctx.room.state.next_id;
        ctx.room.state.next_id += 1;
        ctx.kit_or_insert().reap_instance = Some(instance);
        ctx.events.push(
            CombatEvent::BaptisteReap {
                actor,
                change: Reap::Empowered { instance },
            }
            .into(),
        );
    }
}

pub(super) fn basic(
    ctx: &mut HeroKitContext<'_, '_>,
    _target: usize,
    _base: f32,
    _crit: bool,
) -> (f32, DamageSchool) {
    collect(ctx);
    (0.0, DamageSchool::Weapon)
}

pub(super) fn spell(ctx: &mut HeroKitContext<'_, '_>, target: usize, _dmg: f32) {
    if ctx.room.entities[target].kind == Kind::Hero
        && ctx.room.entities[target].team != ctx.caster_team()
        && can_collect(ctx)
    {
        ctx.launch_homing(
            ctx.caster,
            Some(target),
            None,
            ProjectileDefinition::BaptisteSoulFragment,
            SOUL_SPEED,
            HomingImpact::BaptisteSoul,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, World};
    use halcyon_data::GameData;

    fn battle(talent: bool) -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Baptiste", data).unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_level(0, 4);
        world.entities.set_hp(0, 200.);
        world.entities.set_position(0, Position::default());
        world.entities.set_position(1, Position { x: 6., y: 0. });
        if talent {
            let tid = World::hero_talent_id(world.entities[0].type_id, 1, Some(data)).unwrap();
            assert_eq!(tid, "Talent_Baptiste_TheReaper");
            world
                .set_named_talent(1, Some((tid, std::num::NonZeroU8::MIN)), data)
                .unwrap();
        }
        world
    }

    fn hit(world: &mut World) -> Vec<Event> {
        let mut events = Vec::new();
        basic(
            &mut HeroKitContext::new(world, &mut events, 0),
            1,
            100.,
            false,
        );
        events
    }

    #[test]
    fn ordinary_souls_survive_idle_and_only_the_reaper_keeps_healing_at_cap() {
        for talented in [false, true] {
            let mut world = battle(talented);
            let heal = if talented { 17.1 } else { 38. };
            for n in 1..=REAP_CAPACITY {
                world.tick += 16 * TICK_HZ;
                let events = hit(&mut world);
                assert!(
                    matches!(events[0], Event::Combat(CombatEvent::BaptisteReap {
                    actor: 1, change: Reap::Fragment { heal: amount, .. }
                }) if (amount - heal).abs() < 0.0001)
                );
                assert_eq!(world.baptiste_souls(1), n);
                assert_eq!(world.reap_empowerment(1).is_some(), n == REAP_CAPACITY);
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileSpawned { .. })))
                );
            }
            let (instance, until) = world.reap_empowerment(1).unwrap();
            assert_eq!(until, world.tick + 4 * TICK_HZ);
            for _ in 0..6 {
                world.tick += TICK_HZ / 2;
                let before = world.entities.hp(0);
                let events = hit(&mut world);
                assert_eq!(events.is_empty(), !talented);
                let restored = world.entities.hp(0) - before;
                assert!((restored - if talented { heal } else { 0. }).abs() < 0.001);
                assert_eq!(world.reap_empowerment(1), Some((instance, until)));
            }
            let mut events = Vec::new();
            world.tick = until;
            world.tick_hero_kits(&mut events);
            assert_eq!(world.baptiste_souls(1), 0);
            assert_eq!(world.reap_empowerment(1), None);
            assert!(events.contains(&Event::Combat(CombatEvent::BaptisteReap {
                actor: 1,
                change: Reap::Expired { instance }
            })));
            hit(&mut world);
            assert_eq!(world.baptiste_souls(1), 1);
        }
    }

    #[test]
    fn spell_collections_arrive_at_baptiste_and_do_not_revive_a_dead_caster() {
        for killed in [false, true] {
            let mut world = battle(false);
            let mut events = Vec::new();
            spell(
                &mut HeroKitContext::new(&mut world, &mut events, 0),
                1,
                100.,
            );
            assert!(matches!(
                events.as_slice(),
                [Event::Combat(CombatEvent::ProjectileSpawned {
                    source: 1,
                    origin_actor: Some(2),
                    def_override: Some(ProjectileDefinition::BaptisteSoulFragment),
                    kind: crate::ProjectileLaunchKind::Tracked { target: 1 },
                    ..
                })]
            ));
            assert_eq!(world.baptiste_souls(1), 0);
            if killed {
                world.entities.set_hp(0, 0.);
            }
            for _ in 0..TICK_HZ / 2 {
                world.tick += 1;
                world.advance_spell_family::<crate::heroes::engine::KitEffect>(&mut events);
            }
            assert_eq!(world.baptiste_souls(1), 0);
            for _ in 0..TICK_HZ {
                world.tick += 1;
                world.advance_spell_family::<crate::heroes::engine::KitEffect>(&mut events);
            }
            assert_eq!(world.baptiste_souls(1), u8::from(!killed));
            assert_eq!(world.entities.hp(0), if killed { 0. } else { 238. });
        }
    }

    #[test]
    fn death_resets_partial_and_empowered_meters_once_without_timeout() {
        for hits in 1..=REAP_CAPACITY {
            let mut world = battle(true);
            for _ in 0..hits {
                hit(&mut world);
            }
            world.entities.set_hp(0, 0.);
            let mut events = Vec::new();
            world.reconcile_sim_buffs(&mut events);
            world.reconcile_sim_buffs(&mut events);
            assert_eq!(world.baptiste_souls(1), 0);
            assert_eq!(world.reap_empowerment(1), None);
            let changes: Vec<_> = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::BaptisteReap { change, .. }) => Some(change),
                    _ => None,
                })
                .collect();
            assert_eq!(changes, [Reap::Death]);
        }
    }
}
