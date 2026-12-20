//! ARAL 04, actor 1500 versus Rona 1501. The recording contains the
//! server's target play, so the matching request is reconstructed from it.
use super::*;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffDefinition, ImpactBody, LevelUpBody, ModifyCooldownBody,
    PlayTargetAbilityBody,
};
use halcyon_sim::BasicItem;
use std::num::NonZeroU8;

type Samples = BTreeMap<usize, Message>;
const EDGE_TOLERANCE: f32 = 0.004;

fn samples() -> Samples {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/ardan_strike.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}

fn position(m: &Message) -> Position {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn request(r: &mut Room, m: &Message, target: u32) {
    let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
    let command = RequestTargetAbilityBody {
        selector: play.selector,
        target,
    }
    .encode_padded();
    assert!(r.receive(0, 0, command).unwrap().is_empty());
    assert!(
        r.seats[0].native_abilities.catalog_cast.is_some(),
        "missing cast on {target}"
    );
}

fn padded(m: &Message) -> Message {
    let mut out = m.clone();
    out.pad_transport_body();
    out
}

fn setup(r: &mut Room, f: &Samples) {
    if r.world.entities[1].type_id == EntityTemplate::Rona.as_raw() {
        let opponent_home = r.world.entities.position(3);
        r.world.entities.set_position(1, opponent_home);
        r.world.purchase(2, BasicItem::StormguardBanner).unwrap();
    }
    let home = r.world.entities.position(2);
    r.world.entities.set_position(0, home);
    r.world.entities.set_gold(0, 20_000);
    for _ in 0..2 {
        r.world.purchase(1, BasicItem::WeaponBlade).unwrap();
    }
    r.world.entities.set_level(0, 4);
    r.world.entities.set_ability_ranks(0, [1, 3, 0]);
    r.world
        .set_named_talent(
            1,
            Some(("Talent_Ardan_KnockoutPunch", NonZeroU8::MIN)),
            GameData::builtin(),
        )
        .unwrap();
    r.world.entities.set_position(0, position(&f[&3514]));
    r.world.entities.set_position(1, position(&f[&3454]));
    // #3353..54 grants 1.5s of reciprocal sight, still live 1.21s
    // later at the play. Keep the two actors in sight across the brush
    // without replaying an earlier fight or its damage.
    for (eye, target) in [(2, 1), (3, 0)] {
        let pos = r.world.entities.position(target);
        r.world.entities.set_position(eye, pos);
    }
    r.visible[1].extend([1, 2]);
}

fn hit(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
        .filter(|i| i.source == 1500 && i.operand < 0.)
}

fn cooldown(m: &Message) -> Option<ModifyCooldownBody> {
    m.is(Opcode::ModifyCooldown)
        .then(|| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|c| c.owner == 1500)
}

fn meter(m: &Message) -> bool {
    ResourceChange::read(m)
        .is_some_and(|c| c.actor == 1500 && c.resource() == ActorResource::SecondaryResource)
}

fn check_move(m: &Message, expected: &Message) {
    let actual = m
        .forced_move()
        .unwrap_or_else(|| panic!("no forced move in {m:?}"));
    let sample = expected.forced_move().unwrap();
    assert_eq!(
        (actual.actor, actual.mode, actual.speed),
        (sample.actor, sample.mode, sample.speed)
    );
    // The native lane edge is quantized in the recording. The intersection
    // of the host's ground polygons may differ by a few millimetres.
    let tolerance = if actual.actor == 1500 {
        0.001
    } else {
        EDGE_TOLERANCE
    };
    assert!(
        actual
            .destination
            .into_iter()
            .zip(sample.destination)
            .all(|(a, b)| (a - b).abs() < tolerance),
        "{actual:?} vs {sample:?}"
    );
}

fn check_rage(m: &Message, expected: &Message) {
    let actual = ResourceChange::read(m).unwrap_or_else(|| panic!("expected bloodrage, got {m:?}"));
    let mut sample = ResourceChange::read(expected).unwrap();
    assert!(
        (actual.value - sample.value).abs() < 0.00001,
        "{actual:?} vs {sample:?}"
    );
    sample.value = actual.value;
    assert_eq!(actual, sample);
}

fn check_hit(m: &Message, expected: &Message, target: u32) {
    let actual = hit(m).unwrap();
    let mut sample = hit(expected).unwrap();
    assert!(
        (sample.operand - actual.operand).abs() < 0.001,
        "{actual:?} vs {sample:?}"
    );
    sample.target = target;
    sample.operand = actual.operand;
    assert_eq!(actual, sample);
}

fn check_grant(m: &Message, expected: &Message) {
    let actual = grant(m)
        .unwrap_or_else(|| panic!("no buff in {m:?}"))
        .prefix;
    let sample = grant(expected).unwrap().prefix;
    assert_eq!(
        (actual.source, actual.target, actual.definition),
        (sample.source, sample.target, sample.definition)
    );
    let duration_error = if sample.definition == BuffDefinition::DisplacementLock.as_raw() {
        EDGE_TOLERANCE / 20.
    } else {
        0.0001
    };
    assert!(
        (actual.duration() - sample.duration()).abs() < duration_error,
        "{actual:?} vs {sample:?}"
    );
}

fn levels(r: &mut Room, level: u8) {
    r.world.entities.set_xp(0, 0.);
    for current in 4..level {
        let needed = r.world.native_xp_required(current).unwrap();
        r.world.award_mode_pace(0, needed);
    }
    assert_eq!(r.world.entities.level(0), level);
}

fn infusion(r: &mut Room, id: u32, item: BasicItem) {
    let instance = r.world.purchase(id, item).unwrap().granted.instance;
    r.world
        .command(id, Command::ConsumeInfusion { instance })
        .unwrap();
}

fn equip(r: &mut Room, f: &Samples, level: u8) {
    let homes = [r.world.entities.position(2), r.world.entities.position(3)];
    setup(r, f);
    levels(r, level);
    r.world.entities.set_position(0, homes[0]);
    r.world.purchase(1, BasicItem::Sorrowblade).unwrap();
    r.world.purchase(1, BasicItem::Bonesaw).unwrap();
    if level == 12 {
        infusion(r, 1, BasicItem::WeaponInfusion);
    } else {
        r.world.entities.set_position(1, homes[1]);
        infusion(r, 2, BasicItem::CrystalInfusion);
    }
    r.world.entities.set_ability_ranks(0, [3, 5, 2]);
}

fn check_shred(sent: &[Message], original: &Samples, n: usize, target: u32, anchor: Option<u32>) {
    let applied = grant(&sent[0]).unwrap().prefix;
    let sample = grant(&original[&n]).unwrap().prefix;
    assert_eq!(
        (
            applied.definition,
            applied.source,
            applied.target,
            applied.duration_bits
        ),
        (
            sample.definition,
            sample.source,
            target,
            sample.duration_bits
        )
    );
    let attribute = |m: &Message| {
        assert!(m.is(Opcode::ModifyActorAttribute));
        AttributeChange::read_exact_or_padded(&m.body).unwrap()
    };
    let mut expected = attribute(&original[&(n + 1)]);
    expected.actor = target;
    expected.source = anchor.unwrap_or(applied.instance);
    assert_eq!(attribute(&sent[1]), expected);
}

fn strike_stationary_minion(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    i: usize,
    f: &Samples,
    before: usize,
    play: usize,
) -> Vec<Message> {
    let target = u32::from(wire_id(r.world.entities[i].id));
    r.world.entities.set_max_hp(i, 3000.);
    r.world.entities.set_hp(i, 3000.);
    let victim = position(&f[&before]);
    r.world.entities.set_position(i, victim);
    r.world.entities.set_position(2, victim);
    r.world.entities.set_position(0, position(&f[&(play + 1)]));
    declare_victim(r, i, 52);
    request(r, &f[&play], target);
    let mut sent = Vec::new();
    // Each minion position is repeated exactly at the knockback anchor.
    // Pin this sample in place until impact while the caster travels.
    for _ in 0..10 {
        r.world.entities.set_order(i, Command::Stop);
        r.world.entities.set_position(i, victim);
        sent.extend(advance(r, rx, 1));
        if sent.iter().any(|m| hit(m).is_some()) {
            break;
        }
    }
    sent
}

#[tokio::test]
async fn ardan_strike_minion_dash_uses_the_launch_and_landing_positions() {
    let f = samples();
    aral(EntityTemplate::Ardan, |r, rx| {
        equip(r, &f, 12);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 3 * TICK_HZ + 1);
        let i = r
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 1)
            .unwrap();
        let target = u32::from(wire_id(r.world.entities[i].id));
        assert_eq!(position(&f[&86667]), position(&f[&86715]));
        let sent = strike_stationary_minion(r, rx, i, &f, 86667, 86701);
        let dash = sent
            .iter()
            .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
            .unwrap();
        check_move(&sent[dash], &f[&86703]);
        let at = sent
            .iter()
            .position(|m| hit(m).is_some_and(|h| h.target == target))
            .unwrap();
        check_hit(&sent[at], &f[&86710], target);
        check_shred(&sent[at + 1..], &f, 86711, target, None);
        check_hit(&sent[at + 3], &f[&86713], target);
        let push = sent[at + 4].forced_move().unwrap();
        let original = f[&86714].forced_move().unwrap();
        assert_eq!(
            (push.actor, push.speed, push.mode),
            (target, original.speed, original.mode)
        );
        near(push.destination, original.destination);
        assert_eq!(position(&sent[at + 5]), position(&f[&86715]));
        check_timer(&sent[at + 7], &f[&86717]);
    });
}

