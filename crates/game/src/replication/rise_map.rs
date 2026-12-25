//! Independent map effects in Solo Rise. The simulation owns the clock.
//! A rejoin reconstructs the same instances and a seek uses only the
//! declarations and increments sent to the recording connection.

use super::{Batch, Message, messages::wire_id};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Def, BuffExtras, BuffMutation, BuffPrefix,
    HeroSpawnBody, Opcode, SoloStructure,
};
use halcyon_sim::{
    Kind, NativeItemStat, TICK_HZ, World,
    map_5v5::{OuterTurretPower, RiverBuff, RiverEffect},
};
use std::collections::BTreeSet;

const MAP: u32 = u32::MAX;
const FIRST_RIVER_CHECKER: u32 = 6532;
const SOLO_SEATS: u32 = 10;
const FIRST_CAPTURED_BOT: u32 = 1515;
const LAST_POWER_CONTROLLER: u32 = 6563;
const POWER_CONTROLLER_STRIDE: u32 = 4;
const FIRST_POWER_PAYLOAD: u32 = 10_834;
const OUTER_SLOT: u8 = 8;
const OUTER_COUNT: u8 = 6;

fn application(actor: u32, instance: u32, def: Def, seconds: f32, stacks: Option<u16>) -> Message {
    map_effect(
        actor,
        instance,
        def,
        seconds,
        stacks.map(|stacks| BuffExtras {
            stacks,
            words: [0; 4],
        }),
    )
}

fn map_effect(
    actor: u32,
    instance: u32,
    def: Def,
    seconds: f32,
    extras: Option<BuffExtras>,
) -> Message {
    let mut prefix = BuffPrefix::timed_self(actor, instance, def, seconds);
    prefix.source = MAP;
    BuffApplication {
        prefix,
        extras,
        suffix: &[],
    }
    .to_message()
    .expect("map effect")
}

/// #3448..3457. The reverse roster order is independent of the viewer.
pub(crate) fn append_checkers(world: &World, out: &mut Batch, declared: impl Fn(u32) -> bool) {
    if !world.is_solo_rise() {
        return;
    }
    for hero in world.entities.iter().filter(|h| h.kind == Kind::Hero).rev() {
        let target = u32::from(wire_id(hero.id));
        if declared(hero.id)
            && let Some(instance) = checker_instance(target)
        {
            out.push(application(
                target,
                instance,
                Def::RiverAuraChecker,
                -1.,
                None,
            ));
        }
    }
}

pub(crate) fn restore_hero_effects(world: &World, out: &mut Batch) {
    if !world.is_solo_rise() {
        return;
    }
    let declared: BTreeSet<_> = out
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| {
            HeroSpawnBody::read_summary_prefix(&m.body)
                .ok()
                .map(|s| s.actor)
        })
        .collect();
    append_checkers(world, out, |id| declared.contains(&u32::from(wire_id(id))));
    for target in declared {
        let Some(actor) = target.checked_sub(u32::from(wire_id(0))) else {
            continue;
        };
        if let Some(effect) = world.river_effect(actor) {
            append_river(out, actor, effect, None, world.tick, true);
        }
    }
}

pub(crate) fn append_river(
    out: &mut Batch,
    actor: u32,
    effect: RiverEffect,
    cancel: Option<u32>,
    tick: u64,
    snapshot: bool,
) {
    let target = u32::from(wire_id(actor));
    let remaining = effect.until.saturating_sub(tick);
    if remaining == 0 {
        return;
    }
    let seconds = remaining as f32 / TICK_HZ as f32;
    let message = match effect.buff {
        RiverBuff::CombatLockout => application(
            target,
            effect.instance,
            Def::RiverCombatLockout,
            seconds,
            snapshot.then_some(1),
        ),
        RiverBuff::Bonus(side) => map_effect(
            target,
            effect.instance,
            Def::RiverBonus,
            seconds,
            Some(BuffExtras {
                stacks: 1,
                words: [side.direction().to_bits(), 0, 0, 0],
            }),
        ),
    };
    out.push(message);
    // #8410..8414. Cancel the first bonus after applying the lockout
    // and before contact sight or HP changes.
    if let Some(instance) = cancel {
        out.push(
            BuffMutation {
                target,
                instance,
                change: BuffChange::Cancel,
                padding: &[],
            }
            .to_message()
            .expect("river cancellation"),
        );
    }
}

