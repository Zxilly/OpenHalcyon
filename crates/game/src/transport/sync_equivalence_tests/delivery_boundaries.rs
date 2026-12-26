//! Room releases and their independently decoded seat, seek and observer state.
use super::*;
use halcyon_protocol::SoloStructure;

fn wolf_pack() -> Duel {
    let mut d = Duel::new(CasualAral, "Fortress", 3.);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    });
    d
}

fn wolf_contact(b: &[Message], i: usize, reveal: u32) {
    assert!(b[i - 2].is(Opcode::PlayTargetAbility));
    let bite = PlayTargetAbilityBody::read_exact_or_padded(&b[i - 2].body).unwrap();
    assert_eq!((bite.actor, bite.target, bite.selector), (2084, ENEMY, 0));
    let sight = application(&b[i - 1]).unwrap();
    assert_eq!(
        (
            sight.target,
            sight.source,
            sight.definition,
            sight.instance,
            sight.duration_bits
        ),
        (2084, 2084, 61, reveal, 0x4066)
    );
    let strike = hit(&b[i]).unwrap();
    assert_eq!(
        (
            strike.target,
            strike.operand,
            strike.word,
            strike.byte,
            strike.flag
        ),
        (ENEMY, -13.793103, 5, 4, 0)
    );
    // Lance's stamina pulse precedes the deferred bleed mutation.
    let stamina = ResourceChange::read(&b[i + 1]).unwrap();
    assert_eq!(
        (stamina.actor, stamina.resource(), stamina.value),
        (1503, ActorResource::SecondaryResource, 2.5)
    );
}

async fn check_bleed(d: &mut Duel, count: u32, deadline: u64, hp: f32) {
    for (m, handle) in snapshots(d)
        .await
        .into_iter()
        .zip([4194865, 4194865, 7028, 4194865])
    {
        let g = active(&m, ENEMY, Def::FortressBleeding).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.target,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.stacks,
                g.expires
            ),
            (OWNER, ENEMY, handle, 0x4500, count, Some(deadline))
        );
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), hp.to_bits());
    }
}

#[tokio::test]
async fn first_wolf_hit_opens_one_five_second_bleed() {
    let mut d = wolf_pack();
    walk(&mut d, 10);
    assert_eq!(impacts(&d.seat, 2084, ENEMY), [(712, -13.793103, 5, 4, 0)]);
    let b = batch(&d.seat, 712);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == 2084))
        .unwrap();
    wolf_contact(b, i, 100001);
    assert!(b[i + 2].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(&b[i + 2], Def::FortressBleeding, OWNER, ENEMY, 5.),
        4194865
    );
    check_bleed(&mut d, 1, 812, 1157.2069).await;
}

#[tokio::test]
async fn second_bite_renews_before_adding_the_stack() {
    let mut d = wolf_pack();
    walk(&mut d, 20);
    let b = batch(&d.seat, 722);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == 2084))
        .unwrap();
    wolf_contact(b, i, 100002);
    assert!(b[i + 2].is(Opcode::ModifyBuffDuration));
    let refresh = b[i + 2].buff_mutation().unwrap();
    assert_eq!(
        (refresh.target, refresh.instance, refresh.change),
        (ENEMY, 4194865, BuffChange::Duration(5.))
    );
    assert!(b[i + 3].is(Opcode::ModifyBuffStack));
    let stack = b[i + 3].buff_stack().unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (ENEMY, 4194865, 2)
    );
    assert!(!b.iter().any(|m|application(m).is_some_and(|g|g.definition==Def::FortressBleeding.as_raw())));
    check_bleed(&mut d, 2, 822, 1147.6038).await;
}

