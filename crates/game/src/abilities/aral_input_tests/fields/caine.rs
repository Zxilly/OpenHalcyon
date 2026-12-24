//! 8033dd36 #11184..11187. Caine 1500 shoots the enemy outer turret 2015.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, HealthImpactType, ImpactBody};
use halcyon_sim::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS};

/// Every Triple Tap bullet reports short sight, the hit and its own slow.
#[tokio::test]
async fn triple_tap_bullets_report_sight_damage_and_slow_on_the_outer_turret() {
    const OUTER_TURRET: u32 = 7;
    /// `EMPOWERED_STRIKE`, the damage word of a Caine bullet.
    const BULLET_WORD: u16 = 15;

    #[derive(Debug, PartialEq)]
    enum Seen {
        Buff(u16),
        Hit {
            word: u16,
            kind: HealthImpactType,
            flag: u8,
        },
    }

    aral(EntityTemplate::Caine, |r, rx| {
        let turret = ARAL_FIRST_STATIC_ACTOR + u32::from(ARAL_SIDE_SLOTS) + OUTER_TURRET;
        let index = r
            .world
            .entities
            .iter()
            .position(|e| e.id == turret)
            .unwrap();
        let wire = u32::from(wire_id(turret));
        assert_eq!(wire, 2015);
        r.world.entities.set_position(1, Position { x: 40., y: 4. });
        r.world
            .entities
            .set_position(index, Position { x: 3., y: 4. });
        declare_victim(r, index, 40);
        let hp = r.world.entities.hp(index);

        let learn = RequestUpgradeAbilityBody { ability_slot: 0 }.encode_padded();
        r.receive(0, 0, learn).unwrap();
        let cast = RequestPointAbilityBody {
            coordinates: [8., 0.00258, 4.],
            selector: 0,
        }
        .encode_padded();
        assert_eq!(r.receive(0, 0, cast.clone()).unwrap(), [cast]);
        let sent = advance(r, rx, 20);

        let mut total = 0.;
        let seen: Vec<_> = sent
            .iter()
            .filter_map(|m| {
                if m.is(Opcode::HealthImpact) {
                    let hit = ImpactBody::read_body(&m.body).unwrap();
                    return ((hit.target, hit.source) == (wire, 1500)).then(|| {
                        total += hit.operand;
                        Seen::Hit {
                            word: hit.word,
                            kind: hit.impact_type(),
                            flag: hit.flag,
                        }
                    });
                }
                let buff = grant(m)?.prefix;
                ((buff.target, buff.source) == (wire, 1500)).then_some(Seen::Buff(buff.definition))
            })
            .collect();
        let bullet = || {
            [
                Seen::Buff(Def::RevealToBestowersTeam as u16),
                Seen::Hit {
                    word: BULLET_WORD,
                    kind: HealthImpactType::Weapon,
                    flag: 0,
                },
                Seen::Buff(Def::CaineASlow as u16),
            ]
        };
        let expected: Vec<_> = (0..3).flat_map(|_| bullet()).collect();
        assert_eq!(seen, expected);
        assert!(total < 0.);
        assert!((hp + total - r.world.entities.hp(index)).abs() < 0.01);
    });
}
