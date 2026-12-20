//! First-hit item effects belong to the attacker. Their next hit can
//! land on another actor, structure, or a visible camera.
use crate::replication::{Batch, messages::wire_id, slots::tower_aggro::View};
use halcyon_protocol::{
    BuffChange, BuffDefinition, BuffMutation, CooldownMode, ImpactBody, ModifyCooldownBody, Opcode,
};
use halcyon_sim::{AttackItem, AttackItemChange, AttackItemState, Event, ItemEvent, World};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    armed: BTreeMap<(u32, AttackItem), u32>,
    cooldowns: BTreeMap<(u32, AttackItem), u32>,
}

impl State {
    pub(crate) fn forget(&mut self, actor: u32) {
        self.armed.retain(|&(id, _), _| actor != id);
        self.cooldowns.retain(|&(id, _), _| actor != id);
    }
}

fn cancel(actor: u32, instance: u32, out: &mut Batch) {
    let Some(instance) = instance.checked_add(u32::from(wire_id(0))) else {
        return;
    };
    out.extend(
        BuffMutation {
            target: u32::from(wire_id(actor)),
            instance,
            change: BuffChange::Cancel,
            padding: &[0; 6],
        }
        .to_message(),
    );
}

fn armed(change: AttackItemChange, out: &mut Batch) {
    let definition = match change.item {
        AttackItem::AlternatingCurrent => BuffDefinition::ItemAlternatingCurrent,
        AttackItem::PoisonedShiv => BuffDefinition::ItemPoisonedShivPayload,
        AttackItem::Aftershock => BuffDefinition::ItemAftershockAttackBuff,
        AttackItem::Stormcrown => return,
    };
    out.extend(super::item_debuffs::effect(
        change.actor,
        change.actor,
        change.instance,
        definition,
        -1.,
    ));
}

fn hit(item: AttackItem, actor: u32, target: u32, instance: u32, out: &mut Batch) {
    let (definition, duration) = match item {
        AttackItem::AlternatingCurrent => (BuffDefinition::ItemShowAltCurrentHitEffect, 0.5),
        AttackItem::Aftershock => (BuffDefinition::ItemShowAftershockHitEffect, 0.1),
        AttackItem::Stormcrown => (BuffDefinition::ItemStormguardBannerHitPfx, 0.1),
        AttackItem::PoisonedShiv => return,
    };
    out.extend(super::item_debuffs::effect(
        actor, target, instance, definition, duration,
    ));
}

pub(super) fn append(
    view: &mut View,
    visible: impl Fn(u32) -> bool,
    change: AttackItemChange,
    camera: bool,
    out: &mut Batch,
) {
    let AttackItemChange {
        actor,
        item,
        instance,
        state,
    } = change;
    if !view.knows(actor) || !visible(actor) {
        return;
    }
    let key = (actor, item);
    match state {
        AttackItemState::Cooldown { remaining_ticks } => {
            // ARAL 08 #33520, #33536. A remote witness sees the same
            // one-second set both before damage and after cancellation.
            let cooldown = match item {
                AttackItem::Aftershock => halcyon_data::fnv1a_32_const("Aftershock"),
                AttackItem::Stormcrown => halcyon_sim::STORMGUARD_COOLDOWN_KEY,
                _ => return,
            };
            view.aral_attack_items.cooldowns.insert(key, instance);
            out.push(
                ModifyCooldownBody::from_mode(
                    u32::from(wire_id(actor)),
                    cooldown,
                    remaining_ticks as f32 / halcyon_sim::TICK_HZ as f32,
                    CooldownMode::Set,
                )
                .encode_padded(),
            );
        }
        AttackItemState::Armed => {
            if let Some(previous) = view.aral_attack_items.armed.insert(key, instance) {
                if previous == instance {
                    return;
                }
                cancel(actor, previous, out);
            }
            // The camera transaction sends the marker before its own 041E.
            if !camera {
                armed(change, out);
            }
        }
        AttackItemState::Spent { target, hit_effect } => {
            if !camera
                && view.knows(target)
                && (visible(target)
                    || item == AttackItem::AlternatingCurrent
                        && view.mirror.can_emit_respawn(target))
                && let Some(marker) = hit_effect
            {
                hit(item, actor, target, marker, out);
            }
            if view.aral_attack_items.armed.get(&key) == Some(&instance) {
                view.aral_attack_items.armed.remove(&key);
                if !camera {
                    cancel(actor, instance, out);
                }
            }
        }
    }
}