#[tokio::test]
async fn ardan_strike_against_infused_ringo_shreds_after_weapon_and_before_crystal() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Ringo),
        |r, rx| {
            // ARAL 04 #47506, #47656 and #48403. Both reach level ten
            // before the strike. The other seats only provide line of sight.
            equip(r, &f, 10);
            let enemy = position(&f[&51335]);
            let caster = position(&f[&51358]);
            for (actor, p) in [(1, enemy), (2, enemy), (0, caster), (3, caster)] {
                r.world.entities.set_position(actor, p);
            }
            advance(r, rx, 1);
            request(r, &f[&51357], 1501);
            let before = r.world.entities.hp(1);
            let sent = advance(r, rx, 10);
            assert!(r.world.visible_index(0, 1));
            let expected = hit(&f[&51421]).unwrap().operand + hit(&f[&51424]).unwrap().operand;
            assert!((r.world.entities.hp(1) - before - expected).abs() < 0.001);
            let at = sent.iter().position(|m| hit(m).is_some()).unwrap();
            let dash = sent
                .iter()
                .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                .unwrap();
            check_move(&sent[dash], &f[&51359]);
            check_hit(&sent[at], &f[&51421], 1501);
            check_shred(&sent[at + 1..], &f, 51422, 1501, None);
            check_hit(&sent[at + 3], &f[&51424], 1501);
            let push = sent[at + 4].forced_move().unwrap();
            let want = f[&51425].forced_move().unwrap();
            assert_eq!(
                (push.actor, push.speed, push.mode),
                (1501, want.speed, want.mode)
            );
            near(push.destination, want.destination);
            assert_eq!(position(&sent[at + 5]), position(&f[&51426]));
            check_timer(&sent[at + 7], &f[&51428]);
        },
    );
}

