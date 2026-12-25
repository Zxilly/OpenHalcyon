//! Hero controllers shared by the Android and Windows unit definitions.
//! The controller order follows the unit, then the map-specific effects.
//! Triggered perks, readiness and per-shot effects have separate lifetimes.

use crate::modes::aral::inventory::equipment;
use crate::replication::messages::wire_id;
use halcyon_data::EntityTemplate as Hero;
use halcyon_protocol::{BuffApplication, BuffDefinition as Buff, BuffExtras, BuffPrefix, Message};
use halcyon_sim::{ActorView, World};

// Android unit v7 and Windows v2, in declaration order. Exclude the
// tutorial and hit-triggered entries (e.g. Ringo's Double Down).
const PASSIVES: &[(Hero, &[Buff])] = &[
    (Hero::Amael, &[Buff::AmaelEmpowerMeter]),
    (
        Hero::Alpha,
        &[
            Buff::AlphaPerkReboot,
            Buff::AlphaPerkBasicAttackCooldownReduction,
        ],
    ),
    (Hero::Anka, &[Buff::AnkaPassiveBehaviors]),
    (Hero::Ardan, &[Buff::ArdanPerkStimArmor]),
    (Hero::Baptiste, &[Buff::BaptistePerkSoulStacks]),
    (
        Hero::Baron,
        &[
            Buff::BaronPerkRangeBonusControl,
            Buff::BaronPerkAAlternateTubes,
            Buff::BaronPlaySpawnOrRespawnAnimation,
        ],
    ),
    (
        Hero::Blackfeather,
        &[
            Buff::BlackfeatherPerkUseFocus,
            Buff::BlitzBlackfeatherBalance,
        ],
    ),
    (Hero::Catherine, &[Buff::CatherineCaptainOfTheGuardControl]),
    (Hero::Celeste, &[Buff::CelesteDeathVfxControl]),
    (Hero::Churnwalker, &[Buff::ChurnwalkerMonsterStub]),
    (Hero::Flicker, &[Buff::FlickerPerkBrushStealthControl]),
    (Hero::Fortress, &[Buff::FortressPerkNearbyPackmate]),
    (
        Hero::Glaive,
        &[
            Buff::GlaiveAbilityPerkGrantTwistedStroke,
            Buff::GlaiveAbilityPerkGrantBloodsong,
        ],
    ),
    (Hero::Grace, &[Buff::GracePassiveBehaviors]),
    (Hero::Grumpjaw, &[Buff::GrumpjawPerkArmor]),
    (Hero::Gwen, &[Buff::GwenPerkPassive, Buff::GwenBTravel]),
    (
        Hero::Idris,
        &[
            Buff::IdrisPassiveBehaviors,
            Buff::IdrisStamina,
            Buff::IdrisPathHandler,
        ],
    ),
    (Hero::Inara, &[Buff::InaraPerk]),
    (
        Hero::Ishtar,
        &[Buff::IshtarPassiveBehaviors, Buff::IshtarOnDeath],
    ),
    (Hero::Joule, &[Buff::JouleHeroicPerkHeavyPlating]),
    (Hero::Karas, &[Buff::KarasPerkBuff]),
    (Hero::Kensei, &[Buff::KenseiPassiveBehaviorsControl]),
    (
        Hero::Kestrel,
        &[
            Buff::KestrelPerkShowHalcyonArrowCharges,
            Buff::KestrelPerkAdrenalineControl,
            Buff::KestrelPerkStealthDisableControl,
            Buff::BlitzKestrelBalance,
        ],
    ),
    (Hero::Kinetic, &[Buff::KineticBasicAttackMiniControl]),
    (
        Hero::Hero009,
        &[
            Buff::KrulHeroicPerkGrantShadowsEmpowerMe,
            Buff::KrulAbilityPerkSpectralSmiteLifetap,
            Buff::BlitzKrulBalance,
        ],
    ),
    (Hero::Lance, &[Buff::LancePerkStamina]),
    (Hero::Leo, &[Buff::LeoPassiveBehaviors]),
    (Hero::Lorelai, &[Buff::RiverHero]),
    (Hero::Lyra, &[Buff::LyraPerkRangeBonusControl]),
    (Hero::Magnus, &[Buff::MagnusPassiveBehaviors]),
    (Hero::Miho, &[Buff::MihoPerkUseFocus]),
    (Hero::Ozo, &[Buff::OzoPerkGrantHealAmp]),
    (Hero::Petal, &[Buff::PetalPerkSpawnMunion]),
    (
        Hero::Phinn,
        &[
            Buff::PhinnPerkResistCc,
            Buff::PhinnPerkDefenseBonusBase,
            Buff::RiverHero,
        ],
    ),
    (Hero::Reim, &[Buff::ReimPerkFrost]),
    (Hero::Reza, &[Buff::RezaPerkVolatileSparkControl]),
    (Hero::Rona, &[Buff::RonaUseRageInsteadOfEnergy]),
    (
        Hero::Saw,
        &[Buff::SawRotateGunBarrel, Buff::SawHeroicPerkSpinUp],
    ),
    (
        Hero::Shin,
        &[
            Buff::ShinSetFlameMeter,
            Buff::ShinGainFlames,
            Buff::ShinFlamePfx,
        ],
    ),
    (Hero::Silvernail, &[Buff::SilvernailAmmoChargeControl]),
    (Hero::Skaarf, &[Buff::BlitzSkaarfBalance]),
    (
        Hero::Skye,
        &[
            Buff::SkyePerkLockOnControl,
            Buff::SkyePlaySpawnOrRespawnAnimation,
        ],
    ),
    (
        Hero::Sayoc,
        &[Buff::TakaHeroicPerkKiControl, Buff::BlitzTakaBalance],
    ),
    (Hero::Tony, &[Buff::TonyPerkDurability]),
    (Hero::Varya, &[Buff::VaryaPassiveBehaviors]),
    (
        Hero::Viola,
        &[
            Buff::ViolaMusicNotePlacementTracker,
            Buff::ViolaMusicNotePlacement1,
            Buff::ViolaPassiveBehaviors,
        ],
    ),
    (Hero::Vox, &[Buff::VoxHeroicPerk]),
    (Hero::Ylva, &[Buff::YlvaPerk]),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Aral,
    StandardBlitz,
    Rise,
}

