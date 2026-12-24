//! ARAL 04 records the grant and shared timer together. Rebuild the
//! attack speed from level-ups, gear and infusion deltas preceding each
//! grant. Reuse the original selectors, with one stationary victim.
use super::*;
use halcyon_protocol::{AttributeChange, LevelUpBody, OverrideAbilityBody};
use halcyon_sim::NativeItemStat;

type Samples = BTreeMap<usize, Message>;

fn recovery(m: &Message) -> Option<ModifyCooldownBody> {
    m.is(Opcode::ModifyCooldown)
        .then(|| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|c| c.key == crate::abilities::cooldowns::SHARED_ATTACK_KEY)
}

pub(super) fn check_timer(actual: &Message, original: &Message, n: usize) {
    let got = recovery(actual).unwrap_or_else(|| panic!("missing timer #{n} in {actual:?}"));
    let mut expected = recovery(original).unwrap();
    expected.owner = 1500;
    assert!(
        (got.value - expected.value).abs() < 0.00001,
        "#{n}: {got:?} vs {expected:?}"
    );
    expected.value = got.value;
    assert_eq!(got, expected);
}

fn check_first(sent: &[Message], f: &Samples, n: usize, at: usize) {
    let mut gain = ResourceChange::read(&f[&(n - 1)]).unwrap();
    gain.actor = 1500;
    assert!(
        sent[..at].contains(&gain.message()),
        "missing gain before #{n}"
    );
    for offset in 1..=3 {
        let mut code = OverrideAbilityBody::read_exact_or_padded(&f[&(n + offset)].body).unwrap();
        code.actor = 1500;
        assert_eq!(sent[at + offset], code.encode_padded());
    }
    check_timer(&sent[at + 4], &f[&(n + 4)], n);
}

fn check_second(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    sent: &[Message],
    f: &Samples,
    n: usize,
    at: usize,
) {
    let original = grant(&f[&n]).unwrap().prefix;
    let actual = grant(&sent[at]).unwrap().prefix;
    let mut expected = AttributeChange::read(&f[&(n + 1)]).unwrap();
    assert_eq!(expected.source, original.instance);
    expected.actor = 1500;
    expected.source = actual.instance;
    assert_eq!(AttributeChange::read(&sent[at + 1]), Some(expected), "#{n}");
    check_timer(&sent[at + 2], &f[&(n + 2)], n);
    let attr = |m: &Message| AttributeChange::read(m).filter(|c| c.source == actual.instance);
    let snapshot = || {
        r.ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0)
    };
    assert!(snapshot().iter().find_map(attr).is_none());
    assert_eq!(
        opening_hero(&r.spawn_view(Some(0)), actual.target).attack_speed_bonus,
        r.world.entities[0].item_stats.attack_speed + expected.value
    );
    let mut removal = f
        .range(n + 2..)
        .find_map(|(_, m)| AttributeChange::read(m).filter(|c| c.source == original.instance))
        .unwrap();
    removal.actor = 1500;
    removal.source = actual.instance;
    // A later rank change must not change the size of the reversal.
    r.world.entities.set_ability_ranks(0, [1, 5, 1]);
    let tail = advance(r, rx, 4 * TICK_HZ);
    assert!(
        tail.iter()
            .filter_map(Message::buff_mutation)
            .all(|b| b.target != actual.target || b.instance != actual.instance),
        "unexpected mutation on expiry of #{n}"
    );
    assert_eq!(
        tail.iter().filter_map(attr).collect::<Vec<_>>(),
        [removal],
        "#{n}"
    );
    let expired = r
        .ability_wire
        .reconnect_frames(&r.world, &r.scene_views[0], 0);
    assert!(!expired.iter().any(|m| attr(m).is_some()));
}

