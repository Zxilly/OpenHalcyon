//! Rise's loading snapshot includes fountain effects for every declared hero.
//! Once play starts, refresh only known and currently visible shoppers.
use super::spawn_stage::periodic_instance;
use crate::Room;
use crate::replication::{Batch, messages::wire_id, slots::tower_aggro::View};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Buff, BuffExtras, BuffMutation, BuffPrefix,
    SoloStructure,
};
use halcyon_sim::TICK_HZ;

// Remaining half-precision lifetimes at the initial c65272bb scene snapshot.
// Normal pulses resume with the full 1.5 / 5 second durations.
const OPENING_RECHARGE: u16 = 0x3c66;
const OPENING_SPEED: u16 = 0x44cc;

pub(super) fn opening(view: &mut View, hero: u32, out: &mut Batch) {
    let actor = u32::from(wire_id(hero));
    for (definition, duration_bits, stacks, store) in [
        (Buff::SpawnStageRecharge, OPENING_RECHARGE, 7, 0),
        (
            Buff::ShopAllowStorePurchase,
            OPENING_RECHARGE,
            1,
            SoloStructure::STORE_5V5_OPERAND,
        ),
        (
            Buff::ShopCanShopIcon,
            BuffApplication::INFINITE_DURATION_BITS,
            1,
            0,
        ),
        (Buff::SpawnStageMidMatchSpeedBoost, OPENING_SPEED, 1, 0),
    ] {
        out.push(
            BuffApplication {
                prefix: BuffPrefix {
                    target: actor,
                    source: actor,
                    duration_bits,
                    instance: periodic_instance(definition, hero),
                    definition: definition.as_raw(),
                },
                extras: Some(BuffExtras {
                    stacks,
                    words: [0, 0, store, 0],
                }),
                suffix: &[],
            }
            .to_message()
            .expect("extended Rise fountain effect"),
        );
    }
    view.rise_shop_refresh.insert(hero, TICK_HZ);
}

pub(super) fn sync(room: &mut Room, seat: usize, out: &mut Batch) {
    let world = &room.world;
    let team = world.entities[seat].team;
    let view = &mut room.scene_views[seat];
    for index in 0..room.picks.len() {
        let hero = world.entities[index].id;
        let actor = u32::from(wire_id(hero));
        let icon = periodic_instance(Buff::ShopCanShopIcon, hero);
        let allow = periodic_instance(Buff::ShopAllowStorePurchase, hero);
        let visible = index == seat || (view.knows(hero) && world.visible_index(team, index));
        let keeper = visible
            .then(|| world.shop_5v5_keeper_for_actor(hero))
            .flatten();
        if let Some(keeper) = keeper {
            let due = view.rise_shop_refresh.get(&hero).copied();
            if due.is_some_and(|tick| world.tick < tick) {
                continue;
            }
            let source = match keeper {
                SoloStructure::BASE_SHOP_LEFT_ACTOR | SoloStructure::BASE_SHOP_RIGHT_ACTOR => actor,
                _ => keeper,
            };
            out.push(SoloStructure::shop_allow_purchase_message(
                actor, source, allow,
            ));
            if due.is_none() {
                // Re-entry uses the compact application. The initial scene
                // carries the same permanent icon with extended stack data.
                out.push(
                    BuffApplication {
                        prefix: BuffPrefix {
                            target: actor,
                            source: actor,
                            instance: icon,
                            definition: Buff::ShopCanShopIcon.as_raw(),
                            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                        },
                        extras: None,
                        suffix: &[],
                    }
                    .to_message()
                    .expect("compact Rise shop icon"),
                );
            }
            view.rise_shop_refresh.insert(hero, world.tick + TICK_HZ);
        } else if view.rise_shop_refresh.remove(&hero).is_some()
            && (index == seat || view.knows(hero))
        {
            for instance in [icon, allow] {
                out.push(
                    BuffMutation {
                        target: actor,
                        instance,
                        change: BuffChange::Cancel,
                        padding: &[],
                    }
                    .to_message()
                    .expect("revoke known shop effect"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Fields;

    #[test]
    fn opening_preserves_fountain_order_and_store_operand() {
        let mut out = Vec::new();
        opening(&mut View::default(), 1, &mut out);
        let observed = out
            .iter()
            .map(|message| {
                let Fields::BuffApplication(buff) = message.fields().unwrap() else {
                    panic!()
                };
                let extras = buff.extras.unwrap();
                assert_eq!(buff.prefix.source, 1500);
                assert_eq!(buff.prefix.target, 1500);
                (
                    buff.prefix.definition,
                    buff.prefix.duration_bits,
                    extras.stacks,
                    extras.words[2],
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            observed,
            [
                (251, 0x3c66, 7, 0),
                (174, 0x3c66, 1, 451),
                (173, 0xbc00, 1, 0),
                (253, 0x44cc, 1, 0)
            ]
        );
    }
}
