//! ARAL permanent equipment effects. The native stream addresses effects
//! independently from inventory handles, including across recipe upgrades.
use self::Buff::*;
use crate::Message;
use crate::modes::scene::spawn_stage::periodic_instance;
use crate::replication::messages::{self, wire_id};
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffChange, BuffDefinition as Buff, BuffMutation, BuffPrefix,
};
use halcyon_sim::{BasicItem, ItemEvent, NativeItemStat, RemainingEquipment, World};

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Equip {
        capacity: Option<u16>,
    },
    Consume {
        travel_speed: f32,
        cancel_travel_boots: bool,
        retained: Option<RemainingEquipment>,
    },
    Sell {
        retained: Option<RemainingEquipment>,
    },
    Restore {
        handle: u32,
    },
}

impl Change {
    fn removes(self) -> bool {
        matches!(self, Self::Consume { .. } | Self::Sell { .. })
    }
}

// The order is the observed compact application order, including shared
// passives. Repeated purchases and upgrades reuse an actor's effect handle.
const CONTROLLERS: &[(BasicItem, &[Buff])] = &[
    (
        BasicItem::BreakingPoint,
        &[ItemBreakingPointControl, ItemBreakingPoint],
    ),
    (
        BasicItem::DragonsEye,
        &[ItemDragonsEyeControl, ItemDragonsEyeCrystalBonus],
    ),
    (BasicItem::MinionsFoot, &[ItemMinionsFoot]),
    (BasicItem::SprintBoots, &[ItemSprintBoots]),
    (BasicItem::TravelBoots, &[ItemTravelBoots, ItemTravel]),
    (BasicItem::WarTreads, &[ItemTravelBoots, ItemTravel]),
    (BasicItem::JourneyBoots, &[ItemJourneyBoots, ItemTravel]),
    (
        BasicItem::HalcyonChargers,
        &[ItemTravel, ItemTravelBoots, ItemHalcyonChargers],
    ),
    (BasicItem::CapacitorPlate, &[ItemCapacitorPlateControl]),
    (BasicItem::PiercingShard, &[ItemPiercingShardPen]),
    (
        BasicItem::BrokenMyth,
        &[ItemPiercingShardPen, ItemBrokenMythPen],
    ),
    (BasicItem::PiercingSpear, &[ItemPiercingSpearPen]),
    (
        BasicItem::Bonesaw,
        &[ItemBonesaw, ItemPiercingSpearPen, ItemBonesawPen],
    ),
    (
        BasicItem::Pulseweave,
        &[ItemPulseweaveControl, ItemLifespring],
    ),
    (BasicItem::AlternatingCurrent, &[ItemCanAlternatingCurrent]),
    (BasicItem::Aftershock, &[ItemAftershock]),
    (BasicItem::FountainOfRenewal, &[ItemLifespring]),
    (BasicItem::Lifespring, &[ItemLifespring]),
    (BasicItem::MetalJacket, &[ItemMetalJacketControl]),
    (BasicItem::SeraphicShell, &[ItemSeraphicShell]),
    (BasicItem::Clockwork, &[ItemClockwork]),
    (BasicItem::Frostburn, &[ItemFrostburnControl]),
    (BasicItem::Spellfire, &[ItemSpellfireControl]),
    (BasicItem::Spellsword, &[ItemSpellswordControl]),
    (BasicItem::SlumberingHusk, &[ItemSlumberingHuskControl]),
    (BasicItem::StormguardBanner, &[ItemStormguardBanner]),
    (
        BasicItem::Stormcrown,
        &[ItemStormguardBanner, ItemStormcrown],
    ),
    (
        BasicItem::BookOfEulogies,
        &[
            ItemLowVamp,
            ItemBookOfEulogiesControl,
            ItemUnifiedVampControl,
        ],
    ),
    (
        BasicItem::BarbedNeedle,
        &[
            ItemMidVamp,
            ItemBookOfEulogiesControl,
            ItemUnifiedVampControl,
        ],
    ),
    (
        BasicItem::PoisonedShiv,
        &[
            ItemMidVamp,
            ItemUnifiedVampControl,
            ItemPoisonedShiv,
            ItemBookOfEulogiesControl,
        ],
    ),
    (
        BasicItem::SerpentMask,
        &[
            ItemHighVamp,
            ItemBookOfEulogiesControl,
            ItemSerpentMaskControl,
            ItemSerpentMask,
            ItemUnifiedVampControl,
        ],
    ),
    (
        BasicItem::EveOfHarvest,
        &[
            ItemEveOfHarvestControl,
            ItemEveOfHarvest,
            ItemHighVamp,
            ItemUnifiedVampControl,
        ],
    ),
];