#[tokio::test]
async fn rejoin_between_bites_keeps_the_wolf_and_the_victim_handle() {
    let mut d = wolf_pack();
    walk(&mut d, 10);
    d.seat.disconnect();
    d.seat.connect();
    let first = active(&d.seat.model, ENEMY, Def::FortressBleeding).unwrap();
    walk(&mut d, 10);
    assert_eq!(
        impacts(&d.seat, 2084, ENEMY),
        [(712, -13.793103, 5, 4, 0), (722, -13.793103, 5, 4, 0)]
    );
    assert_eq!(
        active(&d.seat.model, ENEMY, Def::FortressBleeding)
            .unwrap()
            .wire_instance,
        first.wire_instance
    );
    check_bleed(&mut d, 2, 822, 1147.6038).await;
}

#[tokio::test]
async fn wolf_refresh_leaves_both_pack_bonuses_on_the_original_clock() {
    let mut d = wolf_pack();
    walk(&mut d, 20);
    for (m, (attack_id, boost_id, bits)) in snapshots(&mut d).await.into_iter().zip([
        (4194578, 4194581, 0x4900),
        (4194578, 4194581, 0x4880),
        (7023, 7024, 0x4880),
        (4194578, 4194581, 0x4880),
    ]) {
        let attack = active(&m, OWNER, Def::TalentBonusAttackSpeed).unwrap();
        let boost = active(&m, OWNER, Def::FortressCSteroid).unwrap();
        for (g, id) in [(attack, attack_id), (boost, boost_id)] {
            assert_eq!(
                (
                    g.prefix.source,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (OWNER, id, bits, Some(902))
            );
        }
        assert_eq!(
            active(&m, ENEMY, Def::FortressBleeding).unwrap().expires,
            Some(822)
        );
    }
}

fn mortar() -> Duel {
    let mut d = Duel::new(BlitzBotsSolo, "Baron", 3.);
    d.order(point(AbilitySlot::A, 4.));
    d
}

async fn tubes(d: &mut Duel, count: u32) {
    for m in snapshots(d).await {
        assert_eq!(
            m.actors[&OWNER].charges,
            BTreeMap::from([(1, count), (2, 1), (3, 1)])
        );
    }
}

#[tokio::test]
async fn aiming_does_not_spend_a_mortar_before_release() {
    let mut d = mortar();
    walk(&mut d, 2);
    assert_eq!(d.tick(), 704);
    assert!(
        !records(&d.seat, 1)
            .iter()
            .any(|m| m.is(Opcode::ModifyAbilityCharges) || m.is(Opcode::FirePointProjectile))
    );
    tubes(&mut d, 2).await;
}

#[tokio::test]
async fn first_mortar_updates_the_slot_before_cooldown_and_fire() {
    let mut d = mortar();
    walk(&mut d, 3);
    let b = batch(&d.seat, 705);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::ModifyAbilityCharges))
        .unwrap();
    charges(&b[i], 1, 1);
    cooldown(&b[i + 1], 0x865ec0c2, 5.);
    let Fields::Projectile(ProjectileAction::FirePoint(shot)) = b[i + 4].fields().unwrap() else {
        panic!("missing mortar")
    };
    assert_eq!(
        (shot.projectile, shot.profile_word, shot.operand, shot.slots),
        (2200, 2900450805, 13, [17, 17])
    );
    assert_eq!(shot.values, [4., 0.007069703, 0., 0.]);
    tubes(&mut d, 1).await;
}

#[tokio::test]
async fn mortar_impact_does_not_refill_the_second_tube() {
    let mut d = mortar();
    walk(&mut d, 102);
    assert_eq!(d.tick(), 804);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(729, -26.82835, 10, 1, 0)]);
    assert_eq!(
        records(&d.seat, 1)
            .iter()
            .filter(|m| m.is(Opcode::ModifyAbilityCharges))
            .count(),
        1
    );
    tubes(&mut d, 1).await;
}

#[tokio::test]
async fn mortar_reloads_once_on_the_hundredth_tick_after_release() {
    let mut d = mortar();
    walk(&mut d, 105);
    let updates: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::ModifyAbilityCharges))
                .map(move |m| (*t, m))
        })
        .collect();
    assert_eq!(
        updates.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
        [705, 805]
    );
    charges(updates[0].1, 1, 1);
    charges(updates[1].1, 1, 2);
    tubes(&mut d, 2).await;
}

