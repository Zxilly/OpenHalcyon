//! Exercise the actual Casual ARAL control connection. The AI operator
//! API has a separate input path and cannot verify the native requests.
use super::*;
use crate::{Peer, RoomPhase, Rooms, transport::Delivery};
use halcyon_data::GameData;
use halcyon_protocol::{
    HeroSpawnBody, Opcode, RequestPointAbilityBody, RequestTargetAbilityBody,
    RequestUpgradeAbilityBody, ce::KnownQueue,
};
use halcyon_sim::TICK_HZ;
use halcyon_types::{MatchHost, Reservation};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

mod cooldown_meters;

/// A fresh room starts each victim with three travel stacks. A capture
/// can start mid-fight, after they have already been lost. Verify each
/// extra opening debit separately before comparing the remaining stream.
fn check_opening_travel(sent: &[Message], wire_targets: &[u32]) -> Vec<Message> {
    use halcyon_protocol::AttributeChange;
    let (_, _, debit) =
        crate::modes::aral::fixtures::indexed(include_str!("../modes/aral/fixtures/gwen.tsv"))
            .find(|(_, n, _)| *n == 7436)
            .unwrap();
    let mut expected = AttributeChange::read(&debit).unwrap();
    let mut targets = Vec::new();
    let mut rest = Vec::new();
    for message in sent {
        if let Some(change) = AttributeChange::read(message)
            && change.index == expected.index
            && change.value == expected.value
        {
            expected.actor = change.actor;
            assert_eq!(change, expected);
            targets.push(change.actor);
        } else {
            rest.push(message.clone());
        }
    }
    assert_eq!(targets, wire_targets);
    rest
}

fn declare_victim(r: &mut Room, i: usize, slot: u8) {
    use halcyon_protocol::EntitySpawnBody;
    let target = &r.world.entities[i];
    let actor = wire_id(target.id).into();
    let decl = if target.kind == Kind::Hero {
        HeroSpawnBody::new(target.type_id.into(), 0, actor, 1, slot).encode()
    } else {
        EntitySpawnBody::new(target.type_id.into(), 0, actor, slot, 2).encode()
    };
    r.scene_views[0].declarations(&[decl]);
    r.visible[0].insert(target.id);
}

/// Runs `test` on a confirmed six-seat Casual ARAL match with `hero` in seat 0.
pub(crate) fn aral(
    hero: EntityTemplate,
    test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
) {
    aral_with_opponent(hero, None, test)
}

/// Exercise both ways of merging native effects with the actor status snapshot.
fn late_openings(r: &Room) -> [Vec<Message>; 2] {
    use crate::replication::slots::tower_aggro::{ObserverScene, View};
    let mut view = View::default();
    let (mut observer, statuses) = r.spawn_declarations(None);
    ObserverScene::new(r).unwrap().prepare(
        &r.world,
        &r.picks,
        r.data.as_deref(),
        &mut view,
        &mut observer,
        false,
    );
    statuses.append_registered(&r.world, &r.ability_wire, &mut view, &mut observer);
    r.ability_wire
        .append_observer_frames(&r.world, &view, &mut observer);
    let team = r.world.entities[0].team;
    let mut reconnect = r.spawn_view(Some(team));
    r.ability_wire
        .append_reconnect_frames(&r.world, team, &mut reconnect);
    [observer, reconnect]
}

fn opening_hero(batch: &[Message], actor: u32) -> HeroSpawnBody {
    batch
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .find(|spawn| spawn.actor == actor)
        .unwrap()
}

fn aral_with_opponent(
    hero: EntityTemplate,
    first: Option<EntityTemplate>,
    test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
) {
    aral_with_lineup(hero, first, None, test);
}

fn aral_with_lineup(
    hero: EntityTemplate,
    first: Option<EntityTemplate>,
    ally: Option<EntityTemplate>,
    test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
) {
    aral_with_id(Uuid::new_v4(), hero, first, ally, test);
}

