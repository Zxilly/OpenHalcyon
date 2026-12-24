//! ARAL 02 and 04. The control connection is seat 0. Actor identifiers
//! and viewer slots change, the shape and order of messages do not.
use super::*;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody,
};
use halcyon_sim::{NativeItemStat, ProjectileDefinition};

const ORIGINAL: &str = include_str!("../../../modes/aral/fixtures/ringo_casts.tsv");

fn samples(game: u8) -> BTreeMap<usize, Message> {
    fixtures::indexed(ORIGINAL)
        .filter(|(g, _, _)| *g == game)
        .map(|(_, i, m)| (i, m))
        .collect()
}

fn play(m: &Message) -> Option<PlayTargetAbilityBody> {
    m.is(Opcode::PlayTargetAbility)
        .then(|| PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap())
}

fn shot(m: &Message) -> Option<ProjectileFire<'_, 1, 3>> {
    tracked(m).filter(|p| p.operand == ProjectileDefinition::RingoAchilles as u16)
}

fn debit(m: &Message) -> Option<ResourceChange> {
    ResourceChange::read(m)
        .filter(|d| d.actor == 1500 && d.resource() == ActorResource::Energy && d.value < 0.)
}

fn speed(m: &Message) -> Option<AttributeChange> {
    AttributeChange::read(m)
        .filter(|a| a.actor == 1500 && a.index == NativeItemStat::AttackSpeed.wire_index())
}

fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}

fn cast(r: &mut Room, rank: u8, slot: AbilitySlot) {
    let (ranks, selector, target) = match slot {
        AbilitySlot::A => ([rank, 0, 0], 0, 1501),
        AbilitySlot::B => ([0, rank, 0], 1, u32::MAX),
        AbilitySlot::C => unreachable!(),
    };
    r.world.entities.set_ability_ranks(0, ranks);
    r.world.entities.set_energy(0, 200.);
    let request = RequestTargetAbilityBody { target, selector }.encode_padded();
    assert!(r.receive(0, 0, request).unwrap().is_empty());
    assert!(r.seats[0].native_abilities.catalog_cast.is_some());
}

fn check_play(
    sent: &[Message],
    original: &BTreeMap<usize, Message>,
    packet: usize,
    slot: AbilitySlot,
) -> usize {
    let start = sent.iter().position(|m| play(m).is_some()).expect("play");
    let mut expected = play(&original[&packet]).unwrap();
    expected.actor = 1500;
    if slot == AbilitySlot::A {
        expected.target = 1501;
    }
    assert_eq!(play(&sent[start]), Some(expected));
    let mut cost = ResourceChange::read(&original[&(packet - 1)])
        .or_else(|| ResourceChange::read(&original[&(packet - 2)]))
        .unwrap();
    cost.actor = 1500;
    assert_eq!(debit(&sent[start - 1]), Some(cost));
    assert_eq!(sent.iter().filter_map(play).count(), 1);
    assert_eq!(sent.iter().filter_map(debit).count(), 1);
    start
}

fn check_grant(m: &Message, original: &Message, source: u32, target: u32) {
    let actual = grant(m).unwrap_or_else(|| panic!("expected grant, got {m:?}"));
    let sample = grant(original).unwrap();
    let mut want = sample.prefix;
    (want.source, want.target, want.instance) = (source, target, actual.prefix.instance);
    assert_eq!(actual.prefix, want);
    assert_eq!(actual.extras, sample.extras);
}

#[tokio::test]
async fn achilles_anchors_then_fires_and_applies_one_contact_slow() {
    let original = samples(4);
    aral(EntityTemplate::Ringo, |r, rx| {
        r.world.entities[0].item_stats.shield_pierce = 1.;
        cast(r, 3, AbilitySlot::A);
        let sent = advance(r, rx, 9);
        let p = check_play(&sent, &original, 3377, AbilitySlot::A);
        assert_eq!(sent[p + 1], Message::position(1500, 0., 4.));
        check_grant(&sent[p + 2], &original[&3379], 1500, 1500);
        check_grant(&sent[p + 3], &original[&3380], 1500, 1500);
        let [fire]: [_; 1] = sent
            .iter()
            .filter_map(shot)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let sample = shot(&original[&3402]).unwrap();
        assert_eq!(
            (fire.profile_word, fire.values, fire.slots),
            (sample.profile_word, sample.values, [16, 16, 17])
        );
        assert!(!sent.iter().any(|m| end(m, fire.projectile).is_some()));
        let h = sent
            .iter()
            .position(|m| {
                impact(m).is_some_and(|i| i.target == 1501 && i.source == 1500 && i.operand < 0.)
            })
            .expect("damage");
        check_grant(&sent[h - 2], &original[&3420], 1501, 1500);
        check_grant(&sent[h - 1], &original[&3421], 1500, 1501);
        let mut expected = impact(&original[&3422]).unwrap();
        (expected.source, expected.target, expected.operand) = (1500, 1501, -170.);
        assert_eq!(impact(&sent[h]), Some(expected));
        let slows: Vec<_> = sent
            .iter()
            .filter(|m| {
                grant(m).is_some_and(|b| b.prefix.definition == Def::RingoAchillesShotSlow.as_raw())
            })
            .collect();
        assert_eq!(slows.len(), 1);
        check_grant(&sent[h + 1], &original[&3424], 1500, 1501);
    });
}