#[tokio::test]
async fn ardan_strike_against_exposed_tower_stops_further_back_and_never_displaces() {
    let f = samples();
    aral(EntityTemplate::Ardan, |r, rx| {
        // #38520, #56446, #73747. Tower 2014 has 32 + 3 * 13
        // defenses. The outer tower lost its last HP at #64394.
        let home = r.world.entities.position(2);
        r.world.entities.set_position(0, home);
        for second in [240, 360, 480] {
            r.world.tick = second * TICK_HZ + TICK_HZ / 10 - 1;
            advance(r, rx, 1);
        }
        let tower_index = |r: &Room, id| {
            r.world
                .entities
                .iter()
                .position(|e| u32::from(wire_id(e.id)) == id)
                .unwrap()
        };
        let old = halcyon_protocol::DeathBody::read_body(&f[&64394].body)
            .unwrap()
            .victim;
        let fallen = tower_index(r, old);
        r.world.entities.set_hp(fallen, 0.);
        let index = tower_index(r, 2014);
        let slot = r
            .world
            .aral_structure_slot(r.world.entities[index].id)
            .unwrap();
        r.world.entities.set_position(2, home);
        equip(r, &f, 12);
        r.world.entities.set_position(0, position(&f[&90462]));
        declare_victim(r, index, slot);
        request(r, &f[&90461], 2014);
        let sent = advance(r, rx, 5);
        let dash = sent
            .iter()
            .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
            .unwrap();
        check_move(&sent[dash], &f[&90463]);
        let at = sent
            .iter()
            .position(|m| hit(m).is_some_and(|h| h.target == 2014))
            .unwrap();
        check_grant(&sent[at - 1], &f[&90482]);
        check_hit(&sent[at], &f[&90483], 2014);
        check_grant(&sent[at + 1], &f[&90484]);
        check_shred(&sent[at + 2..], &f, 90485, 2014, None);
        check_hit(&sent[at + 4], &f[&90487], 2014);
        check_grant(&sent[at + 5], &f[&90488]);
        assert!(
            !sent
                .iter()
                .filter_map(Message::forced_move)
                .any(|d| d.actor == 2014)
        );
        assert_eq!(
            sent.iter()
                .filter_map(grant)
                .filter(|g| g.prefix.definition == grant(&f[&90482]).unwrap().prefix.definition)
                .count(),
            1
        );
        check_timer(&sent[at + 6], &f[&90489]);
    });
}

