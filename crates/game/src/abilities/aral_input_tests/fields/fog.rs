use super::*;
use halcyon_protocol::{AttributeChange, BuffChange, BuffDefinition as Def, BuffPrefix};
use halcyon_sim::{ActiveSimBuff, CombatEvent, NativeItemStat, SimBuffKind};

const ENEMY: usize = 1;
const INSTANCE: u32 = 4311;

fn grants(batch: &[Message], def: Def) -> Vec<BuffPrefix> {
    batch
        .iter()
        .filter_map(grant)
        .map(|b| b.prefix)
        .filter(|p| p.definition == def.as_raw())
        .collect()
}

fn project(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    events: &[halcyon_sim::Event],
) -> Vec<Message> {
    r.replicate(events);
    let mut batch = Vec::new();
    while let Ok(delivery) = rx.try_recv() {
        batch.extend(delivery.into_records());
    }
    batch
}

fn apply(source: u32, target: u32, kind: SimBuffKind) -> halcyon_sim::Event {
    CombatEvent::BuffApplied {
        projectile: None,
        buff: ActiveSimBuff {
            source,
            target,
            kind,
            instance: INSTANCE,
            remaining_seconds: 6.,
            stacks: 1,
        },
    }
    .into()
}

#[tokio::test]
async fn reveal_renews_a_live_timer_after_missing_the_flush_in_fog() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Ringo),
        |r, rx| {
            let id = r.world.entities[ENEMY].id;
            let lane = r.world.entities.position(ENEMY);
            let pad = r.world.aral_hero_pad(id).unwrap();
            let start = r.world.tick;
            project(r, rx, &[apply(id, id, SimBuffKind::Root)]);
            let deadline =
                |r: &Room| r.scene_views[0].mirror.get(id).unwrap().active_buffs[&INSTANCE];
            assert_eq!(deadline(r), start + 120);
            r.world.entities.set_position(ENEMY, pad);
            r.world.tick = start + 50;
            project(
                r,
                rx,
                &[CombatEvent::BuffUpdated {
                    target: id,
                    instance: INSTANCE,
                    remaining_seconds: Some(6.),
                    stacks: None,
                }
                .into()],
            );
            r.world.tick = start + 115;
            project(r, rx, &[]);
            assert!(!r.visible[0].contains(&id));
            assert_eq!(deadline(r), start + 120);
            r.world.tick += 1;
            r.world.entities.set_position(ENEMY, lane);
            let reveal = project(r, rx, &[]);
            assert!(grants(&reveal, Def::Rooted).is_empty());
            let changes = reveal
                .iter()
                .filter_map(Message::buff_mutation)
                .filter(|m| m.instance == INSTANCE)
                .map(|m| m.change)
                .collect::<Vec<_>>();
            assert_eq!(changes, [BuffChange::Duration(2.7)]);
            assert_eq!(deadline(r), start + 170);
        },
    );
}

#[tokio::test]
async fn twirling_silver_first_seen_live_or_on_reveal_balances_speed_once() {
    for hidden_cast in [true, false] {
        aral_with_opponent(
            EntityTemplate::Gwen,
            Some(EntityTemplate::Ringo),
            |r, rx| {
                let id = r.world.entities[ENEMY].id;
                let actor = u32::from(wire_id(id));
                let lane = r.world.entities.position(ENEMY);
                let pad = r.world.aral_hero_pad(id).unwrap();
                let speed = |batch: &[Message]| {
                    batch
                        .iter()
                        .filter_map(AttributeChange::read)
                        .filter(|a| {
                            a.actor == actor && a.index == NativeItemStat::AttackSpeed.wire_index()
                        })
                        .map(|a| a.value)
                        .collect::<Vec<_>>()
                };
                let baseline = r.world.hero_stat_layers(ENEMY).attack_speed_bonus;
                if hidden_cast {
                    r.world.entities.set_position(ENEMY, pad);
                    advance(r, rx, 1);
                    assert!(!r.visible[0].contains(&id));
                }
                r.world.entities.set_ability_ranks(ENEMY, [0, 1, 0]);
                r.world
                    .command(
                        id,
                        Command::Cast {
                            slot: AbilitySlot::B,
                            target: CastTarget::SelfCast,
                        },
                    )
                    .unwrap();
                let cast = advance(r, rx, 5);
                let first = if hidden_cast {
                    assert!(grants(&cast, Def::RingoTwirlingSilver).is_empty());
                    assert!(speed(&cast).is_empty());
                    r.world.entities.set_position(ENEMY, lane);
                    advance(r, rx, 1)
                } else {
                    cast
                };
                let live = grants(&first, Def::RingoTwirlingSilver);
                assert_eq!(live.len(), 1);
                let bonus = r.world.hero_stat_layers(ENEMY).attack_speed_bonus - baseline;
                assert!(bonus > 0.);
                assert_eq!(speed(&first), [bonus]);
                let mut opening = r.spawn_view(Some(0));
                r.ability_wire
                    .append_reconnect_frames(&r.world, 0, &mut opening);
                assert_eq!(
                    opening_hero(&opening, actor).attack_speed_bonus,
                    baseline + bonus
                );
                assert!(speed(&opening).is_empty());
                r.world.entities.set_position(ENEMY, pad);
                advance(r, rx, 1);
                assert!(!r.visible[0].contains(&id));
                r.world.entities.set_position(ENEMY, lane);
                let again = advance(r, rx, 1);
                assert!(r.visible[0].contains(&id));
                assert!(grants(&again, Def::RingoTwirlingSilver).is_empty());
                assert!(speed(&again).is_empty());
                let expiry = advance(r, rx, 4 * TICK_HZ);
                assert_eq!(speed(&expiry), [-bonus]);
                assert_eq!(r.world.hero_stat_layers(ENEMY).attack_speed_bonus, baseline);
            },
        );
    }
}