#[tokio::test]
async fn masked_baron_seek_replays_only_witnessed_slot_changes() {
    let (_, _, shared, _rx, opening) = confirm_seeded_solo_room(
        BlitzBotsSolo.as_str(),
        Some(["Churnwalker", "Baron", "Grace", "Malene", "Reim", "Varya"]),
        None,
        Some(0x5eed_0003),
    );
    let mut r = shared.lock().unwrap();
    r.world.entities.set_ability_ranks(1, [1, 0, 0]);
    let t = r.world.tick;
    let mut history = vec![(t, opening)];
    // The enemy has learned A but has never been seen by this seat.
    let mut unseen = WireClientModel::default();
    unseen.ingest(
        &keyframe::Snapshot::capture(&r, 0, t).render_timeline(&history),
        t,
    );
    assert_eq!(
        unseen.actors[&ENEMY].charges,
        BTreeMap::from([(1, 0), (2, 0), (3, 0)])
    );
    let mut live = WireClientModel::default();
    live.ingest(&history[0].1, t);
    for (i, (mode, operand, count)) in [(1, 2, 2), (0, u32::MAX, 1), (1, 0, 0), (1, 2, 2)]
        .into_iter()
        .enumerate()
    {
        let tick = t + i as u64 + 1;
        let delta = ModifyAbilityChargesBody {
            owner: ENEMY,
            ability_slot: 1,
            operand,
            mode,
        }
        .encode_padded();
        assert!(delta.is(Opcode::ModifyAbilityCharges));
        live.ingest(std::slice::from_ref(&delta), tick);
        history.push((tick, vec![delta]));
        let frame = keyframe::Snapshot::capture(&r, 0, tick).render_timeline(&history);
        let mut seek = WireClientModel::default();
        seek.ingest(&frame, tick);
        for model in [&live, &seek] {
            assert_eq!(
                model.actors[&ENEMY].charges,
                BTreeMap::from([(1, count), (2, 0), (3, 0)])
            );
        }
    }
}

fn caine_clip() -> Duel {
    let mut d = Duel::new(BlitzBotsSolo, "Caine", 2.);
    d.order(Command::Attack(d.victim));
    d
}

#[tokio::test]
async fn sixth_blitz_round_installs_the_three_overrides_before_reload_speed() {
    let mut d = caine_clip();
    walk(&mut d, 90);
    let b = batch(&d.seat, 792);
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == Def::CaineOutOfAmmo.as_raw()))
        .unwrap();
    for (offset, def, id) in [
        (0, Def::CaineOutOfAmmo, 2110),
        (4, Def::CaineSpeedBoost, 2111),
        (5, Def::CaineAmmoControl, 2109),
    ] {
        assert!(b[i + offset].is(Opcode::ApplyBuffCompact));
        assert_eq!(assert_grant(&b[i + offset], def, OWNER, OWNER, 2.), id);
    }
    for (j, key) in [8, 9, 10].into_iter().enumerate() {
        let m = &b[i + j + 1];
        assert!(m.is(Opcode::OverrideAbility));
        let a = OverrideAbilityBody::read_body(&m.body).unwrap();
        assert_eq!((a.actor, a.key, a.replacement, a.flag), (OWNER, key, 3, 0));
    }
    for m in snapshots(&mut d).await {
        for (def, id) in [
            (Def::CaineAmmoControl, 2109),
            (Def::CaineOutOfAmmo, 2110),
            (Def::CaineSpeedBoost, 2111),
        ] {
            // Earlier rounds also installed independent control handles.
            let g = &m.actors[&OWNER].buffs[&id];
            assert_eq!(
                (
                    g.prefix.definition,
                    g.prefix.source,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (def.as_raw(), OWNER, id, 0x4000, Some(832))
            );
        }
    }
}