pub(super) fn sync(world: &World, view: &mut View, actor: u32, out: &mut Batch) {
    let Some(i) = world.entities.gameplay_index(actor) else {
        return;
    };
    if world.entities.hp(i) <= 0. {
        // 00 #55167 and #87728 are followed by the owner's death.
        // Neither permanent grant has a corresponding cancellation.
        view.aral_attack_items.forget(actor);
        return;
    }
    let active = world.aral_attack_items(actor);
    for change in active.clone() {
        if matches!(change.state, AttackItemState::Cooldown { .. })
            && view.aral_attack_items.cooldowns.get(&(actor, change.item)) == Some(&change.instance)
        {
            continue;
        }
        append(view, |_| true, change, false, out);
    }
    view.aral_attack_items
        .armed
        .retain(|&(owner, item), &mut instance| {
            if owner != actor
                || active
                    .clone()
                    .any(|a| a.item == item && a.state == AttackItemState::Armed)
            {
                return true;
            }
            cancel(owner, instance, out);
            false
        });
}

/// ARAL 00 #43478..82 and #43528..35. A 961 or 963 can contain a
/// separate Alternating Current impact before its final weapon hit.
/// Keep the primary and its reveal around that whole contact. A
/// fallen primary still carries its charge transition without damage.
pub(crate) fn place_current_markers(out: &mut [crate::Message]) {
    use BuffDefinition as Def;
    let application = |msg: &crate::Message| {
        if matches!(
            msg.known_opcode(),
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended)
        ) && let Ok(halcyon_protocol::Fields::BuffApplication(buff)) = msg.fields()
        {
            Some(buff.prefix)
        } else {
            None
        }
    };
    for i in 0..out.len() {
        let Some(beam) = application(&out[i]) else {
            continue;
        };
        let Some(kind @ (Def::VaryaBeamDamage | Def::VaryaChainBeamPrimary)) =
            Def::from_raw(beam.definition)
        else {
            continue;
        };
        let (source, target) = (beam.source, beam.target);
        let owns = |m: &crate::Message, def: Def, actor: u32| {
            application(m).is_some_and(|b| {
                (b.source, b.target, b.definition) == (source, actor, def.as_raw())
            })
        };
        let vamp = |m: &crate::Message| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|hit| {
                    hit.target == source && hit.source == u32::MAX && hit.operand > 0.
                })
        };
        // A first-hit 297 is already in phase 4 when 961 is inserted
        // immediately before the weapon impact.
        if kind == Def::VaryaBeamDamage
            && i > 0
            && owns(&out[i - 1], Def::ItemAlternatingCurrent, source)
        {
            out.swap(i - 1, i);
            // ARAL 00 #68125..30. Any sentinel heal on that attack is
            // also inside the reveal/beam boundary.
            let reveal = i + 2;
            if out
                .get(reveal)
                .is_some_and(|m| owns(m, Def::RevealToBestowersTeamTrueSight, target))
            {
                let next = reveal
                    + 1
                    + usize::from(
                        out.get(reveal + 1)
                            .is_some_and(|m| owns(m, Def::VaryaBeamFx, target)),
                    );
                if out.get(next).is_some_and(vamp) {
                    out[reveal..=next].rotate_right(1);
                }
            }
            continue;
        }
        let mut reveal = None;
        let mut charge = None;
        for (at, msg) in out.iter().enumerate().skip(i + 1) {
            let Some(b) = application(msg).filter(|b| b.source == source) else {
                continue;
            };
            match Def::from_raw(b.definition) {
                Some(
                    Def::VaryaBeamDamage
                    | Def::VaryaChainBeamPrimary
                    | Def::VaryaChainBeamSecondary,
                ) => break,
                Some(Def::RevealToBestowersTeamTrueSight) if b.target == target => {
                    reveal = Some(at)
                }
                Some(Def::ItemAlternatingCurrent) if b.target == source => charge = Some(at),
                Some(Def::ItemShowAltCurrentHitEffect) if b.target == target => charge = Some(at),
                _ => continue,
            }
            if reveal.is_some() && charge.is_some() {
                break;
            }
        }
        let (Some(reveal), Some(mut tail)) = (reveal, charge) else {
            continue;
        };
        if reveal >= tail {
            continue;
        }
        if out.get(tail + 1).is_some_and(|m| {
            m.is(Opcode::CancelBuff)
                && m.buff_mutation()
                    .is_some_and(|mutation| mutation.target == source)
        }) {
            tail += 1;
        }
        if out.get(tail + 1).is_some_and(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|hit| {
                    (hit.source, hit.target, hit.word)
                        == (
                            source,
                            target,
                            crate::replication::messages::STANDARD_PRESENTATION,
                        )
                })
        }) {
            tail += 1;
            if out.get(tail + 1).is_some_and(vamp) {
                tail += 1;
            }
        }
        let beam_fx = out
            .get(reveal + 1)
            .is_some_and(|m| owns(m, Def::VaryaBeamFx, target));
        out[reveal..=tail].rotate_left(1 + usize::from(beam_fx));
    }
}