/// Shimmer Strike reuses the already delivered contact in its cast sequence.
/// Move any immediately adjacent shield delta (`HeroShields::append`) and map
/// lockout prefix with it. An unrelated earlier application, even on the same
/// actor, belongs to a different contact.
pub(crate) fn contact_start(out: &[Message], impact: usize, target: u32) -> usize {
    let actor = u32::from(wire_id(target));
    let mut start = impact;
    while let Some(last) = start.checked_sub(1) {
        if halcyon_protocol::ResourceChange::read(&out[last]).is_some_and(|change| {
            change.actor == actor
                && matches!(
                    change.resource(),
                    halcyon_protocol::ActorResource::Barrier
                        | halcyon_protocol::ActorResource::FortifiedHealth
                )
        }) {
            start = last;
            continue;
        }
        let preceding = if out[last]
            .buff_mutation()
            .is_some_and(|m| m.target == actor && matches!(m.change, BuffChange::Cancel))
        {
            let Some(index) = last.checked_sub(1) else {
                break;
            };
            index
        } else {
            last
        };
        if out[preceding].is(Opcode::ApplyBuffCompact)
            && let Ok(halcyon_protocol::Fields::BuffApplication(app)) = out[preceding].fields()
            && app.prefix.target == actor
            && lockout(app.prefix)
            && app.prefix.duration() == RiverBuff::LOCKOUT_TICKS as f32 / TICK_HZ as f32
        {
            start = preceding;
            continue;
        }
        break;
    }
    start
}

fn outer_index(actor: u32) -> Option<u32> {
    let slot = SoloStructure::at_actor(actor)?
        .slot()
        .checked_sub(OUTER_SLOT)?;
    (slot < OUTER_COUNT).then_some(u32::from(slot))
}

fn power_instance(lane: u32, stack: u16) -> u32 {
    FIRST_POWER_PAYLOAD + u32::from(stack - 1) * u32::from(OUTER_COUNT) + lane
}

pub(super) fn append_power(world: &World, actor: u32, out: &mut Batch) {
    if !world.is_solo_rise() {
        return;
    }
    let Some(lane) = outer_index(actor) else {
        return;
    };
    let Some(index) = world.entities.gameplay_index(actor - u32::from(wire_id(0))) else {
        return;
    };
    if world.entities.hp(index) <= 0. {
        return;
    }
    append_power_at(actor, lane, world.tick, out);
}

fn append_power_at(actor: u32, lane: u32, tick: u64, out: &mut Batch) {
    // #3458..3481. The instance immediately after each outer reduction
    // is the growth controller. Interior towers only receive reduction.
    if tick < OuterTurretPower::DURATION {
        let remaining = (OuterTurretPower::DURATION - tick) as f32 / TICK_HZ as f32;
        out.push(application(
            actor,
            LAST_POWER_CONTROLLER - POWER_CONTROLLER_STRIDE * lane,
            Def::TurretGainPowerOverTime5v5,
            remaining,
            None,
        ));
    }
    let stacks = OuterTurretPower::stacks(tick);
    if stacks > 0 {
        out.push(application(
            actor,
            power_instance(lane, 1),
            Def::TurretGainPowerPayload5v5,
            -1.,
            Some(stacks),
        ));
    }
}

/// #17183..17194 and #39049..39060. Each +10 WP delta has its own
/// compact 203, even though the checkpoint keeps the original handle.
pub(crate) fn power_increment(
    world: &World,
    actor: u32,
    stat: NativeItemStat,
    delta: f32,
) -> Option<Message> {
    if !world.is_solo_rise()
        || stat != NativeItemStat::WeaponPower
        || delta != OuterTurretPower::INCREASE
        || !OuterTurretPower::advances(world.tick)
    {
        return None;
    }
    let lane = outer_index(actor)?;
    Some(application(
        actor,
        power_instance(lane, OuterTurretPower::stacks(world.tick)),
        Def::TurretGainPowerPayload5v5,
        -1.,
        None,
    ))
}

pub(crate) fn is_checker(p: BuffPrefix) -> bool {
    p.source == MAP
        && p.definition == Def::RiverAuraChecker.as_raw()
        && p.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && checker_instance(p.target) == Some(p.instance)
}