#[tokio::test]
async fn rejoin_with_the_sixth_round_in_flight_preserves_exactly_one_last_impact() {
    let mut d = caine_clip();
    walk(&mut d, 90);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        (705..=777)
            .step_by(18)
            .map(|t| (t, -81.17647, 5, 0, 0))
            .collect::<Vec<_>>()
    );
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 39);
    let hits: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == OWNER)
                .map(|h| (*t, h.target, h.operand, h.word, h.byte, h.flag))
        })
        .collect();
    assert_eq!(hits, [(795, ENEMY, -81.17647, 5, 0, 0)]);
}

#[tokio::test]
async fn dry_fire_cannot_extend_the_blitz_reload() {
    let mut d = caine_clip();
    walk(&mut d, 128);
    let dry: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| {
                    application(m).is_some_and(|g| g.definition == Def::CaineDryFire.as_raw())
                })
                .map(|m| (*t, assert_grant(m, Def::CaineDryFire, OWNER, OWNER, 2.)))
        })
        .collect();
    assert_eq!(dry, [(810, 2112), (828, 2113)]);
    for (m, bits) in snapshots(&mut d)
        .await
        .into_iter()
        .zip([0x4000, 0x2e66, 0x2e66, 0x2e66])
    {
        let speed = active(&m, OWNER, Def::CaineSpeedBoost).unwrap();
        assert_eq!(
            (
                speed.prefix.instance,
                speed.prefix.duration_bits,
                speed.expires
            ),
            (2111, bits, Some(832))
        );
    }
}

#[tokio::test]
async fn blitz_reload_restores_six_rounds_before_clearing_all_selectors() {
    let mut d = caine_clip();
    walk(&mut d, 130);
    let b = batch(&d.seat, 832);
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == Def::CaineAmmoPerk.as_raw()))
        .unwrap();
    assert!(b[i].is(Opcode::ApplyBuffExtended));
    assert_eq!(
        assert_grant(&b[i], Def::CaineAmmoPerk, OWNER, OWNER, -1.),
        2114
    );
    for (j, key) in [8, 9, 10].into_iter().enumerate() {
        let m = &b[i + j + 1];
        assert!(m.is(Opcode::ClearAbilityOverride));
        let a = ClearAbilityOverrideBody::read_body(&m.body).unwrap();
        assert_eq!((a.actor, a.key), (OWNER, key));
    }
    for m in snapshots(&mut d).await {
        let g = active(&m, OWNER, Def::CaineAmmoPerk).unwrap();
        assert_eq!((g.prefix.instance, g.stacks, g.expires), (2114, 6, None));
        assert!(m.actors[&OWNER].ability_overrides.is_empty());
    }
}

fn moving_tendril_target() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Malene", 2.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(3, Position { x: 4., y: 0. });
    walk(&mut d, 1);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 6);
    d.order(point(AbilitySlot::A, 8.));
    walk(&mut d, 7);
    d.seat
        .step(&[(4, Command::MoveTo(Position { x: 4., y: 5. }))]);
    d
}

#[tokio::test]
async fn tendrils_cross_a_moving_lance_with_only_two_rays() {
    let mut d = moving_tendril_target();
    walk(&mut d, 7);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(718, -25., 10, 1, 0); 3]);
    assert_eq!(impacts(&d.seat, OWNER, 1503), [(720, -24., 10, 1, 0); 2]);
    for m in snapshots(&mut d).await {
        assert_eq!((m.actors[&ENEMY].hp, m.actors[&1503].hp), (667.38, 798.79));
    }
}

#[tokio::test]
async fn rejoining_before_moving_contact_does_not_relaunch_the_fan() {
    let mut d = moving_tendril_target();
    assert_eq!(d.tick(), 718);
    assert!(impacts(&d.seat, OWNER, 1503).is_empty());
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 7);
    assert_eq!(impacts(&d.seat, OWNER, 1503), [(720, -24., 10, 1, 0); 2]);
    assert!(
        !records(&d.seat, start)
            .iter()
            .any(|m| m.is(Opcode::FireDirectedProjectile))
    );
}