fn balance(buff: Buff) -> bool {
    matches!(
        buff,
        Buff::BlitzBlackfeatherBalance
            | Buff::BlitzKestrelBalance
            | Buff::BlitzKrulBalance
            | Buff::BlitzSkaarfBalance
            | Buff::BlitzTakaBalance
    )
}

fn definitions(template: u16, mode: Mode) -> impl Iterator<Item = Buff> {
    let tuning: &[Buff] = match mode {
        Mode::Aral => &[Buff::AralHeroStats, Buff::AralHeroRegen, Buff::ItemTravel],
        Mode::StandardBlitz => &[Buff::ItemTravel, Buff::BlitzRegeneration],
        Mode::Rise => &[Buff::Standard5v5HeroTuning],
    };
    PASSIVES
        .iter()
        .find(|(hero, _)| hero.as_raw() == template)
        .into_iter()
        .flat_map(|(_, buffs)| buffs.iter().copied())
        .filter(move |&buff| mode != Mode::Rise || !balance(buff))
        .chain(tuning.iter().copied())
}

pub(crate) fn persists_through_death(prefix: BuffPrefix) -> bool {
    let Some(buff) = Buff::from_raw(prefix.definition) else {
        return false;
    };
    // Rise simulation grants share definitions and lifetimes with equipment
    // controllers. Only the inventory-owned instance survives death.
    if matches!(
        buff,
        Buff::ItemSprintBoots | Buff::ItemStormguardBanner | Buff::ItemStormcrown
    ) {
        return equipment::restored_by_inventory(prefix);
    }
    // The native table clears most of these definitions on death (f2c=0), but
    // captured checkpoints of dead heroes still hold their own controllers.
    // Native checkpoints use their own handle allocator. A controller is
    // identified by its self target and lifetime, except per-shot tubes.
    prefix.target == prefix.source
        && prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && !transient_launcher(prefix)
        && (matches!(
            buff,
            Buff::AralHeroStats
                | Buff::AralHeroRegen
                | Buff::ItemTravel
                | Buff::GwenTravel
                | Buff::BlitzRegeneration
                | Buff::Standard5v5HeroTuning
        ) || equipment::is_controller(buff)
            || PASSIVES.iter().any(|(_, buffs)| buffs.contains(&buff)))
}