#[tokio::test]
async fn ardan_basic_attack_applies_each_bonesaw_layer_before_ronas_constant_bloodrage() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Rona),
        |r, rx| {
            let home = r.world.entities.position(3);
            equip(r, &f, 12);
            // #61995, #62194 and #62250, including the consumed Banner.
            r.world.entities.set_position(1, home);
            r.world.entities.set_gold(1, 20_000);
            for item in [
                BasicItem::Stormcrown,
                BasicItem::Pulseweave,
                BasicItem::JourneyBoots,
            ] {
                r.world.purchase(2, item).unwrap();
            }
            assert!((r.world.entities.max_hp(1) - 3613.08).abs() < 0.001);
            r.world.entities.set_position(0, Position { x: 0., y: 4. });
            r.world.entities.set_position(1, Position { x: 1., y: 4. });
            advance(r, rx, 1);
            r.world.command(1, Command::Attack(2)).unwrap();
            let sent = advance(r, rx, 3 * TICK_HZ);
            let word = hit(&f[&84236]).unwrap().word;
            let mut attacks = sent
                .iter()
                .enumerate()
                .filter(|(_, m)| hit(m).is_some_and(|b| b.target == 1501 && b.word == word));
            let mut first = None;
            for n in [84236, 84301, 84363, 84425, 84477, 84584] {
                let (at, m) = attacks
                    .next()
                    .unwrap_or_else(|| panic!("missing attack #{n}"));
                check_hit(m, &f[&n], 1501);
                assert_eq!(padded(&sent[at + 1]), f[&(n + 1)]);
                if n == 84584 {
                    // The sixth application replaces the oldest stack.
                    check_grant(&sent[at + 2], &f[&(n + 2)]);
                    check_rage(&sent[at + 3], &f[&(n + 3)]);
                } else {
                    check_shred(&sent[at + 2..], &f, n + 2, 1501, first);
                    first.get_or_insert(grant(&sent[at + 2]).unwrap().prefix.instance);
                    check_rage(&sent[at + 4], &f[&(n + 4)]);
                }
            }
        },
    );
}