fn controllers(item: BasicItem) -> &'static [Buff] {
    CONTROLLERS
        .iter()
        .find(|(kind, _)| *kind == item)
        .map_or(&[], |(_, defs)| *defs)
}

pub(crate) fn has_travel_boots(item: BasicItem) -> bool {
    controllers(item).contains(&ItemTravelBoots)
}

pub(crate) fn is_controller(buff: Buff) -> bool {
    CONTROLLERS.iter().any(|(_, defs)| defs.contains(&buff))
}

/// A seek rebuilds these permanent effects and their counters from the
/// equipped items. ItemTravel belongs to the scene even without boots.
pub(crate) fn restored_by_inventory(prefix: BuffPrefix) -> bool {
    let Some(kind) = Buff::from_raw(prefix.definition) else {
        return false;
    };
    prefix.target == prefix.source
        && prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && kind != ItemTravel
        && is_controller(kind)
        && prefix
            .target
            .checked_sub(u32::from(wire_id(0)))
            .is_some_and(|id| {
                (1..=super::super::SEATS as u32).contains(&id)
                    && prefix.instance == periodic_instance(kind, id)
            })
}

fn meter(kind: BasicItem) -> Option<Buff> {
    match kind {
        BasicItem::SerpentMask => Some(ItemSerpentMask),
        BasicItem::EveOfHarvest => Some(ItemEveOfHarvest),
        _ => None,
    }
}

fn capacity(id: u32, buff: Buff, count: u16) -> Message {
    crate::modes::scene::hero_passives::controller_stack(id, buff, u32::from(count))
}

pub(crate) fn progress(world: &World, event: &ItemEvent) -> Option<(u32, Vec<Message>)> {
    match *event {
        ItemEvent::MinionsFootConsumed { actor } => {
            Some((actor, vec![cancel(actor, ItemMinionsFoot)]))
        }
        ItemEvent::EquipmentStacks {
            actor,
            kind,
            count,
            delta,
        } => {
            let mut out = vec![];
            append_stacks(&mut out, world, actor, kind, count, delta);
            Some((actor, out))
        }
        ItemEvent::EquipmentCapacity {
            actor, kind, count, ..
        } if world.is_aral_lane() => Some((actor, vec![capacity(actor, meter(kind)?, count)])),
        _ => None,
    }
}

fn power_effect(kind: BasicItem) -> Option<(Buff, NativeItemStat)> {
    match kind {
        BasicItem::BreakingPoint => Some((Buff::ItemBreakingPoint, NativeItemStat::WeaponPower)),
        BasicItem::DragonsEye => Some((
            Buff::ItemDragonsEyeCrystalBonus,
            NativeItemStat::CrystalPower,
        )),
        _ => None,
    }
}

/// Each 0443 sets the absolute stack count. The adjacent 041C references
/// the same effect instance and adds only the difference from the old count.
pub(crate) fn append_stacks(
    out: &mut Vec<Message>,
    world: &World,
    id: u32,
    kind: BasicItem,
    count: u8,
    delta: f32,
) {
    let Some((effect, stat)) = power_effect(kind) else {
        return;
    };
    let actor = u32::from(wire_id(id));
    if actor == u32::from(u16::MAX) || !delta.is_finite() || delta == 0. {
        return;
    }
    if !world.is_aral_lane() {
        out.push(messages::modifier(actor, stat, delta));
        return;
    }
    out.push(crate::modes::scene::hero_passives::controller_stack(
        id,
        effect,
        u32::from(count),
    ));
    out.push(
        AttributeChange {
            actor,
            source: periodic_instance(effect, id),
            value: delta,
            index: stat.wire_index(),
            layer: stat.layer(),
            set_mode: 0,
        }
        .message(),
    );
}

fn controller_stat(buff: Buff) -> Option<NativeItemStat> {
    match buff {
        Buff::ItemPiercingSpearPen | Buff::ItemBonesawPen => Some(NativeItemStat::ArmorPierce),
        Buff::ItemPiercingShardPen | Buff::ItemBrokenMythPen => Some(NativeItemStat::ShieldPierce),
        Buff::ItemPulseweaveControl => Some(NativeItemStat::MoveSpeedAmplifier),
        _ => None,
    }
}