/// Only the controller survives a seek. Neither variant of the per-shot
/// effect receives an explicit cancel or timeout in the reference stream.
pub(crate) fn transient_launcher(prefix: BuffPrefix) -> bool {
    prefix.definition == Buff::BaronPerkAAlternateTubes.as_raw()
        && prefix.target == prefix.source
        && prefix
            .target
            .checked_sub(u32::from(wire_id(0)))
            .is_some_and(|hero| {
                prefix.instance
                    != super::spawn_stage::periodic_instance(Buff::BaronPerkAAlternateTubes, hero)
            })
}

/// Compact grants add to an extended controller. Only that controller is
/// addressed by later resets (Amael #4101, #4363 and #6365).
pub(crate) fn increment_capacity(app: &BuffApplication<'_>) -> Option<u32> {
    if crate::replication::baptiste::fragment(app) {
        Some(u32::from(halcyon_sim::REAP_CAPACITY))
    } else if app.prefix.definition == Buff::AmaelEmpowerMeter.as_raw()
        && app.prefix.target == app.prefix.source
        && app.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && app.extras.is_none()
    {
        Some(halcyon_data::ability_profiles::AMAEL_PUMP_HITS)
    } else {
        None
    }
}

pub(crate) fn meter_update(hero: u32, count: u32) -> Message {
    controller_stack(hero, Buff::AmaelEmpowerMeter, count)
}

pub(crate) fn controller_stack(hero: u32, definition: Buff, count: u32) -> Message {
    halcyon_protocol::BuffStack {
        target: u32::from(wire_id(hero)),
        instance: super::spawn_stage::periodic_instance(definition, hero),
        count,
        suffix: &[],
    }
    .to_message()
    .expect("hero controller stack")
}

/// Rise and Standard Blitz declare one stack, then reset the same controller.
/// A reconnect declares the current count without replaying the reset.
pub(crate) fn match_started(room: &crate::Room, out: &mut Vec<Message>) {
    let world = &room.world;
    if world.tick != 0 || !(world.is_5v5_enabled() || room.is_standard_blitz()) {
        return;
    }
    reset_amael_meters(world, out);
    for hero in world.entities.iter_views() {
        if hero.type_id == Hero::Baptiste.as_raw() {
            out.push(controller_stack(hero.id, Buff::BaptistePerkSoulStacks, 0));
        }
    }
}

pub(crate) fn reset_amael_meters(world: &World, out: &mut Vec<Message>) {
    if world.tick == 0 {
        for hero in world
            .entities
            .iter_views()
            .filter(|e| e.type_id == Hero::Amael.as_raw())
        {
            out.push(meter_update(hero.id, 0));
        }
    }
}

pub(crate) fn append(world: &World, hero: ActorView<'_>, out: &mut Vec<Message>) {
    if !world.is_5v5_enabled() {
        return;
    }
    controllers(world, hero, Mode::Rise, world.tick == 0, out);
}

pub(crate) fn aral(world: &World, hero: ActorView<'_>, out: &mut Vec<Message>) {
    aral_opening(world, hero, world.tick == 0, out);
}

pub(crate) fn aral_opening(
    world: &World,
    hero: ActorView<'_>,
    initial: bool,
    out: &mut Vec<Message>,
) {
    controllers(world, hero, Mode::Aral, initial, out);
}

pub(crate) fn aral_travel(world: &World, hero: ActorView<'_>) -> Message {
    declaration(world, hero, Mode::Aral, Buff::ItemTravel)
}

