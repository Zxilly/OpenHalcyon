//! Per-view ARAL debuffs. A refresh carries a new effect instance, while
//! the two recovery modifiers are shared by all sources on that victim.
use super::bonesaw;
use crate::replication::{Batch, messages::wire_id, slots::tower_aggro::View};
use crate::{Message, Opcode};
use halcyon_protocol::{AttributeChange, BuffApplication, BuffDefinition, BuffPrefix, Fields};
use halcyon_sim::{ActiveSimBuff, DefensiveItem, Event, ItemEvent, TICK_HZ, World};

pub(super) fn effect(
    source: u32,
    target: u32,
    instance: u32,
    definition: BuffDefinition,
    seconds: f32,
) -> Option<Message> {
    let mut prefix = BuffPrefix::timed_self(
        u32::from(wire_id(target)),
        instance.checked_add(u32::from(wire_id(0)))?,
        definition,
        seconds,
    );
    prefix.source = u32::from(wire_id(source));
    BuffApplication {
        prefix,
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .ok()
}

/// The 29 ally barriers in ARAL 00 each have a lockout declaration.
/// Only 19 also grant movement speed. A blocked trigger leaves the
/// previous lockout deadline intact.
pub(crate) fn append_capacitor(world: &World, source: u32, target: u32, out: &mut Batch) {
    let Some(trigger) = world.capacitor_barrier(source, target) else {
        return;
    };
    plate_effects(
        source,
        target,
        trigger.instance,
        trigger.lockout_ticks,
        trigger.speed_ticks,
        out,
    );
}

fn plate_effects(
    source: u32,
    target: u32,
    instance: u32,
    lockout: u64,
    speed: Option<u64>,
    out: &mut Batch,
) {
    out.extend(effect(
        source,
        target,
        instance,
        BuffDefinition::ItemCapacitorPlateLockout,
        lockout as f32 / TICK_HZ as f32,
    ));
    if let Some(duration) = speed {
        out.extend(effect(
            source,
            target,
            instance + 1,
            BuffDefinition::ItemCapacitorPlateSpeedBoost,
            duration as f32 / TICK_HZ as f32,
        ));
    }
}

pub(crate) fn event(event: &Event) -> Option<&ItemEvent> {
    match event {
        Event::Item(
            item @ (ItemEvent::BonesawApplied { .. }
            | ItemEvent::BonesawExpired { .. }
            | ItemEvent::AtlasApplied { .. }
            | ItemEvent::AtlasExpired { .. }
            | ItemEvent::DefenseTriggered { .. }
            | ItemEvent::ClockworkTriggered { .. }
            | ItemEvent::AttackItem { .. }
            | ItemEvent::EquipmentSlow { .. }
            | ItemEvent::MortalWoundApplied { .. }
            | ItemEvent::MortalWoundExpired { .. }),
        ) => Some(item),
        _ => None,
    }
}

// All nine hero deaths with active shred and all eight with a wound
// restore stats before self-reveal, the timer and the counters. ARAL 08
// #40463 has three 0445 cancellations between 0430 and 041C/7.
pub(super) fn death_reveal(out: &[Message], target: u32) -> Option<usize> {
    let actor = u32::from(wire_id(target));
    let death = out.iter().rposition(|m| {
        m.is(Opcode::ActorDeath)
            && matches!(m.fields(), Ok(Fields::ActorDeath { victim, .. }) if victim == actor)
    })?;
    out.iter().enumerate().skip(death + 1).find_map(|(at, m)| {
        (m.is(Opcode::ApplyBuffCompact)
            && matches!(m.fields(), Ok(Fields::BuffApplication(buff))
                if buff.prefix.target == actor && buff.prefix.source == actor
                    && buff.prefix.definition == BuffDefinition::Revealed.as_raw()))
        .then_some(at)
    })
}

fn recovery(target: u32, amount: f32) -> [Message; 2] {
    // These change together in all 28 windows, so the individual heal
    // and barrier selector assignments cannot yet be distinguished.
    const RECOVERY_LAYERS: [(u8, u8); 2] = [(35, 2), (33, 1)];
    paired(target, RECOVERY_LAYERS, [amount; 2])
}

fn atlas(target: u32, values: [f32; 2]) -> [Message; 2] {
    const ATTACK_SPEED_AMPLIFIER: (u8, u8) = (15, 2);
    const WEAPON_DAMAGE: (u8, u8) = (13, 1);
    paired(target, [ATTACK_SPEED_AMPLIFIER, WEAPON_DAMAGE], values)
}

fn paired(target: u32, stats: [(u8, u8); 2], values: [f32; 2]) -> [Message; 2] {
    std::array::from_fn(|i| {
        let (index, layer) = stats[i];
        AttributeChange {
            actor: u32::from(wire_id(target)),
            source: u32::MAX,
            value: values[i],
            index,
            layer,
            set_mode: 0,
        }
        .message()
    })
}

const WOUND_PENALTY: f32 = 0.33;

fn apply(
    view: &mut View,
    visible: impl Fn(u32) -> bool,
    buff: ActiveSimBuff,
    spellfire: Option<u32>,
    penalized: bool,
    out: &mut Batch,
) {
    let target = buff.target;
    if ![buff.source, target]
        .into_iter()
        .all(|a| view.knows(a) && visible(a) && wire_id(a) != u16::MAX)
    {
        return;
    }
    let timed = |instance, definition| {
        effect(
            buff.source,
            target,
            instance,
            definition,
            buff.remaining_seconds,
        )
    };
    let Some(wound) = timed(buff.instance, BuffDefinition::MortalWound) else {
        return;
    };
    if let Some(burn) = spellfire.and_then(|id| timed(id, BuffDefinition::ItemSpellfireDamage)) {
        out.push(burn);
    }
    out.push(wound);
    if penalized && view.aral_wounds.insert(target) {
        out.extend(recovery(target, -WOUND_PENALTY));
    }
}

pub(crate) fn append(
    view: &mut View,
    visible: impl Fn(u32) -> bool,
    item: &ItemEvent,
    out: &mut Batch,
) {
    match *item {
        ItemEvent::AttackItem { change, camera } => {
            super::attack_items::append(view, visible, change, camera.is_some(), out);
        }
        ItemEvent::ClockworkTriggered {
            actor,
            instance,
            cooldown_ticks,
            reductions,
        } => {
            use halcyon_protocol::{CooldownMode, ModifyCooldownBody};
            if !view.knows(actor)
                || !visible(actor)
                || view.aral_clockwork.get(&actor) == Some(&instance)
            {
                return;
            }
            view.aral_clockwork.insert(actor, instance);
            out.push(
                ModifyCooldownBody::from_mode(
                    u32::from(wire_id(actor)),
                    halcyon_data::fnv1a_32_const("Clockwork"),
                    cooldown_ticks as f32 / TICK_HZ as f32,
                    CooldownMode::Set,
                )
                .encode_padded(),
            );
            if let Some(cuts) = reductions {
                if let Some(hero) = view.mirror.get(actor).and_then(|m| m.hero.as_ref()) {
                    crate::abilities::cooldowns::clockwork_adjustments(
                        actor,
                        hero.template,
                        cuts,
                        out,
                    );
                }
                out.extend(effect(
                    actor,
                    actor,
                    instance,
                    BuffDefinition::ItemClockworkShowPfx,
                    0.1,
                ));
            }
        }
        ItemEvent::DefenseTriggered {
            actor,
            item,
            instance,
            cooldown_ticks,
            duration_ticks,
        } => {
            use halcyon_data::fnv1a_32_const;
            use halcyon_protocol::{CooldownMode, ModifyCooldownBody};

            if !view.knows(actor)
                || !visible(actor)
                || view.aral_defenses.get(&(actor, item)) == Some(&instance)
            {
                return;
            }
            let (key, definition) = match item {
                DefensiveItem::SeraphicShell => (
                    fnv1a_32_const("SeraphicShell"),
                    BuffDefinition::ItemSeraphicShellIsActive,
                ),
                DefensiveItem::Pulseweave => (
                    fnv1a_32_const("Pulseweave"),
                    BuffDefinition::ItemPulseweaveActive,
                ),
            };
            view.aral_defenses.insert((actor, item), instance);
            out.push(
                ModifyCooldownBody::from_mode(
                    u32::from(wire_id(actor)),
                    key,
                    cooldown_ticks as f32 / TICK_HZ as f32,
                    CooldownMode::Set,
                )
                .encode_padded(),
            );
            if duration_ticks != 0 {
                out.extend(effect(
                    actor,
                    actor,
                    instance,
                    definition,
                    duration_ticks as f32 / TICK_HZ as f32,
                ));
            }
        }
        ItemEvent::EquipmentSlow {
            source,
            target,
            item,
            instance,
            duration_ticks,
        } => {
            let key = (source, target, item);
            if ![source, target]
                .into_iter()
                .all(|id| view.knows(id) && visible(id))
                || view.aral_slows.get(&key) == Some(&instance)
            {
                return;
            }
            let definition = match item {
                halcyon_sim::ItemSlow::Frostburn => BuffDefinition::ItemFrostburnSlow,
                halcyon_sim::ItemSlow::Pulseweave => BuffDefinition::ItemPulseweaveSlow,
            };
            view.aral_slows.insert(key, instance);
            out.extend(effect(
                source,
                target,
                instance,
                definition,
                duration_ticks as f32 / TICK_HZ as f32,
            ));
        }
        ItemEvent::AtlasApplied {
            source,
            target,
            instance,
            duration_ticks,
            speed,
            weapon,
        } => {
            if ![source, target]
                .into_iter()
                .all(|id| view.knows(id) && visible(id))
            {
                return;
            }
            out.extend(effect(
                source,
                target,
                instance,
                BuffDefinition::ItemAtlasPauldronSlow,
                duration_ticks as f32 / TICK_HZ as f32,
            ));
            if view.aral_atlas.insert(target, [speed, weapon]).is_none() {
                out.extend(atlas(target, [-speed, -weapon]));
            }
        }
        ItemEvent::AtlasExpired { target } => {
            let Some(&values) = view.aral_atlas.get(&target) else {
                return;
            };
            if view.knows(target) {
                if let Some(at) = death_reveal(out, target) {
                    out.splice(at..at, atlas(target, values));
                } else if visible(target) {
                    out.extend(atlas(target, values));
                } else {
                    return;
                }
            }
            view.aral_atlas.remove(&target);
        }
        ItemEvent::MortalWoundApplied {
            buff,
            spellfire,
            penalized,
        } => {
            apply(view, visible, buff, spellfire, penalized, out);
        }
        ItemEvent::MortalWoundExpired { target } => {
            if !view.aral_wounds.contains(&target) {
                return;
            }
            if view.knows(target) {
                if let Some(at) = death_reveal(out, target) {
                    out.splice(at..at, recovery(target, WOUND_PENALTY));
                } else if visible(target) {
                    out.extend(recovery(target, WOUND_PENALTY));
                } else {
                    // A known actor can leave vision before natural expiry.
                    // Defer its reversal until this view sees the actor again.
                    return;
                }
            }
            view.aral_wounds.remove(&target);
        }
        _ => bonesaw::append(view, visible, item, out),
    }
}

/// Restore active effects and any remaining cooldowns on first sight or
/// rejoin. A hidden expiry never names a caster outside this scene.
pub(crate) fn sync(world: &World, view: &mut View, visible: impl Fn(u32) -> bool, out: &mut Batch) {
    for target in 1..=super::SEATS as u32 {
        if !view.knows(target) || !visible(target) {
            continue;
        }
        super::attack_items::sync(world, view, target, out);
        for item in world
            .aral_defenses(target)
            .chain(world.aral_clockwork(target))
            .chain(world.aral_item_slows(target))
        {
            append(view, &visible, &item, out);
        }
        match (
            world.aral_atlas(target),
            view.aral_atlas.contains_key(&target),
        ) {
            (Some(item), false) => append(view, &visible, &item, out),
            (None, true) => append(view, &visible, &ItemEvent::AtlasExpired { target }, out),
            _ => {}
        }
    }
    for buff in world.aral_mortal_wounds() {
        if !view.aral_wounds.contains(&buff.target) {
            apply(view, &visible, buff, None, true, out);
        }
    }
    view.aral_wounds.retain(|&target| {
        if !visible(target)
            || world
                .aral_mortal_wounds()
                .any(|active| active.target == target)
        {
            return true;
        }
        out.extend(recovery(target, WOUND_PENALTY));
        false
    });
}

#[cfg(test)]
pub(crate) fn observer_batch(
    view: &mut View,
    common: &[Message],
    effects: &[(usize, &ItemEvent)],
) -> Batch {
    crate::abilities::hero_wire::contacts::interleave(common, effects, |event, out| {
        append(view, |_| true, event, out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::fixtures::indexed;
    use halcyon_protocol::HeroSpawnBody;
    use halcyon_sim::SimBuffKind;
    use std::collections::BTreeSet;

    fn view(actors: impl IntoIterator<Item = u32>) -> View {
        let mut result = View::default();
        for (offset, actor) in actors.into_iter().enumerate() {
            result
                .declarations(&[HeroSpawnBody::new(268, 0, actor, 1, 10 + offset as u8).encode()]);
        }
        result
    }

    #[test]
    fn archived_clockwork_keeps_signed_zero_and_restores_only_the_running_timer() {
        let sample: Batch = indexed(include_str!("fixtures/clockwork.tsv"))
            .map(|row| row.2)
            .collect();
        assert_eq!(sample.len(), 10);
        let offset = u32::from(wire_id(0));
        let actor = 1503 - offset;
        let spawn = HeroSpawnBody::new(395, 0, 1503, 1, 16).encode();
        let instance = 10871 - offset;
        let event = |reductions| ItemEvent::ClockworkTriggered {
            actor,
            instance,
            cooldown_ticks: 3 * TICK_HZ,
            reductions,
        };
        let mut view = View::default();
        let active = event(Some([0; 3]));
        let mut out = Batch::new();
        append(&mut view, |_| true, &active, &mut out);
        view.declarations(std::slice::from_ref(&spawn));
        append(&mut view, |_| false, &active, &mut out);
        assert!(out.is_empty());
        append(&mut view, |_| true, &active, &mut out);
        append(&mut view, |_| true, &event(None), &mut out);
        assert_eq!(out, sample[..8]);
        assert!(
            out.into_iter()
                .all(crate::transport::recording::is_recordable_message)
        );
        let mut reconnect = View::default();
        reconnect.declarations(&[spawn]);
        let mut out = Batch::new();
        for _ in 0..2 {
            append(&mut reconnect, |_| true, &event(None), &mut out);
        }
        assert_eq!(out, sample[..1]);
        for (msg, school) in sample[8..].iter().zip([0, 1]) {
            let impact = halcyon_protocol::ImpactBody::read_body(&msg.body).unwrap();
            assert_eq!(
                (impact.source, impact.target, impact.byte),
                (1503, 1502, school)
            );
        }
    }

    #[test]
    fn archived_item_slows_keep_source_on_heroes_minions_and_crystal() {
        let mut totals = [0; 2];
        for (_, _, m) in indexed(include_str!("fixtures/equipment_slows.tsv")) {
            let Fields::BuffApplication(a) = m.fields().unwrap() else {
                panic!()
            };
            let (item, duration_ticks) =
                match BuffDefinition::from_raw(a.prefix.definition).unwrap() {
                    BuffDefinition::ItemFrostburnSlow => {
                        totals[0] += 1;
                        (halcyon_sim::ItemSlow::Frostburn, 3 * TICK_HZ / 2)
                    }
                    BuffDefinition::ItemPulseweaveSlow => {
                        totals[1] += 1;
                        (halcyon_sim::ItemSlow::Pulseweave, 3 * TICK_HZ)
                    }
                    _ => panic!(),
                };
            let mut scene = view([a.prefix.source, a.prefix.target]);
            let source = a.prefix.source - u32::from(wire_id(0));
            let event = ItemEvent::EquipmentSlow {
                source,
                target: a.prefix.target - u32::from(wire_id(0)),
                item,
                instance: a.prefix.instance - u32::from(wire_id(0)),
                duration_ticks,
            };
            let mut batch = Batch::new();
            append(&mut scene, |actor| actor != source, &event, &mut batch);
            assert!(batch.is_empty());
            append(&mut scene, |_| true, &event, &mut batch);
            append(&mut scene, |_| true, &event, &mut batch);
            assert_eq!(batch, [m]);
            assert!(
                batch
                    .into_iter()
                    .all(crate::transport::recording::is_recordable_message)
            );
        }
        assert_eq!(totals, [34, 13]);
    }

    #[test]
    fn archived_defense_cooldowns_precede_the_effect_even_on_multi_hit_triggers() {
        let records: Vec<_> = indexed(include_str!("fixtures/defensive_items.tsv")).collect();
        assert_eq!(records.len(), 54);
        let mut totals = [0; 2];
        let mut scene = view(1500..=1505);
        for pair in records.as_chunks::<2>().0 {
            let Fields::BuffApplication(a) = pair[1].2.fields().unwrap() else {
                panic!()
            };
            let (item, seconds, duration) =
                match BuffDefinition::from_raw(a.prefix.definition).unwrap() {
                    BuffDefinition::ItemSeraphicShellIsActive => {
                        totals[0] += 1;
                        (DefensiveItem::SeraphicShell, 35, TICK_HZ / 2)
                    }
                    BuffDefinition::ItemPulseweaveActive => {
                        totals[1] += 1;
                        (DefensiveItem::Pulseweave, 45, 3 * TICK_HZ)
                    }
                    _ => panic!(),
                };
            let event = ItemEvent::DefenseTriggered {
                actor: a.prefix.target - u32::from(wire_id(0)),
                item,
                instance: a.prefix.instance - u32::from(wire_id(0)),
                duration_ticks: duration,
                cooldown_ticks: seconds * TICK_HZ,
            };
            let mut batch = Batch::new();
            append(&mut scene, |_| false, &event, &mut batch);
            assert!(batch.is_empty());
            append(&mut scene, |_| true, &event, &mut batch);
            append(&mut scene, |_| true, &event, &mut batch);
            assert_eq!(batch, [pair[0].2.clone(), pair[1].2.clone()]);
            assert!(
                batch
                    .into_iter()
                    .all(crate::transport::recording::is_recordable_message)
            );
        }
        assert_eq!(totals, [18, 9]);
    }

    #[test]
    fn archived_plate_effects_follow_the_ally_barrier_and_keep_the_same_source() {
        let rows: Vec<_> = indexed(include_str!("fixtures/capacitor.tsv")).collect();
        let mut counts = [0; 2];
        for group in rows.chunk_by(|_, next| !matches!(next.2.fields(), Ok(Fields::BuffApplication(app)) if app.prefix.definition == BuffDefinition::LanceReinforcedWallsBarrier.as_raw())) {
            let Fields::BuffApplication(barrier) = group[0].2.fields().unwrap() else { panic!() };
            let Fields::BuffApplication(lockout) = group[2].2.fields().unwrap() else { panic!() };
            let actor = halcyon_protocol::ResourceChange::read(&group[1].2).unwrap();
            assert_eq!((actor.actor, actor.index), (barrier.prefix.target, 4));
            let mut out = vec![];
            let speed = (group.len() == 4).then_some(3 * TICK_HZ);
            plate_effects(
                barrier.prefix.source - u32::from(wire_id(0)),
                barrier.prefix.target - u32::from(wire_id(0)),
                lockout.prefix.instance - u32::from(wire_id(0)),
                15 * TICK_HZ, speed, &mut out,
            );
            assert_eq!(out, group[2..].iter().map(|r| r.2.clone()).collect::<Vec<_>>());
            counts[0] += 1;
            counts[1] += usize::from(speed.is_some());
        }
        assert_eq!(counts, [29, 19]);
    }

    #[test]
    fn archived_wounds_share_one_pair_across_sources_and_restore_before_death_reveals() {
        let rows: Vec<_> = indexed(include_str!("fixtures/mortal_wounds.tsv")).collect();
        let mut counts = [0; 5];
        for group in rows.chunk_by(|a, b| a.0 == b.0) {
            let mut actors = BTreeSet::new();
            let mut effects = vec![];
            let mut common = vec![];
            for (i, (_, _, msg)) in group.iter().enumerate() {
                if msg.is(Opcode::ActorDeath) {
                    // The generic death sequence is already queued by the
                    // time the simulation expires its active debuffs.
                    common.push(msg.clone());
                    common.push(group[i + 3].2.clone());
                    counts[4] += 1;
                } else if let Ok(Fields::BuffApplication(app)) = msg.fields() {
                    let prefix = app.prefix;
                    if prefix.definition != BuffDefinition::MortalWound.as_raw() {
                        continue;
                    }
                    actors.extend([prefix.source, prefix.target]);
                    let penalized = !(2000..2012).contains(&prefix.target);
                    let buff = ActiveSimBuff {
                        instance: prefix.instance - u32::from(wire_id(0)),
                        source: prefix.source - u32::from(wire_id(0)),
                        target: prefix.target - u32::from(wire_id(0)),
                        kind: SimBuffKind::MortalWound,
                        remaining_seconds: prefix.duration(),
                        stacks: 1,
                    };
                    let spellfire = i.checked_sub(1).filter(|&k| matches!(
                        group[k].2.fields(), Ok(Fields::BuffApplication(burn))
                            if burn.prefix.definition == BuffDefinition::ItemSpellfireDamage.as_raw()
                    )).map(|_| buff.instance - 1);
                    effects.push((
                        common.len(),
                        ItemEvent::MortalWoundApplied {
                            buff,
                            spellfire,
                            penalized,
                        },
                    ));
                    counts[0] += 1;
                    counts[1] += usize::from(spellfire.is_some());
                    counts[2] += usize::from(!penalized);
                } else if let Some(change) = AttributeChange::read(msg)
                    && change.index == 35
                    && change.value > 0.
                {
                    effects.push((
                        common.len(),
                        ItemEvent::MortalWoundExpired {
                            target: change.actor - u32::from(wire_id(0)),
                        },
                    ));
                    counts[3] += 1;
                }
            }
            let mut seat = view(actors.iter().copied());
            let mut observer = view(actors);
            let mut live = vec![];
            let mut pos = 0;
            for (at, item) in effects {
                // Each call queues one impact or one expiry. A subsequent
                // life of the same victim cannot see the prior death batch.
                let mut tick = common[pos..at].to_vec();
                let observed = observer_batch(&mut observer, &tick, &[(tick.len(), &item)]);
                append(&mut seat, |_| true, &item, &mut tick);
                assert_eq!(tick, observed);
                live.extend(tick);
                pos = at;
            }
            assert_eq!(pos, common.len());
            assert_eq!(live.len(), group.len());
            for (actual, (game, index, expected)) in live.iter().zip(group) {
                assert_eq!(actual, expected, "{game} #{index}");
            }
            assert!(seat.aral_wounds.is_empty() && observer.aral_wounds.is_empty());
        }
        assert_eq!(counts, [55, 18, 14, 28, 15]);
    }

    #[test]
    fn hidden_wound_expiry_releases_once_and_slot_reuse_forgets_the_old_target() {
        let applied = ItemEvent::MortalWoundApplied {
            buff: ActiveSimBuff {
                source: 1,
                target: 2,
                instance: 101,
                kind: SimBuffKind::MortalWound,
                remaining_seconds: 3.,
                stacks: 1,
            },
            spellfire: Some(100),
            penalized: true,
        };
        let mut world = World::new(9, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let mut seat = view([1500, 1501]);
        let mut out = vec![];
        append(&mut seat, |id| id != 1, &applied, &mut out);
        assert!(out.is_empty());
        append(&mut seat, |_| true, &applied, &mut out);
        assert_eq!(out.len(), 4);
        out.clear();
        append(
            &mut seat,
            |_| false,
            &ItemEvent::MortalWoundExpired { target: 2 },
            &mut out,
        );
        sync(&world, &mut seat, |_| false, &mut out);
        assert!(out.is_empty());
        sync(&world, &mut seat, |_| true, &mut out);
        sync(&world, &mut seat, |_| true, &mut out);
        assert_eq!(out, recovery(2, 0.33));
        append(&mut seat, |_| true, &applied, &mut out);
        seat.declarations(&[HeroSpawnBody::new(268, 0, 1504, 1, 11).encode()]);
        assert!(seat.aral_wounds.is_empty());
    }
}