#[tokio::test]
async fn crossing_the_fan_preserves_the_empowered_attack_deadline() {
    let mut d = moving_tendril_target();
    walk(&mut d, 7);
    for (m, (handle, bits)) in snapshots(&mut d).await.into_iter().zip([
        (30001, 0x4600),
        (30001, 0x44e6),
        (7002, 0x44e6),
        (30001, 0x44e6),
    ]) {
        let g = active(&m, OWNER, Def::MaleneDarkEmpAttack).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.expires
            ),
            (OWNER, handle, bits, Some(823))
        );
        assert_eq!(m.actors[&1503].hp, 798.79);
    }
}

fn fogged_overwatch() -> Duel {
    let mut d = opponents("Yates");
    hide(&mut d);
    d.seat.step(&[(2, point(AbilitySlot::C, -18.))]);
    d
}

#[tokio::test]
async fn yates_lands_before_the_matching_correction_and_reveal() {
    let mut d = fogged_overwatch();
    walk(&mut d, 19);
    let b = batch(&d.seat, 722);
    let i = b.iter().position(|m| m.is(Opcode::TeleportTo)).unwrap();
    let tp = TeleportToBody::read_with_padding(&b[i].body).unwrap().0;
    assert_eq!(
        (tp.actor, tp.flag, tp.position),
        (ENEMY, 1, [-18., 0.0373975, -0.44659758])
    );
    assert_eq!(b[i + 1], Message::position(1501, -18., -0.44659758));
    assert!(b[i + 2].is(Opcode::ModifyVisibility));
    let change = ModifyVisibilityBody::read_body(&b[i + 2].body).unwrap();
    assert_eq!(
        (change.actor, change.index, change.state, change.masks),
        (ENEMY, 1, 1, [5, 0])
    );
}

#[tokio::test]
async fn yates_arrival_opens_the_same_barrier_in_all_views() {
    let mut d = fogged_overwatch();
    walk(&mut d, 19);
    for (m, id) in snapshots(&mut d)
        .await
        .into_iter()
        .zip([4194836, 4194836, 7026, 4194836])
    {
        let g = active(&m, ENEMY, Def::ItemProtectorContractBarrier).unwrap();
        let a = &m.actors[&ENEMY];
        assert_eq!(
            (a.position[0], a.position[2], a.barrier),
            (-18., -0.44659758, 250.)
        );
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.expires
            ),
            (ENEMY, id, 0x4200, Some(782))
        );
    }
}

#[tokio::test]
async fn overwatch_shield_does_not_absorb_the_adjacent_ally_turret_hits() {
    let mut d = fogged_overwatch();
    walk(&mut d, 48);
    assert_eq!(
        impacts(&d.seat, 2007, 1503),
        [(715, -256.30948, 0, 3, 0), (747, -416.5029, 0, 3, 0)]
    );
    for m in snapshots(&mut d).await {
        assert_eq!(
            (m.actors[&ENEMY].barrier, m.actors[&1503].hp),
            (250., 409.55496)
        );
    }
}

fn lingering_sigil() -> Duel {
    let mut d = interruptions::rise("Lyra");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_position(2, Position { x: 1., y: 0. });
        r.world.entities.set_hp(2, 100.);
    }
    d.seat.disconnect();
    d.seat.connect();
    d.order(point(AbilitySlot::A, 1.));
    walk(&mut d, 12);
    let ev = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(d.source, 100000.);
    publish(&mut d.seat, ev);
    d
}

#[tokio::test]
async fn imperial_sigil_pays_once_on_death_and_every_other_tick_after_it() {
    let mut d = lingering_sigil();
    assert_eq!(d.tick(), 715);
    assert_eq!(impacts(&d.seat, u32::MAX, OWNER), [(715, -774., 5, 2, 0)]);
    walk(&mut d, 10);
    assert_eq!(
        impacts(&d.seat, OWNER, 1502),
        (711..=725)
            .step_by(2)
            .map(|t| (t, 7.5, 5, 0, 0))
            .collect::<Vec<_>>()
    );
    for m in snapshots(&mut d).await {
        assert_eq!((m.actors[&OWNER].hp, m.actors[&1502].hp), (0., 164.57));
    }
}