fn checker_instance(target: u32) -> Option<u32> {
    // c65272bb retains seat zero at 1500, then uses 1515..1523 for
    // bots. The hosted roster uses consecutive identifiers.
    let seat = if target >= FIRST_CAPTURED_BOT {
        target - FIRST_CAPTURED_BOT + 1
    } else {
        target.checked_sub(u32::from(wire_id(1)))?
    };
    (seat < SOLO_SEATS).then(|| FIRST_RIVER_CHECKER + SOLO_SEATS - 1 - seat)
}

fn lockout(p: BuffPrefix) -> bool {
    p.source == MAP
        && p.definition == Def::RiverCombatLockout.as_raw()
        && checker_instance(p.target).is_some()
        && p.duration() > 0.
        && p.duration() <= RiverBuff::LOCKOUT_TICKS as f32 / TICK_HZ as f32
}

pub(crate) fn survives_death(p: BuffPrefix) -> bool {
    // #14430 -> #15895 and #25091 -> #26898. An existing incoming-hit
    // lock continues to count down during its owner's respawn timer.
    is_checker(p) || lockout(p)
}

pub(crate) fn power_payload(p: BuffPrefix) -> bool {
    p.source == MAP
        && p.definition == Def::TurretGainPowerPayload5v5.as_raw()
        && p.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && p.instance > 0
        && outer_index(p.target).is_some()
}

pub(super) fn power_controller(p: BuffPrefix) -> bool {
    p.source == MAP
        && p.definition == Def::TurretGainPowerOverTime5v5.as_raw()
        && outer_index(p.target).is_some_and(|lane| {
            p.instance == LAST_POWER_CONTROLLER - POWER_CONTROLLER_STRIDE * lane
        })
        && p.duration() > 0.
        && p.duration() <= OuterTurretPower::DURATION as f32 / TICK_HZ as f32
}