/// Camera-specific item effects use the child's own visibility filter.
/// Preserve its one-HP hit, including when that impact destroys it.
pub(crate) fn camera_effects(
    camera: u32,
    events: &[Event],
    known: impl Fn(u32) -> bool,
    out: &mut Batch,
) {
    for event in events {
        if let Event::Item(ItemEvent::WarTreadsCamera {
            source,
            device,
            instance,
            duration_ticks,
        }) = *event
            && device == camera
            && known(source)
        {
            // ARAL 04 #94359. No change to the camera's movement or HP.
            out.extend(super::item_debuffs::effect(
                source,
                device,
                instance,
                BuffDefinition::ItemWarTreadsSpeed,
                duration_ticks as f32 / halcyon_sim::TICK_HZ as f32,
            ));
        }
        let Event::Item(ItemEvent::AttackItem {
            change,
            camera: Some(device),
        }) = *event
        else {
            continue;
        };
        if device != camera || !known(change.actor) {
            continue;
        }
        let Some(at) = out.iter().position(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|b| {
                    b.target == u32::from(wire_id(camera))
                        && b.source == u32::from(wire_id(change.actor))
                })
        }) else {
            continue;
        };
        let mut effects = Batch::new();
        match change.state {
            AttackItemState::Armed => armed(change, &mut effects),
            AttackItemState::Spent {
                target,
                hit_effect: Some(instance),
            } if target == device => {
                hit(change.item, change.actor, target, instance, &mut effects);
                cancel(change.actor, change.instance, &mut effects);
            }
            _ => continue,
        }
        out.splice(at..at, effects);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::{fixtures::indexed, item_debuffs};
    use halcyon_protocol::{Fields, HeroSpawnBody};
    use halcyon_sim::{ActiveSimBuff, SimBuffKind};

    fn application(m: &crate::Message) -> halcyon_protocol::BuffPrefix {
        let Fields::BuffApplication(a) = m.fields().unwrap() else {
            panic!()
        };
        a.prefix
    }

    #[test]
    fn varya_basic_groups_the_charge_before_the_hit_and_keeps_the_beam_after_reveal() {
        let rows: Batch = indexed(include_str!("fixtures/alternating_basics.tsv"))
            .map(|r| r.2)
            .collect();
        let mut armed = rows[..5].to_vec();
        armed.swap(0, 1);
        place_current_markers(&mut armed);
        assert_eq!(armed, rows[..5]);
        let mut spent = rows[5..12].to_vec();
        spent[2..].rotate_right(2);
        place_current_markers(&mut spent);
        assert_eq!(spent, rows[5..12]);
        let mut vamp = rows[12..].to_vec();
        vamp.swap(0, 1);
        vamp[3..].rotate_left(1);
        place_current_markers(&mut vamp);
        assert_eq!(vamp, rows[12..]);
    }

    #[test]
    fn alternating_current_spends_on_a_fallen_primary_only_for_death_witnesses() {
        let contacts: Vec<_> = indexed(include_str!("fixtures/alternating_chain.tsv")).collect();
        let charges: Vec<_> = indexed(include_str!("fixtures/attack_items.tsv")).collect();
        let id = |wire| wire - u32::from(wire_id(0));
        let mut counts = [0; 4];
        let groups = contacts.chunk_by(|prev,_| {
            !matches!(prev.2.fields(), Ok(Fields::BuffApplication(a)) if a.prefix.definition == 63)
        });
        for group in groups {
            let fallen = group[0].2.is(Opcode::ActorDeath);
            let beam = &group[usize::from(fallen)];
            let first = application(&beam.2);
            assert_eq!(first.definition, 963);
            let last = group.last().unwrap();
            let reveal = application(&last.2);
            assert_eq!(
                (reveal.source, reveal.target, reveal.definition),
                (first.source, first.target, 63)
            );
            let hits: Vec<_> = group
                .iter()
                .filter(|r| r.2.is(Opcode::HealthImpact))
                .map(|r| ImpactBody::read_body(&r.2.body).unwrap().word)
                .collect();
            let pos = charges.iter().position(|(game, i, m)| *game==0 && beam.1 < *i && *i < last.1
                && matches!(m.fields(),Ok(Fields::BuffApplication(a)) if a.prefix.source==first.source && matches!(a.prefix.definition,297|298))).unwrap();
            let marker = application(&charges[pos].2);
            let spent = marker.definition == 298;
            let mut records: Vec<_> = group[usize::from(fallen)..]
                .iter()
                .chain(&charges[pos..=pos + usize::from(spent)])
                .collect();
            records.sort_by_key(|r| r.1);
            let expected: Batch = records.into_iter().map(|r| r.2.clone()).collect();
            let mut out = expected.clone();
            // The hero projector initially places 63 immediately after
            // the first 041E, or after 963 when the target has died.
            let reveal = out.pop().unwrap();
            out.insert(if fallen { 1 } else { 2 }, reveal);
            place_current_markers(&mut out);
            assert_eq!(out, expected, "#{}", beam.1);
            counts[2 * usize::from(fallen) + usize::from(spent)] += 1;
            if fallen {
                assert!(hits.is_empty());
            } else {
                assert_eq!(hits, if spent { vec![1, 1, 5] } else { vec![1, 5] });
                assert!(charges[pos].1 < group[group.len() - 2].1);
            }
            if !spent {
                continue;
            }
            let attack = id(first.source);
            let target = id(first.target);
            let armed = application(&charges[pos - 1].2);
            let grant = AttackItemChange {
                actor: attack,
                item: AttackItem::AlternatingCurrent,
                instance: id(armed.instance),
                state: AttackItemState::Armed,
            };
            let change = AttackItemChange {
                state: AttackItemState::Spent {
                    target,
                    hit_effect: Some(id(marker.instance)),
                },
                ..grant
            };
            let mut view = View::default();
            view.declarations(&[
                HeroSpawnBody::new(268, 0, first.source, 1, 16).encode(),
                HeroSpawnBody::new(268, 0, first.target, 1, 17).encode(),
            ]);
            append(&mut view, |_| true, grant, false, &mut vec![]);
            let mut hidden = Batch::new();
            append(
                &mut view,
                |actor| actor == attack,
                change,
                false,
                &mut hidden,
            );
            assert_eq!(hidden, std::slice::from_ref(&charges[pos + 1].2));
            append(&mut view, |_| true, grant, false, &mut vec![]);
            if fallen {
                view.declarations(std::slice::from_ref(&group[0].2));
            }
            let mut out = Batch::new();
            append(
                &mut view,
                |actor| !fallen || actor == attack,
                change,
                false,
                &mut out,
            );
            assert_eq!(
                out,
                [charges[pos].2.clone(), charges[pos + 1].2.clone()],
                "#{}",
                beam.1
            );
        }
        assert_eq!(counts, [9, 37, 1, 3]);
    }

    #[test]
    fn archived_stormcrown_sets_the_timer_before_each_attack_and_marks_after_true_damage() {
        let rows: Vec<_> = indexed(include_str!("fixtures/stormcrown.tsv")).collect();
        assert_eq!(rows.len(), 54);
        let id = |wire| wire - u32::from(wire_id(0));
        let groups = rows.chunk_by(|_, next| !next.2.is(Opcode::ModifyCooldown));
        let mut counts = [0; 2];
        for group in groups {
            let at = group.len() - 1 - usize::from(group.len() == 6);
            let effect = application(&group[at].2);
            let actor = id(effect.source);
            let target = id(effect.target);
            let instance = id(effect.instance);
            let mut view = View::default();
            view.declarations(&[
                HeroSpawnBody::new(268, 0, effect.source, 1, 16).encode(),
                HeroSpawnBody::new(268, 0, effect.target, 1, 17).encode(),
            ]);
            let timer = AttackItemChange {
                actor,
                instance,
                item: AttackItem::Stormcrown,
                state: AttackItemState::Cooldown {
                    remaining_ticks: 6 * halcyon_sim::TICK_HZ,
                },
            };
            let hit = AttackItemChange {
                state: AttackItemState::Spent {
                    target,
                    hit_effect: Some(instance),
                },
                ..timer
            };
            let mut out = Batch::new();
            append(&mut view, |_| true, timer, false, &mut out);
            append(&mut view, |_| true, hit, false, &mut out);
            assert_eq!(out, [group[0].2.clone(), group[at].2.clone()]);
            let bonus = ImpactBody::read_body(&group[2].2.body).unwrap();
            assert_eq!(
                (bonus.word, bonus.byte, bonus.operand.to_bits()),
                (1, 2, 0xc33b_7fcf)
            );
            counts[0] += 1;
            if group.len() == 6 {
                let heal = ImpactBody::read_body(&group[3].2.body).unwrap();
                assert_eq!((heal.target, heal.source), (effect.source, u32::MAX));
                assert!((heal.operand + bonus.operand * 0.15).abs() < 1e-4);
                counts[1] += 1;
            }
        }
        assert_eq!(counts, [10, 7]);
    }

    #[test]
    fn aftershock_has_two_witness_cooldown_sets_around_each_hit() {
        let rows: Vec<_> = indexed(include_str!("fixtures/aftershock.tsv")).collect();
        assert_eq!(rows.len(), 60);
        let id = |wire| wire - u32::from(wire_id(0));
        let mut n = [0; 3];
        let groups = rows.chunk_by(|_, next| {
            !matches!(next.2.fields(), Ok(Fields::BuffApplication(a))
                if a.prefix.definition == 272)
        });
        for group in groups {
            let mut view = View::default();
            let first = application(&group[0].2);
            let actor = id(first.source);
            let armed = AttackItemChange {
                actor,
                item: AttackItem::Aftershock,
                instance: id(first.instance),
                state: AttackItemState::Armed,
            };
            let mut out = Batch::new();
            append(&mut view, |_| true, armed, false, &mut out);
            assert!(out.is_empty());
            view.declarations(&[HeroSpawnBody::new(280, 0, first.source, 1, 16).encode()]);
            append(&mut view, |_| false, armed, false, &mut out);
            assert!(out.is_empty());
            append(&mut view, |_| true, armed, false, &mut out);
            append(&mut view, |_| true, armed, false, &mut out);
            n[0] += 1;
            if group.len() > 1 {
                n[1] += 1;
                let mark = application(&group[group.len() - 3].2);
                let target = id(mark.target);
                view.declarations(&[HeroSpawnBody::new(268, 0, mark.target, 1, 17).encode()]);
                let cooldown = AttackItemChange {
                    state: AttackItemState::Cooldown {
                        remaining_ticks: halcyon_sim::TICK_HZ,
                    },
                    ..armed
                };
                append(&mut view, |_| true, cooldown, false, &mut out);
                let weapon = ImpactBody::read_body(&group[2].2.body).unwrap();
                let bonus = ImpactBody::read_body(&group[3].2.body).unwrap();
                assert_eq!((weapon.source, weapon.target), (first.source, mark.target));
                assert_eq!(
                    (bonus.source, bonus.target, bonus.word),
                    (first.source, mark.target, 1)
                );
                if group.len() == 8 {
                    let heal = ImpactBody::read_body(&group[4].2.body).unwrap();
                    assert_eq!((heal.source, heal.target), (u32::MAX, first.source));
                    if mark.target == 1505 {
                        assert_eq!(heal.operand, -bonus.operand * 0.25);
                    }
                    n[2] += 1;
                }
                let spent = AttackItemChange {
                    state: AttackItemState::Spent {
                        target,
                        hit_effect: Some(id(mark.instance)),
                    },
                    ..armed
                };
                append(&mut view, |_| true, spent, false, &mut out);
                append(&mut view, |_| true, cooldown, false, &mut out);
                assert!(view.aral_attack_items.armed.is_empty());
            }
            // The impact encoder is exercised independently in messages.rs.
            let expected: Batch = group
                .iter()
                .filter(|row| !row.2.is(Opcode::HealthImpact))
                .map(|row| row.2.clone())
                .collect();
            assert_eq!(out, expected, "{} #{}", group[0].0, group[0].1);
            assert!(
                out.into_iter()
                    .all(crate::transport::recording::is_recordable_message)
            );
        }
        assert_eq!(n, [9, 8, 3]);
    }

    #[test]
    fn aral_war_treads_marks_known_cameras_without_moving_them() {
        let (_, _, original) = indexed(include_str!("fixtures/team_items.tsv"))
            .find(|(game, index, _)| (*game, *index) == (4, 94359))
            .unwrap();
        let first = application(&original);
        let device = first.target - u32::from(wire_id(0));
        let source = first.source - u32::from(wire_id(0));
        let events = [Event::Item(ItemEvent::WarTreadsCamera {
            source,
            device,
            instance: first.instance - u32::from(wire_id(0)),
            duration_ticks: 3 * halcyon_sim::TICK_HZ,
        })];
        let mut out = Batch::new();
        camera_effects(device + 1, &events, |_| true, &mut out);
        camera_effects(device, &events, |_| false, &mut out);
        assert!(out.is_empty());
        camera_effects(device, &events, |id| id == source, &mut out);
        assert_eq!(out, [original]);
    }

    #[test]
    fn archived_first_and_second_hits_bind_the_attacker_across_targets() {
        let rows: Vec<_> = indexed(include_str!("fixtures/attack_items.tsv")).collect();
        assert_eq!(rows.len(), 773);
        let mut counts = [0; 4];
        let id = |wire| wire - u32::from(wire_id(0));
        let groups = rows.chunk_by(|_, next| {
            !matches!(next.2.fields(), Ok(Fields::BuffApplication(a))
                if matches!(a.prefix.definition, 297 | 310))
        });
        for group in groups {
            let mut view = View::default();
            let first = application(&group[0].2);
            view.declarations(&[HeroSpawnBody::new(268, 0, first.source, 1, 16).encode()]);
            let item = match BuffDefinition::from_raw(first.definition).unwrap() {
                BuffDefinition::ItemAlternatingCurrent => {
                    counts[0] += 1;
                    AttackItem::AlternatingCurrent
                }
                BuffDefinition::ItemPoisonedShivPayload => {
                    counts[1] += 1;
                    AttackItem::PoisonedShiv
                }
                _ => panic!(),
            };
            let actor = id(first.source);
            let mut change = AttackItemChange {
                actor,
                item,
                instance: id(first.instance),
                state: AttackItemState::Armed,
            };
            let samples: Batch = group.iter().map(|r| r.2.clone()).collect();
            let mut actual = Batch::new();
            let mut index = 0;
            for _ in 0..2 {
                if index == samples.len() {
                    break;
                }
                if index != 0 {
                    let app = application(&samples[index]);
                    let target = id(app.target);
                    view.declarations(&[HeroSpawnBody::new(268, 0, app.target, 1, 17).encode()]);
                    let hit_effect = if item == AttackItem::PoisonedShiv {
                        let penalized =
                            halcyon_protocol::AttributeChange::read(&samples[index + 1]).is_some();
                        item_debuffs::append(
                            &mut view,
                            |_| true,
                            &ItemEvent::MortalWoundApplied {
                                buff: ActiveSimBuff {
                                    instance: id(app.instance),
                                    source: actor,
                                    target,
                                    kind: SimBuffKind::MortalWound,
                                    remaining_seconds: 2.,
                                    stacks: 1,
                                },
                                spellfire: None,
                                penalized,
                            },
                            &mut actual,
                        );
                        index += 1 + 2 * usize::from(penalized);
                        None
                    } else {
                        index += 1;
                        Some(id(app.instance))
                    };
                    change.state = AttackItemState::Spent { target, hit_effect };
                    counts[2] += 1;
                }
                index += 1;
                let hit = samples.get(index).filter(|m| m.is(Opcode::HealthImpact));
                let camera = hit.map(|m| id(ImpactBody::read_body(&m.body).unwrap().target));
                append(&mut view, |_| true, change, camera.is_some(), &mut actual);
                if let (Some(device), Some(impact)) = (camera, hit) {
                    let events = [Event::Item(ItemEvent::AttackItem { change, camera })];
                    let mut batch = vec![impact.clone()];
                    camera_effects(device, &events, |_| false, &mut batch);
                    assert_eq!(batch, std::slice::from_ref(impact));
                    camera_effects(device, &events, |_| true, &mut batch);
                    actual.extend(batch);
                    counts[3] += 1;
                    index += 1;
                }
            }
            assert_eq!(index, samples.len());
            assert_eq!(actual, samples, "{} #{}", group[0].0, group[0].1);
            assert!(
                actual
                    .into_iter()
                    .all(crate::transport::recording::is_recordable_message)
            );
        }
        assert_eq!(counts, [229, 21, 247, 13]);
    }
}