#[tokio::test]
async fn lingering_sigil_delivers_enemy_damage_before_the_ally_heal() {
    let mut d = lingering_sigil();
    walk(&mut d, 10);
    for t in (717..=725).step_by(2) {
        let hits: Vec<_> = batch(&d.seat, t)
            .iter()
            .filter_map(hit)
            .filter(|h| h.source == OWNER)
            .map(|h| (h.target, h.operand, h.word, h.byte, h.flag))
            .collect();
        assert_eq!(hits, [(1505, -24.166666, 10, 1, 0), (1502, 7.5, 5, 0, 0)]);
    }
}

#[tokio::test]
async fn rejoining_a_dead_lyra_resumes_healing_at_the_next_pulse() {
    let mut d = lingering_sigil();
    walk(&mut d, 2);
    d.seat.disconnect();
    d.seat.connect();
    walk(&mut d, 8);
    assert_eq!(
        impacts(&d.seat, OWNER, 1502),
        (711..=725)
            .step_by(2)
            .map(|t| (t, 7.5, 5, 0, 0))
            .collect::<Vec<_>>()
    );
    assert_eq!(d.seat.model.actors[&1502].hp, 164.57);
}

fn river_declarations() -> (Batch, Batch, Batch) {
    use crate::modes::{aral::death, scene};
    use crate::replication::SeatTickFrame;
    use halcyon_sim::{Event, LifecycleEvent};
    let q = KnownQueue::PvpCasualFive;
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(Arc::clone(GameData::builtin())),
    );
    let id = Uuid::from_u128(29);
    let players: Vec<_> = (1..=10).map(Uuid::from_u128).collect();
    rooms
        .reserve(Reservation {
            talent_levels: vec![],
            match_id: id,
            players: players.clone(),
            teams: (0..10).map(|i| i % 2).collect(),
            mode: q.as_str().into(),
            difficulty: None,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut r = shared.lock().unwrap();
    r.admitted = true;
    r.phase(RoomPhase::Running);
    let mut receivers = vec![];
    for (seat, &player) in players.iter().take(2).enumerate() {
        let (tx, rx) = mpsc::channel(128);
        r.attach(player, tx, watch::channel(false).0).unwrap();
        receivers.push(rx);
        let actor = 1500 + seat as u32;
        for msg in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            r.seats[seat].preamble.observe(&msg, actor);
        }
        assert!(r.seats[seat].preamble.confirmed());
        r.seats[seat].scene_written = true;
        r.seats[seat].world_actor_written = true;
    }
    // Slot 52 is already free. Slot 62 becomes available only on this tick.
    let minion = 4722 - u32::from(wire_id(0));
    for id in 3000..3010 {
        r.solo_slots.alloc_dynamic(id).unwrap();
    }
    let slot = r.solo_slots.alloc_dynamic(minion).unwrap();
    assert_eq!(slot, 62);
    r.solo_slots.released(3000);
    let spawn = EntitySpawnBody::new(266, EntitySpawnBody::MINION_SKIN, 4722, slot, 1).encode();
    r.scene_views[0].declarations(std::slice::from_ref(&spawn));
    death::schedule(
        &mut r,
        &[Event::Lifecycle(LifecycleEvent::Death {
            id: minion,
            killer: 1,
        })],
    );
    let tick = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
    r.world.tick = tick;
    let mut frames = vec![SeatTickFrame::default(); 10];
    death::collect_flush_into_frames(&mut r, tick, &mut frames);
    scene::collect_shops_into_frames(&mut r, &mut frames);
    let mut out = frames.into_iter().map(SeatTickFrame::into_combined);
    (vec![spawn], out.next().unwrap(), out.next().unwrap())
}