#[test]
fn ardan_strike_shared_attack_timer_tracks_all_recorded_level_and_item_changes() {
    let f = samples();
    let mut count = 0;
    let mut level = 4;
    let mut bonus = 0.;
    for (n, m) in &f {
        if m.is(Opcode::LevelUp) {
            let up = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
            if up.actor == 1500 {
                level += up.operand;
            }
        }
        if m.is(Opcode::ModifyActorAttribute) {
            let a = AttributeChange::read_exact_or_padded(&m.body).unwrap();
            if a.actor == 1500 && a.index == u8::from(halcyon_sim::NativeItemStat::AttackSpeed) {
                bonus += a.value;
            }
        }
        if let Some(timer) = cooldown(m).filter(|c| c.key == cooldown(&f[&3536]).unwrap().key) {
            let speed = 1. + (level - 1) as f32 * 0.033 + bonus;
            assert!(
                (timer.value * speed - 0.49).abs() < 0.00001,
                "#{n}: {timer:?}, {speed}"
            );
            count += 1;
        }
    }
    assert_eq!((count, level), (31, 12));
}

fn check_timer(m: &Message, sample: &Message) {
    let actual = cooldown(m).unwrap_or_else(|| panic!("no recovery in {m:?}"));
    let expected = cooldown(sample).unwrap();
    assert_eq!((actual.key, actual.mode), (expected.key, expected.mode));
    assert!(
        (actual.value - expected.value).abs() < 0.00001,
        "{actual:?} vs {expected:?}"
    );
}

fn check_opening(sent: &[Message], f: &Samples) {
    let plays = sent
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::PlayTargetAbility))
        .collect::<Vec<_>>();
    assert_eq!(plays.len(), 1, "{sent:?}");
    let (n, play) = plays[0];
    assert_eq!(padded(play), f[&3513]);
    assert_eq!(padded(&sent[n + 1]), f[&3514]);
    check_move(&sent[n + 2], &f[&3515]);
    assert_eq!(padded(&sent[n + 3]), f[&3516]);
    let hits = sent
        .iter()
        .enumerate()
        .filter(|(_, m)| hit(m).is_some())
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    assert_eq!(hits.len(), 2, "{sent:?}");
    let (a, b) = (hits[0], hits[1]);
    check_grant(&sent[a - 2], &f[&3527]);
    check_grant(&sent[a - 1], &f[&3528]);
    check_hit(&sent[a], &f[&3529], 1501);
    check_rage(&sent[a + 1], &f[&3530]);
    assert_eq!(b, a + 2);
    check_hit(&sent[b], &f[&3531], 1501);
    check_rage(&sent[b + 1], &f[&3532]);
    check_move(&sent[b + 2], &f[&3533]);
    assert_eq!(padded(&sent[b + 3]), f[&3534]);
    check_grant(&sent[b + 4], &f[&3535]);
    let locks = sent.iter().filter_map(cooldown).collect::<Vec<_>>();
    assert_eq!(locks.len(), 1, "{sent:?}");
    check_timer(&sent[b + 5], &f[&3536]);
}