fn reserved_aral(match_id: Uuid) -> crate::Shared {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(Arc::clone(GameData::builtin())),
    );
    rooms
        .reserve(Reservation {
            match_id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: KnownQueue::CasualAral.as_str().into(),
            difficulty: None,
            talent_levels: vec![],
        })
        .unwrap();
    rooms.room(match_id).unwrap()
}

fn aral_with_id(
    match_id: Uuid,
    hero: EntityTemplate,
    first: Option<EntityTemplate>,
    ally: Option<EntityTemplate>,
    test: impl FnOnce(&mut Room, &mut mpsc::Receiver<Delivery>),
) {
    let data = GameData::builtin();
    let shared = reserved_aral(match_id);
    let mut room = shared.lock().unwrap();
    room.world
        .select_hero(0, hero.hero_id().unwrap(), data)
        .unwrap();
    // Use known victims for the original controls. A random Phinn draft
    // converts Skye's stuns and changes the Ordained impact sequence.
    let mut opponents = match hero {
        EntityTemplate::Idris => [
            EntityTemplate::Lyra,
            EntityTemplate::Lance,
            EntityTemplate::Blackfeather,
        ],
        EntityTemplate::Baptiste => [
            EntityTemplate::Hero009,
            EntityTemplate::Vox,
            EntityTemplate::Saw,
        ],
        _ => [
            EntityTemplate::Blackfeather,
            EntityTemplate::Ylva,
            EntityTemplate::Idris,
        ],
    };
    if let Some(first) = first {
        opponents[0] = first;
    }
    for (i, victim) in opponents.into_iter().enumerate() {
        room.world
            .select_hero(2 * i + 1, victim.hero_id().unwrap(), data)
            .unwrap();
    }
    if let Some(ally) = ally {
        room.world
            .select_hero(2, ally.hero_id().unwrap(), data)
            .unwrap();
    } else if hero == EntityTemplate::Idris {
        room.world.select_hero(2, "Alpha", data).unwrap();
    } else if hero == EntityTemplate::Lyra {
        room.world.select_hero(2, "Varya", data).unwrap();
    }
    if hero == EntityTemplate::Lyra {
        // ARAL 00 #91057..70. Random Ozo drafts amplify received
        // healing and change the observed operands.
        room.world.select_hero(4, "Lance", data).unwrap();
    }
    if hero == EntityTemplate::Gwen {
        // The slow handoff needs two actual casters with the same kit.
        room.world.select_hero(2, "Gwen", data).unwrap();
    }
    if hero == EntityTemplate::Ardan {
        // ARAL 04 #629. All seven allied Vanguards target Karas.
        room.world.select_hero(4, "Karas", data).unwrap();
    }
    if hero == EntityTemplate::Rona {
        // A teammate must not become the inferred source of Rona's own
        // fortified health.
        room.world
            .select_hero(2, EntityTemplate::Phinn.hero_id().unwrap(), data)
            .unwrap();
    }
    room.world.use_aral_lane().unwrap();
    room.phase(RoomPhase::Running);
    room.world.set_external_bot_driver(true);
    room.world.tick = 30 * TICK_HZ;
    room.world.entities.set_level(0, 12);
    room.world.entities.set_skill_points(0, 3);
    room.world.entities.set_ability_ranks(0, [0; 3]);
    room.world
        .entities
        .set_position(0, Position { x: 0., y: 4. });
    room.world
        .entities
        .set_position(1, Position { x: 3., y: 4. });
    let (tx, mut rx) = mpsc::channel(512);
    // Leave the next attach (e.g. the opposing scene) a distinct viewer.
    room.generation += 1;
    room.seats[0].peers[0] = Some(Peer {
        wire_buffs: room.wire_buff_instances.clone(),
        generation: room.generation,
        tx,
        stalled: watch::channel(false).0,
    });
    room.seats[0].world_actor_written = true;
    for (opcode, body) in [
        (Opcode::RequestSceneSnapshot, [0; 6]),
        (Opcode::ConfirmSceneOwner, [0, 0, 5, 220, 1, 0]),
        (Opcode::SceneReadyConfirm, [0; 6]),
    ] {
        room.seats[0]
            .preamble
            .observe(&Message::known(opcode, body), 1500);
    }
    for i in 0..2 {
        let tid = room.world.entities[i].type_id;
        room.scene_views[0].declarations(&[HeroSpawnBody::new(
            tid.into(),
            0,
            1500 + i as u32,
            0,
            16 + i as u8,
        )
        .encode()]);
        room.visible[0].insert(1 + i as u32);
    }
    test(&mut room, &mut rx);
}