#[tokio::test]
async fn twirling_silver_plays_once_and_reverts_exactly_the_granted_speed() {
    let original = samples(4);
    aral(EntityTemplate::Ringo, |r, rx| {
        cast(r, 1, AbilitySlot::B);
        let sent = advance(r, rx, 82);
        let p = check_play(&sent, &original, 3479, AbilitySlot::B);
        check_grant(&sent[p + 1], &original[&3480], 1500, 1500);
        let mut first = AttributeChange::read(&original[&3481]).unwrap();
        first.actor = 1500;
        let mut last = first;
        last.value = -last.value;
        assert_eq!(
            sent.iter().filter_map(speed).collect::<Vec<_>>(),
            [first, last]
        );
        assert_eq!(speed(&sent[p + 2]), Some(first));
        assert_eq!(
            sent.iter()
                .filter_map(grant)
                .filter(|b| b.prefix.definition == Def::RingoTwirlingSilver.as_raw())
                .count(),
            1
        );
    });
}

#[tokio::test]
async fn twirling_silver_rejoin_and_death_use_the_original_grant_after_learning_a_rank() {
    let original = samples(2);
    aral(EntityTemplate::Ringo, |r, rx| {
        r.world.entities.set_position(1, Position { x: 1., y: 4. });
        let baseline = r.world.hero_stat_layers(0).attack_speed_bonus;
        cast(r, 4, AbilitySlot::B);
        let sent = advance(r, rx, 5);
        let mut applied = AttributeChange::read(&original[&22227]).unwrap();
        applied.actor = 1500;
        assert_eq!(sent.iter().filter_map(speed).collect::<Vec<_>>(), [applied]);
        let silver = |m: &Message| {
            grant(m)
                .map(|g| g.prefix)
                .filter(|p| p.target == 1500 && p.definition == Def::RingoTwirlingSilver.as_raw())
        };
        let [live]: [_; 1] = sent
            .iter()
            .filter_map(silver)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        r.world.entities.set_ability_ranks(0, [0, 5, 0]);
        for team in [0, 1] {
            let mut opening = r.spawn_view(Some(team));
            r.ability_wire
                .append_reconnect_frames(&r.world, team, &mut opening);
            let [resume]: [_; 1] = opening
                .iter()
                .filter_map(silver)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert_eq!(resume.instance, live.instance);
            assert!(resume.duration() > 0. && resume.duration() < live.duration());
            assert_eq!(
                opening_hero(&opening, 1500).attack_speed_bonus,
                baseline + applied.value
            );
            assert!(opening.iter().find_map(speed).is_none());
        }
        r.world.command(2, Command::Attack(1)).unwrap();
        let mut events = Vec::new();
        for _ in 0..40 {
            r.world.entities.set_hp(0, 1.);
            events.extend(advance(r, rx, 1));
            if r.world.entities.hp(0) == 0. {
                break;
            }
        }
        assert_eq!(r.world.entities.hp(0), 0.);
        events.extend(advance(r, rx, 82));
        let mut removed = AttributeChange::read(&original[&22774]).unwrap();
        removed.actor = 1500;
        assert_eq!(
            events.iter().filter_map(speed).collect::<Vec<_>>(),
            [removed]
        );
        let death = events
            .iter()
            .position(|m| m.opcode == original[&22773].opcode)
            .unwrap();
        assert_eq!(speed(&events[death + 1]), Some(removed));
        assert!(
            !events
                .iter()
                .filter_map(Message::buff_mutation)
                .any(|m| m.target == 1500 && m.instance == live.instance)
        );
        let mut opening = r.spawn_view(Some(0));
        r.ability_wire
            .append_reconnect_frames(&r.world, 0, &mut opening);
        assert!(opening.iter().all(|m| silver(m).is_none()));
    });
}