#[tokio::test]
async fn ardan_strike_melee_minions_use_both_rank_and_overdrive_without_a_dash_or_sight() {
    let f = samples();
    for (play, before, impact, level, rank) in
        [(30991, 30976, 31023, 7, 4), (45476, 45425, 45497, 9, 5)]
    {
        aral(EntityTemplate::Ardan, |r, rx| {
            setup(r, &f);
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 3 * TICK_HZ + 1);
            r.world.entities.set_position(1, Position { x: 48., y: 2. });
            // The same two Weapon Blades, with normal level growth to
            // 133 and 144 WP. The lane targets have zero armor and shield.
            levels(r, level);
            r.world.entities.set_ability_ranks(0, [1, rank, 1]);
            let i = r
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap();
            let target = u32::from(wire_id(r.world.entities[i].id));
            let sent = strike_stationary_minion(r, rx, i, &f, before, play);
            let at = sent
                .iter()
                .position(|m| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|p| p.actor == 1500)
                })
                .unwrap();
            let mut expected = PlayTargetAbilityBody::read_exact_or_padded(&f[&play].body).unwrap();
            expected.target = target;
            assert_eq!(
                PlayTargetAbilityBody::read_exact_or_padded(&sent[at].body).unwrap(),
                expected
            );
            assert_eq!(padded(&sent[at + 1]), f[&(play + 1)]);
            assert!(
                !sent
                    .iter()
                    .filter_map(Message::forced_move)
                    .any(|d| d.actor == 1500)
            );
            let hits = sent
                .iter()
                .enumerate()
                .filter(|(_, m)| hit(m).is_some())
                .map(|(n, _)| n)
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 2, "#{play}: {sent:?}");
            let n = hits[0];
            check_hit(&sent[n], &f[&impact], target);
            check_hit(&sent[n + 1], &f[&(impact + 1)], target);
            let push = sent[n + 2].forced_move().unwrap();
            assert_eq!(push.actor, target);
            let original = f[&(impact + 2)].forced_move().unwrap();
            assert_eq!((push.speed, push.mode), (original.speed, original.mode));
            near(push.destination, original.destination);
            assert_eq!(position(&sent[n + 3]), position(&f[&(impact + 3)]));
            let lock = grant(&sent[n + 4]).unwrap().prefix;
            let sample = grant(&f[&(impact + 4)]).unwrap().prefix;
            assert_eq!(
                (
                    lock.target,
                    lock.source,
                    lock.definition,
                    lock.duration_bits
                ),
                (
                    target,
                    sample.source,
                    sample.definition,
                    sample.duration_bits
                )
            );
            check_timer(&sent[n + 5], &f[&(impact + 5)]);
            assert!(!sent.iter().filter_map(grant).any(|b| {
                let p = b.prefix;
                (p.source == 1500 || p.target == 1500)
                    && p.definition == grant(&f[&3527]).unwrap().prefix.definition
            }));
        });
    }
}