fn keeper_grants(messages: &[Message], actor: u32, slot: u8, base: u32, position: [f32; 3]) {
    assert!(messages[0].is(Opcode::EntitySpawn));
    let body = EntitySpawnBody::read_body(&messages[0].body).unwrap();
    assert_eq!(
        (body.actor, body.template, body.slot, body.position),
        (actor, 330, slot, position)
    );
    for (offset, def) in [
        (1, Def::ShopGrantStoreAccess5v5Base),
        (2, Def::Invulnerable),
    ] {
        assert!(messages[offset].is(Opcode::ApplyBuffCompact));
        assert_eq!(
            assert_grant(&messages[offset], def, actor, actor, -1.),
            base + offset as u32 - 1
        );
    }
}

#[tokio::test]
async fn multiplayer_rise_witness_retires_the_corpse_before_reusing_slot_62() {
    let (opening, live, _) = river_declarations();
    let mut model = WireClientModel::default();
    let t = halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
    model.ingest(&opening, t - 1);
    assert_eq!(model.slots[&62], 4722);
    assert!(live[0].is(Opcode::ActorDead));
    assert!(live[1].is(Opcode::DestroyEntity));
    assert_eq!(
        DestroyEntityBody::read_with_padding(&live[1].body)
            .unwrap()
            .0
            .actor,
        4722
    );
    model.ingest(&live[..2], t);
    assert!(!model.slots.contains_key(&62));
    assert!(!model.actors.contains_key(&4722));
    keeper_grants(
        &live[5..],
        SoloStructure::RIVER_SHOP_LEFT_ACTOR,
        52,
        6606,
        [-16.3, 1.7, -33.6],
    );
    keeper_grants(
        &live[8..],
        SoloStructure::RIVER_SHOP_RIGHT_ACTOR,
        62,
        6608,
        [16.3, 1.7, 33.6],
    );
    model.ingest(&live[2..11], t);
    assert_eq!(model.slots[&62], 6533);
    assert_eq!(model.slots[&52], 6532);
}

#[tokio::test]
async fn multiplayer_rise_unwitnessed_corpse_never_destroys_the_new_keeper() {
    let (_, witness, other) = river_declarations();
    assert!(!other.iter().any(|m| m.is(Opcode::DestroyEntity)));
    assert_eq!(other[3..9], witness[5..11]);
    let mut model = WireClientModel::default();
    model.ingest(&other[..9], halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK);
    for (actor, slot, base) in [(6532, 52, 6606), (6533, 62, 6608)] {
        assert_eq!(model.slots[&slot], actor);
        let buffs = &model.actors[&actor].buffs;
        assert_eq!(buffs[&base].prefix.definition, 177);
        assert_eq!(buffs[&(base + 1)].prefix.definition, 27);
    }
}

fn shielded_lance() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Lance", 3.);
    {
        let mut r = d.seat.room.lock().unwrap();
        // Supply the native flask inventory without changing Fold turret rules.
        let mut starter = halcyon_sim::World::new(7, 6);
        starter.use_six_human_roster().unwrap();
        starter.use_aral_lane().unwrap();
        r.world.entities[0].aral_inventory = starter.entities[0].aral_inventory.take();
        r.world.practice_add_levels(d.source, 11).unwrap();
        r.world
            .entities
            .set_position(0, Position { x: 15.06, y: 1.93 });
    }
    d.seat.disconnect();
    d.seat.connect();
    d.order(Command::ActivateHealingFlask { instance: 2000 });
    d
}

fn shielded_hit(d: &Duel, tick: u64, amount: f32) {
    let b = batch(&d.seat, tick);
    let deltas: Vec<_> = b
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|a| a.actor == OWNER && a.resource() == ActorResource::Barrier)
        .map(|a| (a.set_mode, a.value.to_bits()))
        .collect();
    assert_eq!(deltas, [(0, amount.to_bits())]);
    assert!(impacts(&d.seat, 2015, OWNER).is_empty());
}