/// ARAL 08 #4687..89. The compact effect replaces the opening
/// controller. Subsequent ranks and reconnects grant no extra speed.
pub(crate) fn learn_skedaddle(hero: u32, out: &mut Vec<Message>) {
    use halcyon_protocol::{AttributeChange, BuffChange, BuffMutation};
    let target = u32::from(wire_id(hero));
    out.push(
        BuffMutation {
            target,
            instance: super::spawn_stage::periodic_instance(Buff::GwenBTravel, hero),
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .expect("cancel Gwen's opening controller"),
    );
    out.push(skedaddle_travel(hero));
    out.push(AttributeChange::flat_move_speed(target, halcyon_sim::GWEN_TRAVEL_STEP).message());
}

fn skedaddle_travel(hero: u32) -> Message {
    let actor = u32::from(wire_id(hero));
    crate::abilities::hero_wire::packets::apply_buff(
        actor,
        actor,
        super::spawn_stage::periodic_instance(Buff::GwenTravel, hero),
        Buff::GwenTravel,
        -1.,
    )
    .expect("permanent Skedaddle Travel")
}

/// 20bfc7d1, #463–491. Each controller chain precedes ItemTravel
/// and BlitzRegeneration. No 5v5 tuning is present.
pub(crate) fn standard_blitz(world: &World, hero: ActorView<'_>, out: &mut Vec<Message>) {
    controllers(world, hero, Mode::StandardBlitz, world.tick == 0, out);
}

fn controllers(
    world: &World,
    hero: ActorView<'_>,
    mode: Mode,
    initial: bool,
    out: &mut Vec<Message>,
) {
    let mut add = |buff| out.push(declaration(world, hero, mode, buff));
    // A running Caine snapshot already contains the live controller.
    if mode == Mode::Aral
        && hero.type_id == Hero::Caine.as_raw()
        && world.caine_magazine(hero.id).is_none()
    {
        add(Buff::CaineCKillMarkerController);
    }
    for buff in definitions(hero.type_id, mode) {
        add(buff);
        // Running ARAL snapshots defer readiness and its attack overrides
        // together to hero_wire, even at tick zero when Gwen can be masked.
        if buff == Buff::GwenPerkPassive && initial && world.gwen_boomstick_ready(hero.id) {
            add(Buff::GwenPerkReady);
        }
    }
}

fn declaration(world: &World, hero: ActorView<'_>, mode: Mode, definition: Buff) -> Message {
    if definition == Buff::GwenBTravel
        && mode == Mode::Aral
        && world.aral_gwen_travel_speed(hero.id).is_some()
    {
        return skedaddle_travel(hero.id);
    }
    let actor = u32::from(wire_id(hero.id));
    let prefix = BuffPrefix {
        target: actor,
        source: actor,
        duration_bits: BuffApplication::INFINITE_DURATION_BITS,
        instance: super::spawn_stage::periodic_instance(definition, hero.id),
        definition: definition.as_raw(),
    };
    let application = BuffApplication {
        prefix,
        extras: Some(BuffExtras {
            stacks: match definition {
                Buff::AmaelEmpowerMeter if world.tick > 0 => {
                    world.amael_empower_meter(hero.id) as u16
                }
                Buff::BaptistePerkSoulStacks if world.tick > 0 => {
                    u16::from(world.baptiste_souls(hero.id))
                }
                Buff::SawHeroicPerkSpinUp
                | Buff::KineticBasicAttackMiniControl
                | Buff::ShinSetFlameMeter
                    if world.tick > 0 && mode == Mode::Aral =>
                {
                    0
                }
                Buff::PetalPerkSpawnMunion => 0,
                _ => 1,
            },
            words: match definition {
                Buff::BaronPerkAAlternateTubes => [0, 0, 1, 0],
                Buff::ItemTravel if mode == Mode::Aral => [1.0_f32.to_bits(), 0, 0, 0],
                _ => [0; 4],
            },
        }),
        suffix: &[],
    };
    application.to_message().expect("extended self effect")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol_invariants_tests::{
        attach_solo_data, confirm_solo_room, confirm_solo_roster,
    };
    use halcyon_protocol::{Fields, Opcode};
    use std::collections::BTreeSet;

    #[test]
    fn aral_resets_only_the_persistent_amael_instance_on_start() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        for index in 0..6 {
            world.entities[index].type_id = if index == 4 {
                Hero::Amael
            } else {
                Hero::Glaive
            }
            .as_raw();
        }
        let mut opening = Vec::new();
        for actor in world.entities.iter_views().take(6) {
            aral(&world, actor, &mut opening);
        }
        opening.retain(
            |m| matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 1371),
        );
        reset_amael_meters(&world, &mut opening);
        assert_eq!(opening.len(), 2);
        // 8033dd36 #640, #1728. Only the allocated instance is local.
        assert_eq!(
            &opening[0].body[..10],
            &[0, 0, 5, 0xe0, 0, 0, 5, 0xe0, 0xbc, 0]
        );
        assert_eq!(&opening[0].body[14..18], &[5, 0x5b, 0, 1]);
        let stack = opening[1].buff_stack().unwrap();
        assert_eq!((stack.target, stack.count), (1504, 0));
        assert_eq!(stack.instance.to_be_bytes(), opening[0].body[10..14]);
        world.tick = 1;
        let mut later = Vec::new();
        aral(&world, world.entities.view(4), &mut later);
        reset_amael_meters(&world, &mut later);
        assert_eq!(later.len(), 4);
        assert_eq!(later[0].body[16..18], [0, 0]);
    }

    #[test]
    fn static_effects_match_solo_actor_templates() {
        for (template, expected) in [
            (257, &[513, 1061][..]),
            (261, &[585, 586, 596, 1061]),
            (265, &[600, 619, 1061]),
            (268, &[682, 685, 1061]),
            (273, &[817, 819, 821, 1061]),
            (397, &[859, 1061]),
            (413, &[959, 1061]),
            (440, &[1156, 1061]),
            (925, &[1371, 1061]),
        ] {
            let actual = definitions(template, Mode::Rise)
                .map(Buff::as_raw)
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
            for &id in expected {
                assert_eq!(Buff::from_raw(id).unwrap().as_raw(), id);
            }
        }
    }

    fn self_effects(messages: &[Message]) -> BTreeSet<(u32, u16, u32)> {
        let mut seen = BTreeSet::new();
        for m in messages {
            if let Ok(Fields::BuffApplication(b)) = m.fields()
                && persists_through_death(b.prefix)
            {
                assert!(m.is(Opcode::ApplyBuffExtended));
                let extras = b.extras.unwrap();
                assert_eq!(
                    extras.words,
                    if b.prefix.definition == 586 {
                        [0, 0, 1, 0]
                    } else {
                        [0; 4]
                    }
                );
                if b.prefix.definition == 1371 {
                    assert!(extras.stacks <= 1);
                } else {
                    assert_eq!(extras.stacks, 1);
                }
                assert!(seen.insert((b.prefix.target, b.prefix.definition, b.prefix.instance)));
            }
        }
        seen
    }

    #[tokio::test]
    async fn amael_resets_the_declared_meter_only_at_match_start() {
        let (_rooms, _, shared, _rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.entities[0].type_id = Hero::Amael.as_raw();
        let mut opening = Vec::new();
        append(&room.world, room.world.entities.view(0), &mut opening);
        let Fields::BuffApplication(initial) = opening[0].fields().unwrap() else {
            panic!("meter")
        };
        assert_eq!(
            (initial.prefix.definition, initial.extras.unwrap().stacks),
            (1371, 1)
        );
        let mut updates = Vec::new();
        match_started(&room, &mut updates);
        let reset = updates[0].buff_stack().unwrap();
        assert_eq!(
            (reset.target, reset.instance, reset.count),
            (1500, initial.prefix.instance, 0)
        );
        room.world.tick = 200;
        let mut reconnect = Vec::new();
        append(&room.world, room.world.entities.view(0), &mut reconnect);
        match_started(&room, &mut reconnect);
        assert_eq!(reconnect.len(), 2);
        let Fields::BuffApplication(current) = reconnect[0].fields().unwrap() else {
            panic!("meter")
        };
        assert_eq!(current.prefix, initial.prefix);
        assert_eq!(current.extras.unwrap().stacks, 0);
    }

    #[tokio::test]
    async fn solo_fold_starts_without_baptiste_or_amael_meter_resets() {
        let (_rooms, _, shared, _rx, opening) = confirm_solo_roster(
            "standard_bots_solo",
            Some(&["Baptiste", "Amael"]),
            None,
            None,
        );
        let room = shared.lock().unwrap();
        assert_eq!(room.world.entities[0].type_id, Hero::Baptiste.as_raw());
        assert_eq!(room.world.entities[1].type_id, Hero::Amael.as_raw());
        assert!(opening.iter().any(|m| m.is(Opcode::StartMatch)));
        assert!(!opening.iter().any(|m| m.is(Opcode::ModifyBuffStack)));
    }

    #[tokio::test]
    async fn blitz_data_opening_resets_declared_meters_without_start_match() {
        let (_rooms, _, _, _rx, opening) =
            attach_solo_data("blitz_bots_solo", &["Baptiste", "Amael"]);
        assert!(!opening.iter().any(|m| m.is(Opcode::StartMatch)));
        for definition in [Buff::BaptistePerkSoulStacks, Buff::AmaelEmpowerMeter] {
            let (index, meter) = opening
                .iter()
                .enumerate()
                .find_map(|(i, m)| {
                    let Fields::BuffApplication(b) = m.fields().ok()? else {
                        return None;
                    };
                    (b.prefix.definition == definition.as_raw()).then_some((i, b))
                })
                .unwrap();
            assert_eq!(meter.extras.unwrap().stacks, 1);
            let resets: Vec<_> = opening
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let stack = m.buff_stack()?;
                    (stack.target == meter.prefix.target && stack.instance == meter.prefix.instance)
                        .then_some((i > index, stack.count))
                })
                .collect();
            assert_eq!(resets, [(true, 0)], "{definition:?}");
        }
    }

    #[tokio::test]
    async fn rise_and_blitz_reset_baptiste_and_amael_after_start_match_only() {
        for mode in ["5v5_bots_solo", "blitz_bots_solo"] {
            let (_rooms, _, shared, _rx, opening) =
                confirm_solo_roster(mode, Some(&["Baptiste", "Amael"]), None, None);
            let start = opening
                .iter()
                .position(|m| m.is(Opcode::StartMatch))
                .unwrap();
            let mut room = shared.lock().unwrap();
            room.world.tick = 200;
            let reconnect = super::super::solo_opening(&mut room, 0).unwrap();
            let mut updates = Vec::new();
            match_started(&room, &mut updates);
            assert!(updates.is_empty());

            for (seat, definition) in [
                (0, Buff::BaptistePerkSoulStacks),
                (1, Buff::AmaelEmpowerMeter),
            ] {
                let target = u32::from(wire_id(room.world.entities[seat].id));
                let meter = |batch: &[Message]| {
                    batch
                        .iter()
                        .find_map(|m| match m.fields().ok()? {
                            Fields::BuffApplication(b)
                                if b.prefix.target == target
                                    && b.prefix.definition == definition.as_raw() =>
                            {
                                Some((b.prefix.instance, b.extras?.stacks))
                            }
                            _ => None,
                        })
                        .unwrap()
                };
                let (instance, stacks) = meter(&opening[..start]);
                assert_eq!(stacks, 1);
                let resets: Vec<_> = opening[start + 1..]
                    .iter()
                    .filter_map(Message::buff_stack)
                    .filter(|s| s.target == target && s.instance == instance)
                    .map(|s| s.count)
                    .collect();
                assert_eq!(resets, [0], "{mode} {definition:?}");
                assert_eq!(meter(&reconnect), (instance, 0));
            }
        }
    }

    #[tokio::test]
    async fn tuning_is_per_hero_stable_on_reconnect_and_absent_from_blitz() {
        let (_rooms, _, shared, _rx, first) = confirm_solo_room("5v5_bots_solo", None, None);
        let effects = self_effects(&first);
        assert_eq!(effects.iter().filter(|(_, id, _)| *id == 1061).count(), 10);
        assert_eq!(
            effects
                .iter()
                .map(|row| row.2)
                .collect::<BTreeSet<_>>()
                .len(),
            effects.len()
        );
        {
            let mut room = shared.lock().unwrap();
            room.world.tick = 600;
            let rejoin = super::super::solo_opening(&mut room, 0).unwrap();
            assert_eq!(self_effects(&rejoin), effects);
        }
        let (_rooms, _, _room, _rx, blitz) = confirm_solo_room("blitz_bots_solo", None, None);
        assert!(self_effects(&blitz).iter().all(|(_, def, _)| *def != 1061));
    }
}