#[tokio::test]
async fn ardan_strike_rejoins_on_a_sample_then_enters_enemy_sight_once() {
    fn join(r: &mut Room, seat: usize) -> (Vec<Message>, mpsc::Receiver<Delivery>) {
        let player = r.players[seat];
        let (tx, rx) = mpsc::channel(128);
        let (index, channel, _, _) = r.attach(player, tx, watch::channel(false).0).unwrap();
        assert_eq!((index, channel), (seat, 0));
        let mut opening = Vec::new();
        for message in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            halcyon_protocol::ConfirmSceneOwnerBody {
                actor: u32::from(wire_id(r.world.entities[seat].id)),
                flag: 1,
            }
            .encode_padded(),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            opening.extend(r.receive(seat, channel, message).unwrap());
        }
        r.seats[seat].world_actor_written = true;
        (opening, rx)
    }
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Rona),
        |r, rx| {
            setup(r, &f);
            let (_, mut peer) = join(r, 1);
            advance(r, rx, 1);
            request(r, &f[&3513], 1501);
            let first = (0..16)
                .find_map(|_| advance(r, rx, 1).into_iter().find(meter))
                .expect("first resource 3 sample");
            assert_eq!(padded(&first), f[&3573]);
            let current = ResourceChange::read(&first).unwrap().value;
            assert!(current.is_sign_negative());
            assert_eq!(r.world.actor_secondary_resource(1), Some((current, 18.)));
            r.detach(0, 0, 1);
            let (opening, mut owner) = join(r, 0);
            let hero = opening
                .iter()
                .filter(|m| m.is(Opcode::HeroSpawn))
                .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
                .find(|h| h.actor == 1500)
                .unwrap();
            assert_eq!((hero.alt_energy, hero.max_alt_energy), (current, 18.));
            assert!(!opening.iter().any(meter));
            assert!(!advance(r, &mut owner, 1).iter().any(meter));
            // Make the upcoming pulse coincide with a fresh 042B.
            while peer.try_recv().is_ok() {}
            assert!(r.visible[1].remove(&1));
            r.visibility_rows[1].remove(&(1, 1));
            let owner_batch = advance(r, &mut owner, 1);
            let enemy_batch = std::iter::from_fn(|| peer.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>();
            assert!(
                enemy_batch.iter().any(|m| m.is(Opcode::ModifyVisibility)
                    && m.body.starts_with(&1500u32.to_be_bytes()))
            );
            assert!(!enemy_batch.iter().any(|m| m.is(Opcode::HeroSpawn)));
            let (balance, _) = r.world.actor_secondary_resource(1).unwrap();
            assert_eq!(balance, 0.);
            for (side, records) in [owner_batch, enemy_batch].into_iter().enumerate() {
                let changes = records
                    .iter()
                    .filter(|m| meter(m))
                    .filter_map(ResourceChange::read)
                    .collect::<Vec<_>>();
                assert_eq!(
                    changes.len(),
                    1,
                    "side {side}, visible={}, known={}, confirmed={}, opcodes {:?}",
                    r.visible[side].contains(&1),
                    r.scene_views[side].knows(1),
                    r.seats[side].preamble.confirmed(),
                    records.iter().map(|m| m.opcode).collect::<Vec<_>>()
                );
                assert_eq!((changes[0].set_mode, changes[0].value), (1, balance));
            }
            let death = r.world.apply_true_damage(1, 50000.);
            r.replicate(&death);
            while peer.try_recv().is_ok() {}
            let after = advance(r, &mut owner, 2);
            let changes = after
                .iter()
                .filter(|m| meter(m))
                .filter_map(ResourceChange::read)
                .collect::<Vec<_>>();
            assert_eq!(changes.len(), 1);
            assert_eq!(
                (changes[0].set_mode, changes[0].value),
                (1, r.world.actor_secondary_resource(1).unwrap().0)
            );
            assert!(
                !std::iter::from_fn(|| peer.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .any(|m| meter(&m))
            );
        },
    );
}

#[tokio::test]
async fn ardan_strike_lands_before_the_first_meter_sample_and_default_attack_reduction() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Rona),
        |r, rx| {
            setup(r, &f);
            let mut peer = watch_from(r, 1);
            advance(r, rx, 1);
            while peer.try_recv().is_ok() {}
            let mut observer = r.test_spectator(&[0, 1]);
            request(r, &f[&3513], 1501);
            let mut sent = advance(r, rx, 1);
            assert!(!sent.iter().any(|m| hit(m).is_some()));
            for _ in 0..4 {
                if sent.iter().any(|m| hit(m).is_some()) {
                    break;
                }
                sent.extend(advance(r, rx, 1));
            }
            let mut other = Vec::new();
            while let Ok(batch) = peer.try_recv() {
                other.extend(batch.into_records());
            }
            for view in [&sent, &other] {
                check_opening(view, &f);
                assert!(!view.iter().any(meter));
            }
            // The two projections must agree even when Rona gains rage
            // between the crystal impact and the actual displacement.
            let watched = std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect::<Vec<_>>();
            let at = |events: &[Message]| events.iter().rposition(|m| hit(m).is_some()).unwrap();
            let (seat, spectator) = (at(&sent), at(&watched));
            assert_eq!(watched[spectator..spectator + 6], sent[seat..seat + 6]);
            let before = advance(r, rx, TICK_HZ / 5 - 1);
            assert!(!before.iter().any(meter));
            let first = advance(r, rx, 1);
            assert_eq!(
                first
                    .iter()
                    .filter(|m| meter(m))
                    .map(padded)
                    .collect::<Vec<_>>(),
                [f[&3573].clone()]
            );

            // An actual subsequent default attack, not either B damage packet,
            // is responsible for the -0.9 adjustment in #3676.
            let p = r.world.entities.position(0);
            r.world.entities.set_position(
                1,
                Position {
                    x: p.x + 1.,
                    y: p.y,
                },
            );
            r.world.command(1, Command::Attack(2)).unwrap();
            let basic = advance(r, rx, TICK_HZ);
            let k = basic.iter().position(|m| hit(m).is_some()).unwrap();
            check_hit(&basic[k], &f[&3675], 1501);
            assert_eq!(padded(&basic[k + 1]), f[&3676]);
            check_rage(&basic[k + 2], &f[&3677]);
        },
    );
}

