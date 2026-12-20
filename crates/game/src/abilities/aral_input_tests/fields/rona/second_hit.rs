//! ARAL 04 is a spectator stream for Rona. Reconstruct 0411s from
//! the observed 0415s and map distinct victims to distinct enemy actors.
//! The original target identities, rank, resource and timer are independent.
use super::*;
use halcyon_protocol::{
    ActorResource, GrantAbilityBody, ModifyCooldownBody, PlayTargetAbilityBody,
};

mod approach;
mod contacts;
mod recovery;

fn records() -> impl Iterator<Item = (usize, Message)> {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/rona_second_hit.tsv"
    ))
    .map(|(game, n, m)| {
        assert_eq!(game, 4);
        (n, m)
    })
}

fn play(m: &Message) -> Option<PlayTargetAbilityBody> {
    m.is(Opcode::PlayTargetAbility)
        .then(|| PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap())
}

fn cast(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    mut sample: PlayTargetAbilityBody,
    target: u32,
) -> Vec<Message> {
    sample.actor = 1500;
    sample.target = target;
    let request = RequestTargetAbilityBody {
        selector: sample.selector,
        target,
    };
    r.receive(0, 0, request.encode_padded()).unwrap();
    let sent = advance(r, rx, TICK_HZ / 2);
    assert_eq!(
        sent.iter()
            .filter_map(play)
            .filter(|p| p.actor == 1500)
            .collect::<Vec<_>>(),
        [sample]
    );
    sent
}

fn check(r: &mut Room, sent: &[Message], rank: u8, n: usize, expected: [Message; 3], ready: u64) {
    let [gain, cut, clear] = expected;
    let mut cd = ModifyCooldownBody::read_exact_or_padded(&cut.body).unwrap();
    cd.owner = 1500;
    let update = |msg: &Message| {
        let mut resource = ResourceChange::read(msg).unwrap();
        resource.actor = 1500;
        resource.message()
    };
    let observed = sent
        .iter()
        .filter(|m| {
            if let Some(change) = ResourceChange::read(m) {
                change.actor == 1500 && change.resource() == ActorResource::SecondaryResource
            } else if m.is(Opcode::ModifyCooldown) {
                let body = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                body.owner == 1500 && body.key == cd.key
            } else {
                false
            }
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        observed,
        [update(&gain), cd.encode_padded(), update(&clear)],
        "rank {rank} #{n}"
    );
    assert_eq!(r.world.kit_resource(1), 0.);
    assert_eq!(
        r.world.actor_cooldowns(1).unwrap()[1],
        ready - TICK_HZ,
        "rank {rank} #{n}"
    );
    assert!(
        r.world
            .actor_ability_recast_stage(1, AbilitySlot::B)
            .is_none()
    );
}

#[tokio::test]
async fn rona_recorded_second_hits_retarget_pay_rage_and_advance_the_first_timer() {
    let mut rows = records().filter(|(_, m)| {
        m.is(Opcode::GrantAbility)
            || m.is(Opcode::PlayTargetAbility)
            || m.is(Opcode::ModifyCooldown)
            || ResourceChange::read(m).is_some()
    });
    let mut first = None;
    let mut rank = 0;
    let (mut initial, mut second, mut changes) = (0, 0, 0);
    while let Some((n, m)) = rows.next() {
        if m.is(Opcode::GrantAbility) {
            let grant = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
            assert_eq!((grant.actor, grant.operand), (1501, 1));
            rank += 1;
            continue;
        }
        let sample = play(&m).unwrap();
        assert_eq!(sample.actor, 1501);
        if sample.selector == 1 {
            first = Some(sample);
            initial += 1;
            continue;
        }
        assert_eq!(sample.selector, 4);
        let start = first.take().unwrap();
        let changed = start.target != sample.target;
        second += 1;
        changes += usize::from(changed);
        let expected = std::array::from_fn(|_| rows.next().unwrap().1);
        aral(EntityTemplate::Rona, |r, rx| {
            r.world.entities.set_ability_ranks(0, [1, rank, 1]);
            r.world.entities.set_position(3, Position { x: 3., y: 5. });
            declare_victim(r, 3, 19);
            cast(r, rx, start, 1501);
            let ready = r.world.actor_cooldowns(1).unwrap()[1];
            let target = if changed { 1503 } else { 1501 };
            let old = r.world.entities.hp(1);
            let victim = r.world.entities.hp((target - 1500) as usize);
            let sent = cast(r, rx, sample, target);
            assert!(
                r.world.entities.hp((target - 1500) as usize) < victim,
                "#{n}"
            );
            if changed {
                // A passive heal can land during the second windup.
                assert!(r.world.entities.hp(1) >= old, "#{n}");
                assert!(hits(&sent, 1501).is_empty(), "#{n}");
            }
            check(r, &sent, rank, n, expected, ready);
        });
    }
    assert_eq!((rank, initial, second, changes), (5, 34, 16, 4));
}

#[tokio::test]
async fn rona_followup_rejects_friendly_targets_and_repeated_first_button() {
    aral(EntityTemplate::Rona, |r, rx| {
        r.world.entities.set_ability_ranks(0, [1, 1, 1]);
        r.world.entities.set_position(2, Position { x: 2., y: 5. });
        declare_victim(r, 2, 18);
        let open = RequestTargetAbilityBody {
            selector: 1,
            target: 1501,
        };
        r.receive(0, 0, open.encode_padded()).unwrap();
        advance(r, rx, TICK_HZ / 2);
        let rage = r.world.kit_resource(1);
        assert!(rage > 0.);
        for (selector, target) in [(4, u32::MAX), (4, 1500), (4, 1502), (1, 1501)] {
            let before = r.world.state_digest();
            let req = RequestTargetAbilityBody { selector, target }.encode_padded();
            assert!(r.receive(0, 0, req).unwrap().is_empty());
            assert!(
                r.seats[0].native_abilities.catalog_cast.is_none(),
                "{selector}/{target}"
            );
            assert_eq!(r.world.state_digest(), before);
            assert_eq!(r.world.kit_resource(1), rage);
        }
        let tap = RequestPointAbilityBody {
            coordinates: [3., 0., 4.],
            selector: 4,
        };
        r.receive(0, 0, tap.encode_padded()).unwrap();
        let sent = advance(r, rx, 6);
        assert!(
            sent.iter()
                .filter_map(play)
                .any(|p| (p.actor, p.target, p.selector) == (1500, 1501, 4))
        );
    });
}