#[tokio::test]
async fn aral_human_grants_all_183_buttons_once_with_their_own_selectors() {
    aral(EntityTemplate::Baptiste, |r, _| {
        for profile in catalog::all_heroes() {
            r.world.entities[0].type_id = profile.type_id;
            r.world.entities.set_skill_points(0, 3);
            r.world.entities.set_ability_ranks(0, [0; 3]);
            for (index, &selector) in profile.learn_slots.iter().enumerate() {
                r.world.tick += 1;
                let request = RequestUpgradeAbilityBody {
                    ability_slot: index as u8,
                }
                .encode_padded();
                let reply = r.receive(0, 0, request.clone()).unwrap();
                let effects = match (profile.type_id, index) {
                    (hero, 2) if hero == EntityTemplate::Varya.as_raw() => 2,
                    (hero, 1) if hero == EntityTemplate::Ardan.as_raw() => 2,
                    (hero, 1) if hero == EntityTemplate::Gwen.as_raw() => 3,
                    // The passive stat of the new rank.
                    (hero, 1) if hero == EntityTemplate::Glaive.as_raw() => 1,
                    (hero, 2) if hero == EntityTemplate::Lyra.as_raw() => 1,
                    (hero, 2) if hero == EntityTemplate::Baron.as_raw() => 1,
                    _ => 0,
                };
                assert_eq!(reply.len(), 2 + effects);
                assert_eq!(
                    reply[..2],
                    [
                        request.clone(),
                        Message::ability_learned(1500, u32::from(selector))
                    ],
                    "{} #{index}",
                    profile.hero_id
                );
                assert!(r.receive(0, 0, request).unwrap().is_empty());
                assert_eq!(r.world.entities.ability_ranks(0)[index], 1);
                assert_eq!(r.world.entities.skill_points(0), 2 - index as u8);
            }
        }
    });
}