pub(crate) fn recordable(app: BuffApplication<'_>) -> bool {
    let p = app.prefix;
    if p.source != MAP
        || p.instance == 0
        || !matches!(
            (app.extras, app.suffix),
            (None, [] | [0, 0, 0, 0, 0, 0]) | (Some(_), [] | [0, 0, 0, 0])
        )
    {
        return false;
    }
    let max = if p.definition == Def::RiverBonus.as_raw() {
        return checker_instance(p.target).is_some()
            && p.duration() > 0.
            && p.duration() <= RiverBuff::BONUS_TICKS as f32 / TICK_HZ as f32
            && app.extras.is_some_and(|e| {
                e.stacks == 1 && f32::from_bits(e.words[0]).abs() == 1. && e.words[1..] == [0; 3]
            });
    } else if power_payload(p) {
        OuterTurretPower::stacks(OuterTurretPower::DURATION)
    } else if is_checker(p) || lockout(p) || power_controller(p) {
        1
    } else {
        return false;
    };
    app.extras
        .is_none_or(|e| (1..=max).contains(&e.stacks) && e.words == [0; 4])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::{messages, structure_effects};
    use halcyon_protocol::Fields;

    fn rise(solo: bool) -> World {
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world
            .use_sovereigns_rise_5v5(Some(halcyon_data::GameData::builtin()))
            .unwrap();
        if solo {
            world.configure_solo_rise_owner(0);
        }
        world
    }

    fn effect(m: &Message) -> BuffApplication<'_> {
        let Fields::BuffApplication(e) = m.fields().unwrap() else {
            panic!("expected map effect");
        };
        e
    }

    #[tokio::test]
    async fn delayed_spell_from_dead_caster_keeps_a_declared_solo_hero_in_fog() {
        use halcyon_protocol::ImpactBody;
        use halcyon_sim::{
            CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event, ImpactEffect,
            ProjectileId,
        };
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.tick();
        let source = room.world.entities[1].id;
        let target = room.world.entities[5].id;
        let tower = 2012 - u32::from(wire_id(0));
        room.world.entities.set_hp(1, 0.);
        room.world.tick += 1;
        assert!(room.scene_views[0].knows(source));
        for id in [target, tower] {
            let i = room.world.entities.gameplay_index(id).unwrap();
            assert!(room.scene_views[0].knows(id));
            assert!(!room.world.visible_index(0, i));
        }
        let hit = |victim, basic: bool| {
            Event::Combat(CombatEvent::Damage {
                source,
                target: victim,
                projectile: basic.then_some(ProjectileId::Hero(7)),
                effect: ImpactEffect::Standard,
                amount: 85.,
                hp: 400.,
                presentation: Some(DamagePresentation {
                    origin: if basic {
                        DamageOrigin::BasicAttack
                    } else {
                        DamageOrigin::Ability
                    },
                    school: if basic {
                        DamageSchool::Weapon
                    } else {
                        DamageSchool::Crystal
                    },
                    source_kind: Some(Kind::Hero),
                    basic_projectile_release_tick: basic.then_some(1),
                    critical: false,
                    unclamped_hp_damage: 85.,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
            })
        };
        // A hidden structure and a projectile with no witnessed launch
        // cannot use the posthumous hero spell delivery path.
        let frames = room.build_replication_frames(
            &[hit(target, false), hit(tower, false), hit(target, true)],
            &Default::default(),
            &[Vec::new(), Vec::new()],
            &[],
            &[],
        );
        assert!(!room.visible[0].contains(&target));
        let contacts: Vec<_> = frames[0]
            .phase4_impacts_health
            .iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .map(|m| ImpactBody::read_body(&m.body).unwrap())
            .collect();
        assert_eq!(contacts.len(), 1);
        let impact = &contacts[0];
        assert_eq!(
            (impact.source, impact.target, impact.operand),
            (1501, 1505, -85.)
        );
    }

    #[test]
    fn c65272bb_signed_river_pulses_and_incoming_hit_cancel_match_original_bodies() {
        use halcyon_sim::map_5v5::RiverSide;
        let mut batch = Vec::new();
        let north = RiverEffect {
            instance: 8642,
            buff: RiverBuff::Bonus(RiverSide::North),
            until: 10,
        };
        let south = RiverEffect {
            instance: 8823,
            buff: RiverBuff::Bonus(RiverSide::South),
            until: 10,
        };
        // Original bot wire IDs 1522 and 1518 map to indices 23 and 19.
        append_river(&mut batch, 23, north, None, 0, false);
        append_river(&mut batch, 19, south, None, 0, false);
        let hit = RiverEffect {
            instance: 8742,
            buff: RiverBuff::CombatLockout,
            until: 107,
        };
        append_river(&mut batch, 23, hit, Some(north.instance), 7, false);
        assert_eq!(batch.len(), 4);
        assert_eq!(
            batch[0].body,
            [
                0, 0, 5, 242, 255, 255, 255, 255, 56, 0, 0, 0, 33, 194, 0, 188, 0, 1, 63, 128, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(
            batch[1].body,
            [
                0, 0, 5, 238, 255, 255, 255, 255, 56, 0, 0, 0, 34, 119, 0, 188, 0, 1, 191, 128, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(
            batch[2].body,
            [
                0, 0, 5, 242, 255, 255, 255, 255, 69, 0, 0, 0, 34, 38, 0, 187
            ]
        );
        assert_eq!(batch[3].body, [0, 0, 5, 242, 0, 0, 33, 194]);
        assert!(batch[3].is(Opcode::CancelBuff));
        assert_eq!(contact_start(&batch, 4, 23), 2);
        assert_eq!(contact_start(&batch, 3, 23), 2);
        assert_eq!(contact_start(&batch, 4, 19), 4);
        assert_eq!(contact_start(&batch, 2, 23), 2);
        assert_eq!(contact_start(&batch, 0, 23), 0);
        batch.push(
            halcyon_protocol::ResourceChange {
                actor: u32::from(wire_id(23)),
                value: 230.0,
                index: halcyon_protocol::ActorResource::Barrier.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message(),
        );
        assert_eq!(contact_start(&batch, 5, 23), 2);
        assert_eq!(contact_start(&batch, 5, 19), 5);
        for m in &batch[..3] {
            assert!(recordable(effect(m)));
        }
        let mut bad = effect(&batch[0]);
        bad.extras.as_mut().unwrap().words[0] = 0;
        assert!(!recordable(bad));
        let mut bad = effect(&batch[2]);
        bad.prefix.set_duration(5.25);
        assert!(!recordable(bad));
        batch.clear();
        append_river(&mut batch, 23, hit, None, 87, true);
        assert_eq!(effect(&batch[0]).prefix.duration(), 1.);
        assert_eq!(
            effect(&batch[0]).extras,
            Some(BuffExtras {
                stacks: 1,
                words: [0; 4]
            })
        );
        append_river(&mut batch, 23, hit, None, 107, true);
        assert_eq!(batch.len(), 1);
    }

    #[test]
    fn c65272bb_map_controllers_keep_lane_order_and_reject_wrong_sources() {
        let mut world = rise(true);
        let mut out = Vec::new();
        append_checkers(&world, &mut out, |id| id == 1);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].body,
            [
                0, 0, 5, 220, 255, 255, 255, 255, 188, 0, 0, 0, 25, 141, 0, 186
            ]
        );
        assert!(recordable(effect(&out[0])));
        let mut bot = effect(&out[0]);
        bot.prefix.target = 1522;
        assert!(!recordable(bot));
        bot.prefix.instance = 6533;
        assert!(recordable(bot));
        assert_eq!(checker_instance(1508), Some(6533));
        for invalid in [0, 1499, 1510, 1514, 1524, MAP] {
            assert_eq!(checker_instance(invalid), None);
        }
        let mut structures: Vec<_> = (0..36)
            .filter_map(SoloStructure::at_slot)
            .map(|s| s.message(s.actor()))
            .collect();
        let count = structures.len();
        structure_effects::append_turret_effects(&mut structures, &world);
        let rows = &structures[count..];
        assert_eq!(rows.len(), 24);
        assert_eq!(
            rows[1].body,
            [
                0, 0, 7, 221, 255, 255, 255, 255, 95, 128, 0, 0, 25, 143, 0, 202
            ]
        );
        for (i, row) in rows.iter().enumerate() {
            let mut app = effect(row);
            assert_eq!(app.prefix.instance, 6542 + i as u32);
            if i % 4 == 1 {
                assert_eq!(app.prefix.definition, 202);
                assert!(recordable(app));
                app.prefix.source = app.prefix.target;
                assert!(!recordable(app));
                app.prefix.source = MAP;
                app.prefix.set_duration(481.);
                assert!(!recordable(app));
            } else {
                assert_eq!(app.prefix.definition, 200);
                assert!(structure_effects::recordable(row));
            }
        }
        let idx = world.entities.gameplay_index(509).unwrap();
        world.entities.set_hp(idx, 0.);
        out.clear();
        append_power(&world, 2008, &mut out);
        append_power(&world, 2046, &mut out);
        let other = rise(false);
        append_checkers(&other, &mut out, |_| true);
        append_power(&other, 2008, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn c65272bb_outer_increments_and_late_declarations_have_independent_wire_forms() {
        let mut world = rise(true);
        let stat = NativeItemStat::WeaponPower;
        assert!(power_increment(&world, 2008, stat, 10.).is_none());
        world.tick = 60 * TICK_HZ;
        let first = power_increment(&world, 2008, stat, 10.).unwrap();
        assert_eq!(
            first.body,
            [
                0, 0, 7, 216, 255, 255, 255, 255, 188, 0, 0, 0, 42, 82, 0, 203
            ]
        );
        assert!(recordable(effect(&first)));
        assert_eq!(
            messages::modifier(2008, stat, 10.).body,
            [
                0, 0, 7, 216, 255, 255, 255, 255, 65, 32, 0, 0, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert!(power_increment(&world, 2046, stat, 10.).is_none());
        assert!(power_increment(&world, 2008, NativeItemStat::CrystalPower, 10.).is_none());
        world.tick = 120 * TICK_HZ;
        let second = power_increment(&world, 2008, stat, 10.).unwrap();
        assert_ne!(
            effect(&first).prefix.instance,
            effect(&second).prefix.instance
        );
        let mut out = Vec::new();
        append_power_at(2008, 0, 125 * TICK_HZ, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(effect(&out[0]).prefix.duration(), 355.);
        assert_eq!(
            out[1].body,
            [
                0, 0, 7, 216, 255, 255, 255, 255, 188, 0, 0, 0, 42, 82, 0, 203, 0, 2, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let mut payload = effect(&out[1]);
        assert!(recordable(payload));
        payload.extras.as_mut().unwrap().stacks = 9;
        assert!(!recordable(payload));
        out.clear();
        append_power_at(2008, 0, 480 * TICK_HZ, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(effect(&out[0]).extras.unwrap().stacks, 8);
    }
}