#[tokio::test]
async fn ardan_strike_without_knockout_scales_only_the_crystal_hit_with_crystal_power() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Ardan,
        Some(EntityTemplate::Rona),
        |r, rx| {
            let home = r.world.entities.position(2);
            setup(r, &f);
            r.world
                .set_named_talent(1, None, GameData::builtin())
                .unwrap();
            r.world.entities.set_position(0, home);
            r.world.purchase(1, BasicItem::CrystalBit).unwrap();
            r.world.entities.set_position(0, position(&f[&3514]));
            advance(r, rx, 1);
            request(r, &f[&3513], 1501);
            let sent = advance(r, rx, 5);
            let at = sent.iter().position(|m| hit(m).is_some()).unwrap();
            // Synthetic loadout. Removing the 10% talent affects both hits.
            // The 15 CP from one Bit adds 6 to rank three's base 180.
            let weapon = hit(&f[&3529]).unwrap().operand / 1.1;
            let crystal = hit(&f[&3531]).unwrap().operand / 1.1 * 186. / 180.;
            assert!((hit(&sent[at]).unwrap().operand - weapon).abs() < 0.001);
            check_rage(&sent[at + 1], &f[&3530]);
            assert!((hit(&sent[at + 2]).unwrap().operand - crystal).abs() < 0.001);
            let gain = ResourceChange::read(&sent[at + 3]).unwrap();
            assert!((gain.value - 35. * 186. / 1414.84).abs() < 0.00001);
            check_timer(&sent[at + 4], &f[&3536]);
            assert!(
                !sent
                    .iter()
                    .filter_map(Message::forced_move)
                    .any(|d| d.actor == 1501)
            );
            assert!(
                !sent
                    .iter()
                    .filter_map(grant)
                    .any(|b| b.prefix.definition == BuffDefinition::DisplacementLock.as_raw())
            );
        },
    );
}

#[tokio::test]
async fn ardan_strike_loses_a_victim_who_dies_in_flight() {
    let f = samples();
    aral(EntityTemplate::Ardan, |r, rx| {
        setup(r, &f);
        advance(r, rx, 1);
        request(r, &f[&3513], 1501);
        let release = advance(r, rx, 1);
        assert!(
            release
                .iter()
                .filter_map(Message::forced_move)
                .any(|d| d.actor == 1500)
        );
        r.world.entities.set_hp(1, 0.);
        let respawn = r.world.tick + 2 * TICK_HZ;
        r.world.entities.set_respawn(1, respawn);
        let sent = advance(r, rx, TICK_HZ / 2);
        assert!(
            !sent
                .iter()
                .any(|m| hit(m).is_some() || cooldown(m).is_some())
        );
        assert!(
            !sent
                .iter()
                .filter_map(Message::forced_move)
                .any(|d| d.actor == 1501)
        );
        assert!(sent.iter().any(meter));
    });
}