async fn check_flask(d: &mut Duel, remaining: f32) {
    for m in snapshots(d).await {
        let a = &m.actors[&OWNER];
        assert_eq!(
            (a.hp.to_bits(), a.barrier.to_bits()),
            (2609.04f32.to_bits(), remaining.to_bits())
        );
    }
}

#[tokio::test]
async fn fold_first_shielded_shot_debits_only_the_barrier() {
    let mut d = shielded_lance();
    walk(&mut d, 15);
    shielded_hit(&d, 717, -99.994995);
    check_flask(&mut d, 400.005).await;
}

#[tokio::test]
async fn fold_shielded_second_shot_inherits_the_first_ramp_through_rejoin() {
    let mut d = shielded_lance();
    walk(&mut d, 15);
    check_flask(&mut d, 400.005).await;
    walk(&mut d, 20);
    shielded_hit(&d, 737, -162.49188);
    check_flask(&mut d, 237.51312).await;
}

#[tokio::test]
async fn fold_third_shielded_shot_reaches_the_cap_without_a_health_impact() {
    let mut d = shielded_lance();
    for (tick, amount, remaining) in [
        (717, -99.994995, 400.005),
        (737, -162.49188, 237.51312),
        (757, -224.98875, 12.524368),
    ] {
        let ticks = tick - d.tick();
        walk(&mut d, ticks as usize);
        shielded_hit(&d, tick, amount);
        check_flask(&mut d, remaining).await;
    }
}

// The side wave is stationary. Keep it at its first waypoint while the
// assigned bot evaluates a previous order at nearly the same home radius.
async fn side_rally(hero: usize, front: Position, decisions: u64) {
    let mut d = interruptions::rise("Ringo");
    // The next side wave after the 35s opening arrives at 44s.
    walk(&mut d, 179);
    assert_eq!(d.tick(), 880);
    let pos = Position { x: -76., y: 0. };
    let actor = {
        let mut r = d.seat.room.lock().unwrap();
        r.world.set_5v5_jungle_assignment(hero, false);
        let e = &mut r.world.entities;
        e[hero].bot = true;
        e.set_position(hero, pos);
        e.set_order(hero, Command::MoveTo(front));
        e[hero].id
    };
    d.seat.disconnect();
    d.seat.connect();
    let id = u32::from(wire_id(actor));
    let slot = *d
        .seat
        .model
        .slots
        .iter()
        .find(|&(_, a)| *a == id)
        .unwrap()
        .0;
    let start = d.seat.history.len();
    for _ in 0..12 {
        {
            let mut r = d.seat.room.lock().unwrap();
            let e = &mut r.world.entities;
            let i = (0..e.len())
                .find(|&i| {
                    e[i].kind == Kind::Minion
                        && e[i].team == 0
                        && e.solo_side(i) == e.solo_side(hero)
                })
                .unwrap();
            e.set_position(i, front);
        }
        walk(&mut d, 1);
        let r = d.seat.room.lock().unwrap();
        assert_eq!(r.world.entities.order(hero), Command::MoveTo(front));
    }
    assert_eq!(
        d.seat.room.lock().unwrap().world.bot_bt_tick_count(actor),
        Some(decisions)
    );
    for m in records(&d.seat, start) {
        if m.is(Opcode::MoveTo) {
            let a = MoveToBody::read_body(&m.body).unwrap();
            if a.selector == slot {
                assert_eq!((a.x, a.y), (front.x, front.y));
            }
        } else if m.is(Opcode::StopActor) {
            assert_ne!(StopActorBody::read_body(&m.body).unwrap().actor, id);
        }
    }
    for model in snapshots(&mut d).await {
        let a = &model.actors[&id];
        assert_eq!((a.position[0], a.position[2]), (-76., 0.));
    }
}

#[tokio::test]
async fn rise_south_rally_does_not_reverse_at_the_wave_radius() {
    side_rally(2, Position { x: -75., y: -5. }, 2).await;
}

#[tokio::test]
async fn rise_north_rally_survives_three_bot_decisions_across_the_radius() {
    side_rally(4, Position { x: -77., y: 5. }, 3).await;
}