#[tokio::test]
async fn reveal_clears_afterburn_slots_and_range_once_after_fog_expiry() {
    use halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS as BONUS;
    const ATTACK_RANGE_INDEX: u8 = 16;
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Glaive),
        |r, rx| {
            let id = r.world.entities[ENEMY].id;
            let actor = u32::from(wire_id(id));
            let lane = r.world.entities.position(ENEMY);
            let pad = r.world.aral_hero_pad(id).unwrap();
            let slots = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(|m| match m.fields().ok()? {
                        Fields::AbilityOverride {
                            actor: owner,
                            key,
                            replacement,
                            ..
                        } if owner == actor => Some((key, replacement)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let ranges = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(AttributeChange::read)
                    .filter(|a| a.actor == actor && a.index == ATTACK_RANGE_INDEX)
                    .map(|a| a.value)
                    .collect::<Vec<_>>()
            };
            r.world.entities.set_position(ENEMY, pad);
            let hidden = project(r, rx, &[apply(id, id, SimBuffKind::GlaiveAfterburnEmpower)]);
            assert!(slots(&hidden).is_empty() && ranges(&hidden).is_empty());
            r.world.entities.set_position(ENEMY, lane);
            let reveal = advance(r, rx, 1);
            assert_eq!(slots(&reveal), [(9, Some(1)), (10, Some(1)), (11, Some(1))]);
            assert_eq!(ranges(&reveal), [BONUS]);
            r.world.entities.set_position(ENEMY, pad);
            r.world.tick += 6 * TICK_HZ;
            let expired = project(
                r,
                rx,
                &[CombatEvent::BuffRemoved {
                    target: id,
                    instance: INSTANCE,
                    timed_out: true,
                }
                .into()],
            );
            assert!(slots(&expired).is_empty() && ranges(&expired).is_empty());
            r.world.entities.set_position(ENEMY, lane);
            let clear = advance(r, rx, 1);
            assert_eq!(
                slots(&clear),
                [(1, None), (9, None), (10, None), (11, None)]
            );
            assert_eq!(ranges(&clear), [-BONUS]);
            r.world.entities.set_position(ENEMY, pad);
            advance(r, rx, 1);
            r.world.entities.set_position(ENEMY, lane);
            let again = advance(r, rx, 1);
            assert!(slots(&again).is_empty() && ranges(&again).is_empty());
        },
    );
}

#[tokio::test]
async fn vanguard_waits_for_ardan_then_reaches_the_already_visible_ally_once() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Ardan),
        |r, rx| {
            let ally = 3;
            let id = r.world.entities[ENEMY].id;
            let target = r.world.entities[ally].id;
            let lane = r.world.entities.position(ENEMY);
            let pad = r.world.aral_hero_pad(id).unwrap();
            r.world.entities.set_position(ENEMY, pad);
            r.world.entities.set_position(ally, pad);
            let hidden = project(r, rx, &[apply(id, target, SimBuffKind::ArdanVanguard)]);
            assert!(grants(&hidden, Def::ArdanBarrier).is_empty());
            r.world.entities.set_position(ally, lane);
            let first = advance(r, rx, 1);
            assert!(r.visible[0].contains(&target) && !r.visible[0].contains(&id));
            assert!(grants(&first, Def::ArdanBarrier).is_empty());
            r.world.entities.set_position(ENEMY, lane);
            let reveal = grants(&advance(r, rx, 1), Def::ArdanBarrier);
            let resume = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert_eq!(reveal, grants(&resume, Def::ArdanBarrier));
            assert_eq!(reveal.len(), 1);
            assert_eq!(
                (reveal[0].source, reveal[0].target),
                (u32::from(wire_id(id)), u32::from(wire_id(target)))
            );
            r.world.entities.set_position(ENEMY, pad);
            advance(r, rx, 1);
            r.world.entities.set_position(ENEMY, lane);
            assert!(grants(&advance(r, rx, 1), Def::ArdanBarrier).is_empty());
        },
    );
}