#[tokio::test]
async fn aral_human_point_cast_preserves_aim_and_charges_once() {
    aral(EntityTemplate::Baptiste, |r, rx| {
        let aim = [5., 0.00258, 4.];
        let cast = RequestPointAbilityBody {
            coordinates: aim,
            selector: 0,
        }
        .encode_padded();
        let learn = RequestUpgradeAbilityBody { ability_slot: 0 }.encode_padded();
        assert!(r.receive(0, 0, cast.clone()).unwrap().is_empty());
        assert!(r.seats[0].native_abilities.catalog_cast.is_none());
        assert_eq!(r.receive(0, 0, learn).unwrap().len(), 2);
        assert_eq!(r.receive(0, 0, cast.clone()).unwrap(), [cast]);
        assert!(r.seats[0].native_abilities.catalog_cast.is_some());
        let mut sent = Vec::new();
        for _ in 0..35 {
            r.tick();
            while let Ok(batch) = rx.try_recv() {
                sent.extend(batch.into_records());
            }
        }
        let play = Message::ability_point_used(1500, aim, 0);
        assert_eq!(sent.iter().filter(|m| **m == play).count(), 1, "{sent:?}");
        let index = sent.iter().position(|m| *m == play).unwrap();
        let change = halcyon_protocol::ResourceChange::read(&sent[index - 1]).unwrap();
        assert_eq!((change.actor, change.value), (1500, -40.));
        use halcyon_protocol::{BuffDefinition, Fields, ProjectileAction};
        use halcyon_sim::ProjectileDefinition;
        let mut launches = Vec::new();
        let mut returns = Vec::new();
        let mut detonations = Vec::new();
        let mut fragments = Vec::new();
        for (i, m) in sent.iter().enumerate() {
            match m.fields() {
                Ok(Fields::Projectile(ProjectileAction::FirePoint(shot)))
                    if shot.operand == ProjectileDefinition::BaptisteBadMojo as u16 =>
                {
                    launches.push((i, shot.projectile));
                    assert_eq!(shot.slots, [16, 16]);
                    assert_eq!(shot.values[..3], aim);
                }
                Ok(Fields::Projectile(ProjectileAction::FireTracked(shot)))
                    if shot.operand == ProjectileDefinition::BaptisteSoulFragment as u16 =>
                {
                    returns.push((i, shot.projectile));
                    assert_eq!(shot.slots, [16, 17, 16]);
                }
                Ok(Fields::Projectile(ProjectileAction::Detonate {
                    projectile, flag, ..
                })) => detonations.push((i, projectile, flag)),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == BuffDefinition::BaptistePerkSoulStacks.as_raw()
                        && b.prefix.target == 1500
                        && b.extras.is_none() =>
                {
                    fragments.push(i)
                }
                _ => {}
            }
        }
        assert_eq!(launches.len(), 1);
        assert_eq!(returns.len(), 1);
        assert_eq!(fragments.len(), 1);
        assert!(
            index < launches[0].0 && launches[0].0 < returns[0].0 && returns[0].0 < fragments[0]
        );
        assert_eq!(
            detonations
                .iter()
                .filter(|&&(_, id, flag)| id == launches[0].1 && flag == 1)
                .count(),
            1
        );
        assert!(!detonations.iter().any(|&(_, id, _)| id == returns[0].1));
        assert_eq!(r.world.baptiste_souls(1), 1);
        assert!(r.seats[0].native_abilities.catalog_cast.is_none());
    });
}

#[tokio::test]
async fn aral_human_target_requires_a_declared_visible_victim() {
    aral(EntityTemplate::Baptiste, |r, _| {
        r.world.entities.set_ability_ranks(0, [0, 1, 0]);
        let cast = RequestTargetAbilityBody {
            target: 1501,
            selector: 1,
        }
        .encode_padded();
        r.visible[0].remove(&2);
        r.receive(0, 0, cast.clone()).unwrap();
        assert!(r.seats[0].native_abilities.catalog_cast.is_none());
        r.visible[0].insert(2);
        let saved = std::mem::take(&mut r.scene_views[0]);
        r.receive(0, 0, cast.clone()).unwrap();
        assert!(r.seats[0].native_abilities.catalog_cast.is_none());
        r.scene_views[0] = saved;
        r.receive(0, 0, cast).unwrap();
        assert!(r.seats[0].native_abilities.catalog_cast.is_some());
    });
}