fn cancel(id: u32, buff: Buff) -> Message {
    BuffMutation {
        target: u32::from(wire_id(id)),
        instance: periodic_instance(buff, id),
        change: BuffChange::Cancel,
        padding: &[],
    }
    .to_message()
    .expect("cancel equipment effect")
}

fn controller(id: u32, buff: Buff, change: Change, capacity: Option<u16>) -> Message {
    if change.removes() {
        return cancel(id, buff);
    }
    let actor = u32::from(wire_id(id));
    let instance = periodic_instance(buff, id);
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            instance,
            definition: buff.as_raw(),
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
        },
        extras: capacity.map(|stacks| halcyon_protocol::BuffExtras {
            stacks,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("permanent equipment effect")
}

pub(crate) fn append(
    out: &mut Vec<Message>,
    world: &World,
    id: u32,
    item: BasicItem,
    change: Change,
) {
    let effects = controllers(item);
    let aral = world.is_aral_lane();
    let restore = matches!(change, Change::Restore { .. });
    // Rise #5975..77 and #38034..36 carry controller 274 alone.
    let skip_boot_speed = world.uses_standard_blitz_basic_attack_phases()
        || (aral && !effects.is_empty())
        || (world.is_5v5_enabled() && item == BasicItem::SprintBoots);
    let sign = if change.removes() { -1. } else { 1. };
    let controlled = |stat| {
        aral && effects
            .iter()
            .any(|&buff| controller_stat(buff) == Some(stat))
    };
    if !restore {
        for (stat, value) in world.item_modifiers(item) {
            if !(controlled(stat) || skip_boot_speed && stat == NativeItemStat::MoveSpeedFlat) {
                messages::append_item_modifier(out, world, id, stat, sign * value);
                if aral
                    && matches!(change, Change::Equip { .. })
                    && stat == NativeItemStat::CrystalPower
                {
                    crate::abilities::hero_wire::idris::crystal_upgrade(out, world, id, value);
                }
            }
        }
    }
    if !aral || effects.is_empty() {
        return;
    }
    let mut modifiers = world
        .item_modifiers(item)
        .filter(|&(stat, _)| controlled(stat));
    let mut current_capacity = None;
    for &buff in effects {
        // The scene declares travel once per hero, even without boots, so a
        // rejoin never repeats it. Live boot purchases apply it again under
        // the same handle: ff8a37e1 #680 and #30524, b98d3255 #25875. No
        // archived sale includes boots, so a sale leaves it with the scene.
        if buff == ItemTravel && (restore || matches!(change, Change::Sell { .. })) {
            continue;
        }
        // Only receivers that saw the component can retire its controllers.
        // The replacement tier supplies its own grants after the item receipt.
        if matches!(buff, ItemTravelBoots | ItemTravel)
            && matches!(
                change,
                Change::Consume {
                    cancel_travel_boots: false,
                    ..
                }
            )
        {
            continue;
        }
        // Multiple items can own one controller. Keep it until its last
        // owner sells and declare it only once when restoring a scene.
        if buff == ItemMinionsFoot {
            let active = match change {
                Change::Restore { .. } => world.minions_foot_active(id),
                Change::Consume { retained, .. } | Change::Sell { retained } => {
                    retained.is_some_and(|r| r.removed_minions_foot)
                }
                Change::Equip { .. } => true,
            };
            if !active {
                continue;
            }
        }
        let shared = match change {
            Change::Consume { retained, .. } | Change::Sell { retained } => {
                retained.is_some_and(|r| r.kinds().any(|kind| controllers(kind).contains(&buff)))
            }
            Change::Restore { handle } => world.entities.gameplay_index(id).is_some_and(|i| {
                world.entities[i]
                    .inventory
                    .iter()
                    .take_while(|held| held.instance != handle)
                    .any(|held| controllers(held.kind).contains(&buff))
            }),
            Change::Equip { .. } => false,
        };
        if !shared {
            let maximum = if meter(item) == Some(buff) {
                let count = match change {
                    Change::Equip { capacity } => capacity,
                    Change::Restore { .. } => world.vamp_capacity(id, item),
                    _ => None,
                };
                current_capacity = count.map(|n| capacity(id, buff, n));
                world.vamp_maximum(item)
            } else {
                None
            };
            out.push(controller(id, buff, change, maximum));
        }
        if restore && !shared && power_effect(item).is_some_and(|(effect, _)| effect == buff) {
            let count = world.item_power_stacks(id, item);
            if count > 0 {
                out.push(crate::modes::scene::hero_passives::controller_stack(
                    id,
                    buff,
                    u32::from(count),
                ));
            }
        }
        // A split penetration stat follows each of its own controllers.
        // Rejoin already has the total in the 03F3 stat layers.
        // Selling a duplicate reverses its stats even when the controller remains.
        if !restore
            && let Some(stat) = controller_stat(buff)
            && let Some((selector, value)) = modifiers.next()
        {
            debug_assert_eq!(selector, stat);
            messages::append_item_modifier(out, world, id, stat, sign * value);
        }
    }
    // The first absolute capacity follows all the permanent controllers.
    out.extend(current_capacity);
    if item == BasicItem::TravelBoots
        && let Change::Consume { travel_speed, .. } = change
        && travel_speed > 0.
    {
        // b98d3255 #25862..66. The lost 0.5 is three travel stacks,
        // independent of the boots' permanent 0.3 move-speed bonus.
        messages::append_item_modifier(
            out,
            world,
            id,
            NativeItemStat::MoveSpeedFlat,
            -travel_speed,
        );
    }
    if item == BasicItem::CapacitorPlate
        && let Some(amount) = world.capacitor_plate_shared_amplification()
    {
        // ff8a37e1 #3753..55. Equal tuning cannot identify which native
        // selector controls heals and which controls barriers.
        const PLATE_AMPLIFIER: (u8, u8) = (36, 2);
        const PLATE_BASE: (u8, u8) = (34, 0);
        for (index, layer) in [PLATE_AMPLIFIER, PLATE_BASE] {
            out.push(
                AttributeChange {
                    actor: u32::from(wire_id(id)),
                    source: u32::MAX,
                    value: sign * amount,
                    index,
                    layer,
                    set_mode: 0,
                }
                .message(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::mirror::ClientActorMirror;
    use halcyon_protocol::{Fields, HeroSpawnBody};

    #[tokio::test]
    async fn lucky_strike_consumes_the_item_without_retiring_a_spent_critical_hit_twice() {
        use crate::{Rooms, modes::aral::fixtures::packets};
        use halcyon_sim::{Command, Event, Position, TICK_HZ};
        use halcyon_types::{MatchHost, Reservation};
        use uuid::Uuid;

        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::from_u128(0xb98d3255);
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: "casual_aral".into(),
                difficulty: None,
                talent_levels: vec![],
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(5, "Ringo", halcyon_data::GameData::builtin())
            .unwrap();
        let (tx, mut enemy) = tokio::sync::mpsc::channel(32);
        let player = room.players[0];
        room.attach(player, tx, tokio::sync::watch::channel(false).0)
            .unwrap();
        for frame in [
            Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
            halcyon_protocol::ConfirmSceneOwnerBody {
                actor: 1500,
                flag: 1,
            }
            .encode_padded(),
            Message::known(crate::Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.seats[0].preamble.observe(&frame, 1500);
        }
        room.seats[0].world_actor_written = true;
        let mut spawn = messages::hero_spawn_body(
            Some(&room.world),
            room.world.entities.view(5),
            &room.picks,
            None,
        );
        spawn.slot = 6;
        room.scene_views[0].declarations_at(&[spawn.encode()], 0);
        assert_eq!(room.shop_witnesses(5), [0]);
        room.phase(crate::RoomPhase::Running);
        room.world.entities.set_gold(5, 50_000);
        for item in [472, 500, 458, 460] {
            assert!(!room.buy(5, 1505, item).is_empty());
        }
        // b98d3255 #2720 and #5525..26. The first critical hit spent
        // controller 0x0f58, but inventory handle 2006 is still held.
        let grant = room.buy(5, 1505, 517);
        let Fields::BuffApplication(app) = grant.last().unwrap().fields().unwrap() else {
            panic!()
        };
        assert_eq!(app.prefix.definition, ItemMinionsFoot.as_raw());
        let home = room.world.entities.position(5);
        room.world.entities.set_position(
            2,
            Position {
                x: home.x - 1.,
                y: home.y,
            },
        );
        room.world.tick = 40 * TICK_HZ;
        room.world.command(6, Command::Attack(3)).unwrap();
        let spent = (0..3 * TICK_HZ)
            .find_map(|_| {
                room.world.step().into_iter().find_map(|event| match event {
                    Event::Item(item @ ItemEvent::MinionsFootConsumed { actor: 6 }) => {
                        progress(&room.world, &item)
                    }
                    _ => None,
                })
            })
            .unwrap();
        assert_eq!(
            spent.1[0].buff_mutation().unwrap().instance,
            app.prefix.instance
        );
        room.world.command(6, Command::Stop).unwrap();
        room.world.entities.set_level(5, 7);
        for item in [464, 463, 478, 474, 490] {
            assert!(!room.buy(5, 1505, item).is_empty());
        }
        // b98d3255 #26513..20, including transport padding.
        while enemy.try_recv().is_ok() {}
        let own = room.buy(5, 1505, 508);
        let mut actual = enemy.try_recv().unwrap().into_records();
        assert_eq!(actual, own);
        actual.iter_mut().for_each(Message::pad_transport_body);
        assert_eq!(
            actual,
            packets(concat!(
                "0439\t000005e1000001fc000000000000\n",
                "041d\t000005e1c4160000060000000000\n",
                "041c\t000005e1ffffffffbdcccccd1e010000000000000000\n",
                "041c\t000005e1ffffffffbd4ccccd1f010000000000000000\n",
                "044b\t000005e1000007d6000100000000\n",
                "043d\t000005e1000001fc000007dc0000\n",
                "041c\t000005e1ffffffff3e4ccccd1e010000000000000000\n",
                "041c\t000005e1ffffffff3d4ccccd1f010000000000000000",
            ))
        );
    }

    #[test]
    fn boot_purchases_reapply_scene_travel_and_only_cancel_observed_controllers() {
        for upgrade in [
            BasicItem::WarTreads,
            BasicItem::HalcyonChargers,
            BasicItem::JourneyBoots,
        ] {
            let mut world = World::from_data(19, 6, halcyon_data::GameData::builtin()).unwrap();
            world.use_six_human_roster().unwrap();
            world.use_aral_lane().unwrap();
            world.entities.set_gold(0, 50_000);
            let boots = world.purchase(1, BasicItem::TravelBoots).unwrap();
            let mut first = Vec::new();
            messages::append_purchase(&mut first, &world, &boots, true);
            let next = world.purchase(1, upgrade).unwrap();
            assert!(next.consumed.contains(&boots.granted));
            let grants = |batch: &[Message], buff: Buff| {
                batch
                    .iter()
                    .filter(|m| {
                        matches!(m.fields(),
                Ok(Fields::BuffApplication(app)) if app.prefix.definition == buff.as_raw())
                    })
                    .count()
            };
            assert_eq!(grants(&first, ItemTravel), 1);
            assert_eq!(grants(&first, ItemTravelBoots), 1);
            let mut restored = Vec::new();
            append(
                &mut restored,
                &world,
                1,
                BasicItem::TravelBoots,
                Change::Restore {
                    handle: boots.granted.instance,
                },
            );
            assert_eq!(grants(&restored, ItemTravel), 0);
            for observed in [true, false] {
                let mut mirror = ClientActorMirror::default();
                mirror.observe_declaration(
                    &HeroSpawnBody::new(273, 0, 1500, 1, 16).encode(),
                    0,
                    true,
                );
                if observed {
                    mirror.observe_batch(&first, 0);
                }
                let mut batch = Vec::new();
                messages::append_purchase_for(&mut batch, &world, &next, true, Some(&mirror));
                let shared = upgrade != BasicItem::JourneyBoots;
                assert_eq!(grants(&batch, ItemTravel), 1);
                assert_eq!(grants(&batch, ItemTravelBoots), usize::from(shared));
                let cancels = |buff| {
                    batch.iter().any(|m| {
                        m.buff_mutation().is_some_and(|change| {
                            change.instance == periodic_instance(buff, 1)
                                && change.change == BuffChange::Cancel
                        })
                    })
                };
                assert_eq!(cancels(ItemTravel), observed);
                assert_eq!(cancels(ItemTravelBoots), observed);
            }
        }
    }
}