fn interrupted(sample: PlayTargetAbilityBody, death: &Message) {
    let killed = halcyon_protocol::DeathBody::read_body(&death.body).unwrap();
    assert_eq!(
        (sample.actor, sample.target),
        (killed.victim, killed.source)
    );
    aral(EntityTemplate::Rona, |r, rx| {
        r.world.entities.set_ability_ranks(0, [1, 5, 1]);
        let request = RequestTargetAbilityBody {
            selector: sample.selector,
            target: 1501,
        };
        r.receive(0, 0, request.encode_padded()).unwrap();
        let travel = advance(r, rx, 4);
        assert!(
            travel
                .iter()
                .filter_map(Message::forced_move)
                .any(|d| d.actor == 1500)
        );
        let hp = r.world.entities.hp(1);
        // ARAL 04 #85424..85515: the caster dies before the 0.29 s dash
        // finishes. No first contact, overrides or recovery were recorded.
        r.world.entities.set_hp(0, 0.);
        let tail = advance(r, rx, TICK_HZ / 2);
        assert_eq!(r.world.entities.hp(1), hp);
        assert_eq!(r.world.kit_resource(1), 0.);
        assert!(
            r.world
                .actor_ability_recast_stage(1, AbilitySlot::B)
                .is_none()
        );
        for message in travel.iter().chain(&tail) {
            if message.is(Opcode::OverrideAbility) {
                let grant = OverrideAbilityBody::read_exact_or_padded(&message.body).unwrap();
                assert_ne!(grant.actor, 1500, "interrupted Foesplitter: {grant:?}");
            }
            if let Some(timer) = recovery(message) {
                assert_ne!(timer.owner, 1500, "interrupted Foesplitter: {timer:?}");
            }
        }
    });
}

#[tokio::test]
async fn rona_foesplitter_timers_and_attack_speed_reversals_follow_the_original_grant() {
    let mut samples: Samples = records().collect();
    samples.extend(
        fixtures::indexed(include_str!(
            "../../../../../modes/aral/fixtures/rona_recovery.tsv"
        ))
        .map(|(_, n, m)| (n, m)),
    );
    let (mut rank, mut level, mut speed) = (0, 4, 0.);
    let mut start = None;
    let mut second = None;
    let mut counts = (0, 0, 0);
    for (&n, m) in &samples {
        if m.is(Opcode::GrantAbility) {
            rank += 1;
        } else if m.is(Opcode::LevelUp) {
            level += LevelUpBody::read_exact_or_padded(&m.body).unwrap().operand as u8;
        } else if m.is(Opcode::ActorDeath) {
            interrupted(start.take().unwrap(), m);
            counts.2 += 1;
        } else if let Some(delta) = AttributeChange::read(m) {
            assert_eq!(delta.index, NativeItemStat::AttackSpeed.wire_index());
            speed += delta.value;
        } else if let Some(sample) = play(m) {
            if sample.selector == 1 {
                start = Some(sample);
                second = None;
            } else {
                second = Some(sample);
            }
        } else if let Some(prefix) = grant(m).map(|g| g.prefix) {
            let first = prefix.definition == Def::RonaSecondHitAvailable.as_raw();
            if !first && prefix.definition != Def::RonaAttackFasterAfterSecondB.as_raw() {
                continue;
            }
            assert_eq!(first, second.is_none(), "#{n}");
            aral(EntityTemplate::Rona, |r, rx| {
                r.world.entities.set_ability_ranks(0, [1, rank, 1]);
                r.world.entities.set_level(0, level);
                r.world.entities[0].item_stats.attack_speed = speed;
                let mut sent = cast(r, rx, start.unwrap(), 1501);
                if let Some(sample) = second {
                    sent = cast(r, rx, sample, 1501);
                }
                let at = sent
                    .iter()
                    .position(|m| {
                        grant(m).is_some_and(|b| b.prefix.definition == prefix.definition)
                    })
                    .unwrap_or_else(|| panic!("no grant #{n}"));
                check_contact(&sent[at], m, 1500);
                assert_eq!(
                    sent.iter()
                        .filter_map(recovery)
                        .filter(|c| c.owner == 1500)
                        .count(),
                    1
                );
                if first {
                    counts.0 += 1;
                    check_first(&sent, &samples, n, at);
                } else {
                    counts.1 += 1;
                    check_second(r, rx, &sent, &samples, n, at);
                }
            });
        }
    }
    assert_eq!((rank, level, counts), (5, 12, (33, 16, 1)));
}