// Opening records cover all three native hashes for each hero. Rebase only
// the scene-local actor and effect instance when replaying each seat as 1500.
#[tokio::test]
async fn aral_authorized_talents_match_the_original_grants_modifiers_and_picker() {
    use crate::modes::aral::{fixtures::bytes, talent_snapshot};
    use halcyon_protocol::{AttributeChange, EquippedTalent, Fields, TalentSelection};
    use std::num::NonZeroU8;
    const TALENT_COMPONENT: std::ops::Range<usize> = 597..705;
    const INSTANCE: std::ops::Range<usize> = 10..14;
    let mut totals = [0; 3];
    let mut errors = Vec::new();
    for row in include_str!("../modes/aral/fixtures/talents.tsv")
        .lines()
        .skip(1)
    {
        let inputs: Vec<_> = row.split('\t').collect();
        let template = inputs[2].parse::<u16>().unwrap();
        let hero = EntityTemplate::from_raw(template).unwrap();
        let mut eq = EquippedTalent::read_exact(&bytes(inputs[4])).unwrap();
        let opening = bytes(inputs[3]);
        let where_ = format!("{}#{} {hero:?}", inputs[0], inputs[1]);
        eq.actor = 1500;
        aral(hero, |r, _| {
            r.unlock_all_talents = false;
            r.talent_levels = vec![Default::default(); 6];
            if let Some(level) = NonZeroU8::new(eq.level) {
                r.talent_levels[0].insert(template, level);
            }
            let mut body = HeroSpawnBody::new(template.into(), 0, eq.actor, 0, 16);
            // Independently check the identifiers including cases without a choice.
            let slots: Vec<_> = (0..3u8)
                .map(|slot| {
                    let offset = 36 + 4 * usize::from(slot);
                    let level = u32::from_be_bytes(opening[offset..offset + 4].try_into().unwrap());
                    let name =
                        halcyon_sim::World::hero_talent_id(template, slot, r.data.as_deref())
                            .unwrap();
                    (halcyon_data::talent_component_hash(name), level, true)
                })
                .collect();
            body.set_talents(&slots, None);
            if body.encode().body[TALENT_COMPONENT] != opening {
                errors.push(format!(
                    "{where_} hashes {:x?} expected {:x?}",
                    &body.talent_hashes[..3],
                    &opening[4..16]
                ));
            }
            let before = r.world.state_digest();
            let request = eq.selection.request();
            let out = r.receive(0, 0, request.clone()).unwrap();
            assert_eq!(
                out.get(..2),
                Some([request.clone(), eq.message().unwrap()].as_slice()),
                "{where_}"
            );
            assert_eq!(talent_snapshot(r), &out[1..], "{where_}");
            totals[0] += 1;
            if eq.selection == TalentSelection::NoTalent {
                assert_eq!(r.world.state_digest(), before);
                assert_eq!(out.len(), 2);
                return;
            }
            assert_ne!(r.world.state_digest(), before, "{where_}");
            let Fields::BuffApplication(buff) = out[2].fields().unwrap() else {
                panic!("{where_}")
            };
            let instance = buff.prefix.instance;
            let mut grant = bytes(inputs[5]);
            let original = u32::from_be_bytes(grant[INSTANCE].try_into().unwrap());
            grant[..4].copy_from_slice(&eq.actor.to_be_bytes());
            grant[4..8].copy_from_slice(&eq.actor.to_be_bytes());
            grant[INSTANCE].copy_from_slice(&instance.to_be_bytes());
            if !grant.starts_with(&out[2].body)
                || grant[out[2].body.len()..].iter().any(|&b| b != 0)
            {
                errors.push(format!(
                    "{where_} buff {} expected {}",
                    buff.prefix.definition,
                    u16::from_be_bytes(grant[14..16].try_into().unwrap())
                ));
            }
            totals[1] += 1;
            let expected: Vec<_> = inputs[6]
                .split(',')
                .filter(|&s| s != "-")
                .map(|hex| {
                    let mut change = AttributeChange::read_exact_or_padded(&bytes(hex)).unwrap();
                    change.actor = eq.actor;
                    if change.source == original {
                        change.source = instance;
                    }
                    totals[2] += 1;
                    change.message()
                })
                .collect();
            if out[3..] != expected {
                errors.push(format!(
                    "{where_} actual {:?} expected {expected:?}",
                    &out[3..]
                ));
            }
            assert_eq!(r.receive(0, 0, request).unwrap(), &out[..2]);
            assert_eq!(talent_snapshot(r), &out[1..]);
            let cleared = r
                .receive(0, 0, TalentSelection::NoTalent.request())
                .unwrap();
            assert!(cleared[2].is(Opcode::CancelBuff));
            assert_eq!(cleared.len(), out.len());
            for (add, remove) in out[3..].iter().zip(&cleared[3..]) {
                let mut delta = AttributeChange::read_exact_or_padded(&add.body).unwrap();
                delta.value = -delta.value;
                assert_eq!(*remove, delta.message());
            }
            assert_eq!(r.world.state_digest(), before, "{where_}");
        });
    }
    assert_eq!(totals, [41, 36, 5]);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

mod baptiste;
mod fields;
mod skye;
