//! Runtime Pillar #4 guardrail: every HP, MaxHP, Energy, MaxEnergy, Barrier,
//! FortifiedHealth, Gold, XP, and Level change on a hero must be explained by
//! the events the simulation publishes.
//!
//! A shadow delta client starts from the authoritative actor state and only
//! learns from published simulation events (plus static hero/item tables), the
//! exact way a delta-driven wire client does — with ZERO silent state resyncs.
//! Any unaccounted mutation fails this test immediately.

use std::collections::BTreeMap;

use halcyon_data::{EntityTemplate, GameData, all_hero_ability_profiles};
use halcyon_sim::{
    ARAL_PREP_TICKS, AbilitySlot, ActorShieldState, BLITZ_PREP_TICKS, BasicItem, CastTarget,
    CombatEvent, Command, Event, HeroAbilityEvent, ItemEvent, ItemTarget, Kind, LifecycleEvent,
    ObjectiveEvent, Position, ProgressionEvent, RewardSource, SOVEREIGNS_5V5_PREP_TICKS, TICK_HZ,
    World,
    map_3v3::{
        CAMP_FIRST_SPAWN_TICK as FOLD_CAMP_FIRST_SPAWN_TICK,
        CAMP_RESPAWN_TICKS as FOLD_CAMP_RESPAWN_TICKS, KRAKEN_RESPAWN_TICKS, KRAKEN_SPAWN_TICK,
        MINION_WAVE_START as FOLD_MINION_WAVE_START,
    },
    map_5v5::{
        BLACKCLAW_DESCENT_TICKS, BLACKCLAW_SPAWN_TICK, BOSS_RESPAWN_TICKS, BUFF_CAMP_RESPAWN_TICKS,
        CAMP_SPAWN_TICK, GHOSTWING_SPAWN_TICK, NORMAL_CAMP_RESPAWN_TICKS,
    },
    map_blitz::{BLITZ_CAMP_START, BLITZ_OBJECTIVE_RESPAWN_TICKS, BLITZ_WAVE_START},
};

const SUBJECT: usize = 0;

/// Long enough for several regen pulses, flask/potion windows and income settles.
const OBSERVED_SECONDS: u64 = 10;
const DRAINED_MAX_HP: f32 = 5000.;
const DRAINED_HP: f32 = 1500.;
const DRAINED_MAX_ENERGY: f32 = 2000.;
const DRAINED_ENERGY: f32 = 200.;
const STARTING_GOLD: u32 = 20_000;
/// Starter Healing Flask instance held by seat 0 in ARAL and Blitz.
const STARTER_FLASK_INSTANCE: u32 = 2000;
#[path = "support/ledger.rs"]
mod ledger;
use ledger::{
    Arena, BAR_TOLERANCE, COIN_PARTS, Coverage, SHIELD_TOLERANCE, SUBJECT_HERO, ShadowHero,
};
impl ShadowHero {
    /// Mirror phase-4 non-event shield grants/expiries (e.g., `grant_barrier`,
    /// `grant_fortified`, timed expiries) from the authoritative `ActorShieldState`
    /// after `verify_shield_states_synced()` has confirmed bit-exact source parity.
    fn sync_shield_delta(&mut self, world: &World) {
        let shields = world.entities.shield_state(self.seat);
        self.barrier = shields.barrier;
        self.fortified_health = shields.fortified_health;
    }
}

impl Arena {
    fn enemy_seat(self, seat: usize) -> usize {
        let team = self.teams()[seat];
        (0..self.seats())
            .find(|&other| self.teams()[other] != team)
            .expect("an enemy seat")
    }

    fn second_enemy_seat(self, seat: usize) -> usize {
        let team = self.teams()[seat];
        let first = self.enemy_seat(seat);
        (0..self.seats())
            .find(|&other| other != first && self.teams()[other] != team)
            .expect("a second enemy seat")
    }

    fn ally_seat(self, seat: usize) -> usize {
        let team = self.teams()[seat];
        (0..self.seats())
            .find(|&other| other != seat && self.teams()[other] == team)
            .expect("an ally seat")
    }
}

/// What the subject does after leaving the shop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loadout {
    /// Baseline passive regeneration and income only.
    Bare,
    /// Hold a passive item.
    Passive(BasicItem),
    /// Buy and drink a Halcyon Potion.
    Potion,
    /// Drink the starter Healing Flask.
    StarterFlask,
}

const LOADOUTS: [Loadout; 7] = [
    Loadout::Bare,
    Loadout::Passive(BasicItem::Lifespring),
    Loadout::Passive(BasicItem::FountainOfRenewal),
    Loadout::Passive(BasicItem::Pulseweave),
    Loadout::Passive(BasicItem::IronguardContract),
    Loadout::Potion,
    Loadout::StarterFlask,
];

struct LedgerRun {
    world: World,
    label: String,
    shadow: ShadowHero,
    coverage: Coverage,
    mismatches: Vec<String>,
    check_shields_strict: bool,
}

impl LedgerRun {
    fn from_world(world: World, arena: Arena, seat: usize, hero_name: &str, label: String) -> Self {
        let shadow = ShadowHero::observe(&world, arena, seat, hero_name);
        Self {
            world,
            label,
            shadow,
            coverage: Coverage::default(),
            mismatches: Vec::new(),
            check_shields_strict: false,
        }
    }

    fn start(arena: Arena, loadout: Loadout) -> Option<Self> {
        let mut world = arena.world();
        let subject_id = world.entities[SUBJECT].id;
        world.entities.set_gold(SUBJECT, STARTING_GOLD);
        let bought = match loadout {
            Loadout::Bare | Loadout::StarterFlask => None,
            Loadout::Passive(item) => Some(world.purchase(subject_id, item).ok()?.granted),
            Loadout::Potion => Some(
                world
                    .purchase(subject_id, BasicItem::HalcyonPotion)
                    .ok()?
                    .granted,
            ),
        };
        if loadout == Loadout::StarterFlask && !matches!(arena, Arena::Aral | Arena::Blitz) {
            return None;
        }
        // Leave the fountain for an empty spot between the two bases.
        let home = world.entities.position(SUBJECT);
        let enemy = arena.enemy_seat(SUBJECT);
        let enemy_home = world.entities.position(enemy);
        world.entities.set_position(
            SUBJECT,
            Position {
                x: (home.x + enemy_home.x) / 2.,
                y: (home.y + enemy_home.y) / 2.,
            },
        );
        world.entities.set_max_hp(SUBJECT, DRAINED_MAX_HP);
        world.entities.set_hp(SUBJECT, DRAINED_HP);
        world.entities.set_max_energy(SUBJECT, DRAINED_MAX_ENERGY);
        world.entities.set_energy(SUBJECT, DRAINED_ENERGY);
        // Settle the purchase and placement before the shadow starts.
        world.step();
        let mut run = Self::from_world(
            world,
            arena,
            SUBJECT,
            SUBJECT_HERO,
            format!("{arena:?} {loadout:?}"),
        );
        let activation = match (loadout, bought) {
            (Loadout::Potion, Some(held)) => Some(Command::ActivateItem {
                instance: held.instance,
                target: ItemTarget::SelfCast,
            }),
            (Loadout::StarterFlask, _) => Some(Command::ActivateHealingFlask {
                instance: STARTER_FLASK_INSTANCE,
            }),
            _ => None,
        };
        if let Some(command) = activation {
            run.world.command(subject_id, command).unwrap();
        }
        Some(run)
    }

    fn apply_events(&mut self, events: &[Event]) {
        if let Err(err) = self.world.verify_shield_states_synced() {
            self.mismatches
                .push(format!("{} tick {}: {err}", self.label, self.world.tick));
        }
        for event in events {
            self.shadow.apply(
                &self.world,
                event,
                &self.label,
                &mut self.coverage,
                &mut self.mismatches,
            );
        }
    }

    fn step(&mut self) -> Vec<Event> {
        let events = self.world.step();
        self.apply_events(&events);
        if self.world.tick.is_multiple_of(TICK_HZ) {
            self.compare();
        }
        events
    }

    fn compare(&mut self) {
        self.shadow.compare(
            &self.world,
            &self.label,
            self.check_shields_strict,
            &mut self.mismatches,
        );
    }

    fn purchase_and_apply(&mut self, item: BasicItem) -> halcyon_sim::Purchase {
        let receipt = self
            .world
            .purchase(self.shadow.actor_id, item)
            .unwrap_or_else(|e| panic!("{} purchase {item:?} failed: {e}", self.label));
        let event = Event::Item(ItemEvent::Purchase(receipt.clone()));
        self.apply_events(&[event]);
        receipt
    }

    fn sell_and_apply(&mut self, instance: u32) -> halcyon_sim::ItemSale {
        let sale = self
            .world
            .sell_item(self.shadow.actor_id, instance)
            .unwrap_or_else(|e| panic!("{} sell instance {instance} failed: {e}", self.label));
        // `sell_item` queues `ItemEvent::ItemSold` into `pending_item_events`, which `step()`
        // publishes; verify immediate post-sale state by advancing one tick.
        let events = self.step();
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::Item(ItemEvent::ItemSold(s)) if s.sold.instance == instance
            )),
            "{}: sell_item must publish ItemEvent::ItemSold",
            self.label
        );
        sale
    }

    fn finish(mut self) -> (Vec<String>, Coverage) {
        let end = self.world.tick + OBSERVED_SECONDS * TICK_HZ;
        while self.world.tick < end || !self.world.tick.is_multiple_of(TICK_HZ) {
            self.step();
        }
        (self.mismatches, self.coverage)
    }
}

#[test]
fn every_hero_bar_change_is_explained_by_published_events() {
    let mut mismatches = Vec::new();
    let mut exercised = Vec::new();
    for arena in Arena::ALL {
        for loadout in LOADOUTS {
            let Some(run) = LedgerRun::start(arena, loadout) else {
                continue;
            };
            let (found, coverage) = run.finish();
            mismatches.extend(found);
            exercised.push((arena, loadout, coverage));
        }
    }
    assert!(
        mismatches.is_empty(),
        "silent hero bar mutations (no replication event explains the change):\n{}",
        mismatches.join("\n")
    );
    for arena in Arena::ALL {
        let bare = exercised
            .iter()
            .find(|(a, l, _)| *a == arena && *l == Loadout::Bare)
            .unwrap_or_else(|| panic!("{arena:?} baseline ran"));
        assert!(
            bare.2.hp_gained > 0. && bare.2.energy_gained > 0.,
            "{arena:?} baseline regenerates both bars: {:?}",
            bare.2
        );
    }
    let covered: Vec<String> = exercised
        .iter()
        .map(|(arena, loadout, _)| format!("{arena:?} {loadout:?}"))
        .collect();
    for required in [
        "SovereignsRise Passive(Lifespring)",
        "SovereignsRise Passive(FountainOfRenewal)",
        "SovereignsRise Passive(IronguardContract)",
        "SovereignsRise Potion",
        "HalcyonFold Passive(IronguardContract)",
        "HalcyonFold Potion",
        "Aral Passive(IronguardContract)",
        "Aral Potion",
        "Aral StarterFlask",
        "Blitz Passive(IronguardContract)",
        "Blitz Potion",
        "Blitz StarterFlask",
    ] {
        assert!(
            covered.iter().any(|label| label == required),
            "{required} was not exercised; covered {covered:?}"
        );
    }
}

#[test]
fn mid_second_damage_top_off_and_fountain_stay_accounted_across_all_arenas() {
    let mut mismatches = Vec::new();
    for arena in Arena::ALL {
        // 1. Mid-second damage (5 ticks before the 1 Hz boundary) and near-full top-off.
        for (missing, injure_at_tick) in [(120., 15), (0.5, 1)] {
            let mut world = arena.world();
            let home = world.entities.position(SUBJECT);
            let enemy = arena.enemy_seat(SUBJECT);
            let enemy_home = world.entities.position(enemy);
            world.entities.set_position(
                SUBJECT,
                Position {
                    x: (home.x + enemy_home.x) / 2.,
                    y: (home.y + enemy_home.y) / 2.,
                },
            );
            world.entities.set_max_hp(SUBJECT, DRAINED_MAX_HP);
            world.entities.set_hp(SUBJECT, DRAINED_MAX_HP);
            world.entities.set_max_energy(SUBJECT, DRAINED_MAX_ENERGY);
            world.entities.set_energy(SUBJECT, DRAINED_MAX_ENERGY);
            world.step();
            let mut run = LedgerRun::from_world(
                world,
                arena,
                SUBJECT,
                SUBJECT_HERO,
                format!("{arena:?} MidSecond({missing})"),
            );
            while run.world.tick < 2 * TICK_HZ {
                if run.world.tick == injure_at_tick {
                    run.world.entities.set_hp(SUBJECT, DRAINED_MAX_HP - missing);
                    run.world
                        .entities
                        .set_energy(SUBJECT, DRAINED_MAX_ENERGY - missing);
                    run.shadow.hp = DRAINED_MAX_HP - missing;
                    run.shadow.energy = DRAINED_MAX_ENERGY - missing;
                }
                run.step();
            }
            for mismatch in run.mismatches {
                mismatches.push(format!("mid_second(missing={missing}): {mismatch}"));
            }
        }
        // 2. Staying in the spawn fountain exercises 0.30s fountain HP + energy pulses.
        let mut world = arena.world();
        world.entities.set_max_hp(SUBJECT, DRAINED_MAX_HP);
        world.entities.set_hp(SUBJECT, DRAINED_HP);
        world.entities.set_max_energy(SUBJECT, DRAINED_MAX_ENERGY);
        world.entities.set_energy(SUBJECT, DRAINED_ENERGY);
        world.step();
        let run = LedgerRun::from_world(
            world,
            arena,
            SUBJECT,
            SUBJECT_HERO,
            format!("{arena:?} Fountain"),
        );
        let (found, coverage) = run.finish();
        assert!(
            coverage.hp_gained > 200. && coverage.energy_gained > 100.,
            "{arena:?} fountain should heal both bars: {coverage:?}"
        );
        mismatches.extend(found);
    }
    assert!(
        mismatches.is_empty(),
        "mid-second / fountain bar drift:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn item_buys_upgrades_sells_and_undo_stay_accounted_across_all_arenas() {
    let mut mismatches = Vec::new();
    for arena in Arena::ALL {
        let mut world = arena.world();
        world.entities.set_gold(SUBJECT, STARTING_GOLD);
        // Settle at a whole-second boundary, partially wounded & drained so
        // proportional flat HP/Energy scaling on buy/upgrade and clamp-only on
        // sell are genuinely exercised.
        let max_hp0 = world.entities.max_hp(SUBJECT);
        let max_en0 = world.entities.max_energy(SUBJECT);
        world.entities.set_hp(SUBJECT, max_hp0 * 0.55);
        world.entities.set_energy(SUBJECT, max_en0 * 0.40);
        // Advance to an exact whole second before starting shop transactions so
        // no fountain/regen overlap blurs the first transaction assertion.
        world.tick = TICK_HZ;
        let mut run = LedgerRun::from_world(
            world,
            arena,
            SUBJECT,
            SUBJECT_HERO,
            format!("{arena:?} ShopLifecycle"),
        );

        // 1. Sequential multi-component HP upgrade:
        //    Oakheart (+150) -> Dragonheart (+350), Oakheart (+150) -> ReflexBlock (+150),
        //    Dragonheart + ReflexBlock -> Crucible (+550).
        let _oak1 = run.purchase_and_apply(BasicItem::Oakheart);
        run.compare();
        let dragon = run.purchase_and_apply(BasicItem::Dragonheart);
        assert_eq!(dragon.consumed.len(), 1);
        run.compare();
        let _oak2 = run.purchase_and_apply(BasicItem::Oakheart);
        run.compare();
        let reflex = run.purchase_and_apply(BasicItem::ReflexBlock);
        assert_eq!(reflex.consumed.len(), 1);
        run.compare();
        let crucible = run.purchase_and_apply(BasicItem::Crucible);
        assert_eq!(crucible.consumed.len(), 2);
        run.compare();

        // 2. Sequential multi-component Energy + HP upgrade:
        //    EnergyBattery (+100 En) -> VoidBattery (+250 En),
        //    SprintBoots -> TravelBoots (+100 HP),
        //    TravelBoots + VoidBattery -> HalcyonChargers (+150 HP, +250 En).
        let _bat = run.purchase_and_apply(BasicItem::EnergyBattery);
        run.compare();
        let void_bat = run.purchase_and_apply(BasicItem::VoidBattery);
        assert_eq!(void_bat.consumed.len(), 1);
        run.compare();
        let _boots = run.purchase_and_apply(BasicItem::SprintBoots);
        run.compare();
        let travel = run.purchase_and_apply(BasicItem::TravelBoots);
        assert_eq!(travel.consumed.len(), 1);
        run.compare();
        let chargers = run.purchase_and_apply(BasicItem::HalcyonChargers);
        assert_eq!(chargers.consumed.len(), 2);
        run.compare();

        // 3. Multi-component Energy upgrade: Hourglass -> Chronograph + VoidBattery -> Clockwork (+400 En).
        let _hg = run.purchase_and_apply(BasicItem::Hourglass);
        let _chrono = run.purchase_and_apply(BasicItem::Chronograph);
        let _vb2 = run.purchase_and_apply(BasicItem::VoidBattery);
        let clockwork = run.purchase_and_apply(BasicItem::Clockwork);
        assert_eq!(clockwork.consumed.len(), 2);
        run.compare();

        // 4. Verify clamping on sell when bars are full: top up via fountain pulses, then sell Crucible & Clockwork.
        for _ in 0..3 * TICK_HZ {
            run.step();
        }
        assert!(
            (run.world.entities.hp(SUBJECT) - run.world.entities.max_hp(SUBJECT)).abs() < 1.0,
            "{arena:?}: hero should be topped up by fountain before clamping sell"
        );
        run.sell_and_apply(crucible.granted.instance);
        run.compare();
        run.sell_and_apply(clockwork.granted.instance);
        run.compare();

        // 5. Immediate buy-then-sell ("undo" cycle) + declined purchase rollback (insufficient gold).
        let undo_item = run.purchase_and_apply(BasicItem::Pulseweave);
        run.compare();
        run.sell_and_apply(undo_item.granted.instance);
        run.compare();

        // Decline purchase with 0 gold -> must leave gold, HP, MaxHP, Energy, MaxEnergy untouched.
        let saved_gold = run.world.entities.gold(SUBJECT);
        run.world.entities.set_gold(SUBJECT, 0);
        run.shadow.gold_96ths = 0;
        let declined = run
            .world
            .try_purchase(run.shadow.actor_id, BasicItem::Shatterglass)
            .unwrap();
        assert!(declined.is_none(), "{arena:?}: 0-gold buy must be declined");
        run.compare();
        run.world.entities.set_gold(SUBJECT, saved_gold);
        run.shadow.gold_96ths = i64::from(saved_gold) * COIN_PARTS;

        // 6. Sell HalcyonChargers while wounded (no clamping) and step 3s to confirm post-sale regen stays exact.
        let cur_max_hp = run.world.entities.max_hp(SUBJECT);
        let cur_max_en = run.world.entities.max_energy(SUBJECT);
        let wound_events = run
            .world
            .apply_true_damage(run.shadow.actor_id, cur_max_hp * 0.5);
        run.apply_events(&wound_events);
        run.world.entities.set_energy(SUBJECT, cur_max_en * 0.3);
        run.shadow.energy = cur_max_en * 0.3;
        run.sell_and_apply(chargers.granted.instance);
        for _ in 0..3 * TICK_HZ {
            run.step();
        }
        run.compare();

        // 7. Mid-second buy + sell after stepping off-fountain (exercises pending regen interaction).
        if arena != Arena::Aral {
            let home = run.world.entities.position(SUBJECT);
            let enemy = arena.enemy_seat(SUBJECT);
            let enemy_home = run.world.entities.position(enemy);
            run.world.entities.set_position(
                SUBJECT,
                Position {
                    x: (home.x + enemy_home.x) / 2.,
                    y: (home.y + enemy_home.y) / 2.,
                },
            );
            let mid_wound = run
                .world
                .apply_true_damage(run.shadow.actor_id, cur_max_hp * 0.4);
            run.apply_events(&mid_wound);
            for _ in 0..8 {
                run.step();
            }
            run.world.entities.set_position(SUBJECT, home);
            let mid_oak = run.purchase_and_apply(BasicItem::Oakheart);
            run.sell_and_apply(mid_oak.granted.instance);
            for _ in 0..2 * TICK_HZ {
                run.step();
            }
            run.compare();
        }
        mismatches.extend(run.mismatches);
    }
    assert!(
        mismatches.is_empty(),
        "shop buy/upgrade/sell/undo drift:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn shield_grants_overlaps_absorption_decay_and_expiry_stay_accounted() {
    let mut mismatches = Vec::new();

    // Helper: advance until shields reach 0, checking verify_shield_states_synced every tick.
    let drain_to_expiry = |run: &mut LedgerRun, max_ticks: u64| {
        for _ in 0..max_ticks {
            run.step();
            let s = run.world.entities.shield_state(run.shadow.seat);
            if s == ActorShieldState::default() {
                break;
            }
        }
        let s = run.world.entities.shield_state(run.shadow.seat);
        if s != ActorShieldState::default() {
            run.mismatches.push(format!(
                "{} tick {}: shields never expired ({s:?})",
                run.label, run.world.tick
            ));
        }
    };

    // -------------------------------------------------------------------------
    // (a) Sanfeng counter: counter stance 0.5x DR + 50% fortified split + re-entrant
    //     counter + fortified expiry to 0.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::Blitz.world_with_heroes(&[(0, "Sanfeng"), (1, "Sanfeng")]);
        world.tick = BLITZ_PREP_TICKS;
        for seat in [0usize, 1] {
            world.entities.set_level(seat, 12);
            world.entities.set_ability_ranks(seat, [5, 5, 2]);
            world.entities.set_max_hp(seat, 5000.);
            world.entities.set_hp(seat, 4000.);
            world.entities.set_position(
                seat,
                Position {
                    x: 2.0 * seat as f32,
                    y: 0.0,
                },
            );
        }
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            Arena::Blitz,
            0,
            "Sanfeng",
            "Shields::SanfengCounter".into(),
        );
        let sf0 = run.world.entities[0].id;
        let sf1 = run.world.entities[1].id;
        run.world
            .command(
                sf0,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        run.world
            .command(
                sf1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        // Wait for both A windups to grant fortified health + enter counter stance.
        for _ in 0..6 {
            run.step();
        }
        assert!(
            run.world.entities.shield_state(0).fortified_health > 0.0,
            "Sanfeng A must grant fortified health"
        );
        // Enemy Sanfeng attacks Sanfeng 0 -> triggers counter stance + re-entrant counter!
        run.world.command(sf1, Command::Attack(sf0)).unwrap();
        for _ in 0..10 {
            run.step();
        }
        let _ = run.world.command(sf0, Command::Stop);
        let _ = run.world.command(sf1, Command::Stop);
        assert!(
            run.coverage.fortified_absorbed > 0.0,
            "Sanfeng counter must absorb fortified health"
        );
        drain_to_expiry(&mut run, 10 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (b) Reim Frostguard (ARAL): basic attack + frost ticks emit `ReimFortified`,
    //     overlapping with ReflexBlock barrier -> incoming hit spends 100% barrier
    //     first, then 50% fortified -> HP -> expiry to 0.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::Aral.world_with_heroes(&[(0, "Reim"), (1, "Ringo")]);
        world.entities.set_gold(0, STARTING_GOLD);
        let reflex = world
            .purchase(world.entities[0].id, BasicItem::ReflexBlock)
            .unwrap();
        for seat in [0usize, 1] {
            world.entities.set_max_hp(seat, 5000.);
            world.entities.set_hp(seat, 4000.);
            world.entities.set_position(
                seat,
                Position {
                    x: 2.0 * seat as f32,
                    y: 0.0,
                },
            );
        }
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            Arena::Aral,
            0,
            "Reim",
            "Shields::ReimFrostguardOverlap".into(),
        );
        let reim_id = run.world.entities[0].id;
        let enemy_id = run.world.entities[1].id;
        // Reim hits enemy to build Frostguard fortified health, then activates Reflex Block.
        run.world
            .command(reim_id, Command::Attack(enemy_id))
            .unwrap();
        for _ in 0..15 {
            run.step();
            if run.world.entities.shield_state(0).fortified_health > 10.0 {
                break;
            }
        }
        let _ = run.world.command(reim_id, Command::Stop);
        assert!(
            run.world.entities.shield_state(0).fortified_health > 10.0,
            "Reim ARAL attack must grant Frostguard fortified health"
        );
        run.world
            .command(
                reim_id,
                Command::ActivateReflexBlock {
                    instance: reflex.granted.instance,
                },
            )
            .unwrap();
        run.step();
        let shields = run.world.entities.shield_state(0);
        assert!(
            shields.barrier > 0.0 && shields.fortified_health > 0.0,
            "Reim must hold overlapping barrier + fortified health: {shields:?}"
        );
        // Hit large enough to break entire Reflex barrier AND spill into 50% fortified + HP!
        let big_hit = shields.barrier + shields.fortified_health * 1.5;
        let hit_events = run.world.apply_true_damage(reim_id, big_hit);
        run.apply_events(&hit_events);
        assert!(
            run.coverage.barrier_absorbed > 0.0 && run.coverage.fortified_absorbed > 0.0,
            "overlapping hit must consume both barrier (100%) and fortified (50%): {:?}",
            run.coverage
        );
        drain_to_expiry(&mut run, 12 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (c) Slumbering Husk: burst hit triggers fortified health, follow-up hit proves
    //     exact 50% fortified absorption in DamagePresentation (shield_before/after/absorbed),
    //     plus overlapping Husk + Sanfeng fortified never exceeds 50% split, then expiry.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::SovereignsRise.world_with_heroes(&[(0, "Sanfeng"), (5, "Ringo")]);
        world.tick = SOVEREIGNS_5V5_PREP_TICKS;
        world.entities.set_gold(0, STARTING_GOLD);
        world.entities.set_gold(5, STARTING_GOLD);
        world
            .purchase(world.entities[0].id, BasicItem::SlumberingHusk)
            .unwrap();
        // Give enemy Ringo three Sorrowblades so a single basic attack deals >25% max HP burst.
        world
            .purchase(world.entities[5].id, BasicItem::Sorrowblade)
            .unwrap();
        world
            .purchase(world.entities[5].id, BasicItem::Sorrowblade)
            .unwrap();
        world
            .purchase(world.entities[5].id, BasicItem::Sorrowblade)
            .unwrap();
        world.entities.set_level(0, 12);
        world.entities.set_ability_ranks(0, [3, 3, 2]);
        world.entities.set_max_hp(0, 500.);
        world.entities.set_hp(0, 500.);
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world.entities.set_position(5, Position { x: 2.0, y: 0.0 });
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            Arena::SovereignsRise,
            0,
            "Sanfeng",
            "Shields::SlumberingHusk".into(),
        );
        let sf_id = run.world.entities[0].id;
        let enemy_id = run.world.entities[5].id;
        // Trigger Slumbering Husk via real enemy hero burst (>25% max HP in 1s).
        run.world.command(enemy_id, Command::Attack(sf_id)).unwrap();
        for _ in 0..20 {
            run.step();
            if run.world.entities.shield_state(0).fortified_health > 50.0 {
                break;
            }
        }
        let _ = run.world.command(enemy_id, Command::Stop);
        let fort_after_burst = run.world.entities.shield_state(0).fortified_health;
        assert!(
            fort_after_burst > 50.0,
            "Slumbering Husk must trigger fortified health after >25% enemy hero burst, got {fort_after_burst}"
        );
        // Follow-up hit of 200 true damage must be split 50/50 (100 fortified + 100 HP)
        // AND reported accurately in DamagePresentation!
        let follow = run.world.apply_true_damage(sf_id, 200.0);
        run.apply_events(&follow);
        let pres = follow
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    target,
                    presentation: Some(p),
                    ..
                }) if *target == sf_id => Some(*p),
                _ => None,
            })
            .expect("Slumbering Husk follow-up Damage event");
        if (pres.absorbed - 100.0).abs() > SHIELD_TOLERANCE
            || (pres.unclamped_hp_damage - 100.0).abs() > SHIELD_TOLERANCE
            || (pres.shield_before.fortified_health - fort_after_burst).abs() > SHIELD_TOLERANCE
            || (pres.shield_after.fortified_health - (fort_after_burst - 100.0)).abs()
                > SHIELD_TOLERANCE
        {
            run.mismatches.push(format!(
                "Slumbering Husk follow-up hit presentation mismatch: expected absorbed=100 hp=100 before={fort_after_burst} after={}, got {pres:?}",
                fort_after_burst - 100.0
            ));
        }
        // Now also cast Sanfeng B to stack kit fortified health on top of Slumbering Husk;
        // next hit must still absorb at most 50% total fortified!
        run.world
            .command(
                sf_id,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 2.0, y: 0.0 }),
                },
            )
            .unwrap();
        for _ in 0..10 {
            run.step();
        }
        let overlap_hit = run.world.apply_true_damage(sf_id, 200.0);
        run.apply_events(&overlap_hit);
        let overlap_pres = overlap_hit
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    target,
                    presentation: Some(p),
                    ..
                }) if *target == sf_id => Some(*p),
                _ => None,
            })
            .expect("overlapping Husk + Sanfeng fortified Damage event");
        if (overlap_pres.absorbed - 100.0).abs() > SHIELD_TOLERANCE
            || (overlap_pres.unclamped_hp_damage - 100.0).abs() > SHIELD_TOLERANCE
        {
            run.mismatches.push(format!(
                "overlapping Husk + Sanfeng fortified exceeded 50% cap: expected absorbed=100 hp=100, got {overlap_pres:?}"
            ));
        }
        drain_to_expiry(&mut run, 10 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (d) Healing Flask (ARAL pulsed + Blitz continuous): barrier grant, partial
    //     100% absorption, HP/Energy pulses, expiry to 0.
    // -------------------------------------------------------------------------
    for arena in [Arena::Aral, Arena::Blitz] {
        let mut world = arena.world();
        let subject_id = world.entities[SUBJECT].id;
        world
            .entities
            .set_position(SUBJECT, Position { x: 0.0, y: 0.0 });
        world.entities.set_max_hp(SUBJECT, 4000.);
        world.entities.set_hp(SUBJECT, 2000.);
        world.entities.set_max_energy(SUBJECT, 1500.);
        world.entities.set_energy(SUBJECT, 300.);
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            arena,
            SUBJECT,
            SUBJECT_HERO,
            format!("Shields::Flask({arena:?})"),
        );
        run.world
            .command(
                subject_id,
                Command::ActivateHealingFlask {
                    instance: STARTER_FLASK_INSTANCE,
                },
            )
            .unwrap();
        run.step();
        let bar_before = run.world.entities.shield_state(SUBJECT).barrier;
        assert!(
            bar_before > 50.0,
            "{arena:?} flask must grant barrier, got {bar_before}"
        );
        // Partial hit (40 dmg) must be 100% absorbed by barrier (0 HP lost).
        let hp_before = run.world.entities.hp(SUBJECT);
        let hit = run.world.apply_true_damage(subject_id, 40.0);
        run.apply_events(&hit);
        let bar_after = run.world.entities.shield_state(SUBJECT).barrier;
        assert!(
            (bar_before - bar_after - 40.0).abs() <= SHIELD_TOLERANCE
                && (run.world.entities.hp(SUBJECT) - hp_before).abs() <= BAR_TOLERANCE,
            "{arena:?} flask barrier must absorb 100% of 40 dmg: before={bar_before} after={bar_after} hp_before={hp_before} hp_after={}",
            run.world.entities.hp(SUBJECT)
        );
        // Follow-up hit breaking through the remaining barrier + 25 HP damage.
        let spill = run.world.apply_true_damage(subject_id, bar_after + 25.0);
        run.apply_events(&spill);
        assert!(
            run.coverage.barrier_absorbed >= bar_after - SHIELD_TOLERANCE,
            "{arena:?} flask barrier spill must report barrier_absorbed in DamagePresentation: {:?}",
            run.coverage
        );
        drain_to_expiry(&mut run, 10 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (e) Crucible + Reflex Block overlap: 100% barrier absorption spilling to HP,
    //     then expiry to 0.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::SovereignsRise.world();
        world.tick = SOVEREIGNS_5V5_PREP_TICKS;
        let subject_id = world.entities[SUBJECT].id;
        world.entities.set_gold(SUBJECT, STARTING_GOLD);
        let crucible = world.purchase(subject_id, BasicItem::Crucible).unwrap();
        let reflex2 = world.purchase(subject_id, BasicItem::ReflexBlock).unwrap();
        world.entities.set_level(SUBJECT, 12);
        world
            .entities
            .set_position(SUBJECT, Position { x: 0.0, y: 0.0 });
        world.entities.set_max_hp(SUBJECT, 4000.);
        world.entities.set_hp(SUBJECT, 3000.);
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            Arena::SovereignsRise,
            SUBJECT,
            SUBJECT_HERO,
            "Shields::CrucibleReflexOverlap".into(),
        );
        run.world
            .command(
                subject_id,
                Command::ActivateReflexBlock {
                    instance: reflex2.granted.instance,
                },
            )
            .unwrap();
        run.world
            .command(
                subject_id,
                Command::ActivateItem {
                    instance: crucible.granted.instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
        run.step();
        let total_bar = run.world.entities.shield_state(SUBJECT).barrier;
        assert!(
            total_bar > 500.0,
            "Lv12 Crucible + Reflex Block must grant barrier: {total_bar}"
        );
        // Break through barrier + spill 50 damage onto HP.
        let spill_hit = run.world.apply_true_damage(subject_id, total_bar + 50.0);
        run.apply_events(&spill_hit);
        assert!(
            (run.coverage.barrier_absorbed - total_bar).abs() <= SHIELD_TOLERANCE,
            "overlapping barriers must absorb 100% before HP: absorbed={} total_bar={total_bar}",
            run.coverage.barrier_absorbed
        );
        drain_to_expiry(&mut run, 10 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (f) Ardan Vanguard on ally: ally receives barrier, overlaps with ally's
    //     Reflex Block, absorbs hit 100% -> HP, expires to 0.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::HalcyonFold.world_with_heroes(&[(0, "Ardan"), (2, "Ringo")]);
        let ally_seat = 2;
        let ardan_id = world.entities[0].id;
        let ally_id = world.entities[ally_seat].id;
        world.entities.set_gold(ally_seat, STARTING_GOLD);
        let ally_reflex = world.purchase(ally_id, BasicItem::ReflexBlock).unwrap();
        world.entities.set_level(0, 12);
        world.entities.set_ability_ranks(0, [5, 5, 2]);
        world.entities.set_max_hp(0, 4000.);
        world.entities.set_hp(0, 4000.);
        world.entities.set_max_hp(ally_seat, 4000.);
        world.entities.set_hp(ally_seat, 2500.);
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world
            .entities
            .set_position(ally_seat, Position { x: 2.0, y: 0.0 });
        world.step();
        let mut run = LedgerRun::from_world(
            world,
            Arena::HalcyonFold,
            ally_seat,
            "Ringo",
            "Shields::ArdanVanguardAlly".into(),
        );
        run.world
            .command(
                ardan_id,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(ally_id),
                },
            )
            .unwrap();
        run.world
            .command(
                ally_id,
                Command::ActivateReflexBlock {
                    instance: ally_reflex.granted.instance,
                },
            )
            .unwrap();
        for _ in 0..8 {
            run.step();
            if run.world.entities.shield_state(ally_seat).barrier > 200.0 {
                break;
            }
        }
        let ally_bar = run.world.entities.shield_state(ally_seat).barrier;
        assert!(
            ally_bar > 200.0,
            "Ardan Vanguard + Reflex Block must grant overlapping barrier to ally: {ally_bar}"
        );
        // Break through Vanguard + Reflex barrier + spill 25 dmg onto HP so
        // HalcyonFold (which suppresses 0-HP-loss Damage events) also reports DamagePresentation.
        let hit = run.world.apply_true_damage(ally_id, ally_bar + 25.0);
        run.apply_events(&hit);
        assert!(
            (run.coverage.barrier_absorbed - ally_bar).abs() <= SHIELD_TOLERANCE,
            "Vanguard + Reflex Block must absorb 100% before HP: {:?}",
            run.coverage
        );
        drain_to_expiry(&mut run, 10 * TICK_HZ);
        run.compare();
        mismatches.extend(run.mismatches);
    }

    assert!(
        mismatches.is_empty(),
        "shield grant/overlap/absorption/decay/expiry drift:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn death_respawn_dead_level_up_and_alpha_reboot_stay_accounted() {
    let mut mismatches = Vec::new();

    // -------------------------------------------------------------------------
    // (a) Across ALL 4 arenas: mid-second hero death -> level-up while dead ->
    //     respawn refill -> post-respawn passive regen.
    // -------------------------------------------------------------------------
    for arena in Arena::ALL {
        let mut world = arena.world();
        let subject_id = world.entities[SUBJECT].id;
        let home = world.entities.position(SUBJECT);
        let enemy_seat = arena.enemy_seat(SUBJECT);
        let enemy_home = world.entities.position(enemy_seat);
        world.entities.set_position(
            SUBJECT,
            Position {
                x: (home.x + enemy_home.x) / 2.,
                y: (home.y + enemy_home.y) / 2.,
            },
        );
        // Set XP just shy of next level so passive income levels the hero up WHILE DEAD!
        let cur_lvl = world.entities.level(SUBJECT);
        let need = world
            .native_xp_required(cur_lvl)
            .expect("native XP threshold");
        world.entities.set_xp(SUBJECT, need - 0.5);
        let max_hp = world.entities.max_hp(SUBJECT);
        let max_en = world.entities.max_energy(SUBJECT);
        world.entities.set_hp(SUBJECT, max_hp * 0.4);
        world.entities.set_energy(SUBJECT, max_en * 0.25);
        // Start after passive income begins in every arena (tick = 45s).
        world.tick = 45 * TICK_HZ;
        let mut run = LedgerRun::from_world(
            world,
            arena,
            SUBJECT,
            SUBJECT_HERO,
            format!("{arena:?} DeathDeadLevelRespawn"),
        );

        // Step 12 ticks (mid-second!) to accumulate pending regen on Fold before dying.
        for _ in 0..12 {
            run.step();
        }
        let lethal = run.world.apply_true_damage(subject_id, max_hp * 10.0);
        run.apply_events(&lethal);
        assert_eq!(run.coverage.deaths, 1, "{arena:?}: hero must die");
        assert_eq!(run.world.entities.hp(SUBJECT), 0.0);

        // Advance until hero levels up while dead AND respawns!
        let respawn_tick = run.world.entities.respawn_tick(SUBJECT);
        assert!(respawn_tick > run.world.tick);
        let mut leveled_while_dead = false;
        while run.world.tick <= respawn_tick + 2 * TICK_HZ {
            let was_dead = run.world.entities.hp(SUBJECT) <= 0.0;
            let lvl_before = run.world.entities.level(SUBJECT);
            run.step();
            if was_dead && run.world.entities.level(SUBJECT) > lvl_before {
                leveled_while_dead = true;
                run.compare();
            }
        }
        assert!(
            leveled_while_dead,
            "{arena:?}: hero must level up while dead before respawn"
        );
        assert_eq!(run.coverage.respawns, 1, "{arena:?}: hero must respawn");
        assert!(
            (run.world.entities.hp(SUBJECT) - run.world.entities.max_hp(SUBJECT)).abs() < 1.0,
            "{arena:?}: respawn must refill HP to new post-level max_hp"
        );
        assert!(
            (run.world.entities.energy(SUBJECT) - run.world.entities.max_energy(SUBJECT)).abs()
                < 1.0,
            "{arena:?}: respawn must refill Energy to new post-level max_energy"
        );
        run.compare();
        mismatches.extend(run.mismatches);
    }

    // -------------------------------------------------------------------------
    // (b) Alpha RebootStarted -> RebootRecovered (mid-second entry + non-lethal
    //     hit during reboot + post-reboot regen + post-reboot lethal hit -> Death)
    //     AND lethal hit DURING reboot -> Death -> Respawn across all 4 arenas.
    // -------------------------------------------------------------------------
    for arena in Arena::ALL {
        for destroy_during_reboot in [false, true] {
            let mut world = arena.world_with_heroes(&[(SUBJECT, "Alpha")]);
            let alpha_id = world.entities[SUBJECT].id;
            let home = world.entities.position(SUBJECT);
            let enemy_seat = arena.enemy_seat(SUBJECT);
            let enemy_home = world.entities.position(enemy_seat);
            world.entities.set_position(
                SUBJECT,
                Position {
                    x: (home.x + enemy_home.x) / 2.,
                    y: (home.y + enemy_home.y) / 2.,
                },
            );
            let max_hp = world.entities.max_hp(SUBJECT);
            let max_en = world.entities.max_energy(SUBJECT);
            world.entities.set_hp(SUBJECT, max_hp * 0.3);
            world.entities.set_energy(SUBJECT, max_en * 0.4);
            // Start after passive income begins so Alpha can also level up mid-reboot on the survival branch.
            let cur_lvl = world.entities.level(SUBJECT);
            if !destroy_during_reboot && cur_lvl < 12 {
                let need = world
                    .native_xp_required(cur_lvl)
                    .expect("native XP threshold");
                world.entities.set_xp(SUBJECT, need - 0.5);
                world.tick = 45 * TICK_HZ;
            } else {
                world.tick = TICK_HZ;
            }
            let mut run = LedgerRun::from_world(
                world,
                arena,
                SUBJECT,
                "Alpha",
                format!("{arena:?} AlphaReboot(destroy={destroy_during_reboot})"),
            );

            // Step 12 ticks mid-second, between two passive regen pulses.
            for _ in 0..12 {
                run.step();
            }
            let lvl_before_reboot = run.world.entities.level(SUBJECT);
            // Lethal hit triggers RebootStarted (NOT Death!).
            let trigger = run.world.apply_true_damage(alpha_id, max_hp * 5.0);
            run.apply_events(&trigger);
            assert_eq!(run.coverage.reboots_started, 1);
            assert_eq!(run.coverage.deaths, 0);
            run.compare();

            // Mid-reboot non-lethal hit reduces reboot HP pool cleanly.
            for _ in 0..10 {
                run.step();
            }
            let chip = run.world.apply_true_damage(alpha_id, 150.0);
            run.apply_events(&chip);
            run.compare();

            if destroy_during_reboot {
                // Lethal hit DURING reboot must kill Alpha (Death, no recovery).
                let finish = run.world.apply_true_damage(alpha_id, 20_000.0);
                run.apply_events(&finish);
                assert_eq!(run.coverage.deaths, 1);
                assert_eq!(run.coverage.reboots_recovered, 0);
                let respawn_tick = run.world.entities.respawn_tick(SUBJECT);
                while run.world.tick <= respawn_tick + TICK_HZ {
                    run.step();
                }
                assert_eq!(run.coverage.respawns, 1);
            } else {
                // Survive 3.5s reboot -> levels up mid-reboot & recovers at 40% of NEW max HP!
                for _ in 0..4 * TICK_HZ {
                    run.step();
                }
                assert!(
                    run.world.entities.level(SUBJECT) > lvl_before_reboot,
                    "{arena:?}: Alpha should level up during 3.5s reboot"
                );
                assert_eq!(run.coverage.reboots_recovered, 1);
                assert_eq!(run.coverage.deaths, 0);
                run.compare();

                // Step 3 more seconds after recovery to verify ZERO stale pending regen drift!
                for _ in 0..3 * TICK_HZ {
                    run.step();
                }
                run.compare();

                // Post-reboot lethal hit while recharging -> real Death (NOT second reboot)!
                let kill = run.world.apply_true_damage(alpha_id, max_hp * 5.0);
                run.apply_events(&kill);
                assert_eq!(run.coverage.reboots_started, 1);
                assert_eq!(run.coverage.deaths, 1);
                run.compare();
            }
            mismatches.extend(run.mismatches);
        }
    }

    assert!(
        mismatches.is_empty(),
        "death / respawn / dead level-up / Alpha reboot drift:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn turret_camp_minion_bounties_and_ambient_gold_stay_accounted() {
    let mut mismatches = Vec::new();

    for arena in Arena::ALL {
        let mut world = arena.world();
        let killer_seat = SUBJECT;
        let ally_seat = arena.ally_seat(SUBJECT);
        let killer_id = world.entities[killer_seat].id;
        let ally_id = world.entities[ally_seat].id;

        // Track BOTH the last-hitting hero AND the nearby ally receiving ambient/shared gold & XP!
        // Start right before native wave / camp spawn so real arena minions & camps appear.
        world.tick = match arena {
            Arena::Aral => ARAL_PREP_TICKS - 1,
            Arena::SovereignsRise => CAMP_SPAWN_TICK - 1,
            Arena::Blitz => BLITZ_PREP_TICKS.max(50 * TICK_HZ),
            Arena::HalcyonFold => 50 * TICK_HZ,
        };
        world.step();
        if arena == Arena::Aral {
            world.step();
        }

        let mut killer = ShadowHero::observe(&world, arena, killer_seat, SUBJECT_HERO);
        let mut ally = ShadowHero::observe(&world, arena, ally_seat, SUBJECT_HERO);
        let mut killer_cov = Coverage::default();
        let mut ally_cov = Coverage::default();
        let label = format!("{arena:?} Bounties");

        let step_both = |world: &mut World,
                         killer: &mut ShadowHero,
                         ally: &mut ShadowHero,
                         killer_cov: &mut Coverage,
                         ally_cov: &mut Coverage,
                         mismatches: &mut Vec<String>| {
            let events = world.step();
            if let Err(err) = world.verify_shield_states_synced() {
                mismatches.push(format!("{label} tick {}: {err}", world.tick));
            }
            for ev in &events {
                killer.apply(
                    world,
                    ev,
                    &format!("{label}[killer]"),
                    killer_cov,
                    mismatches,
                );
                ally.apply(world, ev, &format!("{label}[ally]"), ally_cov, mismatches);
            }
            if world.tick.is_multiple_of(TICK_HZ) {
                killer.compare(world, &format!("{label}[killer]"), false, mismatches);
                ally.compare(world, &format!("{label}[ally]"), false, mismatches);
            }
            events
        };

        // Helper: position killer & ally next to a target entity and last-hit it via real Attack.
        let kill_target = |world: &mut World,
                           target_idx: usize,
                           killer: &mut ShadowHero,
                           ally: &mut ShadowHero,
                           killer_cov: &mut Coverage,
                           ally_cov: &mut Coverage,
                           mismatches: &mut Vec<String>| {
            let target_id = world.entities[target_idx].id;
            let pos = world.entities.position(target_idx);
            world.entities.set_position(
                killer_seat,
                Position {
                    x: pos.x + 1.2,
                    y: pos.y,
                },
            );
            world.entities.set_position(
                ally_seat,
                Position {
                    x: pos.x + 2.0,
                    y: pos.y,
                },
            );
            world.entities.set_hp(target_idx, 1.0);
            world.command(killer_id, Command::Attack(target_id)).unwrap_or_else(|e| {
                panic!(
                    "{label}: Attack target {target_id} (kind={:?}, team={}, hp={}) failed: {e}",
                    world.entities[target_idx].kind,
                    world.entities[target_idx].team,
                    world.entities.hp(target_idx)
                )
            });
            let mut died = false;
            for _ in 0..20 {
                let events = step_both(world, killer, ally, killer_cov, ally_cov, mismatches);
                if events.iter().any(|e| {
                    matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == target_id)
                }) {
                    died = true;
                    break;
                }
            }
            let _ = world.command(killer_id, Command::Stop);
            assert!(
                died,
                "{label}: target {target_id} should be killed by hero attack"
            );
        };

        // 1. Minion kill bounty gold/XP + ambient gold payouts (kill 2 enemy minions
        //    so half-coin ambient payouts carry cleanly across consecutive kills!).
        if !world
            .entities
            .iter()
            .any(|e| e.kind == Kind::Minion && e.team == 1)
        {
            let _ = world.practice_spawn_wave();
        }
        // In ARAL, keep other friendly seats away from the lane so our tracked ally
        // receives the ambient gold share deterministically.
        for seat in 0..arena.seats() {
            if seat != killer_seat && seat != ally_seat && arena.teams()[seat] == 0 {
                world
                    .entities
                    .set_position(seat, Position { x: -120.0, y: 0.0 });
            }
        }
        for _ in 0..2 {
            let Some(minion_idx) = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
            else {
                break;
            };
            kill_target(
                &mut world,
                minion_idx,
                &mut killer,
                &mut ally,
                &mut killer_cov,
                &mut ally_cov,
                &mut mismatches,
            );
        }

        // 2. Jungle camp kill bounty gold/XP (where camps exist: Fold, Blitz, Rise).
        if let Some(neutral_idx) = world.entities.iter().enumerate().find_map(|(idx, e)| {
            (e.kind == Kind::Neutral
                && e.team != 0
                && e.type_id != EntityTemplate::Ghostwing.as_raw()
                && world.entities.max_hp(idx) < 3500.0)
                .then_some(idx)
        }) {
            kill_target(
                &mut world,
                neutral_idx,
                &mut killer,
                &mut ally,
                &mut killer_cov,
                &mut ally_cov,
                &mut mismatches,
            );
        }

        // 3. Enemy outer turret kill bounty gold/XP (find an unprotected enemy turret).
        //    Spawn a friendly minion wave near the turret if backdoor/structure protection applies.
        let tower_idx = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Tower && e.team == 1)
            .min_by(|(a, _), (b, _)| {
                let da = world.entities.position(*a).x.abs();
                let db = world.entities.position(*b).x.abs();
                da.total_cmp(&db)
            })
            .map(|(i, _)| i);
        if let Some(t_idx) = tower_idx {
            let t_pos = world.entities.position(t_idx);
            if let Some(friendly_minion) = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 0)
            {
                world.entities.set_position(friendly_minion, t_pos);
            }
            kill_target(
                &mut world,
                t_idx,
                &mut killer,
                &mut ally,
                &mut killer_cov,
                &mut ally_cov,
                &mut mismatches,
            );
        }

        // Step 2 full seconds so any deferred periodic level-ups / treant orbs / 1 Hz regens settle.
        for _ in 0..2 * TICK_HZ {
            step_both(
                &mut world,
                &mut killer,
                &mut ally,
                &mut killer_cov,
                &mut ally_cov,
                &mut mismatches,
            );
        }
        killer.compare(&world, &format!("{label}[killer]"), false, &mut mismatches);
        ally.compare(&world, &format!("{label}[ally]"), false, &mut mismatches);

        assert!(
            killer_cov.gold_gained > 0 && killer_cov.xp_gained > 0.0,
            "{label}: killer must earn bounty gold & XP: {killer_cov:?}"
        );
        assert!(
            ally_cov.gold_gained > 0 || ally_cov.ambient_payouts > 0,
            "{label}: ally ({ally_id}) must receive ambient/team gold: {ally_cov:?}"
        );
        if matches!(arena, Arena::Aral | Arena::SovereignsRise) {
            assert!(
                ally_cov.ambient_payouts >= 1,
                "{label}: expected AmbientGold payout for ally ({ally_id}), got {ally_cov:?}"
            );
        }
    }

    assert!(
        mismatches.is_empty(),
        "turret / jungle camp / minion bounty & ambient gold drift:\n{}",
        mismatches.join("\n")
    );
}

/// A Fold client learns passive regeneration from one report a second, so the
/// authoritative bars must hold still in between instead of running ahead.
#[test]
fn halcyon_fold_passive_regen_moves_the_bars_only_when_it_is_published() {
    let mut world = Arena::HalcyonFold.world();
    let id = world.entities[SUBJECT].id;
    world
        .entities
        .set_position(SUBJECT, Position { x: 0., y: 0. });
    world.entities.set_max_hp(SUBJECT, DRAINED_MAX_HP);
    world.entities.set_hp(SUBJECT, DRAINED_HP);
    world.entities.set_energy(SUBJECT, 0.);
    let mut bars = (DRAINED_HP, 0.);
    let (mut hp_reports, mut energy_reports) = (Vec::new(), Vec::new());
    for _ in 0..3 * TICK_HZ {
        for event in world.step() {
            match event {
                Event::Progression(ProgressionEvent::HealthRegenerated { id: actor, delta })
                    if actor == id =>
                {
                    bars.0 += delta;
                    hp_reports.push(world.tick);
                }
                Event::Progression(ProgressionEvent::EnergyRestored {
                    id: actor, amount, ..
                }) if actor == id => {
                    bars.1 += amount;
                    energy_reports.push(world.tick);
                }
                _ => {}
            }
        }
        assert!((world.entities.hp(SUBJECT) - bars.0).abs() < BAR_TOLERANCE);
        assert!((world.entities.energy(SUBJECT) - bars.1).abs() < BAR_TOLERANCE);
    }
    let seconds = [TICK_HZ, 2 * TICK_HZ, 3 * TICK_HZ];
    assert_eq!(hp_reports, seconds);
    assert_eq!(energy_reports, seconds);
}

/// Map a hero ability profile to the unit/draft name recognized by `World::select_hero`.
fn select_name_for_profile(
    data: &GameData,
    profile: &halcyon_data::HeroAbilityProfile,
) -> Option<String> {
    if data.hero_names.iter().any(|h| h == profile.hero_id) && data.unit(profile.hero_id).is_some()
    {
        return Some(profile.hero_id.to_owned());
    }
    let tid = profile.type_id();
    data.hero_names
        .iter()
        .find(|name| data.type_id(name) == Some(tid) && data.unit(name).is_some())
        .cloned()
}

/// Tracks four interacting heroes (subject, ally, enemy, second enemy)
/// simultaneously through the zero-resync shadow delta client with per-tick
/// shield sync verification, exercising multi-target chains (Varya), bounces
/// (Vox/Magnus), tether sharing (Churnwalker), and ally/enemy heals & shields.
struct QuartetLedger {
    world: World,
    label: String,
    subject: ShadowHero,
    ally: ShadowHero,
    enemy: ShadowHero,
    enemy2: ShadowHero,
    subj_cov: Coverage,
    ally_cov: Coverage,
    enemy_cov: Coverage,
    enemy2_cov: Coverage,
    mismatches: Vec<String>,
    saw_combat_delta: bool,
}

impl QuartetLedger {
    fn step_n(&mut self, ticks: usize) {
        for _ in 0..ticks {
            let events = self.world.step();
            if let Err(err) = self.world.verify_shield_states_synced() {
                self.mismatches
                    .push(format!("{} tick {}: {err}", self.label, self.world.tick));
            }
            for ev in &events {
                if matches!(
                    ev,
                    Event::Combat(CombatEvent::Damage { .. } | CombatEvent::Heal { .. })
                ) {
                    self.saw_combat_delta = true;
                }
                self.subject.apply(
                    &self.world,
                    ev,
                    &format!("{}[subject]", self.label),
                    &mut self.subj_cov,
                    &mut self.mismatches,
                );
                self.ally.apply(
                    &self.world,
                    ev,
                    &format!("{}[ally]", self.label),
                    &mut self.ally_cov,
                    &mut self.mismatches,
                );
                self.enemy.apply(
                    &self.world,
                    ev,
                    &format!("{}[enemy]", self.label),
                    &mut self.enemy_cov,
                    &mut self.mismatches,
                );
                self.enemy2.apply(
                    &self.world,
                    ev,
                    &format!("{}[enemy2]", self.label),
                    &mut self.enemy2_cov,
                    &mut self.mismatches,
                );
            }
            if self.world.tick.is_multiple_of(TICK_HZ) {
                self.compare_all();
            }
            self.subject.sync_shield_delta(&self.world);
            self.ally.sync_shield_delta(&self.world);
            self.enemy.sync_shield_delta(&self.world);
            self.enemy2.sync_shield_delta(&self.world);
        }
    }

    fn compare_all(&mut self) {
        self.subject.compare(
            &self.world,
            &format!("{}[subject]", self.label),
            false,
            &mut self.mismatches,
        );
        self.ally.compare(
            &self.world,
            &format!("{}[ally]", self.label),
            false,
            &mut self.mismatches,
        );
        self.enemy.compare(
            &self.world,
            &format!("{}[enemy]", self.label),
            false,
            &mut self.mismatches,
        );
        self.enemy2.compare(
            &self.world,
            &format!("{}[enemy2]", self.label),
            false,
            &mut self.mismatches,
        );
    }

    fn try_cast_slot(
        &mut self,
        template: EntityTemplate,
        slot: AbilitySlot,
        total_casts_accepted: &mut usize,
        total_recasts_accepted: &mut usize,
        uncast_slots: &mut Vec<String>,
    ) {
        let subject_seat = self.subject.seat;
        let ally_seat = self.ally.seat;
        let enemy_seat = self.enemy.seat;
        let enemy2_seat = self.enemy2.seat;
        let subject_id = self.subject.actor_id;
        let ally_id = self.ally.actor_id;
        let enemy_id = self.enemy.actor_id;

        // Wait up to 3.5s for prior windups, dashes, stamina/focus regen, or
        // damage-lockout windows (e.g., Phinn A, Varya A, Lance/Idris stamina, Kestrel B).
        let mut cast_ok = false;
        for attempt in 0..14 {
            let spos = self.world.entities.position(subject_seat);
            let epos = self.world.entities.position(enemy_seat);
            let enemy_dist = (spos.x - epos.x).hypot(spos.y - epos.y);
            if !(0.5..=4.0).contains(&enemy_dist) {
                self.world.entities.set_position(
                    enemy_seat,
                    Position {
                        x: spos.x + 2.5,
                        y: spos.y,
                    },
                );
            }
            let e2pos = self.world.entities.position(enemy2_seat);
            if (spos.x - e2pos.x).hypot(spos.y - e2pos.y) > 4.5 {
                self.world.entities.set_position(
                    enemy2_seat,
                    Position {
                        x: spos.x + 2.5,
                        y: spos.y - 1.2,
                    },
                );
            }
            let apos = self.world.entities.position(ally_seat);
            if (spos.x - apos.x).hypot(spos.y - apos.y) > 4.0 {
                self.world.entities.set_position(
                    ally_seat,
                    Position {
                        x: spos.x + 1.5,
                        y: spos.y + 0.5,
                    },
                );
            }
            let epos = self.world.entities.position(enemy_seat);
            let ally_first = matches!(
                (template, slot),
                (EntityTemplate::Adagio, AbilitySlot::A | AbilitySlot::B)
                    | (EntityTemplate::Ardan, AbilitySlot::A)
                    | (EntityTemplate::Grace, AbilitySlot::C)
                    | (EntityTemplate::Lorelai, AbilitySlot::C)
                    | (EntityTemplate::Viola, AbilitySlot::A)
            );
            let candidates = if ally_first {
                [
                    CastTarget::Entity(ally_id),
                    CastTarget::SelfCast,
                    CastTarget::Entity(enemy_id),
                    CastTarget::Point(epos),
                ]
            } else {
                [
                    CastTarget::Entity(enemy_id),
                    CastTarget::Entity(ally_id),
                    CastTarget::Point(epos),
                    CastTarget::SelfCast,
                ]
            };
            for target in candidates {
                if self
                    .world
                    .command(subject_id, Command::Cast { slot, target })
                    .is_ok()
                {
                    cast_ok = true;
                    *total_casts_accepted += 1;
                    break;
                }
            }
            if cast_ok || attempt == 13 {
                break;
            }
            self.step_n(5);
        }
        if !cast_ok {
            uncast_slots.push(format!("{}::{slot:?}", self.label));
            return;
        }
        self.step_n(12);
        // Follow-up recasts / multi-stage casts (e.g. Amael A2, Inara C2, Ozo A2/A3,
        // Varya B2, Lyra A2, Rona C2 cancel, Baptiste, Anka, Kestrel charges, etc.).
        for _ in 0..2 {
            let epos2 = self.world.entities.position(enemy_seat);
            let mut recast_ok = false;
            for target in [
                CastTarget::Entity(enemy_id),
                CastTarget::Entity(ally_id),
                CastTarget::Point(epos2),
                CastTarget::SelfCast,
            ] {
                if self
                    .world
                    .command(subject_id, Command::Cast { slot, target })
                    .is_ok()
                {
                    recast_ok = true;
                    *total_recasts_accepted += 1;
                    break;
                }
            }
            if !recast_ok {
                break;
            }
            self.step_n(10);
        }
    }
}

/// Exercise ALL 61 heroes (57 playable + 4 prototype/special kits) through the
/// zero-resync 9-channel shadow delta client across basic attacks, enemy hits,
/// A/B/C casts, multi-stage recasts, form swaps, passive perks, secondary
/// resources (stamina/focus/rage/vengeance), shields, heals, drains, self-damage,
/// and passive regeneration across all 4 arenas.
#[test]
fn all_61_heroes_kits_and_passives_stay_accounted_in_shadow_ledger() {
    let data = GameData::builtin();
    let profiles = all_hero_ability_profiles();
    assert_eq!(
        profiles.len(),
        61,
        "expected all 61 hero profiles, got {}",
        profiles.len()
    );

    let mut mismatches = Vec::new();
    let mut total_casts_accepted = 0usize;
    let mut total_recasts_accepted = 0usize;
    let mut heroes_with_damage_or_heal = 0usize;
    let mut uncast_slots: Vec<String> = Vec::new();

    for arena in Arena::ALL {
        for profile in profiles {
            let hero_id = profile.hero_id;
            let selected = select_name_for_profile(data, profile);
            if profile.is_playable {
                assert!(
                    selected.is_some(),
                    "playable hero {hero_id} (tid={}) must resolve to a GameData hero_name",
                    profile.type_id()
                );
            }
            let unit_name = selected.as_deref().unwrap_or(SUBJECT_HERO);
            let subject_seat = SUBJECT;
            let ally_seat = arena.ally_seat(subject_seat);
            let enemy_seat = arena.enemy_seat(subject_seat);
            let enemy2_seat = arena.second_enemy_seat(subject_seat);

            let mut world = arena.world_with_heroes(&[
                (subject_seat, unit_name),
                (ally_seat, "Ringo"),
                (enemy_seat, "Ringo"),
                (enemy2_seat, "Ringo"),
            ]);
            if !profile.is_playable {
                world.entities[subject_seat].type_id = profile.type_id();
            }

            let subject_id = world.entities[subject_seat].id;
            let ally_id = world.entities[ally_seat].id;
            let enemy_id = world.entities[enemy_seat].id;

            // Give items before shadow observation so CP/WP scaling (and Idris paths),
            // shields, heals, drains and self-damage are substantial and non-zero.
            world.entities.set_gold(subject_seat, STARTING_GOLD);
            let _ = world.purchase(subject_id, BasicItem::Sorrowblade);
            let _ = world.purchase(subject_id, BasicItem::Shatterglass);
            let _ = world.purchase(subject_id, BasicItem::HalcyonChargers);

            // Set all 4 active heroes to Lv 12 with maxed A/B/C ranks and ample pools,
            // partially wounded/drained so heals, energy restores, drains, and regen
            // genuinely move the bars instead of clamping silently at 100%.
            for (seat, pos) in [
                (subject_seat, Position { x: 0.0, y: 0.0 }),
                (ally_seat, Position { x: 1.5, y: 0.5 }),
                (enemy_seat, Position { x: 2.5, y: 0.0 }),
                (enemy2_seat, Position { x: 2.5, y: -1.2 }),
            ] {
                world.entities.set_level(seat, 12);
                world.entities.set_ability_ranks(seat, [5, 5, 3]);
                let max_hp = world.entities.max_hp(seat).max(4000.0);
                let max_en = world.entities.max_energy(seat);
                world.entities.set_max_hp(seat, max_hp);
                world.entities.set_hp(seat, max_hp * 0.65);
                if max_en > 1.0 {
                    let target_max_en = max_en.max(1500.0);
                    world.entities.set_max_energy(seat, target_max_en);
                    world.entities.set_energy(seat, target_max_en * 0.75);
                }
                world.entities.set_position(seat, pos);
            }
            for seat in 0..arena.seats() {
                if seat != subject_seat
                    && seat != ally_seat
                    && seat != enemy_seat
                    && seat != enemy2_seat
                {
                    world.entities[seat].bot = false;
                }
            }
            // Start cleanly on a whole-second boundary after Blitz prep (so abilities are unlocked)
            // and before lane wave collisions in Rise/Fold/ARAL.
            world.tick = match arena {
                Arena::Blitz => BLITZ_PREP_TICKS.div_ceil(TICK_HZ) * TICK_HZ,
                _ => TICK_HZ,
            };
            world.step();

            let subject = ShadowHero::observe(&world, arena, subject_seat, unit_name);
            let ally = ShadowHero::observe(&world, arena, ally_seat, "Ringo");
            let enemy = ShadowHero::observe(&world, arena, enemy_seat, "Ringo");
            let enemy2 = ShadowHero::observe(&world, arena, enemy2_seat, "Ringo");
            let mut trio = QuartetLedger {
                world,
                label: format!("{arena:?}::{hero_id}"),
                subject,
                ally,
                enemy,
                enemy2,
                subj_cov: Coverage::default(),
                ally_cov: Coverage::default(),
                enemy_cov: Coverage::default(),
                enemy2_cov: Coverage::default(),
                mismatches: Vec::new(),
                saw_combat_delta: false,
            };

            // Phase 1: Subject basic attacks enemy (triggers on-hit perks, rage/focus/energy
            // gain, Lyra light+heavy shots, Caine ammo/reload, Skye target lock, etc.).
            let _ = trio.world.command(subject_id, Command::Attack(enemy_id));
            trio.step_n(30);
            let _ = trio.world.command(subject_id, Command::Stop);

            // Phase 2: Enemy hits subject (triggers on-damage defensive perks like Tony
            // barrier, Ardan Julia's Gift heal, Rona bloodrage, Amael, Grumpjaw, etc.).
            let _ = trio.world.command(enemy_id, Command::Attack(subject_id));
            trio.step_n(20);
            let _ = trio.world.command(enemy_id, Command::Stop);

            // Phase 3: Cast A, B, C (and for Malene, alt-form A & B after C form swap!).
            for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                if profile.template == EntityTemplate::Rona && slot == AbilitySlot::C {
                    let spos = trio.world.entities.position(subject_seat);
                    trio.world.entities.set_position(
                        enemy_seat,
                        Position {
                            x: spos.x + 1.5,
                            y: spos.y,
                        },
                    );
                    let _ = trio.world.command(subject_id, Command::Attack(enemy_id));
                    for _ in 0..16 {
                        if trio
                            .world
                            .actor_secondary_resource(subject_id)
                            .is_some_and(|(cur, _)| cur >= 50.0)
                        {
                            break;
                        }
                        trio.step_n(10);
                    }
                    let _ = trio.world.command(subject_id, Command::Stop);
                }
                if profile.template == EntityTemplate::Idris && slot == AbilitySlot::B {
                    trio.step_n(50);
                }
                trio.try_cast_slot(
                    profile.template,
                    slot,
                    &mut total_casts_accepted,
                    &mut total_recasts_accepted,
                    &mut uncast_slots,
                );
            }
            if profile.alt.is_some() {
                // Wait for shared Light/Shadow A & B cooldowns to expire after C form swap.
                trio.step_n(11 * TICK_HZ as usize);
                for slot in [AbilitySlot::A, AbilitySlot::B] {
                    trio.try_cast_slot(
                        profile.template,
                        slot,
                        &mut total_casts_accepted,
                        &mut total_recasts_accepted,
                        &mut uncast_slots,
                    );
                }
            }

            // Phase 4: Enemy attacks subject & ally while active barriers/fortified/counters
            // are up, exercising live shield absorption and reflect/counter interactions!
            let _ = trio.world.command(enemy_id, Command::Attack(subject_id));
            trio.step_n(20);
            let _ = trio.world.command(enemy_id, Command::Attack(ally_id));
            trio.step_n(15);
            let _ = trio.world.command(enemy_id, Command::Stop);

            // Phase 5: Settle delayed detonations, DoTs, channels, shield expiries, and
            // multiple 1 Hz passive regen/secondary-resource pulses.
            trio.step_n(6 * TICK_HZ as usize);
            while !trio.world.tick.is_multiple_of(TICK_HZ) {
                trio.step_n(1);
            }
            trio.compare_all();

            if trio.saw_combat_delta {
                heroes_with_damage_or_heal += 1;
            }
            mismatches.extend(trio.mismatches);
        }
    }

    assert!(
        uncast_slots.is_empty(),
        "every 61x4 hero ability slot (+ Malene alt form) must execute, uncast ({}): {}",
        uncast_slots.len(),
        uncast_slots.join(", ")
    );
    assert!(
        total_casts_accepted == 740,
        "expected all 740 hero ability casts across 61x4 runs (+ Malene alt A/B), got {total_casts_accepted} (recasts={total_recasts_accepted})"
    );
    assert!(
        heroes_with_damage_or_heal == 244,
        "every 61x4 hero run should produce real combat/heal deltas, got {heroes_with_damage_or_heal}/244"
    );
    assert!(
        mismatches.is_empty(),
        "silent state drift detected across all-61-hero ledger ({} violations):\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

/// Regression ledger for:
/// 1. Secondary-resource heroes (`Idris`, `Lance`, `Miho`, `Ardan`, `Blackfeather`,
///    `Hero016`/Rona, `Alpha`) carrying energy items (`HalcyonChargers`) across passive
///    regen, `HalcyonPotion`, `HealingFlask`, mid-second level-up, and death/respawn
///    in all 4 arenas.
/// 2. ARAL Adagio `Verse of Judgement` (`C`) upfront energy debit on `CastStarted`
///    (both full channel completion and early cancel).
#[test]
fn secondary_resource_energy_items_and_aral_verse_stay_accounted() {
    let mut mismatches = Vec::new();
    const SECONDARY_HEROES: [&str; 7] = [
        "Idris",
        "Lance",
        "Miho",
        "Ardan",
        "Blackfeather",
        "Hero016",
        "Alpha",
    ];

    for arena in Arena::ALL {
        for hero in SECONDARY_HEROES {
            let mut world = arena.world_with_heroes(&[(SUBJECT, hero)]);
            let subject_id = world.entities[SUBJECT].id;
            world.entities.set_gold(SUBJECT, STARTING_GOLD);
            let _ = world
                .purchase(subject_id, BasicItem::HalcyonChargers)
                .unwrap();
            let potion = world
                .purchase(subject_id, BasicItem::HalcyonPotion)
                .unwrap()
                .granted;
            let home = world.entities.position(SUBJECT);
            let enemy = arena.enemy_seat(SUBJECT);
            let enemy_home = world.entities.position(enemy);
            world.entities.set_position(
                SUBJECT,
                Position {
                    x: (home.x + enemy_home.x) / 2.0,
                    y: (home.y + enemy_home.y) / 2.0,
                },
            );
            let max_hp = world.entities.max_hp(SUBJECT);
            let max_en = world.entities.max_energy(SUBJECT);
            assert!(
                max_en >= 250.0,
                "{arena:?}::{hero} with HalcyonChargers must have >=250 max_energy, got {max_en}"
            );
            world.entities.set_hp(SUBJECT, max_hp * 0.5);
            world.entities.set_energy(SUBJECT, max_en * 0.25);
            let cur_lvl = world.entities.level(SUBJECT);
            if let Some(need) = world.native_xp_required(cur_lvl) {
                world.entities.set_xp(SUBJECT, need - 0.5);
            }
            world.tick = match arena {
                Arena::Blitz => BLITZ_PREP_TICKS.max(45 * TICK_HZ),
                _ => 45 * TICK_HZ,
            };
            world.step();

            let mut run = LedgerRun::from_world(
                world,
                arena,
                SUBJECT,
                hero,
                format!("{arena:?}::{hero}::SecondaryEnergyItems"),
            );
            run.world
                .command(
                    subject_id,
                    Command::ActivateItem {
                        instance: potion.instance,
                        target: ItemTarget::SelfCast,
                    },
                )
                .unwrap();
            if matches!(arena, Arena::Aral | Arena::Blitz) {
                run.world
                    .command(
                        subject_id,
                        Command::ActivateHealingFlask {
                            instance: STARTER_FLASK_INSTANCE,
                        },
                    )
                    .unwrap();
            }
            // Advance 4s (exercises potion burst+HoT, flask energy, 1 Hz passive regen, and level-up).
            for _ in 0..4 * TICK_HZ {
                run.step();
            }
            // Mid-second lethal damage -> death -> respawn (or Alpha reboot -> death -> respawn).
            for _ in 0..7 {
                run.step();
            }
            let lethal = run.world.apply_true_damage(subject_id, max_hp * 10.0);
            run.apply_events(&lethal);
            if run.shadow.rebooting {
                let finish = run.world.apply_true_damage(subject_id, 20_000.0);
                run.apply_events(&finish);
            }
            let respawn_tick = run.world.entities.respawn_tick(SUBJECT);
            while run.world.tick <= respawn_tick + TICK_HZ {
                run.step();
            }
            run.compare();
            assert!(
                run.coverage.energy_gained > 10.0,
                "{arena:?}::{hero} with HalcyonChargers must publish EnergyRestored/FlaskPulse: {:?}",
                run.coverage
            );
            mismatches.extend(run.mismatches);
        }
    }

    // ARAL Adagio Verse of Judgement (C): both completed channel and cancelled channel.
    for cancel_early in [false, true] {
        let mut world = Arena::Aral.world_with_heroes(&[(0, "Adagio"), (1, "Ringo")]);
        let adagio_id = world.entities[0].id;
        world.entities.set_level(0, 12);
        world.entities.set_ability_ranks(0, [5, 5, 3]);
        world.entities.set_max_hp(0, 4000.0);
        world.entities.set_hp(0, 3500.0);
        world.entities.set_max_energy(0, 1500.0);
        world.entities.set_energy(0, 1000.0);
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world.entities.set_position(1, Position { x: 2.0, y: 0.0 });
        world.tick = TICK_HZ;
        world.step();

        let mut run = LedgerRun::from_world(
            world,
            Arena::Aral,
            0,
            "Adagio",
            format!("Aral::AdagioVerse(cancel={cancel_early})"),
        );
        run.world
            .command(
                adagio_id,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let mut saw_verse_debit = false;
        for step_idx in 0..3 * TICK_HZ {
            if cancel_early && step_idx == 10 {
                let _ = run.world.command(adagio_id, Command::Stop);
            }
            let events = run.step();
            for ev in &events {
                if matches!(
                    ev,
                    Event::Combat(CombatEvent::CastStarted {
                        source,
                        slot: AbilitySlot::C,
                        energy_spent: Some(cost),
                        ..
                    }) if *source == adagio_id && (*cost - 240.0).abs() < 0.01
                ) {
                    saw_verse_debit = true;
                }
            }
        }
        run.compare();
        assert!(
            saw_verse_debit,
            "ARAL Adagio Verse (cancel={cancel_early}) must publish CastStarted.energy_spent=Some(240.0)"
        );
        mismatches.extend(run.mismatches);
    }

    assert!(
        mismatches.is_empty(),
        "secondary-resource energy item / ARAL Verse drift:\n{}",
        mismatches.join("\n")
    );
}

// ============================================================================
// Non-hero zero-resync ledger (turrets, armories, crystals, minions, neutrals,
// treants, Kraken, Ghostwing, Blackclaw) across all 4 arenas.
// ============================================================================

/// Armory out-of-combat full heal delay (`ecs/rules.rs::REGENERATE`).
const ARMORY_REGENERATE_TICKS: u64 = 180 * TICK_HZ;
/// Armory rebuild delay after destruction (`ecs/rules.rs::REBUILD`).
const ARMORY_REBUILD_TICKS: u64 = 270 * TICK_HZ;
/// Solo Rise backdoor barrier cadence (`maps/sovereigns_5v5/backdoor.rs`).
const SOLO_BACKDOOR_PERIOD: u64 = TICK_HZ / 2;
/// First ARAL turret level-up tick (`maps/aral/turrets.rs`: 240.1s).
const ARAL_FIRST_TURRET_LEVEL_TICK: u64 = 240 * TICK_HZ + TICK_HZ / 10;

#[derive(Clone, Copy, Debug)]
struct ShadowNonHero {
    kind: Kind,
    type_id: u16,
    hp: f32,
    max_hp: f32,
    alive: bool,
    barrier: f32,
    fortified_health: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct NonHeroCoverage {
    minions_spawned: u32,
    neutrals_spawned: u32,
    armory_rebuilds: u32,
    damage_events: u32,
    heals: u32,
    hp_healed: f32,
    barrier_absorbed: f32,
    backdoor_barrier_observed: bool,
    minions_killed: u32,
    neutrals_killed: u32,
    towers_killed: u32,
    armories_killed: u32,
    crystals_killed: u32,
}

struct NonHeroLedger {
    world: World,
    label: String,
    solo_rise_backdoor: bool,
    actors: BTreeMap<u32, ShadowNonHero>,
    coverage: NonHeroCoverage,
    mismatches: Vec<String>,
}

impl NonHeroLedger {
    fn observe(world: World, label: impl Into<String>, solo_rise_backdoor: bool) -> Self {
        let mut actors = BTreeMap::new();
        for (idx, entity) in world.entities.iter().enumerate() {
            if entity.kind == Kind::Hero {
                continue;
            }
            let vitals = world.entities.vitals(idx);
            let shields = world.entities.shield_state(idx);
            actors.insert(
                entity.id,
                ShadowNonHero {
                    kind: entity.kind,
                    type_id: entity.type_id,
                    hp: vitals.hp,
                    max_hp: vitals.max_hp,
                    alive: vitals.hp > 0.0,
                    barrier: shields.barrier,
                    fortified_health: shields.fortified_health,
                },
            );
        }
        Self {
            world,
            label: label.into(),
            solo_rise_backdoor,
            actors,
            coverage: NonHeroCoverage::default(),
            mismatches: Vec::new(),
        }
    }

    fn apply_events(&mut self, events: &[Event]) {
        let tick = self.world.tick;
        if let Err(err) = self.world.verify_shield_states_synced() {
            self.mismatches
                .push(format!("{} tick {tick}: {err}", self.label));
        }
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Spawn { id }) => {
                    let Some(idx) = self.world.entities.gameplay_index(id) else {
                        continue;
                    };
                    let entity = &self.world.entities[idx];
                    if entity.kind == Kind::Hero {
                        continue;
                    }
                    let vitals = self.world.entities.vitals(idx);
                    let shields = self.world.entities.shield_state(idx);
                    if let Some(existing) = self.actors.get_mut(&id) {
                        if existing.kind == Kind::Armory && !existing.alive {
                            existing.hp = existing.max_hp;
                            existing.alive = true;
                            existing.barrier = 0.0;
                            existing.fortified_health = 0.0;
                            self.coverage.armory_rebuilds += 1;
                        } else {
                            self.mismatches.push(format!(
                                "{} tick {tick}: unexpected duplicate Spawn for {:?} actor {id}",
                                self.label, existing.kind
                            ));
                        }
                    } else {
                        match entity.kind {
                            Kind::Minion => self.coverage.minions_spawned += 1,
                            Kind::Neutral => self.coverage.neutrals_spawned += 1,
                            _ => {}
                        }
                        self.actors.insert(
                            id,
                            ShadowNonHero {
                                kind: entity.kind,
                                type_id: entity.type_id,
                                hp: vitals.hp,
                                max_hp: vitals.max_hp,
                                alive: vitals.hp > 0.0,
                                barrier: shields.barrier,
                                fortified_health: shields.fortified_health,
                            },
                        );
                    }
                }
                Event::Combat(CombatEvent::Damage {
                    target,
                    amount,
                    hp,
                    presentation,
                    ..
                }) => {
                    let Some(shadow) = self.actors.get_mut(&target) else {
                        continue;
                    };
                    self.coverage.damage_events += 1;
                    if let Some(pres) = presentation {
                        let barrier_spent =
                            (pres.shield_before.barrier - pres.shield_after.barrier).max(0.0);
                        let fort_spent = (pres.shield_before.fortified_health
                            - pres.shield_after.fortified_health)
                            .max(0.0);
                        if (pres.absorbed - (barrier_spent + fort_spent)).abs() > SHIELD_TOLERANCE {
                            self.mismatches.push(format!(
                                "{} tick {tick}: {:?}({target}) Damage absorbed {} != barrier_spent({barrier_spent}) + fort_spent({fort_spent})",
                                self.label, shadow.kind, pres.absorbed
                            ));
                        }
                        if pres.shield_before.barrier > 0.0
                            && (pres.unclamped_hp_damage > SHIELD_TOLERANCE
                                || fort_spent > SHIELD_TOLERANCE)
                            && pres.shield_after.barrier > SHIELD_TOLERANCE
                        {
                            self.mismatches.push(format!(
                                "{} tick {tick}: {:?}({target}) Barrier left {} unspent while hp_dmg={} fort_spent={fort_spent}",
                                self.label,
                                shadow.kind,
                                pres.shield_after.barrier,
                                pres.unclamped_hp_damage
                            ));
                        }
                        let post_barrier = pres.unclamped_hp_damage + fort_spent;
                        if fort_spent > post_barrier * 0.5 + SHIELD_TOLERANCE {
                            self.mismatches.push(format!(
                                "{} tick {tick}: {:?}({target}) Fortified absorbed {fort_spent} > 50% of {post_barrier}",
                                self.label, shadow.kind
                            ));
                        }
                        let expected_hp = (shadow.hp - pres.unclamped_hp_damage).max(0.0);
                        if (hp - expected_hp).abs() > BAR_TOLERANCE {
                            self.mismatches.push(format!(
                                "{} tick {tick}: {:?}({target}) Damage hp={hp} (amount={amount}) != expected {expected_hp} (shadow_hp={}, unclamped={})",
                                self.label, shadow.kind, shadow.hp, pres.unclamped_hp_damage
                            ));
                        }
                        shadow.hp = expected_hp;
                        shadow.barrier = pres.shield_after.barrier;
                        shadow.fortified_health = pres.shield_after.fortified_health;
                        self.coverage.barrier_absorbed += barrier_spent;
                    } else {
                        let expected_hp = (shadow.hp - amount).max(0.0);
                        if (hp - expected_hp).abs() > BAR_TOLERANCE {
                            self.mismatches.push(format!(
                                "{} tick {tick}: {:?}({target}) unpresented Damage hp={hp} != expected {expected_hp}",
                                self.label, shadow.kind
                            ));
                        }
                        shadow.hp = hp;
                    }
                }
                Event::Combat(CombatEvent::Heal { target, amount, .. }) => {
                    if let Some(shadow) = self.actors.get_mut(&target)
                        && shadow.alive
                    {
                        shadow.hp = (shadow.hp + amount).clamp(0.0, shadow.max_hp);
                        self.coverage.heals += 1;
                        self.coverage.hp_healed += amount;
                    }
                }
                Event::Progression(ProgressionEvent::HealthRegenerated { id, delta }) => {
                    if let Some(shadow) = self.actors.get_mut(&id)
                        && shadow.alive
                    {
                        shadow.hp = (shadow.hp + delta).clamp(0.0, shadow.max_hp);
                        self.coverage.heals += 1;
                        self.coverage.hp_healed += delta;
                    }
                }
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                    if let Some(shadow) = self.actors.get_mut(&id) {
                        shadow.hp = 0.0;
                        shadow.alive = false;
                        shadow.barrier = 0.0;
                        shadow.fortified_health = 0.0;
                        match shadow.kind {
                            Kind::Minion => self.coverage.minions_killed += 1,
                            Kind::Neutral => self.coverage.neutrals_killed += 1,
                            Kind::Tower => self.coverage.towers_killed += 1,
                            Kind::Armory => self.coverage.armories_killed += 1,
                            Kind::Crystal => self.coverage.crystals_killed += 1,
                            Kind::Hero => {}
                        }
                    }
                }
                Event::Lifecycle(LifecycleEvent::Respawn { id, .. }) => {
                    if let Some(shadow) = self.actors.get_mut(&id) {
                        shadow.hp = shadow.max_hp;
                        shadow.alive = true;
                        shadow.barrier = 0.0;
                        shadow.fortified_health = 0.0;
                    }
                }
                _ => {}
            }
        }
    }

    fn verify_all(&mut self) {
        let tick = self.world.tick;
        for idx in 0..self.world.entities.len() {
            let entity = &self.world.entities[idx];
            if entity.kind == Kind::Hero {
                continue;
            }
            let id = entity.id;
            let kind = entity.kind;
            let vitals = self.world.entities.vitals(idx);
            let shields = self.world.entities.shield_state(idx);
            let Some(shadow) = self.actors.get_mut(&id) else {
                self.mismatches.push(format!(
                    "{} tick {tick}: unannounced non-hero spawn {kind:?}({id}, tid={})",
                    self.label, entity.type_id
                ));
                continue;
            };
            if (vitals.hp - shadow.hp).abs() > BAR_TOLERANCE {
                self.mismatches.push(format!(
                    "{} tick {tick}: {kind:?}({id}, tid={}) hp {} != shadow {}",
                    self.label, shadow.type_id, vitals.hp, shadow.hp
                ));
                shadow.hp = vitals.hp;
            }
            if (vitals.max_hp - shadow.max_hp).abs() > BAR_TOLERANCE {
                self.mismatches.push(format!(
                    "{} tick {tick}: {kind:?}({id}, tid={}) max_hp {} != shadow {}",
                    self.label, shadow.type_id, vitals.max_hp, shadow.max_hp
                ));
                shadow.max_hp = vitals.max_hp;
            }
            let actual_alive = vitals.hp > 0.0;
            if actual_alive != shadow.alive {
                self.mismatches.push(format!(
                    "{} tick {tick}: {kind:?}({id}) alive={actual_alive} != shadow {}",
                    self.label, shadow.alive
                ));
                shadow.alive = actual_alive;
            }
            let is_backdoor_structure =
                self.solo_rise_backdoor && matches!(kind, Kind::Tower | Kind::Armory);
            if is_backdoor_structure && actual_alive {
                if shields.barrier > 0.0 {
                    self.coverage.backdoor_barrier_observed = true;
                }
                // Backdoor barrier pulses happen on SOLO_BACKDOOR_PERIOD (0.5s), or drops on
                // fully-absorbed hits (Landed::Silent -> ActorShieldState diff). Verify no
                // spurious barrier growth off the 0.5s cadence.
                if shields.barrier > shadow.barrier + SHIELD_TOLERANCE
                    && !tick.is_multiple_of(SOLO_BACKDOOR_PERIOD)
                {
                    self.mismatches.push(format!(
                        "{} tick {tick}: {kind:?}({id}) barrier grew off-cadence {} -> {}",
                        self.label, shadow.barrier, shields.barrier
                    ));
                }
                shadow.barrier = shields.barrier;
            } else if (shields.barrier - shadow.barrier).abs() > SHIELD_TOLERANCE {
                self.mismatches.push(format!(
                    "{} tick {tick}: {kind:?}({id}) barrier {} != shadow {}",
                    self.label, shields.barrier, shadow.barrier
                ));
                shadow.barrier = shields.barrier;
            }
            if (shields.fortified_health - shadow.fortified_health).abs() > SHIELD_TOLERANCE {
                self.mismatches.push(format!(
                    "{} tick {tick}: {kind:?}({id}) fortified {} != shadow {}",
                    self.label, shields.fortified_health, shadow.fortified_health
                ));
                shadow.fortified_health = shields.fortified_health;
            }
        }
    }

    fn step(&mut self) -> Vec<Event> {
        let events = self.world.step();
        self.apply_events(&events);
        self.verify_all();
        events
    }

    fn apply_direct_damage(&mut self, target_id: u32, damage: f32) -> Vec<Event> {
        let events = self.world.apply_true_damage(target_id, damage);
        self.apply_events(&events);
        self.verify_all();
        events
    }
}

/// Destroy every living tower (and optionally armory) for `team` in front-to-back order
/// through real damage events so downstream structures / the Vain Crystal lose protection.
fn clear_team_structures(ledger: &mut NonHeroLedger, team: u8, include_armory: bool) {
    for _ in 0..32 {
        let targets: Vec<u32> = ledger
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|&(idx, e)| {
                e.team == team
                    && (e.kind == Kind::Tower || (include_armory && e.kind == Kind::Armory))
                    && ledger.world.entities.hp(idx) > 0.0
            })
            .map(|(_, e)| e.id)
            .collect();
        if targets.is_empty() {
            break;
        }
        let mut progressed = false;
        for id in targets {
            let before = ledger
                .world
                .entities
                .gameplay_index(id)
                .map_or(0.0, |i| ledger.world.entities.hp(i));
            if before <= 0.0 {
                continue;
            }
            let _ = ledger.apply_direct_damage(id, 50_000.0);
            let after = ledger
                .world
                .entities
                .gameplay_index(id)
                .map_or(0.0, |i| ledger.world.entities.hp(i));
            if after < before {
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
}

/// Zero-resync Pillar #4 guardrail for non-hero actors (turrets, armories,
/// Vain Crystals, lane minions, jungle monsters/treants, Kraken, Ghostwing,
/// and Blackclaw) across all 4 arenas: Halcyon Fold, ARAL, Blitz, and
/// 5v5 Sovereign's Rise (including Solo Rise backdoor protection barriers).
#[test]
fn non_hero_actors_stay_accounted_across_all_four_arenas() {
    let mut mismatches = Vec::new();

    // -------------------------------------------------------------------------
    // 1. 3v3 Halcyon Fold: lane minions, jungle treants/bears (damage, leash
    //    regen, death, respawn), Jungle Kraken -> Captured Kraken -> respawn,
    //    turrets, and Vain Crystal.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::HalcyonFold.world();
        let hero_id = world.entities[SUBJECT].id;
        world.tick = FOLD_MINION_WAVE_START - 1;
        let mut ledger = NonHeroLedger::observe(world, "NonHero::HalcyonFold", false);

        // Spawn first lane wave and jungle camps via natural schedule.
        while ledger.world.tick <= FOLD_CAMP_FIRST_SPAWN_TICK + 2 {
            ledger.step();
        }
        assert!(
            ledger.coverage.minions_spawned >= 2,
            "Fold must spawn lane minions: {:?}",
            ledger.coverage
        );
        assert!(
            ledger.coverage.neutrals_spawned >= 2,
            "Fold must spawn jungle camps: {:?}",
            ledger.coverage
        );

        // Damage & kill an enemy lane minion.
        let minion_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team == 1)
            .expect("Fold enemy lane minion")
            .id;
        ledger.apply_direct_damage(minion_id, 50.0);
        ledger.apply_direct_damage(minion_id, 10_000.0);

        // Partial-damage a Fold jungle treant, wait >= 3s out of combat for leash
        // PassiveRegen heal, then kill it and jump to its camp respawn tick.
        let treant_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::HfTreant.as_raw())
            .expect("Fold jungle treant")
            .id;
        let treant_idx = ledger.world.entities.gameplay_index(treant_id).unwrap();
        let treant_max_hp = ledger.world.entities.max_hp(treant_idx);
        ledger.apply_direct_damage(treant_id, treant_max_hp * 0.4);
        let heals_before = ledger.coverage.heals;
        for _ in 0..4 * TICK_HZ {
            ledger.step();
        }
        assert!(
            ledger.coverage.heals > heals_before,
            "Fold jungle treant must publish Heal(PassiveRegen) out of combat"
        );
        // Clear all members of the treant's camp so the camp respawns on schedule.
        let neutrals_before_respawn = ledger.coverage.neutrals_spawned;
        let camp_neutrals: Vec<u32> = ledger
            .world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Neutral)
            .map(|e| e.id)
            .collect();
        for nid in camp_neutrals {
            ledger.apply_direct_damage(nid, 50_000.0);
        }
        ledger.world.tick += FOLD_CAMP_RESPAWN_TICKS;
        ledger.step();
        assert!(
            ledger.coverage.neutrals_spawned > neutrals_before_respawn,
            "Fold jungle camps must respawn with LifecycleEvent::Spawn"
        );

        // Kraken lifecycle: spawn Jungle Kraken at 15:00 -> partial damage + leash regen ->
        // hero captures Kraken -> Captured Kraken spawns -> damage & kill Captured Kraken ->
        // Jungle Kraken respawns after KRAKEN_RESPAWN_TICKS!
        ledger.world.tick = KRAKEN_SPAWN_TICK - 1;
        ledger.step();
        let kraken_id = ledger
            .world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Neutral && e.type_id == EntityTemplate::HfKrakenJungle.as_raw()
            })
            .expect("Fold Jungle Kraken spawned at 15:00")
            .id;
        ledger.apply_direct_damage(kraken_id, 1500.0);
        let kraken_heals_before = ledger.coverage.heals;
        for _ in 0..4 * TICK_HZ {
            ledger.step();
        }
        assert!(
            ledger.coverage.heals > kraken_heals_before,
            "Fold Jungle Kraken must publish Heal(PassiveRegen) when unengaged"
        );
        // Hero last-hits Jungle Kraken to capture it (equip weapon power & Lv12 so the
        // attack easily out-damages Kraken's OOC regen before Kraken aggros back).
        ledger.world.entities.set_level(SUBJECT, 12);
        ledger.world.entities.set_gold(SUBJECT, STARTING_GOLD);
        let _ = ledger.world.purchase(hero_id, BasicItem::Sorrowblade);
        let _ = ledger.world.purchase(hero_id, BasicItem::Sorrowblade);
        let k_idx = ledger.world.entities.gameplay_index(kraken_id).unwrap();
        let k_pos = ledger.world.entities.position(k_idx);
        ledger.world.entities.set_position(
            SUBJECT,
            Position {
                x: k_pos.x + 1.5,
                y: k_pos.y,
            },
        );
        let k_hp = ledger.world.entities.hp(k_idx);
        ledger.apply_direct_damage(kraken_id, (k_hp - 1.0).max(0.0));
        ledger
            .world
            .command(hero_id, Command::Attack(kraken_id))
            .unwrap();
        let mut captured_id = None;
        for _ in 0..40 {
            let events = ledger.step();
            for ev in &events {
                if let Event::Objective(ObjectiveEvent::ObjectiveCaptured { actor, .. }) = *ev {
                    captured_id = Some(actor);
                }
            }
            if captured_id.is_some() {
                break;
            }
        }
        let _ = ledger.world.command(hero_id, Command::Stop);
        let cap_id = captured_id.expect("Fold Jungle Kraken must spawn Captured Kraken");
        ledger.apply_direct_damage(cap_id, 500.0);
        ledger.apply_direct_damage(cap_id, 100_000.0);
        ledger.world.tick += KRAKEN_RESPAWN_TICKS;
        ledger.step();
        assert!(
            ledger.world.entities.iter().any(|e| {
                e.kind == Kind::Neutral
                    && e.type_id == EntityTemplate::HfKrakenJungle.as_raw()
                    && e.id != kraken_id
            }),
            "Fold Jungle Kraken must respawn after Captured Kraken dies"
        );

        // Turrets & Vain Crystal destruction.
        clear_team_structures(&mut ledger, 1, false);
        assert!(
            ledger.coverage.towers_killed >= 5,
            "Fold must destroy enemy lane & vain turrets: {:?}",
            ledger.coverage
        );
        let crystal_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal && e.team == 1)
            .expect("Fold enemy Vain Crystal")
            .id;
        ledger.apply_direct_damage(crystal_id, 500.0);
        ledger.apply_direct_damage(crystal_id, 50_000.0);
        assert_eq!(ledger.coverage.crystals_killed, 1);
        mismatches.extend(ledger.mismatches);
    }

    // -------------------------------------------------------------------------
    // 2. 3v3 ARAL: lane minions, turrets (including 240.1s level-up schedule
    //    and turret-fall explosion blast on nearby minions), and Vain Crystal.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::Aral.world();
        world.tick = ARAL_PREP_TICKS - 1;
        let mut ledger = NonHeroLedger::observe(world, "NonHero::Aral", false);

        // Spawn opening ARAL wave.
        for _ in 0..5 {
            ledger.step();
        }
        assert!(
            ledger.coverage.minions_spawned >= 2,
            "ARAL must spawn lane minions: {:?}",
            ledger.coverage
        );

        // Step across the first ARAL turret level schedule (240.1s): turret HP/MaxHP
        // must stay accounted with zero silent vitals drift.
        ledger.world.tick = ARAL_FIRST_TURRET_LEVEL_TICK - 1;
        ledger.step();
        ledger.step();

        // Destroy outer turret with a nearby opposing minion to also cover turret blast damage.
        let outer_tower_id = ledger
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|&(_, e)| e.kind == Kind::Tower && e.team == 1)
            .min_by(|&(a, _), &(b, _)| {
                ledger
                    .world
                    .entities
                    .position(a)
                    .x
                    .abs()
                    .total_cmp(&ledger.world.entities.position(b).x.abs())
            })
            .expect("ARAL outer enemy turret")
            .1
            .id;
        let t_idx = ledger
            .world
            .entities
            .gameplay_index(outer_tower_id)
            .unwrap();
        let t_pos = ledger.world.entities.position(t_idx);
        if let Some(m_idx) = ledger
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 0)
        {
            ledger.world.entities.set_position(m_idx, t_pos);
        }
        ledger.apply_direct_damage(outer_tower_id, 300.0);
        ledger.apply_direct_damage(outer_tower_id, 50_000.0);
        // Advance 2.5s so ARAL turret delayed explosion fires and hits nearby minions.
        for _ in 0..(25 * TICK_HZ / 10) {
            ledger.step();
        }

        // Destroy remaining enemy turrets and shatter the Vain Crystal.
        clear_team_structures(&mut ledger, 1, false);
        assert!(
            ledger.coverage.towers_killed >= 5,
            "ARAL must destroy all 5 enemy turrets: {:?}",
            ledger.coverage
        );
        let crystal_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal && e.team == 1)
            .expect("ARAL enemy Vain Crystal")
            .id;
        ledger.apply_direct_damage(crystal_id, 400.0);
        ledger.apply_direct_damage(crystal_id, 50_000.0);
        assert_eq!(ledger.coverage.crystals_killed, 1);
        mismatches.extend(ledger.mismatches);
    }

    // -------------------------------------------------------------------------
    // 3. 3v3 Blitz: lane minions, jungle camps/sentries/gold miner (spawn,
    //    damage, leash regen, death, respawn), turrets, and Vain Crystal.
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::Blitz.world();
        world.tick = BLITZ_WAVE_START - 1;
        let mut ledger = NonHeroLedger::observe(world, "NonHero::Blitz", false);

        // Spawn Blitz wave, then jump to Blitz camp start (25s) so camps spawn cleanly.
        for _ in 0..5 {
            ledger.step();
        }
        ledger.world.tick = BLITZ_CAMP_START - 1;
        ledger.step();
        ledger.step();
        assert!(
            ledger.coverage.minions_spawned >= 2,
            "Blitz must spawn lane minions: {:?}",
            ledger.coverage
        );
        assert!(
            ledger.coverage.neutrals_spawned >= 2,
            "Blitz must spawn jungle camps/sentries: {:?}",
            ledger.coverage
        );

        // Damage & kill an enemy lane minion.
        let minion_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team == 1)
            .expect("Blitz enemy lane minion")
            .id;
        ledger.apply_direct_damage(minion_id, 50.0);
        ledger.apply_direct_damage(minion_id, 10_000.0);

        // Partial-damage a Blitz neutral camp, verify OOC leash regen, kill it, then respawn!
        let neutral_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral)
            .expect("Blitz neutral camp")
            .id;
        let n_idx = ledger.world.entities.gameplay_index(neutral_id).unwrap();
        let n_max = ledger.world.entities.max_hp(n_idx);
        ledger.apply_direct_damage(neutral_id, n_max * 0.4);
        let heals_before = ledger.coverage.heals;
        for _ in 0..4 * TICK_HZ {
            ledger.step();
        }
        assert!(
            ledger.coverage.heals > heals_before,
            "Blitz neutral camp must publish Heal(PassiveRegen) out of combat"
        );
        let neutrals_before_respawn = ledger.coverage.neutrals_spawned;
        let all_neutrals: Vec<u32> = ledger
            .world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Neutral)
            .map(|e| e.id)
            .collect();
        for nid in all_neutrals {
            ledger.apply_direct_damage(nid, 50_000.0);
        }
        ledger.world.tick += BLITZ_OBJECTIVE_RESPAWN_TICKS;
        ledger.step();
        assert!(
            ledger.coverage.neutrals_spawned > neutrals_before_respawn,
            "Blitz camps/sentries must respawn via LifecycleEvent::Spawn"
        );

        // Turrets & Vain Crystal.
        clear_team_structures(&mut ledger, 1, false);
        assert!(
            ledger.coverage.towers_killed >= 2,
            "Blitz must destroy enemy turrets: {:?}",
            ledger.coverage
        );
        let crystal_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal && e.team == 1)
            .expect("Blitz enemy Vain Crystal")
            .id;
        ledger.apply_direct_damage(crystal_id, 400.0);
        ledger.apply_direct_damage(crystal_id, 50_000.0);
        assert_eq!(ledger.coverage.crystals_killed, 1);
        mismatches.extend(ledger.mismatches);
    }

    // -------------------------------------------------------------------------
    // 4. 5v5 Sovereign's Rise (Solo Rise with backdoor barriers):
    //    - Lane minions (spawn, damage, death)
    //    - Outer turret backdoor barrier buildup (0 -> 1500), full absorb,
    //      barrier spill-through DamagePresentation, minion contest drop to 0,
    //      3s post-contest return, and turret death clearing barrier to 0
    //    - Jungle Treants / Camps (spawn, partial damage, leash reset full-heal,
    //      death, respawn)
    //    - Ghostwing (spawn at 9:00, damage + leash regen, death, respawn)
    //    - Blackclaw (uncaptured spawn at 15:00 -> damage + capture -> 15s
    //      descent -> Captured Blackclaw spawn & BlackclawUnleashed -> damage ->
    //      death -> uncaptured Blackclaw respawn)
    //    - Armory (VainNode): backdoor barrier, OOC PassiveRegen after
    //      ARMORY_REGENERATE_TICKS, destruction, rebuild after ARMORY_REBUILD_TICKS
    //    - Vain Crystal destruction
    // -------------------------------------------------------------------------
    {
        let mut world = Arena::SovereignsRise.world();
        world.configure_solo_rise_owner(SUBJECT);
        let hero_id = world.entities[SUBJECT].id;
        let mut ledger = NonHeroLedger::observe(world, "NonHero::SovereignsRise", true);

        // Advance through opening 10s so Solo Rise backdoor barriers build on turrets & armories.
        for _ in 0..10 * TICK_HZ {
            ledger.step();
        }
        assert!(
            ledger.coverage.backdoor_barrier_observed,
            "Solo Rise towers/armories must build backdoor barriers"
        );

        // Exercise turret backdoor barrier: 100% absorbed hit, spill-through hit,
        // minion contest clearing barrier to 0, and 3s post-contest return.
        let outer_tower_id = ledger
            .world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Tower
                    && e.team == 1
                    && e.type_id == EntityTemplate::OuterTurret5v5.as_raw()
            })
            .expect("5v5 enemy outer turret")
            .id;
        let ot_idx = ledger
            .world
            .entities
            .gameplay_index(outer_tower_id)
            .unwrap();
        let bar0 = ledger.world.entities.shield_state(ot_idx).barrier;
        assert!(
            bar0 >= 900.0,
            "expected outer turret backdoor barrier >= 900, got {bar0}"
        );
        // Fully absorbed hit (0 HP loss), then spill-through hit breaking barrier + 100 HP.
        ledger.apply_direct_damage(outer_tower_id, 200.0);
        let bar1 = ledger.world.entities.shield_state(ot_idx).barrier;
        assert!((bar0 - bar1 - 200.0).abs() <= SHIELD_TOLERANCE);
        ledger.apply_direct_damage(outer_tower_id, bar1 + 100.0);
        assert!(
            ledger.coverage.barrier_absorbed >= bar1 - SHIELD_TOLERANCE,
            "5v5 turret barrier spill-through must report barrier_absorbed: {:?}",
            ledger.coverage
        );
        // Let barrier pulse back once, then contest with a friendly lane minion so barrier drops to 0.
        for _ in 0..SOLO_BACKDOOR_PERIOD {
            ledger.step();
        }
        assert!(ledger.world.entities.shield_state(ot_idx).barrier > 0.0);
        let _ = ledger.world.practice_spawn_wave();
        // Enroll newly spawned practice wave minions before stepping.
        for (idx, e) in ledger.world.entities.iter().enumerate() {
            if e.kind == Kind::Minion && !ledger.actors.contains_key(&e.id) {
                let v = ledger.world.entities.vitals(idx);
                let s = ledger.world.entities.shield_state(idx);
                ledger.actors.insert(
                    e.id,
                    ShadowNonHero {
                        kind: e.kind,
                        type_id: e.type_id,
                        hp: v.hp,
                        max_hp: v.max_hp,
                        alive: v.hp > 0.0,
                        barrier: s.barrier,
                        fortified_health: s.fortified_health,
                    },
                );
            }
        }
        let ot_pos = ledger.world.entities.position(ot_idx);
        let friendly_minion_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Minion && e.team == 0)
            .expect("5v5 friendly lane minion")
            .id;
        let fm_idx = ledger
            .world
            .entities
            .gameplay_index(friendly_minion_id)
            .unwrap();
        ledger.world.entities.set_position(fm_idx, ot_pos);
        for _ in 0..SOLO_BACKDOOR_PERIOD {
            ledger.step();
        }
        assert_eq!(
            ledger.world.entities.shield_state(ot_idx).barrier,
            0.0,
            "5v5 lane minion in turret range must clear backdoor barrier"
        );
        // Kill the contesting minion, verify barrier returns after 3s (6 * PERIOD).
        ledger.apply_direct_damage(friendly_minion_id, 10_000.0);
        for _ in 0..4 * TICK_HZ {
            ledger.step();
        }
        assert!(
            ledger.world.entities.shield_state(ot_idx).barrier > 0.0,
            "5v5 turret backdoor barrier must return after contesting minion dies"
        );
        // Kill the shielded turret and verify death clears its backdoor barrier to 0.
        ledger.apply_direct_damage(outer_tower_id, 50_000.0);
        assert_eq!(ledger.world.entities.shield_state(ot_idx).barrier, 0.0);

        // Spawn 5v5 jungle camps / treants at CAMP_SPAWN_TICK.
        ledger.world.tick = CAMP_SPAWN_TICK - 1;
        ledger.step();
        assert!(
            ledger.coverage.neutrals_spawned >= 12,
            "5v5 must spawn all jungle camps/treants: {:?}",
            ledger.coverage
        );
        // Partial-damage a 5v5 Crystal Treant (single-unit buff camp), drag it past leash radius
        // to trigger reset full-heal, then kill it and land on its exact respawn tick.
        let treant_id = ledger
            .world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Neutral && e.type_id == EntityTemplate::CrystalTreant.as_raw()
            })
            .expect("5v5 Crystal Treant")
            .id;
        let tr_idx = ledger.world.entities.gameplay_index(treant_id).unwrap();
        let tr_home = ledger.world.entities.position(tr_idx);
        let tr_max = ledger.world.entities.max_hp(tr_idx);
        ledger.apply_direct_damage(treant_id, tr_max * 0.5);
        ledger.world.entities.set_position(
            tr_idx,
            Position {
                x: tr_home.x + 12.0,
                y: tr_home.y,
            },
        );
        let heals_before = ledger.coverage.heals;
        for _ in 0..8 * TICK_HZ {
            ledger.step();
            let pos = ledger.world.entities.position(tr_idx);
            if ledger.coverage.heals > heals_before
                && (pos.x - tr_home.x).hypot(pos.y - tr_home.y) <= 0.4
            {
                break;
            }
        }
        assert!(
            ledger.coverage.heals > heals_before,
            "5v5 leashed treant must publish Heal(PassiveRegen) during reset"
        );
        let neutrals_before_camp_respawn = ledger.coverage.neutrals_spawned;
        ledger.apply_direct_damage(treant_id, 50_000.0);
        assert_eq!(ledger.world.entities.hp(tr_idx), 0.0);
        ledger.world.tick += BUFF_CAMP_RESPAWN_TICKS - 1;
        ledger.step();
        assert!(
            ledger.coverage.neutrals_spawned > neutrals_before_camp_respawn,
            "5v5 cleared treant camp must respawn via LifecycleEvent::Spawn"
        );

        // Also clear a normal HealingAndSmallBear camp (both units) and verify normal camp respawn.
        let gold_treant_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::GoldTreant.as_raw())
            .expect("5v5 Gold Treant")
            .id;
        let neutrals_before_gold_respawn = ledger.coverage.neutrals_spawned;
        ledger.apply_direct_damage(gold_treant_id, 50_000.0);
        ledger.world.tick += NORMAL_CAMP_RESPAWN_TICKS - 1;
        ledger.step();
        assert!(
            ledger.coverage.neutrals_spawned > neutrals_before_gold_respawn,
            "5v5 cleared Gold Treant camp must respawn via LifecycleEvent::Spawn"
        );

        // Ghostwing lifecycle: spawn at 9:00 -> partial damage + leash reset heal -> kill -> respawn.
        ledger.world.tick = GHOSTWING_SPAWN_TICK - 1;
        ledger.step();
        let gw_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Neutral && e.type_id == EntityTemplate::Ghostwing.as_raw())
            .expect("5v5 Ghostwing spawned at 9:00")
            .id;
        let gw_idx = ledger.world.entities.gameplay_index(gw_id).unwrap();
        let gw_home = ledger.world.entities.position(gw_idx);
        ledger.apply_direct_damage(gw_id, 1000.0);
        ledger.world.entities.set_position(
            gw_idx,
            Position {
                x: gw_home.x + 14.0,
                y: gw_home.y,
            },
        );
        let gw_heals_before = ledger.coverage.heals;
        for _ in 0..8 * TICK_HZ {
            ledger.step();
            let pos = ledger.world.entities.position(gw_idx);
            if ledger.coverage.heals > gw_heals_before
                && (pos.x - gw_home.x).hypot(pos.y - gw_home.y) <= 0.4
            {
                break;
            }
        }
        assert!(
            ledger.coverage.heals > gw_heals_before,
            "5v5 Ghostwing leash reset must publish Heal(PassiveRegen)"
        );
        ledger.apply_direct_damage(gw_id, 100_000.0);
        assert_eq!(
            ledger.world.entities.hp(gw_idx),
            0.0,
            "5v5 Ghostwing must die after finishing leash reset"
        );
        ledger.world.tick += BOSS_RESPAWN_TICKS - 1;
        ledger.step();
        assert!(
            ledger.world.entities.iter().any(|e| {
                e.kind == Kind::Neutral
                    && e.type_id == EntityTemplate::Ghostwing.as_raw()
                    && e.id != gw_id
            }),
            "5v5 Ghostwing must respawn via LifecycleEvent::Spawn"
        );

        // Blackclaw lifecycle: uncaptured spawns at 15:00 -> hero captures it ->
        // 15s descent -> Captured Blackclaw spawns (BlackclawUnleashed) -> damage ->
        // death -> uncaptured Blackclaw respawns!
        ledger.world.tick = BLACKCLAW_SPAWN_TICK - 1;
        ledger.step();
        let bc_id = ledger
            .world
            .entities
            .iter()
            .find(|e| {
                e.kind == Kind::Neutral && e.type_id == EntityTemplate::BlackclawUncaptured.as_raw()
            })
            .expect("5v5 uncaptured Blackclaw spawned at 15:00")
            .id;
        let bc_idx = ledger.world.entities.gameplay_index(bc_id).unwrap();
        let bc_pos = ledger.world.entities.position(bc_idx);
        ledger.world.entities.set_level(SUBJECT, 12);
        ledger.world.entities.set_max_hp(SUBJECT, 5000.0);
        ledger.world.entities.set_hp(SUBJECT, 5000.0);
        ledger.world.entities.set_position(
            SUBJECT,
            Position {
                x: bc_pos.x + 1.5,
                y: bc_pos.y,
            },
        );
        // Engage Blackclaw with hero first so Blackclaw aggros the hero (not src=0)
        // and does not leash-reset when chipped down to last-hit range.
        ledger
            .world
            .command(hero_id, Command::Attack(bc_id))
            .unwrap();
        for _ in 0..10 {
            ledger.step();
            if ledger.world.entities.order(bc_idx) == Command::Attack(hero_id) {
                break;
            }
        }
        let bc_hp = ledger.world.entities.hp(bc_idx);
        ledger.apply_direct_damage(bc_id, (bc_hp - 1.0).max(0.0));
        let mut bc_died = false;
        for _ in 0..60 {
            let events = ledger.step();
            if events.iter().any(
                |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == bc_id),
            ) {
                bc_died = true;
                break;
            }
        }
        let _ = ledger.world.command(hero_id, Command::Stop);
        assert!(
            bc_died,
            "hero must capture uncaptured Blackclaw: bc_hp={} hero_hp={} hero_order={:?} hero_pos={:?} bc_pos={:?}",
            ledger.world.entities.hp(bc_idx),
            ledger.world.entities.hp(SUBJECT),
            ledger.world.entities.order(SUBJECT),
            ledger.world.entities.position(SUBJECT),
            ledger.world.entities.position(bc_idx),
        );
        // Advance 15s descent so Captured Blackclaw spawns down mid lane.
        ledger.world.tick += BLACKCLAW_DESCENT_TICKS - 1;
        let descent_events = ledger.step();
        let cap_bc_id = descent_events
            .iter()
            .find_map(|e| match *e {
                Event::Objective(ObjectiveEvent::BlackclawUnleashed { id, .. }) => Some(id),
                _ => None,
            })
            .expect("Captured Blackclaw must emit BlackclawUnleashed + LifecycleEvent::Spawn");
        ledger.apply_direct_damage(cap_bc_id, 600.0);
        ledger.apply_direct_damage(cap_bc_id, 100_000.0);
        ledger.world.tick += BOSS_RESPAWN_TICKS - 1;
        ledger.step();
        assert!(
            ledger.world.entities.iter().any(|e| {
                e.kind == Kind::Neutral
                    && e.type_id == EntityTemplate::BlackclawUncaptured.as_raw()
                    && e.id != bc_id
            }),
            "5v5 uncaptured Blackclaw must respawn after Captured Blackclaw dies"
        );

        // Clear enemy towers so enemy Armories become targetable, then exercise:
        // (1) Armory damage -> OOC PassiveRegen full heal after ARMORY_REGENERATE_TICKS
        // (2) Armory destruction -> rebuild via LifecycleEvent::Spawn after ARMORY_REBUILD_TICKS
        // (3) Vain Crystal destruction
        clear_team_structures(&mut ledger, 1, false);
        let armory_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Armory && e.team == 1)
            .expect("5v5 enemy Armory")
            .id;
        let arm_idx = ledger.world.entities.gameplay_index(armory_id).unwrap();
        let arm_bar = ledger.world.entities.shield_state(arm_idx).barrier;
        ledger.apply_direct_damage(armory_id, arm_bar + 400.0);
        assert!(ledger.world.entities.hp(arm_idx) < ledger.world.entities.max_hp(arm_idx));
        let arm_heals_before = ledger.coverage.heals;
        ledger.world.tick += ARMORY_REGENERATE_TICKS;
        ledger.step();
        assert!(
            ledger.coverage.heals > arm_heals_before,
            "5v5 damaged Armory must publish Heal(PassiveRegen) after REGENERATE ticks"
        );
        assert!(
            (ledger.world.entities.hp(arm_idx) - ledger.world.entities.max_hp(arm_idx)).abs()
                < BAR_TOLERANCE
        );
        // Now destroy the Armory and verify rebuild via LifecycleEvent::Spawn!
        ledger.apply_direct_damage(armory_id, 50_000.0);
        assert_eq!(ledger.coverage.armories_killed, 1);
        assert_eq!(ledger.world.entities.shield_state(arm_idx).barrier, 0.0);
        ledger.world.tick += ARMORY_REBUILD_TICKS;
        ledger.step();
        assert_eq!(
            ledger.coverage.armory_rebuilds, 1,
            "5v5 destroyed Armory must rebuild via LifecycleEvent::Spawn"
        );
        assert!(
            (ledger.world.entities.hp(arm_idx) - ledger.world.entities.max_hp(arm_idx)).abs()
                < BAR_TOLERANCE
        );

        // Have team-0 hero last-hit the rebuilt Armory so `armories_destroyed` increments
        // and removes structure protection from the enemy 5v5 Vain Crystal!
        let arm_pos = ledger.world.entities.position(arm_idx);
        let arm_bar2 = ledger.world.entities.shield_state(arm_idx).barrier;
        let arm_hp2 = ledger.world.entities.hp(arm_idx);
        ledger.apply_direct_damage(armory_id, arm_bar2 + (arm_hp2 - 1.0).max(0.0));
        ledger.world.entities.set_position(
            SUBJECT,
            Position {
                x: arm_pos.x + 1.5,
                y: arm_pos.y,
            },
        );
        ledger
            .world
            .command(hero_id, Command::Attack(armory_id))
            .unwrap();
        for _ in 0..30 {
            ledger.step();
            if ledger.world.entities.hp(arm_idx) <= 0.0 {
                break;
            }
        }
        let _ = ledger.world.command(hero_id, Command::Stop);
        assert_eq!(ledger.world.entities.hp(arm_idx), 0.0);
        let crystal_id = ledger
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Crystal && e.team == 1)
            .expect("5v5 enemy Vain Crystal")
            .id;
        ledger.apply_direct_damage(crystal_id, 500.0);
        ledger.apply_direct_damage(crystal_id, 50_000.0);
        assert_eq!(ledger.coverage.crystals_killed, 1);

        assert!(
            ledger.coverage.damage_events >= 15
                && ledger.coverage.minions_killed >= 1
                && ledger.coverage.neutrals_killed >= 3
                && ledger.coverage.towers_killed >= 9,
            "5v5 non-hero ledger must exercise all actor classes: {:?}",
            ledger.coverage
        );
        mismatches.extend(ledger.mismatches);
    }

    assert!(
        mismatches.is_empty(),
        "non-hero zero-resync ledger drift ({} violations):\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

// Check the whole frame before accepting another event. In particular, do not
// copy shield state from the world between two sub-second updates.
impl LedgerRun {
    fn assert_frame(&mut self, events: &[Event]) {
        self.apply_events(events);
        self.check_shields_strict = true;
        self.compare();
        assert!(self.mismatches.is_empty(), "{}", self.mismatches.join("\n"));
    }

    fn checked_step(&mut self) -> Vec<Event> {
        let events = self.world.step();
        self.assert_frame(&events);
        events
    }
}

#[test]
fn gwen_boomstick_restarts_at_each_launch_and_rearms_on_the_deadline() {
    let arena = Arena::Blitz;
    let mut world = arena.world_with_heroes(&[(0, "Gwen")]);
    world.install_map_data(GameData::builtin()).unwrap();
    for _ in 0..25 * TICK_HZ {
        world.step();
    }
    world.entities.set_position(0, Position { x: -3., y: 4.5 });
    world.entities.set_position(1, Position { x: 2., y: 4.5 });
    world.step();
    let source = world.entities[0].id;
    let target = world.entities[1].id;
    let mut shooter = ShadowHero::observe(&world, arena, 0, "Gwen");
    let mut run = LedgerRun::from_world(world, arena, 1, "Ringo", "Boomstick victim".into());
    assert_eq!(shooter.level, 9);
    run.world.command(source, Command::Attack(target)).unwrap();
    let mut launches = Vec::new();
    let mut hits = Vec::new();
    let mut empowered = Vec::new();
    let mut releases = Vec::new();
    let mut deadline = None;
    let mut resumed = false;
    for _ in 0..6 * TICK_HZ {
        let events = run.checked_step();
        let tick = run.world.tick;
        for event in &events {
            shooter.apply(
                &run.world,
                event,
                "Gwen",
                &mut run.coverage,
                &mut run.mismatches,
            );
            match *event {
                Event::Combat(CombatEvent::Attack {
                    source: s,
                    target: t,
                    ..
                }) if (s, t) == (source, target) => releases.push(tick),
                Event::HeroAbility(HeroAbilityEvent::GwenBoomstick {
                    source: s,
                    target: t,
                }) if (s, t) == (source, target) => empowered.push(tick),
                Event::Combat(CombatEvent::GwenProjectile {
                    source: s,
                    target: t,
                    charged,
                    perk_recharge_seconds,
                    ..
                }) if (s, t) == (source, target) => {
                    // Unequipped level nine. 1.10742 s rounds up to 23 simulation ticks.
                    assert!((perk_recharge_seconds.unwrap() - 1.10742).abs() < 0.0005);
                    deadline = Some(tick + 23);
                    launches.push((tick, charged));
                    if launches.len() >= 2 {
                        run.world.command(source, Command::Stop).unwrap();
                    }
                }
                Event::Combat(CombatEvent::Damage {
                    source: s,
                    target: t,
                    amount,
                    ..
                }) if (s, t) == (source, target) => hits.push((tick, amount)),
                _ => {}
            }
        }
        shooter.compare(&run.world, "Gwen", true, &mut run.mismatches);
        assert!(run.mismatches.is_empty(), "{:?}", run.mismatches);
        if let Some(at) = deadline {
            let remaining = at.saturating_sub(tick);
            assert_eq!(
                run.world.gwen_boomstick_remaining_ticks(source),
                Some(remaining)
            );
            assert_eq!(run.world.gwen_boomstick_ready(source), remaining == 0);
            if !resumed && launches.len() == 2 && tick == at {
                run.world.command(source, Command::Attack(target)).unwrap();
                resumed = true;
            }
        }
        if hits.len() == 3 && tick > hits[2].0 + TICK_HZ {
            break;
        }
    }
    assert!(resumed);
    assert_eq!(releases.len(), 3);
    assert_eq!(empowered, [releases[0], releases[2]]);
    assert_eq!(
        launches,
        [
            (releases[0] + 2, true),
            (releases[1] + 4, false),
            (releases[2] + 2, true)
        ]
    );
    assert_eq!(hits.len(), 3);
    for ((at, amount), (launch, charged)) in hits.into_iter().zip(launches) {
        assert_eq!(at, launch + 4);
        let expected = if charged { 111.67022 } else { 71.38962 };
        assert!((amount - expected).abs() < 0.001, "{amount} vs {expected}");
    }
}

#[test]
fn kestrel_one_shot_debits_half_damage_from_exposed_structure_only() {
    use halcyon_sim::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS};
    const ENEMY_BASE: u32 = ARAL_FIRST_STATIC_ACTOR + ARAL_SIDE_SLOTS as u32;
    const OUTER: u32 = ENEMY_BASE + 7;
    const CRYSTAL: u32 = ENEMY_BASE + 1;
    for structure in [OUTER, CRYSTAL] {
        let mut world = Arena::Aral.world_with_heroes(&[(0, "Kestrel")]);
        world.entities.set_level(0, 6);
        world.entities.set_ability_ranks(0, [1, 1, 1]);
        if structure == CRYSTAL {
            for i in 0..world.entities.len() {
                if world.entities[i].team == 1 && world.entities[i].kind == Kind::Tower {
                    world.entities.set_hp(i, 0.);
                }
            }
        }
        let source = world.entities[0].id;
        let index = world.entities.gameplay_index(structure).unwrap();
        for (i, x) in [(0, 0.), (index, 4.), (1, 8.)] {
            world.entities.set_position(i, Position { x, y: 30. });
        }
        let mut caster = ShadowHero::observe(&world, Arena::Aral, 0, "Kestrel");
        let mut coverage = Coverage::default();
        let mut ledger = NonHeroLedger::observe(world, "Kestrel One Shot", false);
        let before = ledger.actors[&structure].hp;
        ledger
            .world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 12., y: 30. }),
                },
            )
            .unwrap();
        let mut hits = Vec::new();
        for _ in 0..3 * TICK_HZ {
            for event in ledger.step() {
                caster.apply(
                    &ledger.world,
                    &event,
                    "Kestrel",
                    &mut coverage,
                    &mut ledger.mismatches,
                );
                if let Event::Combat(CombatEvent::Damage {
                    source: s,
                    target,
                    amount,
                    ..
                }) = event
                    && s == source
                {
                    hits.push((target, amount));
                }
            }
            caster.compare(&ledger.world, "Kestrel", true, &mut ledger.mismatches);
            assert!(ledger.mismatches.is_empty(), "{:?}", ledger.mismatches);
        }
        const RANK_ONE_DAMAGE: f32 = 600.;
        let expected = RANK_ONE_DAMAGE * 0.5 * 100. / (100. + ledger.world.entities[index].armor());
        assert_eq!(hits, [(structure, expected)]);
        assert!((before - ledger.actors[&structure].hp - expected).abs() < 0.001);
    }
}

#[test]
fn rona_red_mist_accounts_for_prepaid_pulses_absorption_and_tail() {
    let arena = Arena::Aral;
    let mut world = arena.world_with_heroes(&[(0, "Hero016")]);
    world.entities.set_level(0, 6);
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    world.entities.set_position(0, Position { x: 0., y: 4. });
    world.entities.set_position(1, Position { x: 1., y: 4. });
    world.entities.set_max_hp(1, 10000.);
    world.entities.set_hp(1, 10000.);
    let source = world.entities[0].id;
    let target = world.entities[1].id;
    let mut run = LedgerRun::from_world(world, arena, 0, "Hero016", "Red Mist".into());
    run.world.command(source, Command::Attack(target)).unwrap();
    for _ in 0..12 * TICK_HZ {
        run.checked_step();
        if run.shadow.secondary_resource.unwrap().0 >= 56. {
            break;
        }
    }
    assert_eq!(run.shadow.secondary_resource.unwrap().0, 56.);
    run.world.command(source, Command::Stop).unwrap();
    run.world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    let mut costs = Vec::new();
    let mut layers = Vec::new();
    let mut hits = Vec::new();
    let mut reset = None;
    for _ in 0..5 * TICK_HZ {
        let tick = run.world.tick + 1;
        // Red Mist's final layers time out one second after the SET 0.
        if reset.is_some_and(|end| tick == end + TICK_HZ) {
            assert_eq!(run.shadow.fortified_health, 180.);
            run.shadow.fortified_health = 0.;
        }
        for event in run.checked_step() {
            match event {
                Event::Progression(ProgressionEvent::Bloodrage { id, delta })
                    if id == source && delta < 0. =>
                {
                    assert_eq!(delta, -12.5);
                    costs.push(tick);
                }
                Event::Progression(ProgressionEvent::SecondaryResource {
                    id,
                    current,
                    delta,
                    ..
                }) if id == source => {
                    // Four payments leave six rage plus the nominal 40 damage reward.
                    let residual = 6. + 35. * 40. / run.shadow.max_hp;
                    assert_eq!(current, 0.);
                    assert!((delta + residual).abs() < 0.001);
                    assert!(reset.replace(tick).is_none());
                }
                Event::HeroAbility(HeroAbilityEvent::RonaRedMistLayer {
                    source: s,
                    stacks,
                    amount,
                    after,
                }) if s == source => layers.push((tick, stacks, amount, after)),
                Event::Combat(CombatEvent::Damage {
                    source: s,
                    target: t,
                    effect: halcyon_sim::ImpactEffect::RonaRedMist,
                    ..
                }) if (s, t) == (source, target) => hits.push(tick),
                _ => {}
            }
        }
        if costs.as_slice() == [tick] {
            let damage = run.world.apply_true_damage(source, 40.);
            run.assert_frame(&damage);
            assert_eq!(run.coverage.fortified_absorbed, 20.);
        }
        if reset.is_some_and(|end| tick == end + TICK_HZ) {
            break;
        }
    }
    let start = costs[0];
    let period = TICK_HZ / 2;
    assert_eq!(
        costs,
        [
            start,
            start + period,
            start + 2 * period,
            start + 3 * period
        ]
    );
    assert_eq!(
        hits,
        [
            start + period,
            start + 2 * period,
            start + 3 * period,
            start + 4 * period
        ]
    );
    assert_eq!(
        layers,
        [
            (start, 1, 50., 50.),
            (start, 2, 50., 100.),
            (start + TICK_HZ, 3, 50., 130.),
            (start + 2 * TICK_HZ, 4, 50., 180.)
        ]
    );
    assert_eq!(reset, Some(start + 4 * period));
    assert_eq!(run.shadow.secondary_resource.unwrap().0, 0.);
    assert_eq!(run.shadow.fortified_health, 0.);
    assert!(run.world.rona_whirlwind_buffs(source).is_none());
}

#[test]
fn blitz_alpha_keeps_body_and_reboot_capacity_separate_during_upgrades_and_growth() {
    let arena = Arena::Blitz;
    let mut world = arena.world_with_heroes(&[(0, "Alpha")]);
    let id = world.entities[0].id;
    world.entities.set_gold(0, STARTING_GOLD);
    let max = world.entities.max_hp(0);
    world.entities.set_hp(0, max * 0.5);
    let mut run = LedgerRun::from_world(world, arena, 0, "Alpha", "Blitz Alpha".into());
    let capacity = |run: &LedgerRun| {
        run.shadow
            .growth
            .alpha_reboot_max_hp(run.shadow.level, run.shadow.max_energy)
    };
    let check = |run: &mut LedgerRun, current: f32| {
        run.assert_frame(&[]);
        let (actual, maximum) = run.world.actor_alt_hp(id).unwrap();
        assert!((maximum - capacity(run)).abs() < BAR_TOLERANCE);
        assert!(
            (actual - current).abs() < BAR_TOLERANCE,
            "{actual} vs {current}"
        );
    };
    let initial = capacity(&run);
    for item in [BasicItem::Oakheart, BasicItem::Dragonheart] {
        let receipt = run.purchase_and_apply(item);
        if item == BasicItem::Dragonheart {
            assert_eq!(receipt.consumed[0].kind, BasicItem::Oakheart);
        }
        check(&mut run, initial);
    }
    assert_eq!(run.shadow.max_hp, max + 350.);
    run.purchase_and_apply(BasicItem::EnergyBattery);
    check(&mut run, initial + 65.);
    run.world
        .entities
        .set_position(0, Position { x: 0., y: 4.5 });
    let trigger = run.world.apply_true_damage(id, 10000.);
    run.assert_frame(&trigger);
    assert_eq!(run.coverage.reboots_started, 1);
    let damage = run.world.apply_true_damage(id, 150.);
    run.assert_frame(&damage);
    let remaining = initial + 65. - 150.;
    check(&mut run, remaining);
    let need = run.world.native_xp_required(run.shadow.level).unwrap();
    let gain = run.world.award_mode_pace(0, need);
    run.assert_frame(&gain);
    assert_eq!(run.coverage.levels_gained, 1);
    assert!(capacity(&run) > initial + 65.);
    check(&mut run, remaining);
    for _ in 0..10 * TICK_HZ {
        run.checked_step();
        if run.coverage.reboots_recovered == 1 {
            break;
        }
        check(&mut run, remaining);
    }
    assert_eq!(run.coverage.reboots_recovered, 1);
    check(&mut run, 0.);
}

fn lane_duel(hero: &str, ranks: [u8; 3]) -> World {
    let mut w = Arena::Aral.world_with_heroes(&[(0, hero)]);
    w.entities.set_ability_ranks(0, ranks);
    w.entities.set_gold(0, STARTING_GOLD);

    w
}

fn face_enemy(mut w: World, hero: &str) -> ledger::Duel {
    for (i, x) in [(0, 0.), (1, 3.)] {
        w.entities.set_position(i, Position { x, y: 4. });
    }
    ledger::Duel::new(w, Arena::Aral, hero)
}

fn flames(duel: &mut ledger::Duel, ticks: u64) -> Vec<(u64, f32)> {
    let mut hits = vec![];
    for _ in 0..ticks {
        for e in duel.step() {
            if let Event::Combat(CombatEvent::Damage {
                target,
                amount,
                effect: halcyon_sim::ImpactEffect::SkaarfBurn,
                ..
            }) = e
                && target == duel.heroes[1].actor_id
            {
                hits.push((duel.world.tick, amount));
            }
        }
    }
    hits
}

fn ignite() -> ledger::Duel {
    let mut w = lane_duel("Hero010", [1, 1, 0]);
    w.entities[0].item_stats.crystal = 75.;
    let mut d = face_enemy(w, "Hero010");
    d.cast(
        AbilitySlot::A,
        CastTarget::Point(d.world.entities.position(1)),
    );
    d
}

#[test]
fn skaarf_samples_level_after_award_during_fan_the_flames() {
    let mut d = ignite();
    let level = d.heroes[0].level;
    let shield = d.world.entities[1].shield();
    let before = flames(&mut d, 2 * TICK_HZ);
    let events = d.world.award_mode_pace(
        13,
        d.world.native_xp_required(level).unwrap() - d.heroes[0].xp,
    );
    d.check(&events);
    assert_eq!(d.heroes[0].level, level + 1);
    let after = flames(&mut d, 4 * TICK_HZ);
    let half = (12. + 2. * f32::from(level - 1) + 0.15 * 75.) * 0.5;
    assert!(!before.is_empty() && !after.is_empty());
    assert_eq!(before.len() + after.len(), 8);
    let expected_before = half * 100. / (100. + shield);
    let expected_after = (half + 1.) * 100. / (100. + d.world.entities[1].shield());
    for (hits, expected) in [(before, expected_before), (after, expected_after)] {
        assert!(
            hits.iter()
                .all(|(_, amount)| (amount - expected).abs() < 0.0001),
            "{expected} {hits:?}"
        );
    }
}

#[test]
fn skaarf_basic_refresh_preserves_phase_and_pays_exact_expiry_tail() {
    let mut d = ignite();
    let mut hits = flames(&mut d, 2 * TICK_HZ);
    let id = d.heroes[0].actor_id;
    d.world
        .command(id, Command::Attack(d.heroes[1].actor_id))
        .unwrap();
    let mut refresh = None;
    for _ in 0..6 * TICK_HZ {
        for ev in d.step() {
            if let Event::Combat(CombatEvent::Damage {
                source,
                effect,
                amount,
                ..
            }) = ev
                && source == id
            {
                if effect == halcyon_sim::ImpactEffect::SkaarfBurn {
                    hits.push((d.world.tick, amount));
                } else if refresh.is_none() {
                    refresh = Some(d.world.tick);
                    d.world.command(id, Command::Stop).unwrap();
                }
            }
        }
    }
    let tail = hits.pop().unwrap();
    assert_eq!(tail.0, refresh.unwrap() + 4 * TICK_HZ);
    assert!(
        hits.len() > 8
            && hits
                .windows(2)
                .all(|w| w[1].0 - w[0].0 == TICK_HZ / 2 && w[1].1 == w[0].1)
    );
    let unpaid = tail.0 - hits.last().unwrap().0;
    assert!((1..TICK_HZ / 2).contains(&unpaid), "{hits:?} {tail:?}");
    assert!((tail.1 - hits[0].1 * 2. * unpaid as f32 / TICK_HZ as f32).abs() < 0.0001);
}

#[test]
fn alpha_core_overload_heals_from_bonus_weapon_after_charge() {
    for wp in [0., 45.] {
        let mut w = lane_duel("Alpha", [1, 1, 0]);
        if wp > 0. {
            w.purchase(w.entities[0].id, BasicItem::HeavySteel).unwrap();
        }
        w.entities.set_hp(0, 400.);
        let mut d = face_enemy(w, "Alpha");
        let id = d.heroes[0].actor_id;
        let enemy = d.heroes[1].actor_id;
        d.cast(AbilitySlot::B, CastTarget::Entity(enemy));
        let mut heals = vec![];
        let mut costs = vec![];
        for step in 0..3 * TICK_HZ {
            if step == TICK_HZ {
                d.world.command(id, Command::Attack(enemy)).unwrap();
            }
            for ev in d.step() {
                match ev {
                    Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
                        health_cost,
                        ..
                    }) => costs.push(health_cost),
                    Event::Combat(CombatEvent::Heal {
                        source,
                        target,
                        amount,
                        kind: halcyon_sim::HealKind::AbilityImpact,
                        ..
                    }) if source == id && target == id => heals.push(amount),
                    _ => {}
                }
            }
        }
        assert_eq!(costs, [8.]);
        assert!(
            !heals.is_empty() && heals.iter().all(|h| (*h - 7. - wp * 0.03).abs() < 0.001),
            "{heals:?}"
        );
    }
}

#[test]
fn baptiste_flask_between_bad_mojo_release_and_launch() {
    let mut w = lane_duel("Baptiste", [1, 1, 0]);
    w.entities.set_hp(0, 400.);
    let mut d = face_enemy(w, "Baptiste");
    d.cast(
        AbilitySlot::A,
        CastTarget::Point(d.world.entities.position(1)),
    );
    let mut release = None;
    let mut launch = None;
    let mut hit = None;
    let mut flask = None;
    for _ in 0..6 * TICK_HZ {
        for ev in d.step() {
            let tick = d.world.tick;
            match ev {
                Event::Combat(CombatEvent::CastReleased {
                    slot: AbilitySlot::A,
                    ..
                }) => {
                    assert!(release.replace(tick).is_none());
                    d.world
                        .activate_healing_flask(d.heroes[0].actor_id, STARTER_FLASK_INSTANCE)
                        .unwrap();
                }
                Event::Item(ItemEvent::FlaskActivated { .. }) => flask = Some(tick),
                Event::Combat(CombatEvent::ProjectileSpawned {
                    def_override: Some(halcyon_sim::ProjectileDefinition::BaptisteBadMojo),
                    ..
                }) => assert!(launch.replace(tick).is_none()),
                Event::Combat(CombatEvent::Damage {
                    effect: halcyon_sim::ImpactEffect::BaptisteBadMojo { .. },
                    ..
                }) => hit = Some(tick),
                _ => {}
            }
        }
    }
    assert_eq!(launch.unwrap(), release.unwrap() + TICK_HZ / 10);
    assert!(release < flask && flask < launch && launch < hit);
    assert_eq!(d.heroes[0].barrier, 0.);
    assert!(d.paid[0].energy_gained > 0. && d.paid[0].hp_gained > 0.);
}

#[test]
fn varya_early_arc_grants_one_extra_share_and_clips_hero_recovery() {
    let mut w = lane_duel("Varya", [1, 2, 0]);
    w.entities.set_max_hp(0, 1182.);
    w.entities.set_max_energy(0, 2000.);
    w.entities.set_energy(0, 2000.);
    let mut d = face_enemy(w, "Varya");
    d.cast(AbilitySlot::B, CastTarget::SelfCast);
    let mut hits = vec![];
    for step in 0..TICK_HZ {
        if step == 4 {
            d.world
                .command(
                    d.heroes[0].actor_id,
                    Command::MoveTo(Position { x: 4., y: 4. }),
                )
                .unwrap();
        }
        let before = d.heroes[0].energy;
        for ev in d.step() {
            if let Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                charges,
                barrier,
                energy,
                ..
            }) = ev
            {
                assert_eq!(energy, 2000. - before);
                assert!(energy > 0. && energy < 200.);
                hits.push((charges, barrier));
            }
        }
    }
    assert_eq!(hits, [(2, 35.46)]);
    assert_eq!(d.heroes[0].barrier, 3. * 35.46);
    assert_eq!(d.heroes[0].energy, 2000.);
    assert!(
        d.world
            .actor_ability_recast_stage(d.heroes[0].actor_id, AbilitySlot::B)
            .is_none()
    );
}

#[test]
fn feint_pays_focus_once_then_refunds_before_vamp_on_contact() {
    let mut w = lane_duel("Blackfeather", [3, 1, 0]);
    let id = w.entities[0].id;
    for template in [505, 500] {
        w.purchase(id, BasicItem::from_template(template).unwrap())
            .unwrap();
    }
    w.entities.set_hp(0, 500.);
    let mut d = face_enemy(w, "Blackfeather");
    let enemy = d.heroes[1].actor_id;
    d.cast(AbilitySlot::A, CastTarget::Entity(enemy));
    let mut changes = vec![];
    for _ in 0..TICK_HZ {
        for e in d.step() {
            match e {
                Event::Progression(ProgressionEvent::SecondaryResource {
                    id: actor,
                    delta,
                    ..
                }) if actor == id && delta.abs() > 1. => changes.push((d.world.tick, delta)),
                Event::Combat(CombatEvent::Heal { target, amount, .. }) if target == id => {
                    assert_eq!(changes.last(), Some(&(d.world.tick, 10.)));
                    assert!(amount > 0.);
                    changes.push((d.world.tick, amount));
                }
                _ => {}
            }
        }
    }
    assert_eq!(changes.len(), 3, "{changes:?}");
    assert_eq!(changes[0].1, -50.);
    assert!(changes[0].0 < changes[1].0);
}

#[test]
fn joule_beam_half_damage_is_confined_to_structures_at_each_rank() {
    let tower = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + halcyon_sim::ARAL_SIDE_SLOTS as u32 + 7;
    for (rank, base) in [(1, 100.), (2, 150.), (3, 200.)] {
        let mut w = lane_duel("Joule", [1, 1, rank]);
        w.entities.set_level(0, 12);
        w.entities.set_max_hp(1, 5000.);
        w.entities.set_hp(1, 5000.);
        let index = w.entities.gameplay_index(tower).unwrap();
        for (i, x) in [(0, 0.), (index, 4.), (1, 8.)] {
            w.entities.set_position(i, Position { x, y: 30. });
        }
        let mut d = ledger::Duel::new(w, Arena::Aral, "Joule");
        let mut hp = d.world.entities.hp(index);
        d.cast(
            AbilitySlot::C,
            CastTarget::Point(Position { x: 12., y: 30. }),
        );
        let mut pulses = 0;
        for _ in 0..4 * TICK_HZ {
            let mut hits = vec![];
            for ev in d.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) = ev
                    && source == d.heroes[0].actor_id
                {
                    hits.push((target, amount));
                }
            }
            if !hits.is_empty() {
                hits.sort_by_key(|h| h.0);
                assert_eq!(hits.len(), 2, "{hits:?}");
                for ((id, amount), (seat, raw)) in hits.iter().zip([(1, base), (index, base / 2.)])
                {
                    assert_eq!(*id, d.world.entities[seat].id);
                    assert!(
                        (*amount - raw * 100. / (100. + d.world.entities[seat].shield())).abs()
                            < 0.0001,
                        "{hits:?}"
                    );
                }
                pulses += 1;
                hp -= hits[1].1;
            }
            assert_eq!(d.world.entities.hp(index), hp);
        }
        assert!(pulses > 1);
    }
}

#[test]
fn bonesaw_cam_hits_keep_independent_deadlines_and_a_single_bounty() {
    let mut w = lane_duel("Ringo", [1, 1, 0]);
    w.enable_independent_bonesaw_stacks();
    let id = w.entities[0].id;
    w.purchase(id, BasicItem::Bonesaw).unwrap();
    let point = Position { x: 0., y: 10. };
    for i in [1, 0] {
        w.entities.set_position(i, point);
        w.command(
            w.entities[i].id,
            Command::DeployVisionTotem {
                point,
                instance: halcyon_sim::AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
    }
    let cam = *w.vision_devices().next().unwrap();
    w.tick = 79 * TICK_HZ;
    let mut d = ledger::Duel::new(w, Arena::Aral, "Ringo");
    d.world.command(id, Command::Attack(cam.id)).unwrap();
    let mut layers = vec![];
    let mut bounties = vec![];
    for _ in 0..8 * TICK_HZ {
        for ev in d.step() {
            match ev {
                Event::Item(ref item @ ItemEvent::ScoutCamHit { device, killed, .. })
                    if device == cam.id =>
                {
                    let layer = item.scout_cam_shred(&d.world).unwrap();
                    assert_eq!(layer.source, id);
                    assert_eq!(layer.expires, d.world.tick + 3 * TICK_HZ);
                    layers.push(layer.expires);
                    assert_eq!(killed, layers.len() == 3);
                }
                Event::Progression(ProgressionEvent::GoldAward {
                    id: actor,
                    amount,
                    reward: RewardSource::ScoutCam { device },
                }) => bounties.push((actor, device, layers.len(), amount)),
                Event::Combat(CombatEvent::Damage { target, .. }) => assert_ne!(target, cam.id),
                _ => {}
            }
        }
        let remaining = cam.cam_health(d.world.tick) - layers.len() as f32;
        assert_eq!(
            d.world
                .vision_devices()
                .find(|c| c.id == cam.id)
                .map(|c| c.cam_health(d.world.tick)),
            (remaining > 0.).then_some(remaining)
        );
    }
    assert_eq!(layers.len(), 3);
    assert!(layers.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(bounties, [(id, cam.id, 3, 5)]);
}

#[test]
fn full_flask_absorption_still_advances_the_turret_ramp() {
    let mut w = lane_duel("Ringo", [1, 1, 0]);
    w.install_map_data(GameData::builtin()).unwrap();
    w.tick = 30 * TICK_HZ;
    let tower = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + 15;
    let i = w.entities.gameplay_index(tower).unwrap();
    w.entities.set_level(0, 12);
    let shot = w.entities[i].weapon_power() * 100.
        / (100. + 0.25 * (w.entities[0].armor() + w.entities[0].shield()));
    let pos = w.entities.position(i);
    w.entities.set_position(
        0,
        Position {
            x: pos.x - 5.,
            y: pos.y,
        },
    );
    let actor = w.entities[0].id;
    w.entities.set_order(i, Command::Attack(actor));
    let mut d = ledger::Duel::new(w, Arena::Aral, "Ringo");
    d.world
        .activate_healing_flask(actor, STARTER_FLASK_INSTANCE)
        .unwrap();
    d.step();
    let hp = d.heroes[0].hp;
    let mut remaining = d.heroes[0].barrier;
    assert_eq!(remaining, 500.);
    let mut shots = 0;
    for _ in 0..5 * TICK_HZ {
        let events = d.world.step();
        for ev in &events {
            if let Event::Combat(CombatEvent::AralTurret {
                tower: id,
                change: halcyon_sim::TurretEffect::Amplify { delta, .. },
            }) = *ev
                && id == tower
            {
                assert_eq!(delta, 0.625);
                remaining -= shot * [1., 1.625][shots];
                d.heroes[0].barrier = remaining.max(0.);
                shots += 1;
            }
        }
        d.check(&events);
        if shots == 1 {
            assert_eq!(d.heroes[0].hp, hp);
            assert!(remaining > 0.);
        }
        if shots == 2 {
            break;
        }
    }
    assert_eq!(shots, 2);
    assert!(remaining < 0.);
    assert!(
        (d.heroes[0].hp - hp - remaining - d.paid[0].hp_gained).abs() < 0.001,
        "{hp} {remaining} {shot} {:?} {:?}",
        d.heroes[0],
        d.paid[0]
    );
}

#[test]
fn adagio_ranked_arcane_fire_pays_heal_burn_and_renewal() {
    for (rank, raw, count) in [(1, 10., 5), (3, 30., 6), (5, 60., 7)] {
        let mut w = lane_duel("Adagio", [rank, 1, 0]);
        w.entities.set_hp(0, 200.);
        w.entities.set_max_energy(0, 1000.);
        w.entities.set_energy(0, 300.);
        let mut d = face_enemy(w, "Adagio");
        d.cast(AbilitySlot::A, CastTarget::Entity(d.heroes[0].actor_id));
        let mut burns = vec![];
        for _ in 0..8 * TICK_HZ {
            for ev in d.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) = ev
                    && source == d.heroes[0].actor_id
                    && target == d.heroes[1].actor_id
                {
                    burns.push(amount);
                }
            }
        }
        assert!(d.paid[0].hp_gained > 0. && d.paid[0].energy_gained > 0.);
        let expected = raw * 100. / (100. + d.world.entities[1].shield());
        assert_eq!(burns.len(), count);
        assert!(
            burns.iter().all(|hit| (hit - expected).abs() < 0.0001),
            "{rank} {expected} {burns:?}"
        );
    }
}

mod encounters {
    use super::*;
    use halcyon_data::CombatChildTemplate as Child;
    use halcyon_sim::{ImpactEffect, TurretEffect};

    fn checked_step(ledger: &mut NonHeroLedger) -> Vec<Event> {
        let events = ledger.step();
        assert!(ledger.mismatches.is_empty(), "{:?}", ledger.mismatches);
        events
    }

    /// Use a real hero attack so the map resolves ownership, rewards and
    /// replacement actors. Replay every frame for both the heroes and victim.
    fn last_hit(ledger: &mut NonHeroLedger, arena: Arena, index: usize) -> Vec<Event> {
        let w = &mut ledger.world;
        let victim = w.entities[index].id;
        let p = w.entities.position(index);
        for (seat, offset) in [(0, 1.), (arena.ally_seat(0), 2.)] {
            w.entities.set_position(
                seat,
                Position {
                    x: p.x + offset,
                    y: p.y,
                },
            );
        }
        let killer = w.entities[0].id;
        let mut roster = ledger::Roster::observe(w, arena, SUBJECT_HERO);
        w.command(killer, Command::Attack(victim)).unwrap();
        // A neutral damaged before engaging can leash back to full health.
        if w.entities[index].kind == Kind::Neutral {
            let mut engaged = false;
            for _ in 0..2 * TICK_HZ {
                let events = checked_step(ledger);
                roster.check(&ledger.world, &events);
                if events.iter().any(|e| {
                    matches!(e,
                        Event::Combat(CombatEvent::Damage { source, target, .. })
                            if *source == killer && *target == victim
                    )
                }) {
                    engaged = true;
                    break;
                }
            }
            assert!(engaged, "{arena:?} did not engage {victim}");
        }
        let chip = ledger.world.entities.hp(index) - 1.;
        let events = ledger.apply_direct_damage(victim, chip);
        roster.check(&ledger.world, &events);
        for _ in 0..2 * TICK_HZ {
            let events = checked_step(ledger);
            roster.check(&ledger.world, &events);
            if events.contains(&Event::Lifecycle(LifecycleEvent::Death {
                id: victim,
                killer,
            })) {
                assert!(!ledger.actors[&victim].alive);
                ledger.world.command(killer, Command::Stop).unwrap();
                return events;
            }
        }
        panic!(
            "{arena:?} missing last hit on {victim}: {:?} hp {}, hero hp {}",
            ledger.world.entities.order(0),
            ledger.world.entities.hp(index),
            ledger.world.entities.hp(0)
        );
    }

    fn spawn(arena: Arena, tick: u64) -> NonHeroLedger {
        let mut w = arena.world();
        w.tick = tick - 1;
        let mut ledger = NonHeroLedger::observe(w, format!("{arena:?}"), false);
        checked_step(&mut ledger);
        ledger
    }

    fn capture(arena: Arena, tick: u64, template: EntityTemplate) -> (NonHeroLedger, Vec<Event>) {
        let mut ledger = spawn(arena, tick);
        let i = ledger
            .world
            .entities
            .iter()
            .position(|e| e.type_id == template.as_raw())
            .unwrap();
        let events = last_hit(&mut ledger, arena, i);
        (ledger, events)
    }

    fn bounty(events: &[Event]) -> Vec<(u32, u32)> {
        events
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(ProgressionEvent::GoldAward {
                    id,
                    amount,
                    reward: RewardSource::Bounty,
                }) => Some((id, amount)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ghostwing_pays_each_teammate_and_grants_only_the_capturing_side_a_barrier() {
        let (ledger, events) = capture(
            Arena::SovereignsRise,
            GHOSTWING_SPAWN_TICK,
            EntityTemplate::Ghostwing,
        );
        assert_eq!(ledger.world.ghostwing_status().unwrap(), (None, [1, 0]));
        assert_eq!(
            bounty(&events),
            [(1, 160), (2, 160), (3, 160), (4, 160), (5, 160)]
        );
        assert!(
            events.contains(&Event::Objective(ObjectiveEvent::GhostwingCaptured {
                team: 0
            }))
        );
    }

    #[test]
    fn blackclaw_pays_on_capture_before_the_allied_spawn() {
        let (mut ledger, events) = capture(
            Arena::SovereignsRise,
            BLACKCLAW_SPAWN_TICK,
            EntityTemplate::BlackclawUncaptured,
        );
        assert!(
            events.contains(&Event::Objective(ObjectiveEvent::BlackclawCaptured {
                team: 0
            }))
        );
        assert_eq!(
            bounty(&events),
            [(1, 160), (2, 160), (3, 160), (4, 160), (5, 160)]
        );
        assert_eq!(
            ledger.world.blackclaw_status().unwrap(),
            (None, None, [1, 0])
        );
        ledger.world.tick += BLACKCLAW_DESCENT_TICKS - 1;
        let release = checked_step(&mut ledger);
        let id = ledger.world.blackclaw_status().unwrap().1.unwrap();
        assert!(
            release.contains(&Event::Objective(ObjectiveEvent::BlackclawUnleashed {
                id,
                team: 0
            }))
        );
        assert!(release.contains(&Event::Lifecycle(LifecycleEvent::Spawn { id })));
        assert!(ledger.actors[&id].alive);
        assert!(bounty(&release).is_empty());
    }

    #[test]
    fn kraken_capture_replaces_the_neutral_without_minting_gold() {
        let (mut ledger, events) = capture(
            Arena::HalcyonFold,
            KRAKEN_SPAWN_TICK,
            EntityTemplate::HfKrakenJungle,
        );
        let id = events
            .iter()
            .find_map(|e| match *e {
                Event::Objective(ObjectiveEvent::ObjectiveCaptured {
                    team: 0,
                    actor,
                    gold: 0,
                }) => Some(actor),
                _ => None,
            })
            .unwrap();
        assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Spawn { id })));
        assert_eq!(ledger.actors[&id].kind, Kind::Minion);
        assert!(bounty(&events).is_empty());
        ledger.apply_direct_damage(id, 100_000.);
        assert!(!ledger.actors[&id].alive);
        assert!(ledger.mismatches.is_empty(), "{:?}", ledger.mismatches);
    }

    #[test]
    fn fold_gold_miner_splits_the_stored_pool_with_remainder_to_the_killer() {
        let (_, events) = capture(
            Arena::HalcyonFold,
            halcyon_sim::map_3v3::GOLD_MINE_FIRST_SPAWN_TICK,
            EntityTemplate::HfGoldMiner,
        );
        let total = events
            .iter()
            .find_map(|e| match *e {
                Event::Objective(ObjectiveEvent::ObjectiveCaptured { team: 0, gold, .. }) => {
                    Some(gold)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(total, 50);
        assert_eq!(bounty(&events), [(1, 18), (3, 16), (5, 16)]);
    }

    #[test]
    fn fold_treant_shares_xp_with_the_nearby_ally() {
        let (_, events) = capture(
            Arena::HalcyonFold,
            FOLD_CAMP_FIRST_SPAWN_TICK,
            EntityTemplate::HfTreant,
        );
        let xp: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(ProgressionEvent::XpGain { id, amount, .. }) => {
                    Some((id, amount))
                }
                _ => None,
            })
            .collect();
        assert_eq!(xp.len(), 2);
        assert!(xp[0].1 > 0.);
        assert_eq!(xp, [(1, xp[0].1), (3, xp[0].1)]);
        assert!(
            bounty(&events)
                .iter()
                .any(|&(id, gold)| id == 1 && gold > 0)
        );
    }

    #[test]
    fn wave_last_hits_publish_gold_and_xp_in_each_arena() {
        for arena in Arena::ALL {
            let mut ledger = spawn(
                arena,
                match arena {
                    Arena::HalcyonFold => FOLD_MINION_WAVE_START,
                    Arena::Aral => ARAL_PREP_TICKS,
                    Arena::Blitz => BLITZ_WAVE_START,
                    Arena::SovereignsRise => SOVEREIGNS_5V5_PREP_TICKS,
                },
            );
            for _ in 0..40 * TICK_HZ {
                if ledger.coverage.minions_spawned > 0 {
                    break;
                }
                checked_step(&mut ledger);
            }
            let i = ledger
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap_or_else(|| panic!("{arena:?} no wave"));
            if arena == Arena::Blitz {
                while ledger.world.tick < BLITZ_PREP_TICKS {
                    checked_step(&mut ledger);
                }
            }
            ledger
                .world
                .entities
                .set_position(i, Position { x: 0., y: 4. });
            let events = last_hit(&mut ledger, arena, i);
            let mut gold = Vec::new();
            let mut xp = Vec::new();
            for e in &events {
                match *e {
                    Event::Progression(ProgressionEvent::GoldAward {
                        id,
                        amount,
                        reward: RewardSource::Bounty | RewardSource::LaneLastHit,
                    }) => gold.push((id, 2 * amount)),
                    Event::Progression(ProgressionEvent::AmbientGold { id, payout }) => {
                        gold.push((id, payout.credited_half_coins()));
                    }
                    Event::Progression(ProgressionEvent::XpGain {
                        id,
                        amount,
                        reward: RewardSource::Bounty,
                    }) => {
                        xp.push((id, amount));
                    }
                    _ => {}
                }
            }
            // Half-coins preserve the fractional proximity payouts. Only Blitz
            // shares the opening wave's XP with the third, distant teammate.
            let (coins, recipients, share): (_, &[u32], _) = match arena {
                Arena::HalcyonFold => ([(1, 80), (3, 40)], &[1, 3], 4.8),
                Arena::Aral => ([(1, 140), (3, 105)], &[1, 3], 12_f32 * 1.2 / 2.),
                Arena::Blitz => ([(1, 70), (3, 52)], &[1, 3, 5], 10.5),
                Arena::SovereignsRise => ([(1, 70), (2, 35)], &[1, 2], 4.8),
            };
            assert_eq!(gold, coins, "{arena:?}");
            assert_eq!(
                xp,
                recipients.iter().map(|&id| (id, share)).collect::<Vec<_>>(),
                "{arena:?}"
            );
        }
    }

    #[test]
    fn each_aral_vain_turret_removes_one_guard_in_either_order() {
        let base = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + u32::from(halcyon_sim::ARAL_SIDE_SLOTS);
        let crystal = base + 1;
        for order in [[3, 4], [4, 3]] {
            let mut ledger = NonHeroLedger::observe(Arena::Aral.world(), "Vain", false);
            for slot in [7, 6, 5].into_iter().chain(order) {
                let blocked = ledger.apply_direct_damage(crystal, 50.);
                assert!(blocked.iter().any(|e| matches!(e,
                    Event::Combat(CombatEvent::Feedback {
                        actor,
                        feedback: halcyon_sim::CombatFeedback::Timed {
                            effect: halcyon_sim::FeedbackEffect::StructureProtection, ..
                        },
                    }) if *actor == crystal
                )));
                assert_eq!(ledger.actors[&crystal].hp, ledger.actors[&crystal].max_hp);
                let tower = base + slot;
                let events = ledger.apply_direct_damage(tower, 100_000.);
                assert!(events.iter().any(|e| matches!(e,
                    Event::Combat(CombatEvent::AralTurret { tower: id, change: TurretEffect::Fall { .. } })
                        if *id == tower
                )));
                assert!(!ledger.actors[&tower].alive);
            }
            assert_eq!(ledger.coverage.towers_killed, 5);
            ledger.apply_direct_damage(crystal, 100_000.);
            assert_eq!(ledger.coverage.crystals_killed, 1);
            assert!(ledger.mismatches.is_empty(), "{:?}", ledger.mismatches);
        }
    }

    fn cast(ledger: &mut NonHeroLedger, slot: AbilitySlot, target: CastTarget) {
        ledger
            .world
            .command(ledger.world.entities[0].id, Command::Cast { slot, target })
            .unwrap();
    }

    // ARAL +877 1102a102/1104a104: follow the actor and original
    // instance through repeated hits, including the first 0443.
    fn stacked_target(
        hero: &str,
        kind: halcyon_sim::SimBuffKind,
        minion: bool,
    ) -> (NonHeroLedger, u32, u32) {
        use halcyon_sim::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS};
        let mut w = lane_duel(hero, [1; 3]);
        w.tick = ARAL_PREP_TICKS - 1;
        w.step();
        let target = if minion {
            w.entities
                .iter()
                .find(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap()
                .id
        } else {
            ARAL_FIRST_STATIC_ACTOR + ARAL_SIDE_SLOTS as u32 + 7
        };
        let index = w.entities.gameplay_index(target).unwrap();
        let center = Position { x: 0., y: 4. };
        w.entities.set_position(index, center);
        w.entities.set_position(0, Position { x: 1., y: 4. });
        let mut ledger = NonHeroLedger::observe(w, hero, false);
        let mut roster = ledger::Roster::observe(&ledger.world, Arena::Aral, hero);
        let start = ledger.actors[&target].hp;
        ledger.world.command(1, Command::Attack(target)).unwrap();
        let mut handle = None;
        for _ in 0..4 * TICK_HZ {
            if minion {
                ledger.world.entities.set_position(index, center);
            }
            let events = checked_step(&mut ledger);
            roster.check(&ledger.world, &events);
            for event in events {
                match event {
                    Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if buff.target == target && buff.kind == kind =>
                    {
                        assert_eq!((buff.source, buff.stacks), (1, 1));
                        assert!(handle.replace(buff.instance).is_none());
                    }
                    Event::Combat(CombatEvent::BuffUpdated {
                        target: id,
                        instance,
                        stacks: Some(count),
                        ..
                    }) if id == target && Some(instance) == handle => {
                        assert_eq!(count, 2);
                        assert!(ledger.actors[&target].hp < start);
                        let buffs = ledger.world.active_actor_buffs(target);
                        assert!(
                            buffs
                                .iter()
                                .any(|b| b.instance == instance && b.kind == kind && b.stacks == 2)
                        );
                        ledger.world.command(1, Command::Stop).unwrap();
                        return (ledger, target, instance);
                    }
                    _ => {}
                }
            }
        }
        panic!("no second {hero} stack on {target}, grant {handle:?}");
    }

    #[test]
    fn turret_weakness_refreshes_in_place_then_times_out_once() {
        let (mut ledger, target, handle) = stacked_target(
            "Hero009",
            halcyon_sim::SimBuffKind::KrulSpectralSmiteDebuff,
            false,
        );
        let mut removals = Vec::new();
        for _ in 0..5 * TICK_HZ {
            for e in checked_step(&mut ledger) {
                if let Event::Combat(CombatEvent::BuffRemoved {
                    target: id,
                    instance,
                    timed_out,
                }) = e
                    && id == target
                    && instance == handle
                {
                    removals.push(timed_out);
                }
            }
        }
        assert_eq!(removals, [true]);
        assert!(
            !ledger
                .world
                .active_actor_buffs(target)
                .iter()
                .any(|b| b.instance == handle)
        );
    }

    #[test]
    fn heartthrob_retires_with_the_lane_minion() {
        let (mut ledger, target, _) = stacked_target(
            "Blackfeather",
            halcyon_sim::SimBuffKind::BlackfeatherHeartthrob,
            true,
        );
        let hp = ledger.actors[&target].hp;
        let death = ledger.apply_direct_damage(target, hp);
        assert!(ledger.mismatches.is_empty(), "{:?}", ledger.mismatches);
        assert!(death.iter().any(
            |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == target)
        ));
        assert!(!ledger.actors[&target].alive);
        assert!(ledger.world.active_actor_buffs(target).is_empty());
    }

    #[test]
    fn turret_heartthrob_continues_past_the_minion_cap() {
        let (mut ledger, target, handle) = stacked_target(
            "Blackfeather",
            halcyon_sim::SimBuffKind::BlackfeatherHeartthrob,
            false,
        );
        let before = ledger.actors[&target].hp;
        ledger.world.command(1, Command::Attack(target)).unwrap();
        for _ in 0..2 * TICK_HZ {
            if checked_step(&mut ledger).iter().any(|e| {
                matches!(
                    e, Event::Combat(CombatEvent::BuffUpdated {
                        target: id, instance, stacks: Some(3), ..
                    }) if *id == target && *instance == handle
                )
            }) {
                assert!(ledger.actors[&target].hp < before);
                return;
            }
        }
        panic!("no third stack on {target}");
    }

    #[test]
    fn armed_trap_retains_ownership_after_the_caster_dies() {
        let mut w = Arena::Aral.world();
        w.entities.set_gold(0, STARTING_GOLD);
        let instance = w
            .purchase(1, BasicItem::ScoutTrap)
            .unwrap()
            .granted
            .instance;
        let point = Position { x: 0., y: 5. };
        w.entities.set_position(0, point);
        w.command(1, Command::DeployScoutTrap { instance }).unwrap();
        let trap = *w.vision_devices().next().unwrap();
        let mut roster = ledger::Roster::observe(&w, Arena::Aral, SUBJECT_HERO);
        for _ in 0..2 * TICK_HZ {
            let events = w.step();
            roster.check(&w, &events);
        }
        assert!(w.scout_device_stealthed(&trap));
        assert!(w.sees_scout_device(0, &trap));
        assert!(!w.sees_scout_device(1, &trap));
        let death = w.apply_true_damage(1, 100_000.);
        roster.check(&w, &death);
        assert_eq!(w.entities.hp(0), 0.);
        w.entities.set_position(1, point);
        let mut hit_ticks = vec![];
        for _ in 0..2 * TICK_HZ {
            let events = w.step();
            roster.check(&w, &events);
            for e in events {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    effect: ImpactEffect::ScoutTrap,
                    ..
                }) = e
                {
                    hit_ticks.push(w.tick);
                }
            }
        }
        assert_eq!(hit_ticks, [67]);
        assert!(w.vision_devices().all(|d| d.id != trap.id));
    }

    #[test]
    fn fortress_wolves_expire_once_without_reaping_a_killed_wolf_twice() {
        let mut ledger = NonHeroLedger::observe(ledger::field("Fortress"), "wolves", false);
        cast(&mut ledger, AbilitySlot::C, CastTarget::SelfCast);
        let mut deaths = Vec::new();
        for _ in 0..TICK_HZ {
            checked_step(&mut ledger);
        }
        let wolves: Vec<_> = ledger
            .actors
            .iter()
            .filter(|(_, a)| a.type_id == Child::FortressMinion.as_raw())
            .map(|(&id, _)| id)
            .collect();
        assert_eq!(wolves.len(), 3);
        let mut record = |events: Vec<Event>| {
            for e in events {
                if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = e
                    && wolves.contains(&id)
                {
                    deaths.push(id);
                }
            }
        };
        record(ledger.apply_direct_damage(wolves[0], 100_000.));
        for _ in 0..10 * TICK_HZ {
            record(checked_step(&mut ledger));
        }
        deaths.sort_unstable();
        assert_eq!(deaths, wolves);
        assert!(wolves.iter().all(|id| !ledger.actors[id].alive));
    }

    #[test]
    fn owner_death_retires_the_surviving_pack_without_a_second_bounty() {
        for arena in Arena::ALL {
            let mut world = arena.world_with_heroes(&[(0, "Fortress")]);
            world.tick = 60 * TICK_HZ;
            world.entities.set_position(0, Position { x: 0., y: 5. });
            world.entities.set_ability_ranks(0, [1, 1, 1]);
            let mut ledger = NonHeroLedger::observe(world, format!("{arena:?} owner death"), false);
            cast(&mut ledger, AbilitySlot::C, CastTarget::SelfCast);
            for _ in 0..TICK_HZ {
                checked_step(&mut ledger);
            }
            let wolves: Vec<_> = ledger
                .actors
                .iter()
                .filter_map(|(&id, a)| {
                    (a.alive && a.type_id == Child::FortressMinion.as_raw()).then_some(id)
                })
                .collect();
            assert!(!wolves.is_empty(), "{arena:?}");
            let mut roster = ledger::Roster::observe(&ledger.world, arena, "Fortress");
            let death = ledger.apply_direct_damage(1, 100_000.);
            roster.check(&ledger.world, &death);
            assert_eq!(ledger.world.entities.hp(0), 0.);
            let mut retired = Vec::new();
            for _ in 0..TICK_HZ {
                let events = checked_step(&mut ledger);
                roster.check(&ledger.world, &events);
                assert!(bounty(&events).is_empty());
                for event in events {
                    if let Event::Lifecycle(LifecycleEvent::Death { id, killer }) = event
                        && wolves.contains(&id)
                    {
                        assert_eq!(killer, id);
                        retired.push(id);
                    }
                }
            }
            retired.sort_unstable();
            assert_eq!(retired, wolves, "{arena:?}");
            assert!(wolves.iter().all(|id| !ledger.actors[id].alive));
        }
    }

    #[test]
    fn petal_combustion_retires_only_the_consumed_munion_and_reseeds() {
        let mut ledger = NonHeroLedger::observe(ledger::field("Petal"), "munion", false);
        let origin = ledger.world.entities.position(0);
        cast(&mut ledger, AbilitySlot::A, CastTarget::Point(origin));
        for _ in 0..2 * TICK_HZ {
            checked_step(&mut ledger);
        }
        let id = *ledger
            .actors
            .iter()
            .find(|(_, a)| a.type_id == Child::PetalMinion.as_raw() && a.alive)
            .unwrap()
            .0;
        cast(&mut ledger, AbilitySlot::C, CastTarget::SelfCast);
        let events: Vec<_> = (0..TICK_HZ / 2)
            .flat_map(|_| checked_step(&mut ledger))
            .collect();
        let retirement = Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 });
        assert_eq!(events.iter().filter(|e| **e == retirement).count(), 1);
        assert!(!ledger.actors[&id].alive);
        assert!(
            ledger
                .world
                .active_combat_children()
                .any(|c| c.template == Child::PetalSeed && c.owner == 1)
        );
    }

    #[test]
    fn igniting_goop_keeps_the_child_and_publishes_burning_contacts() {
        let mut ledger = NonHeroLedger::observe(ledger::field("Hero010"), "Goop", false);
        let mut roster = ledger::Roster::observe(&ledger.world, Arena::Aral, "Hero010");
        let point = CastTarget::Point(ledger.world.entities.position(1));
        cast(&mut ledger, AbilitySlot::B, point);
        let mut pool = None;
        let mut burning = false;
        let mut hits = 0;
        for tick in 0..10 * TICK_HZ {
            if tick == TICK_HZ {
                cast(&mut ledger, AbilitySlot::A, point);
            }
            let events = checked_step(&mut ledger);
            roster.check(&ledger.world, &events);
            if let Some(c) = ledger
                .world
                .active_combat_children()
                .find(|c| c.template == Child::SkaarfGoop)
            {
                assert_eq!(*pool.get_or_insert(c.id), c.id);
                if tick < TICK_HZ {
                    assert!(!c.active_phase);
                }
                burning |= c.active_phase;
            }
            hits += events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::SkaarfPoolContact {
                            target: 2,
                            burning: true,
                            ..
                        })
                    )
                })
                .count();
        }
        assert!(
            pool.is_some() && burning && hits > 0,
            "{pool:?} {burning} {hits}"
        );
        assert!(
            ledger
                .world
                .active_combat_children()
                .all(|c| Some(c.id) != pool)
        );
    }

    #[test]
    fn fish_food_snaps_before_periodic_damage_on_both_targets() {
        let mut ledger = NonHeroLedger::observe(ledger::field("Lorelai"), "Fish Food", false);
        let mut roster = ledger::Roster::observe(&ledger.world, Arena::Aral, "Lorelai");
        let point = CastTarget::Point(ledger.world.entities.position(1));
        cast(&mut ledger, AbilitySlot::A, point);
        let mut hits = Vec::new();
        let mut spawned = false;
        for _ in 0..10 * TICK_HZ {
            let events = checked_step(&mut ledger);
            roster.check(&ledger.world, &events);
            spawned |= ledger
                .world
                .active_combat_children()
                .any(|c| c.template == Child::LorelaiFishFood);
            for event in events {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    effect: ImpactEffect::LorelaiFishFood { snap, .. },
                    ..
                }) = event
                {
                    hits.push((target, snap));
                }
            }
        }
        assert!(spawned);
        assert_eq!(&hits[..4], &[(2, true), (4, true), (2, false), (4, false)]);
        assert!(hits[4..].iter().all(|&(_, snap)| !snap));
        assert!(
            !ledger
                .world
                .active_combat_children()
                .any(|c| c.template == Child::LorelaiFishFood)
        );
    }
}

mod hero_contacts {
    use super::*;
    use halcyon_sim::{HealKind, ImpactEffect};
    use ledger::Duel;

    fn damage(d: &mut Duel, amount: f32) -> Vec<Event> {
        let events = d.world.apply_true_damage(d.heroes[0].actor_id, amount);
        d.check(&events);
        events
    }

    #[test]
    fn idris_sells_each_path_independently_without_changing_stamina_capacity() {
        for arena in Arena::ALL {
            let mut w = arena.world_with_heroes(&[(0, "Idris")]);
            w.entities.set_gold(0, STARTING_GOLD);
            let mut run = LedgerRun::from_world(w, arena, 0, "Idris", format!("{arena:?}"));
            let id = run.shadow.actor_id;
            let start = run.shadow.secondary_resource.unwrap();
            assert_eq!(
                run.world.idris_paths_with_crystal_delta(id, 0.),
                (false, false)
            );
            let cp = run.purchase_and_apply(BasicItem::Shatterglass);
            run.assert_frame(&[]);
            assert_eq!(
                run.world.idris_paths_with_crystal_delta(id, 0.),
                (false, true)
            );
            let wp = run.purchase_and_apply(BasicItem::Sorrowblade);
            run.assert_frame(&[]);
            assert_eq!(
                run.world.idris_paths_with_crystal_delta(id, 0.),
                (true, true)
            );
            run.sell_and_apply(cp.granted.instance);
            run.assert_frame(&[]);
            assert_eq!(
                run.world.idris_paths_with_crystal_delta(id, 0.),
                (true, false)
            );
            run.sell_and_apply(wp.granted.instance);
            run.assert_frame(&[]);
            assert_eq!(
                run.world.idris_paths_with_crystal_delta(id, 0.),
                (false, false)
            );
            assert_eq!(run.shadow.secondary_resource, Some(start));
        }
    }

    #[test]
    fn idris_crystal_path_adds_one_component_per_basic_hit() {
        for item in [BasicItem::Shatterglass, BasicItem::Sorrowblade] {
            let mut w = lane_duel("Idris", [1, 1, 1]);
            w.purchase(1, item).unwrap();
            let mut d = face_enemy(w, "Idris");
            d.world.command(1, Command::Attack(2)).unwrap();
            let mut components = 0;
            let mut basics = 0;
            for _ in 0..4 * TICK_HZ {
                for e in d.step() {
                    if let Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        effect,
                        amount,
                        ..
                    }) = e
                    {
                        assert!(amount > 0.);
                        if effect == ImpactEffect::IdrisCrystalAttack {
                            components += 1;
                        } else {
                            basics += 1;
                        }
                    }
                }
                if basics == 2 {
                    break;
                }
            }
            assert_eq!(basics, 2);
            assert_eq!(
                components,
                if item == BasicItem::Shatterglass {
                    2
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn hostile_shimmer_debits_latch_four_portions_and_one_sweep() {
        let mut d = face_enemy(lane_duel("Idris", [1, 1, 1]), "Idris");
        d.cast(AbilitySlot::C, CastTarget::Entity(2));
        let mut contacts = vec![];
        for _ in 0..3 * TICK_HZ {
            for e in d.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    effect,
                    amount,
                    ..
                }) = e
                {
                    contacts.push((effect, amount));
                }
            }
        }
        assert_eq!(contacts[0], (ImpactEffect::IdrisLatch, 1.));
        assert_eq!(contacts.len(), 6);
        assert!(
            contacts[1..5]
                .iter()
                .all(|&(effect, amount)| effect == ImpactEffect::IdrisPulse
                    && amount == contacts[1].1
                    && amount > 0.)
        );
        assert_eq!(contacts[5].0, ImpactEffect::IdrisSweep);
    }

    fn glaive() -> Duel {
        let mut w = lane_duel("Glaive", [1, 1, 1]);
        w.entities.set_hp(0, 300.);
        let mut d = face_enemy(w, "Glaive");
        d.world.entities.set_position(1, Position { x: 1., y: 4. });
        d
    }

    fn next_stack(d: &mut Duel) -> Vec<Event> {
        (0..3 * TICK_HZ)
            .map(|_| d.step())
            .find(|events| {
                events.iter().any(|e| {
                    matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::BloodsongStack { source: 1, .. })
                    )
                })
            })
            .expect("hero basic must grant Bloodsong")
    }

    #[test]
    fn bloodsong_leech_uses_the_count_before_the_hit() {
        let mut d = glaive();
        d.world.command(1, Command::Attack(2)).unwrap();
        for old in 0..3 {
            let events = next_stack(&mut d);
            let mut lost = 0.;
            let mut healed = vec![];
            for e in events {
                match e {
                    Event::Combat(CombatEvent::Damage {
                        target: 2,
                        source: 1,
                        amount,
                        ..
                    }) => lost += amount,
                    Event::Combat(CombatEvent::Heal {
                        target: 1,
                        kind: HealKind::Lifesteal,
                        amount,
                        ..
                    }) => healed.push(amount),
                    Event::HeroAbility(HeroAbilityEvent::BloodsongStack {
                        stacks,
                        lifesteal,
                        ..
                    }) => assert_eq!((stacks, lifesteal), (old + 1, 0.012)),
                    _ => {}
                }
            }
            assert!(lost > 0.);
            if old == 0 {
                assert!(healed.is_empty());
            } else {
                assert_eq!(healed.len(), 1);
                assert!((healed[0] - lost * f32::from(old) * 0.012).abs() < 0.0001);
            }
        }
    }

    #[test]
    fn incoming_basic_builds_bloodsong_without_leeching_the_victim() {
        let mut d = glaive();
        d.world.command(2, Command::Attack(1)).unwrap();
        let events = next_stack(&mut d);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::HeroAbility(HeroAbilityEvent::BloodsongStack {
                attack_source: 2,
                attack_target: 1,
                stacks: 1,
                ..
            })
        )));
        assert!(d.heroes[0].hp < 300.);
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Heal {
                target: 1,
                kind: HealKind::Lifesteal,
                ..
            })
        )));
    }

    #[test]
    fn bloodsong_spends_one_stack_after_three_separate_vamp_credits() {
        let mut d = glaive();
        d.world.command(1, Command::Attack(2)).unwrap();
        next_stack(&mut d);
        d.world.command(1, Command::Stop).unwrap();
        d.cast(AbilitySlot::C, CastTarget::SelfCast);
        let mut hits = vec![];
        let mut credits = vec![];
        let mut spent = vec![];
        for _ in 0..2 * TICK_HZ {
            for e in d.step() {
                match e {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        ..
                    }) => hits.push(d.world.tick),
                    Event::Combat(CombatEvent::Heal {
                        target: 1,
                        amount,
                        kind: HealKind::Lifesteal,
                        ..
                    }) if amount > 0. => credits.push(d.world.tick),
                    Event::HeroAbility(HeroAbilityEvent::BloodsongSpent {
                        source: 1,
                        stacks,
                        lifesteal,
                    }) => spent.push((d.world.tick, stacks, lifesteal)),
                    _ => {}
                }
            }
        }
        assert_eq!(hits.len(), 3);
        assert_eq!(hits, credits);
        assert_eq!(hits[1] - hits[0], TICK_HZ / 5);
        assert_eq!(hits[2] - hits[1], TICK_HZ / 10);
        assert_eq!(spent, [(hits[2] + TICK_HZ / 5, 1, 0.012)]);
    }

    fn arc(enemies: usize) -> (Duel, Vec<f32>) {
        let mut w = lane_duel("Varya", [1, 2, 0]);
        w.entities.set_max_hp(0, 1200.);
        w.entities.set_max_energy(0, 2000.);
        w.entities.set_energy(0, 2000.);
        if enemies == 2 {
            w.entities.set_position(3, Position { x: 5., y: 4. });
        }
        let mut d = face_enemy(w, "Varya");
        d.cast(AbilitySlot::B, CastTarget::SelfCast);
        let mut credits = vec![];
        for tick in 0..TICK_HZ {
            if tick == 4 {
                d.world
                    .command(1, Command::MoveTo(Position { x: 4., y: 4. }))
                    .unwrap();
            }
            for e in d.step() {
                if let Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                    energy,
                    charges,
                    barrier,
                    ..
                }) = e
                {
                    assert_eq!((charges, barrier), (2, 36.));
                    credits.push(energy);
                }
            }
            if !credits.is_empty() {
                break;
            }
        }
        assert_eq!(credits.len(), enemies);
        (d, credits)
    }

    #[test]
    fn arc_at_energy_cap_keeps_second_targets_shield_without_another_opener() {
        let (d, credits) = arc(2);
        assert!(credits[0] > 0.);
        assert_eq!(credits[1], 0.);
        assert_eq!(d.heroes[0].energy, 2000.);
        assert_eq!(d.heroes[0].barrier, 5. * 36.);
    }

    #[test]
    fn partially_spent_arc_expires_on_the_original_deadline() {
        let (mut d, _) = arc(1);
        let deadline = d.world.tick + 2 * TICK_HZ;
        damage(&mut d, 40.);
        while d.world.tick < deadline {
            assert_eq!(d.heroes[0].barrier, 68.);
            d.step();
        }
        assert_eq!(d.heroes[0].barrier, 0.);
        assert_eq!(d.paid[0].barrier_absorbed, 40.);
    }

    #[test]
    fn exact_arc_break_and_followup_in_one_tick_debit_different_pools() {
        let (mut d, _) = arc(1);
        let hp = d.heroes[0].hp;
        damage(&mut d, 108.);
        assert_eq!(d.heroes[0].hp, hp);
        damage(&mut d, 10.);
        assert_eq!(d.heroes[0].hp, hp - 10.);
        assert_eq!(d.paid[0].barrier_absorbed, 108.);
    }

    #[test]
    fn core_charge_cannot_spend_the_last_point_of_health() {
        for (hp, cost) in [(1., 0.), (1.01, 1.01_f32 - 1.), (100., 2.)] {
            let mut w = lane_duel("Alpha", [1, 1, 0]);
            w.entities.set_hp(0, hp);
            let mut d = face_enemy(w, "Alpha");
            d.cast(AbilitySlot::B, CastTarget::Entity(2));
            let events = d.step();
            assert!(
                events.contains(&Event::HeroAbility(
                    HeroAbilityEvent::AlphaCoreChargeStarted {
                        source: 1,
                        health_cost: cost
                    }
                )),
                "{events:?}"
            );
            assert_eq!(d.heroes[0].hp, hp - cost);
        }
    }

    fn termination() -> Duel {
        let mut d = face_enemy(lane_duel("Alpha", [1, 1, 1]), "Alpha");
        d.cast(AbilitySlot::C, CastTarget::SelfCast);
        for _ in 0..TICK_HZ {
            if d.step().iter().any(|e| {
                matches!(
                    e,
                    Event::HeroAbility(HeroAbilityEvent::AlphaTerminationStarted { source: 1, .. })
                )
            }) {
                assert_eq!(d.heroes[0].hp, 1.);
                assert!(d.heroes[0].barrier > 0.);
                return d;
            }
        }
        panic!("no Termination grant");
    }

    #[test]
    fn lethal_during_termination_startup_does_not_consume_reboot_twice() {
        let mut d = termination();
        let deadline = d.world.alpha_detonation_deadline(1).unwrap();
        let barrier = d.heroes[0].barrier;
        damage(&mut d, barrier - 1.);
        assert_eq!(d.heroes[0].barrier, 1.);
        let release = damage(&mut d, 1.);
        assert!(
            release.contains(&Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct {
                source: 1
            }))
        );
        assert!(d.world.tick < deadline);
        assert!(!d.heroes[0].rebooting);
        assert_eq!(d.paid[0].barrier_absorbed, barrier);
        // ARAL 00 #88965..89005: lethal during the half-second
        // explosion startup. The delayed impact cannot consume reboot again.
        damage(&mut d, 1.);
        assert!(d.heroes[0].rebooting);
        let mut resolved = 0;
        while d.world.tick <= deadline {
            resolved += d
                .step()
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::AlphaExplosionResolved { source: 1 })
                    )
                })
                .count();
        }
        assert_eq!(resolved, 1);
        assert_eq!(d.paid[0].reboots_started, 1);
        assert_eq!(d.paid[0].deaths, 0);
    }

    #[test]
    fn timed_termination_then_destroyed_reboot_yields_one_death() {
        let mut d = termination();
        let deadline = d.world.alpha_detonation_deadline(1).unwrap();
        let grant = d.heroes[0].barrier;
        while d.world.tick + 1 < deadline {
            d.step();
        }
        let events = d.world.step();
        assert!(
            events.contains(&Event::HeroAbility(HeroAbilityEvent::AlphaSelfDestruct {
                source: 1
            }))
        );
        // This duel has only the Termination grant. SelfDestruct retires
        // that grant before the delayed blast, without any damage debit.
        d.heroes[0].barrier -= grant;
        d.check(&events);
        assert_eq!(d.heroes[0].barrier, 0.);
        assert_eq!(d.paid[0].barrier_absorbed, 0.);
        for _ in 0..TICK_HZ / 2 {
            assert!(!d.heroes[0].rebooting);
            d.step();
        }
        assert_eq!(d.paid[0].reboots_started, 1);
        let hp = d.heroes[0].hp;
        damage(&mut d, hp);
        assert_eq!(d.paid[0].deaths, 1);
        assert_eq!(d.paid[0].reboots_recovered, 0);
        assert_eq!(d.heroes[0].hp, 0.);
    }
}

mod rise_income {
    use super::*;
    use Credit::*;
    use ledger::Duel;

    #[derive(Debug, PartialEq, Eq)]
    enum Credit {
        Health(u32),
        Gold(u32),
        Xp(u32),
        Energy(u32),
        Level(u8),
    }

    fn subject(hero: &str, items: &[BasicItem], xp: f32) -> Duel {
        let mut w = Arena::SovereignsRise.world_with_heroes(&[(0, hero)]);
        w.configure_solo_rise_owner(0);
        w.entities.set_gold(0, 1000);
        let actor = w.entities[0].id;
        for &item in items {
            w.purchase(actor, item).unwrap();
        }
        w.entities.set_position(0, Position::default());
        w.entities.set_hp(0, 300.);
        w.entities.set_energy(0, 50.);
        w.entities.set_xp(0, xp);
        w.tick = 798;
        Duel::new(w, Arena::SovereignsRise, hero)
    }

    // Expand a fractional pair to the two consecutive 041D operands.
    fn step(d: &mut Duel) -> Vec<Credit> {
        let actor = d.heroes[0].actor_id;
        let mut credits = Vec::new();
        for event in d.step() {
            let Event::Progression(p) = event else {
                continue;
            };
            match p {
                ProgressionEvent::HealthRegenerated { id, delta } if id == actor => {
                    credits.push(Health(delta.to_bits()))
                }
                ProgressionEvent::GoldAward { id, amount, .. } if id == actor => {
                    credits.push(Gold((amount as f32).to_bits()))
                }
                ProgressionEvent::XpGain { id, amount, .. } if id == actor => {
                    credits.push(Xp(amount.to_bits()))
                }
                ProgressionEvent::PassiveIncomePulse { id, gold, xp } if id == actor => {
                    credits.extend([Gold(gold.to_bits()), Xp(xp.to_bits())])
                }
                ProgressionEvent::EnergyRestored { id, amount, .. } if id == actor => {
                    credits.push(Energy(amount.to_bits()))
                }
                ProgressionEvent::Level { id, level } if id == actor => credits.push(Level(level)),
                _ => {}
            }
        }
        assert_eq!(d.heroes[0].hp.to_bits(), d.world.entities.hp(0).to_bits());
        assert_eq!(
            d.heroes[0].energy.to_bits(),
            d.world.entities.energy(0).to_bits()
        );
        credits
    }

    fn payment(d: &mut Duel) -> Vec<Credit> {
        while !(d.world.tick + 1).is_multiple_of(TICK_HZ) {
            assert!(step(d).is_empty());
        }
        let credits = step(d);
        assert_eq!(d.heroes[0].xp.to_bits(), d.world.entities.xp(0).to_bits());
        credits
            .into_iter()
            .filter(|c| matches!(c, Xp(_) | Level(_)))
            .collect()
    }

    #[test]
    fn rise_c65272bb_actor_1517_rounds_each_credit_before_spending() {
        // 03F3 words at chunks 7 and 8, with nine ordinary payments
        // before the pair immediately preceding 0434.
        let mut d = subject("Tony", &[], f32::from_bits(0x427bfffb));
        for _ in 0..9 {
            assert_eq!(payment(&mut d), [Xp(0x3f19999a)]);
        }
        assert_eq!(payment(&mut d), [Xp(0x3f19999a), Level(2)]);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x3f7ffe00);
    }

    #[test]
    fn rise_inara_one_ulp_short_waits_another_second() {
        let mut d = subject("Inara", &[], 68_f32.next_down());
        assert_eq!(payment(&mut d), [Xp(0x3f19999a)]);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x42893332);
        assert_eq!(payment(&mut d), [Xp(0x3f19999a), Level(2)]);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x3f999940);
    }

    #[test]
    fn rise_inara_1219_keeps_the_rounded_carry_at_level_eleven() {
        // Easy +1219, actor 1502. The fifth 041D takes XP just above
        // 212, but only the sixth can trigger level eleven.
        let mut w = Arena::SovereignsRise.world_with_heroes(&[(0, "Inara")]);
        w.configure_solo_rise_owner(0);
        w.entities.set_level(0, 10);
        w.entities.set_xp(0, 209.);
        // Chunk 92 declares the balance immediately before paying at 920 s.
        w.tick = 920 * TICK_HZ - 1;
        let mut d = Duel::new(w, Arena::SovereignsRise, "Inara");
        for word in [0x4351999a, 0x43523334, 0x4352ccce, 0x43536668, 0x43540002] {
            assert_eq!(payment(&mut d), [Xp(0x3f19999a)]);
            assert_eq!(d.heroes[0].xp.to_bits(), word);
        }
        assert_eq!(payment(&mut d), [Xp(0x3f19999a), Level(11)]);
        assert_eq!(d.world.tick, 925 * TICK_HZ);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x3f199c00);
    }

    #[test]
    fn rise_varya_1219_checkpoint_rounding_does_not_advance_the_level() {
        let mut w = Arena::SovereignsRise.world_with_heroes(&[(0, "Varya")]);
        w.configure_solo_rise_owner(0);
        w.entities.set_level(0, 5);
        w.entities.set_xp(0, f32::from_bits(0x430047ae));
        // Begin 23 pulses before the checkpoint, including the 430.00
        // payment immediately after the 03F3 declaration.
        w.tick = 430 * TICK_HZ - 48;
        let mut d = Duel::new(w, Arena::SovereignsRise, "Varya");
        for pulse in 1..=64 {
            assert!(step(&mut d).is_empty());
            let credits = step(&mut d);
            assert!(credits.contains(&Xp(0x3d75c290)));
            assert_eq!(credits.contains(&Level(6)), pulse == 64);
            assert_eq!(d.world.entities.level(0), if pulse < 64 { 5 } else { 6 });
            if pulse == 23 {
                let w = &d.world;
                let (_, pending) = w.pending_passive_income(w.entities.view(0));
                assert_eq!((w.entities.xp(0) + pending).to_bits(), 0x4301a8f6);
            }
        }
        assert_eq!(d.world.tick, 434 * TICK_HZ);
    }

    #[test]
    fn rise_second_cost_cannot_borrow_the_same_payment() {
        let mut d = subject("Inara", &[], 151.75);
        assert_eq!(payment(&mut d), [Xp(0x3f19999a), Level(2)]);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x42a8b334);
        assert_eq!(payment(&mut d), [Xp(0x3f19999a), Level(3)]);
        assert_eq!(d.heroes[0].xp.to_bits(), 0x3f733380);
    }

    #[test]
    fn baron_c65272bb_10579_pays_health_before_non_leveling_income() {
        let mut d = subject("Baron", &[], 0.);
        assert!(step(&mut d).is_empty());
        assert_eq!(
            step(&mut d),
            [
                Health(0x408947ae),
                Gold(0x40400000),
                Xp(0x3f19999a),
                Energy(0x40f570a4)
            ]
        );
        for _ in 801..820 {
            assert!(step(&mut d).is_empty());
        }
    }

    #[test]
    fn varya_c65272bb_10342_repeats_all_four_operands_every_two_ticks() {
        let mut d = subject("Varya", &[BasicItem::CrystalBit; 2], 0.);
        let gold = d.world.entities.gold(0);
        for tick in (800..=820).step_by(2) {
            assert!(step(&mut d).is_empty());
            assert_eq!(
                step(&mut d),
                [
                    Health(0x3e8fdf3b),
                    Gold(0x3e99999a),
                    Xp(0x3d75c290),
                    Energy(0x40666667)
                ]
            );
            assert_eq!(d.world.tick, tick);
            assert_eq!(
                d.world.entities.gold(0),
                gold + if tick == 820 { 6 } else { 3 }
            );
        }
    }

    #[test]
    fn inara_c65272bb_24514_credits_old_pools_before_level_two() {
        let mut d = subject("Inara", &[BasicItem::StormguardBanner], 68.);
        let before = d.heroes[0].max_hp;
        assert!(step(&mut d).is_empty());
        assert_eq!(
            step(&mut d),
            [
                Health(0x40700000),
                Gold(0x40400000),
                Xp(0x3f19999a),
                Energy(0x4021eb85),
                Level(2)
            ]
        );
        // units_full.json gives Inara 137 HP per level. The 041C/39
        // operand at #24519 sets the next XP threshold.
        assert_eq!(d.heroes[0].max_hp - before, 137.);
        assert_eq!(d.world.native_xp_required(2).unwrap().to_bits(), 0x42a80000);
    }
}

#[test]
fn varya_pulses_fund_a_level_before_the_remaining_xp_and_gold_settle() {
    // Rise c65272bb: ten 0.3 / 0.06 pairs per second. The third
    // pulse triggers the level earned by the first two.
    let mut w = Arena::SovereignsRise.world_with_heroes(&[(0, "Varya")]);
    w.tick = 39 * TICK_HZ;
    w.entities.set_xp(0, 67.9);
    let before = w.entities.gold(0);
    let mut roster = ledger::Roster::observe(&w, Arena::SovereignsRise, "Varya");
    for tick in 1..=TICK_HZ {
        let events = w.step();
        roster.check(&w, &events);
        assert_eq!(w.entities.level(0), if tick < 6 { 1 } else { 2 });
        assert_eq!(
            w.entities.gold(0),
            before + if tick == TICK_HZ { 3 } else { 0 }
        );
    }
    assert!((w.entities.xp(0) - 0.5).abs() < 1e-5);
}

mod lane_credits {
    use super::*;
    use EntityTemplate::{LeadMinion as Siege, TankMinion as Tank};

    // Collapse kills the selected wave in one frame. All six shadow clients
    // replay every step, including passive income and the shared XP.
    fn collapse(wave: &[EntityTemplate], allies: &[usize], expected: &[(u32, f32, u16)]) {
        let mut w = Arena::Aral.world_with_heroes(&[(0, "Celeste")]);
        w.entities.set_ability_ranks(0, [1; 3]);
        let center = Position { x: 0., y: 4. };
        w.entities.set_position(0, center);
        for &seat in allies {
            w.entities.set_position(seat, center);
        }
        let mut targets = Vec::new();
        for (wave_index, &template) in wave.iter().enumerate() {
            // Spawn the native slot so its physiology supplies the bounty.
            let offset = if template == Siege { 2 } else { 0 };
            let interval = 23 * TICK_HZ + 1;
            w.tick = ARAL_PREP_TICKS + wave_index as u64 * interval + offset * TICK_HZ - 1;
            let start = w.entities.len();
            w.step();
            let i = (start..w.entities.len())
                .find(|&i| w.entities[i].team == 1 && w.entities[i].type_id == template.as_raw())
                .unwrap();
            targets.push(i);
        }
        w.tick += 5 * TICK_HZ;
        for &i in &targets {
            w.entities.set_hp(i, 1.);
        }
        let mut roster = ledger::Roster::observe(&w, Arena::Aral, "Celeste");
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(center),
            },
        )
        .unwrap();
        for _ in 0..2 * TICK_HZ {
            for &i in &targets {
                w.entities.set_position(i, center);
            }
            let events = w.step();
            roster.check(&w, &events);
            let credits: Vec<_> = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Progression(ProgressionEvent::AmbientGold { id, payout }) => {
                        let grant = w.ambient_gold(id).unwrap().nominal(payout).unwrap();
                        Some((id, payout.gold(), grant.stacks()))
                    }
                    _ => None,
                })
                .collect();
            if !credits.is_empty() {
                assert_eq!(credits, expected);
                // ff8a37e1 #86505 and 8033dd36 #37973: compare the
                // nominal 048D balance, rounded stack count and credited
                // 041D wallet independently for every recipient.
                let mut totals = BTreeMap::<u32, (f32, u16, f32)>::new();
                for &(actor, credit, stacks) in expected {
                    let nominal = match stacks {
                        53 => 52.5,
                        120 => 120.,
                        _ => panic!("unexpected lane award"),
                    };
                    let entry = totals.entry(actor).or_default();
                    entry.0 += nominal;
                    entry.1 += stacks;
                    entry.2 += credit;
                }
                for (actor, (nominal, stacks, credited)) in totals {
                    let account = w.ambient_gold(actor).unwrap();
                    assert_eq!(account.total(), nominal);
                    assert_eq!(account.stacks, stacks);
                    assert_eq!(account.half_coin, credited.fract() != 0.);
                    assert_eq!(
                        w.player_score(actor)
                            .unwrap()
                            .gold_income
                            .lane_proximity_awards,
                        credited as u64
                    );
                    let awards: Vec<_> = account.active(w.tick).collect();
                    assert_eq!(awards[0].stack_instance, account.first_instance);
                    assert_eq!(awards.iter().map(|p| p.gold()).sum::<f32>(), nominal);
                    let expiry = w.tick + TICK_HZ / 4;
                    assert_eq!(account.active(expiry - 1).count(), awards.len());
                    assert_eq!(account.active(expiry).count(), 0);
                }
                assert_eq!(credits.len(), wave.len());
                return;
            }
        }
        panic!("no shared lane credits");
    }

    #[test]
    fn two_sieges_after_a_tank_carry_half_a_credited_coin() {
        collapse(
            &[Tank, Siege, Siege],
            &[2],
            &[(3, 52.5, 53), (3, 52.5, 120), (3, 52.5, 120)],
        );
    }

    #[test]
    fn tank_after_siege_contributes_half_a_nominal_coin_only() {
        collapse(&[Siege, Tank], &[4], &[(5, 120., 120), (5, 120., 53)]);
    }

    #[test]
    fn equal_tank_credits_round_each_stack_before_adding() {
        collapse(&[Tank, Tank], &[4], &[(5, 52.5, 53), (5, 52.5, 53)]);
    }

    #[test]
    fn siege_first_reselects_the_poorer_wallet_even_after_two_half_shares() {
        collapse(
            &[Siege, Tank, Siege, Tank],
            &[2, 4],
            &[(5, 120., 120), (3, 52.5, 53), (3, 52.5, 120), (3, 52.5, 53)],
        );
    }

    #[test]
    fn siege_after_tank_pays_two_halves_and_grants_173_stacks() {
        collapse(&[Tank, Siege], &[2], &[(3, 52.5, 53), (3, 52.5, 120)]);
    }

    #[test]
    fn siege_before_two_tanks_pays_three_whole_credits() {
        collapse(
            &[Siege, Tank, Tank],
            &[2],
            &[(3, 120., 120), (3, 120., 53), (3, 120., 53)],
        );
    }

    #[test]
    fn two_wallets_keep_separate_active_grants_and_reselect_by_actual_income() {
        collapse(
            &[Tank, Siege, Siege, Tank],
            &[2, 4],
            &[(5, 52.5, 53), (3, 120., 120), (5, 52.5, 120), (5, 52.5, 53)],
        );
    }
}

mod cast_accounting {
    use super::*;
    use ledger::Duel;

    fn duel(hero: &str) -> Duel {
        face_enemy(lane_duel(hero, [1; 3]), hero)
    }

    fn point(x: f32) -> CastTarget {
        CastTarget::Point(Position { x, y: 4. })
    }

    fn released_slot(events: &[Event], slot: AbilitySlot) -> bool {
        events.iter().any(|e| {
            matches!(e, Event::Combat(CombatEvent::CastReleased {
                source: 1, slot: actual, ..
            }) if *actual == slot)
        })
    }

    fn cast(d: &mut Duel, slot: AbilitySlot, target: CastTarget) -> Vec<Event> {
        d.cast(slot, target);
        let mut events = vec![];
        for _ in 0..3 * TICK_HZ {
            let frame = d.step();
            let released = released_slot(&frame, slot);
            events.extend(frame);
            if released {
                return events;
            }
        }
        panic!("missing {slot:?} release");
    }

    fn impacts(events: &[Event]) -> Vec<f32> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount,
                    ..
                }) => Some(*amount),
                _ => None,
            })
            .collect()
    }

    fn assert_payment(events: &[Event], expected: f32) {
        let costs: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Combat(
                    CombatEvent::CastStarted {
                        source: 1,
                        energy_spent: Some(cost),
                        ..
                    }
                    | CombatEvent::CastReleased {
                        source: 1,
                        energy_spent: Some(cost),
                        ..
                    },
                ) => Some(*cost),
                _ => None,
            })
            .collect();
        assert_eq!(costs, [expected]);
    }

    mod release_controllers {
        use super::*;
        use halcyon_sim::SimBuffKind::*;

        fn setup(arena: Arena, hero: &str, rank: u8) -> Duel {
            let mut w = arena.world_with_heroes(&[(0, hero)]);
            if arena == Arena::SovereignsRise {
                w.configure_solo_rise_owner(0);
            }
            if arena == Arena::Blitz {
                w.tick = BLITZ_PREP_TICKS;
            }
            w.entities.set_ability_ranks(0, [rank, 0, 0]);
            w.entities.set_position(0, Position { x: 0., y: 4. });
            Duel::new(w, arena, hero)
        }

        fn self_cast(arena: Arena, hero: &str, rank: u8, cost: f32) {
            let mut d = setup(arena, hero, rank);
            let mut events = cast(&mut d, AbilitySlot::A, CastTarget::SelfCast);
            assert_payment(&events, cost);
            let ylva = hero == "Ylva";
            let expected = if ylva {
                [
                    (YlvaChargeControl, 6.),
                    (YlvaCharging, if rank == 5 { 1.2 } else { 1.6 }),
                ]
            } else {
                [(TonyAChargedAttack1, 4.), (TonyASpeedBoostAndDamage, 4.)]
            };
            let active = d.world.active_actor_buffs(1);
            for (kind, duration) in expected {
                let rows: Vec<_> = active
                    .iter()
                    .filter(|b| b.kind == kind)
                    .map(|b| (b.source, b.target, b.remaining_seconds))
                    .collect();
                assert_eq!(rows, [(1, 1, duration)]);
            }
            if ylva {
                assert_eq!(d.world.ylva_charge_slow(0), Some((0.3, true)));
                assert_eq!(d.world.actor_move_speed_snapshot(0).pct_amp, -0.3);
            } else {
                assert_eq!(
                    d.world.cooldown_follows_effect(0, AbilitySlot::A),
                    arena == Arena::SovereignsRise
                );
            }
            // Automatic timeout, including the full-charge transition, must
            // never bill another cast or leave the first punch armed.
            let lifetime = if ylva { 6 } else { 4 } * TICK_HZ;
            events.extend((0..=lifetime).flat_map(|_| d.step()));
            assert_payment(&events, cost);
            assert!(impacts(&events).is_empty());
            if ylva {
                assert_eq!(d.world.ylva_charge_slow(0), Some((0.3, false)));
                assert_eq!(d.world.actor_move_speed_snapshot(0).pct_amp, 0.);
            }
            assert!(!d.world.active_actor_buffs(1).iter().any(|b| matches!(
                b.kind,
                YlvaChargeControl
                    | YlvaCharging
                    | YlvaCharged
                    | TonyAChargedAttack1
                    | TonyASpeedBoostAndDamage
            )));
        }

        fn harmony(arena: Arena, rank: u8, cost: f32, amount: f32, aligned: bool) {
            let mut d = setup(arena, "Viola", rank);
            let ally = if arena == Arena::SovereignsRise { 1 } else { 2 };
            d.world.entities.set_position(
                ally,
                Position {
                    x: 3.,
                    y: if aligned { 4. } else { 6. },
                },
            );
            d.heroes[1] = ShadowHero::observe(&d.world, arena, ally, "Ringo");
            d.cast(AbilitySlot::A, CastTarget::Point(Position { x: 6., y: 4. }));
            let mut events = Vec::new();
            let mut deadline = None;
            for _ in 0..11 * TICK_HZ {
                let frame = d.world.step();
                if released_slot(&frame, AbilitySlot::A) {
                    assert!(deadline.replace(d.world.tick + 10 * TICK_HZ).is_none());
                    d.heroes[0].barrier = amount;
                    if aligned {
                        d.heroes[1].barrier = amount;
                    }
                }
                if deadline == Some(d.world.tick) {
                    for hero in &mut d.heroes {
                        hero.barrier = 0.;
                    }
                }
                d.check(&frame);
                events.extend(frame);
                for (seat, recipient) in [(0, true), (ally, aligned)] {
                    let actor = d.world.entities[seat].id;
                    let barriers: Vec<_> = d
                        .world
                        .active_actor_buffs(actor)
                        .into_iter()
                        .filter(|b| b.kind == Barrier)
                        .map(|b| (b.source, b.target, b.remaining_seconds))
                        .collect();
                    if let Some(end) = deadline.filter(|&end| recipient && d.world.tick < end) {
                        assert_eq!(
                            barriers,
                            [(1, actor, (end - d.world.tick) as f32 / TICK_HZ as f32)]
                        );
                    } else {
                        assert!(barriers.is_empty());
                    }
                }
            }
            assert!(deadline.is_some_and(|end| end < d.world.tick));
            assert_payment(&events, cost);
        }

        macro_rules! arena_cases {
            ($mode:ident, $arena:ident) => {
                mod $mode {
                    use super::*;
                    const MODE: Arena = Arena::$arena;
                    #[test]
                    fn ylva_opening() {
                        self_cast(MODE, "Ylva", 1, 25.);
                    }
                    #[test]
                    fn ylva_rank_three() {
                        self_cast(MODE, "Ylva", 3, 35.);
                    }
                    #[test]
                    fn ylva_faster_overdrive() {
                        self_cast(MODE, "Ylva", 5, 45.);
                    }
                    #[test]
                    fn tony_opening() {
                        self_cast(MODE, "Tony", 1, 40.);
                    }
                    #[test]
                    fn tony_rank_three() {
                        self_cast(MODE, "Tony", 3, 50.);
                    }
                    #[test]
                    fn tony_overdrive() {
                        self_cast(MODE, "Tony", 5, 60.);
                    }
                    #[test]
                    fn harmony_self_only() {
                        harmony(MODE, 1, 20., 50., false);
                    }
                    #[test]
                    fn harmony_shared() {
                        harmony(MODE, 3, 30., 120., true);
                    }
                    #[test]
                    fn ylva_rank_two() {
                        self_cast(MODE, "Ylva", 2, 30.);
                    }
                    #[test]
                    fn ylva_rank_four() {
                        self_cast(MODE, "Ylva", 4, 40.);
                    }
                    #[test]
                    fn tony_rank_two() {
                        self_cast(MODE, "Tony", 2, 45.);
                    }
                    #[test]
                    fn tony_rank_four() {
                        self_cast(MODE, "Tony", 4, 55.);
                    }
                    #[test]
                    fn harmony_rank_one_shared() {
                        harmony(MODE, 1, 20., 50., true);
                    }
                    #[test]
                    fn harmony_rank_two_self_only() {
                        harmony(MODE, 2, 25., 85., false);
                    }
                    #[test]
                    fn harmony_rank_two_shared() {
                        harmony(MODE, 2, 25., 85., true);
                    }
                    #[test]
                    fn harmony_rank_three_self_only() {
                        harmony(MODE, 3, 30., 120., false);
                    }
                    #[test]
                    fn harmony_rank_four_self_only() {
                        harmony(MODE, 4, 35., 155., false);
                    }
                    #[test]
                    fn harmony_rank_four_shared() {
                        harmony(MODE, 4, 35., 155., true);
                    }
                    #[test]
                    fn harmony_rank_five_self_only() {
                        harmony(MODE, 5, 40., 225., false);
                    }
                    #[test]
                    fn harmony_overdrive() {
                        harmony(MODE, 5, 40., 225., true);
                    }
                }
            };
        }

        arena_cases!(fold, HalcyonFold);
        arena_cases!(aral, Aral);
        arena_cases!(blitz, Blitz);
        arena_cases!(solo, SovereignsRise);
    }

    // Rank two energy rows from abilities.json. Reconcile every frame,
    // including delayed hits, periodic effects and expiration.
    fn ranked_payment(
        hero: &str,
        slot: AbilitySlot,
        target: CastTarget,
        cost: f32,
        ticks: u64,
    ) -> Vec<f32> {
        let mut d = face_enemy(lane_duel(hero, [2; 3]), hero);
        let mut events = cast(&mut d, slot, target);
        assert_payment(&events, cost);
        events.extend((0..ticks).flat_map(|_| d.step()));
        assert_payment(&events, cost);
        impacts(&events)
    }

    // A refused cast must leave the same charge available for the paid run.
    fn exact_balance(
        hero: &str,
        slot: AbilitySlot,
        target: CastTarget,
        cost: f32,
        ticks: u64,
    ) -> Vec<f32> {
        let mut w = lane_duel(hero, [5, 5, 3]);
        for (i, x) in [(0, 0.), (1, 3.)] {
            w.entities.set_position(i, Position { x, y: 4. });
        }
        // Admission permits a 0.01 energy margin. Exercise the first float
        // outside that margin, then pay from the exact rank cost.
        let refused = (cost - 0.01).next_down();
        w.entities.set_energy(0, refused);
        assert!(w.command(1, Command::Cast { slot, target }).is_err());
        assert_eq!(w.entities.energy(0), refused);
        w.entities.set_energy(0, cost);
        let mut d = Duel::new(w, Arena::Aral, hero);
        let mut events = cast(&mut d, slot, target);
        assert_eq!(d.heroes[0].energy, 0.);
        assert_payment(&events, cost);
        events.extend((0..ticks).flat_map(|_| d.step()));
        assert_payment(&events, cost);
        impacts(&events)
    }

    #[test]
    fn shimmer_blade_pays_before_the_blink_window() {
        let hits = exact_balance("Anka", AbilitySlot::A, point(5.), 60., 60);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn knife_fan_pays_once_for_overlapping_daggers() {
        let hits = exact_balance("Anka", AbilitySlot::B, point(5.), 70., 20);
        assert!(hits.len() > 1, "{hits:?}");
    }

    #[test]
    fn plasma_driver_whiff_spends_the_last_energy() {
        let hits = exact_balance("Kinetic", AbilitySlot::A, point(-7.), 35., 20);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn charged_blast_pays_before_homing_contact() {
        // The one-second channel crosses an ARAL recovery pulse.
        let hits = ranked_payment("Kinetic", AbilitySlot::C, CastTarget::Entity(2), 100., 30);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn aces_high_without_crystal_power_pays_for_one_weapon_hit() {
        let hits = exact_balance("Gwen", AbilitySlot::C, point(6.), 70., 35);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn gust_miss_cannot_refund_the_last_energy() {
        let hits = exact_balance("Karas", AbilitySlot::A, point(-6.), 80., 25);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn devils_dust_spends_once_for_the_whole_volley() {
        let hits = exact_balance("Karas", AbilitySlot::C, point(6.), 160., 65);
        assert!(hits.len() > 1, "{hits:?}");
    }

    #[test]
    fn rebuke_charges_once_before_contact_and_displacement() {
        let hits = exact_balance("Silvernail", AbilitySlot::C, point(6.), 80., 35);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn mystic_missile_pays_before_the_mark_is_applied() {
        let hits = exact_balance("Magnus", AbilitySlot::A, point(6.), 60., 30);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn light_ribbon_prepays_its_root() {
        let hits = exact_balance("Malene", AbilitySlot::A, point(6.), 35., 40);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn glimmershot_miss_does_not_charge_for_splash() {
        let hits = exact_balance("Kestrel", AbilitySlot::A, point(-6.), 50., 25);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn charged_shot_expiry_cannot_refund_the_charge() {
        let hits = exact_balance("Ylva", AbilitySlot::A, CastTarget::SelfCast, 45., 130);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn binding_light_at_exact_cost_pays_once_through_root() {
        let hits = exact_balance("Flicker", AbilitySlot::A, point(3.), 70., 45);
        assert!(hits.len() > 1, "{hits:?}");
    }
    #[test]
    fn holy_nova_uses_the_last_energy_before_the_stun() {
        assert_eq!(
            exact_balance("Grace", AbilitySlot::B, CastTarget::SelfCast, 120., 25).len(),
            1
        );
    }
    #[test]
    fn chill_winds_uses_the_last_energy_before_the_root() {
        assert_eq!(
            exact_balance("Reim", AbilitySlot::B, CastTarget::SelfCast, 80., 10).len(),
            1
        );
    }
    #[test]
    fn overwhelm_has_no_second_debit_when_haste_ends() {
        assert_eq!(
            exact_balance("Yates", AbilitySlot::B, CastTarget::SelfCast, 80., 35).len(),
            1
        );
    }
    #[test]
    fn suppressing_fire_completes_all_six_pulses_at_zero_energy() {
        assert_eq!(
            exact_balance("SAW", AbilitySlot::B, point(6.), 80., 42).len(),
            6
        );
    }
    #[test]
    fn big_red_button_keeps_pulsing_after_the_final_debit() {
        let hits = exact_balance("Joule", AbilitySlot::C, point(6.), 150., 32);
        assert!(!hits.is_empty() && hits.iter().all(|&n| n > 0.));
    }
    #[test]
    fn binding_mine_detonates_after_spending_the_entire_balance() {
        assert_eq!(
            exact_balance("Ylva", AbilitySlot::C, point(3.), 70., 80).len(),
            1
        );
    }
    #[test]
    fn a_missed_rebuke_does_not_restore_the_last_energy() {
        assert!(exact_balance("Silvernail", AbilitySlot::C, point(-6.), 80., 25).is_empty());
    }
    #[test]
    fn a_lone_stake_expires_without_a_second_debit() {
        assert!(exact_balance("Silvernail", AbilitySlot::A, point(-6.), 50., 145).is_empty());
    }
    #[test]
    fn barrage_runs_to_expiry_without_energy_for_another_shot() {
        assert!(exact_balance("Skye", AbilitySlot::A, point(-6.), 80., 75).is_empty());
    }

    // Enemy-view debits in 36d93919, 8454884c and 8033dd36. Reconcile
    // both ledgers through the walk, release, then both legs of Mystic Binding.
    fn walking_payment(hero: &str, slot: AbilitySlot, rank: u8, cost: f32, aim: f32, hits: usize) {
        let mut ranks = [0; 3];
        ranks[slot as usize] = rank;
        let mut d = face_enemy(lane_duel(hero, ranks), hero);
        d.world
            .command(1, Command::MoveTo(Position { x: 8., y: 4. }))
            .unwrap();
        d.step();
        assert!(d.world.entities.movement_step(0, d.world.tick).is_some());
        let balance = d.heroes[0].energy;
        let mut events = cast(&mut d, slot, point(aim));
        assert_payment(&events, cost);
        assert_eq!(d.heroes[0].energy, balance - cost);
        events.extend((0..2 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, cost);
        assert_eq!(impacts(&events).len(), hits, "{hero} {slot:?}");
    }

    #[test]
    fn walking_bad_mojo_rank_two_pays_through_contact() {
        walking_payment("Baptiste", AbilitySlot::A, 2, 45., 5., 1);
    }

    #[test]
    fn walking_bad_mojo_rank_three_pays_on_a_miss() {
        walking_payment("Baptiste", AbilitySlot::A, 3, 50., -5., 0);
    }

    #[test]
    fn walking_mystic_missile_rank_two_miss_keeps_the_debit() {
        walking_payment("Magnus", AbilitySlot::A, 2, 45., -6., 0);
    }

    #[test]
    fn walking_mystic_missile_rank_three_does_not_rebill_the_mark() {
        walking_payment("Magnus", AbilitySlot::A, 3, 50., 6., 1);
    }

    #[test]
    fn walking_mystic_binding_pays_once_across_both_contacts() {
        walking_payment("Magnus", AbilitySlot::B, 2, 70., 5., 2);
    }

    #[test]
    fn walking_twister_rank_three_charges_once_on_crossing() {
        walking_payment("Karas", AbilitySlot::B, 3, 80., 6., 1);
    }

    #[test]
    fn walking_twister_overdrive_miss_keeps_the_full_payment() {
        walking_payment("Karas", AbilitySlot::B, 5, 100., -6., 0);
    }

    #[test]
    fn walking_heliogenesis_charges_before_the_star_hits() {
        walking_payment("Celeste", AbilitySlot::A, 3, 40., 3., 1);
    }

    #[test]
    fn thunder_strike_pays_once_for_a_piercing_hit() {
        let hits = ranked_payment("Joule", AbilitySlot::B, point(6.), 55., TICK_HZ);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn scorcher_miss_has_no_secondary_damage_or_refund() {
        let hits = ranked_payment("Reza", AbilitySlot::A, point(-6.), 45., TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn buckshot_facing_away_still_pays_the_rank_two_cost() {
        let hits = ranked_payment("Gwen", AbilitySlot::A, point(-6.), 55., TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn jump_jets_landing_does_not_debit_the_startup_twice() {
        let hits = ranked_payment("Baron", AbilitySlot::B, point(-6.), 140., 2 * TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn caustic_blessing_miss_keeps_one_payment_through_expiry() {
        let hits = ranked_payment("Silvernail", AbilitySlot::B, point(-6.), 45., 5 * TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn unopened_grenade_expires_without_a_second_debit() {
        let hits = ranked_payment("Warhawk", AbilitySlot::B, point(-6.), 45., 6 * TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn single_barrage_target_pays_once_through_automatic_launch() {
        let hits = ranked_payment("Warhawk", AbilitySlot::C, point(-7.), 125., 4 * TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn drifting_dark_miss_pays_once_through_the_field_travel() {
        let hits = ranked_payment("Samuel", AbilitySlot::B, point(-9.), 160., 8 * TICK_HZ);
        assert!(hits.is_empty());
    }

    #[test]
    fn porcupine_mortar_consumes_one_charge_before_impact() {
        let hits = ranked_payment("Baron", AbilitySlot::A, point(3.), 30., 30);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn orbital_strike_miss_keeps_the_full_debit() {
        let hits = ranked_payment("Baron", AbilitySlot::C, point(-7.), 125., 65);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn binding_light_miss_pays_for_the_field_once() {
        let hits = ranked_payment("Flicker", AbilitySlot::A, point(-5.), 40., 45);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn mooncloak_pays_once_for_the_entire_team() {
        let hits = ranked_payment("Flicker", AbilitySlot::C, CastTarget::SelfCast, 100., 201);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn pack_summon_pays_once_for_all_wolves() {
        let d = face_enemy(lane_duel("Fortress", [2; 3]), "Fortress");
        let events = fortified_hit(d, AbilitySlot::C, CastTarget::SelfCast, 425.);
        assert_payment(&events, 140.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn holy_nova_stun_spends_once_on_contact() {
        let hits = ranked_payment("Grace", AbilitySlot::B, CastTarget::SelfCast, 90., 21);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn ishtar_blades_share_one_ultimate_debit() {
        let hits = ranked_payment("Ishtar", AbilitySlot::C, CastTarget::SelfCast, 125., 5);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn big_red_button_miss_still_pays_for_all_pulses() {
        let hits = ranked_payment("Joule", AbilitySlot::C, point(-6.), 125., 31);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn acrobounce_first_hop_pays_before_the_recast_window() {
        let d = face_enemy(lane_duel("Ozo", [2; 3]), "Ozo");
        let recovery = 1.17 + f32::from(d.heroes[0].level - 1) * (0.13 / 11.);
        let events = fortified_hit(d, AbilitySlot::B, CastTarget::Entity(2), 50. * recovery);
        assert_payment(&events, 100.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn trampoline_pays_once_for_seed_movement_and_bonuses() {
        let hits = ranked_payment("Petal", AbilitySlot::B, point(-6.), 85., 20);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn chill_winds_spends_once_at_close_range() {
        let hits = ranked_payment("Reim", AbilitySlot::B, CastTarget::SelfCast, 65., 5);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn scorcher_charges_once_for_the_projectile_and_mark() {
        let hits = ranked_payment("Reza", AbilitySlot::A, point(6.), 45., 15);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn twirling_silver_expiry_does_not_refund_the_cast() {
        let hits = ranked_payment("Ringo", AbilitySlot::B, CastTarget::SelfCast, 45., 81);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn overwhelm_stun_and_speed_share_one_debit() {
        let hits = ranked_payment("Yates", AbilitySlot::B, CastTarget::SelfCast, 65., 32);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn suppressing_fire_miss_spends_rank_two_energy_once_for_the_entire_channel() {
        let mut d = face_enemy(lane_duel("SAW", [1, 2, 1]), "SAW");
        let mut events = cast(&mut d, AbilitySlot::B, point(-6.));
        for _ in 0..2 * TICK_HZ {
            events.extend(d.step());
        }
        assert_payment(&events, 50.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.heroes[1].hp, d.heroes[1].max_hp);
    }

    #[test]
    fn gythian_wall_spends_stamina_on_a_miss_without_spending_energy() {
        let mut d = duel("Lance");
        let events = cast(&mut d, AbilitySlot::B, point(-4.));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        delta: -30.,
                        ..
                    })
                ))
                .count(),
            1
        );
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn lotus_strike_recast_does_not_repeat_the_opener_debit() {
        let mut d = duel("Kensei");
        let first = cast(&mut d, AbilitySlot::A, point(3.));
        assert_payment(&first, 25.);
        assert_eq!(impacts(&first).len(), 1);
        for _ in 0..TICK_HZ / 2 {
            d.step();
        }
        let next = cast(&mut d, AbilitySlot::A, point(0.));
        assert!(impacts(&next).is_empty());
        let mut sequence = first;
        sequence.extend(next);
        assert_payment(&sequence, 25.);
    }

    #[test]
    fn leo_landing_pays_equal_energy_on_contact_and_on_a_miss() {
        for (x, hits) in [(3., 1), (-4., 0)] {
            let mut d = duel("Leo");
            let events = cast(&mut d, AbilitySlot::B, point(x));
            assert_payment(&events, 40.);
            assert_eq!(impacts(&events).len(), hits);
        }
    }

    #[test]
    fn tony_taunt_hits_once_after_a_single_rank_two_charge() {
        let mut d = face_enemy(lane_duel("Tony", [1, 2, 1]), "Tony");
        let mut events = cast(&mut d, AbilitySlot::B, point(3.));
        // The forced counterattack triggers Come At Me after damage.
        // c65272bb: 60 + 22 per additional level without bonus HP.
        let mut grants = 0;
        for _ in 0..TICK_HZ {
            let frame = d.world.step();
            d.world.verify_shield_states_synced().unwrap();
            let mut errors = Vec::new();
            for (hero, coverage) in d.heroes.iter_mut().zip(&mut d.paid) {
                for event in &frame {
                    hero.apply(&d.world, event, "Trash Talk", coverage, &mut errors);
                    if hero.actor_id == 1
                        && matches!(event,
                        Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if buff.target == 1 && buff.kind == halcyon_sim::SimBuffKind::Barrier)
                    {
                        grants += 1;
                        hero.barrier = 60. + 22. * f32::from(hero.level - 1);
                    }
                }
                hero.compare(&d.world, "Trash Talk", true, &mut errors);
            }
            assert!(errors.is_empty(), "{errors:?}");
            events.extend(frame);
        }
        assert_eq!(grants, 1);
        assert_payment(&events, 90.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.heroes[1].hp < d.heroes[1].max_hp);
    }

    #[test]
    fn grumpjaw_eats_once_without_a_second_charge_while_holding_the_victim() {
        let mut d = duel("Grumpjaw");
        let mut events = cast(&mut d, AbilitySlot::C, CastTarget::Entity(2));
        for _ in 0..TICK_HZ {
            events.extend(d.step());
        }
        assert_payment(&events, 50.);
        assert_eq!(impacts(&events).len(), 1);
        assert_eq!(d.paid[1].deaths, 0);
    }

    #[test]
    fn x_retsu_credits_one_burst_and_three_wound_pulses() {
        let mut d = duel("Sayoc");
        let mut events = cast(&mut d, AbilitySlot::C, CastTarget::Entity(2));
        for _ in 0..3 * TICK_HZ + 1 {
            events.extend(d.step());
        }
        assert_payment(&events, 80.);
        let hits = impacts(&events);
        assert_eq!(hits.len(), 4);
        assert!(hits[0] > hits[1]);
        assert_eq!(hits[1..], [hits[1]; 3]);
    }

    #[test]
    fn shin_unempowered_cast_charges_once_and_only_damages_near_the_destination() {
        for (x, hits) in [(3., 1), (-5., 0)] {
            let mut d = duel("Shin");
            let events = cast(&mut d, AbilitySlot::C, point(x));
            assert_payment(&events, 100.);
            assert_eq!(impacts(&events).len(), hits);
        }
    }

    #[test]
    fn rocket_leap_outer_ring_pays_half_the_center_hit() {
        let hit = |x| {
            let mut d = duel("Joule");
            let events = cast(&mut d, AbilitySlot::A, point(x));
            let hits = impacts(&events);
            assert_eq!(hits.len(), 1);
            assert!(d.heroes[0].energy < d.heroes[0].max_energy);
            hits[0]
        };
        let center = hit(3.);
        assert!(center > 0.);
        assert_eq!(hit(6.), center * 0.5);
    }

    #[test]
    fn rocket_leap_outside_knockback_still_charges_energy() {
        let mut d = duel("Joule");
        let before = d.heroes[0].energy;
        let events = cast(&mut d, AbilitySlot::A, point(8.));
        assert!(impacts(&events).is_empty());
        assert!(d.heroes[0].energy < before);
        assert_eq!(d.heroes[1].hp, d.heroes[1].max_hp);
    }

    #[test]
    fn grumpy_swipe_charges_once_and_hits_only_inside_its_landing_radius() {
        for (x, count) in [(3., 1), (8., 0)] {
            let mut d = duel("Grumpjaw");
            let events = cast(&mut d, AbilitySlot::A, point(x));
            assert_eq!(impacts(&events).len(), count);
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        Event::Combat(
                            CombatEvent::CastStarted {
                                source: 1,
                                energy_spent: Some(_),
                                ..
                            } | CombatEvent::CastReleased {
                                source: 1,
                                energy_spent: Some(_),
                                ..
                            }
                        )
                    ))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn pursuit_pays_for_one_pair_of_captain_of_the_guard_stats() {
        use halcyon_sim::NativeItemStat;
        let mut d = duel("Catherine");
        let events = cast(&mut d, AbilitySlot::A, CastTarget::SelfCast);
        for expected in [NativeItemStat::Armor, NativeItemStat::Shield] {
            let payments = events.iter().filter(|e| {
                matches!(e, Event::Combat(CombatEvent::DynamicStatDelta {
                    actor: 1, source: 1, stat, delta: 2.
                }) if *stat == expected)
            });
            assert_eq!(payments.count(), 1);
        }
        assert!(d.heroes[0].energy < d.heroes[0].max_energy);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn benediction_charges_the_caster_and_damages_only_the_enemy() {
        let mut d = duel("Grace");
        let events = cast(&mut d, AbilitySlot::A, CastTarget::Entity(2));
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.heroes[1].hp < d.heroes[1].max_hp);
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        assert!(d.heroes[0].energy < d.heroes[0].max_energy);
    }

    #[test]
    fn divine_intervention_releases_one_capped_self_heal_after_channel() {
        let mut w = lane_duel("Grace", [1; 3]);
        w.entities.set_hp(0, w.entities.max_hp(0) - 150.);
        let mut d = face_enemy(w, "Grace");
        let start = d.world.tick;
        let events = cast(&mut d, AbilitySlot::C, CastTarget::Entity(1));
        assert!(d.world.tick >= start + 36);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target: 1,
                        ..
                    })
                ))
                .count(),
            1
        );
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        // Ability__Grace__C has a channel and cooldown but no energy row.
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert!(!events.iter().any(|e| matches!(e,
            Event::Combat(CombatEvent::CastStarted { source: 1, energy_spent: Some(cost), .. }
            | CombatEvent::CastReleased { source: 1, energy_spent: Some(cost), .. }) if *cost != 0.
        )));
    }

    #[test]
    fn missed_on_point_spends_focus_and_reveals_without_a_refund() {
        for (rank, cost) in [(3, 60.), (5, 40.)] {
            let mut d = face_enemy(lane_duel("Blackfeather", [1, rank, 1]), "Blackfeather");
            let events = cast(&mut d, AbilitySlot::B, point(-5.));
            let charges: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        delta,
                        ..
                    }) if delta.abs() > 1. => Some(*delta),
                    _ => None,
                })
                .collect();
            assert_eq!(charges, [-cost]);
            assert!(d.world.attack_revealed_this_tick(0));
            assert!(impacts(&events).is_empty());
            assert_eq!(d.heroes[0].barrier, 0.);
        }
    }

    #[test]
    fn impale_miss_debits_thirty_stamina_without_damage() {
        let mut d = duel("Lance");
        let events = cast(&mut d, AbilitySlot::A, point(-4.5));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        delta: -30.,
                        ..
                    })
                ))
                .count(),
            1
        );
        assert!(impacts(&events).is_empty());
        for _ in 0..TICK_HZ {
            assert!(impacts(&d.step()).is_empty());
        }
    }

    // Derive non-event shield grants from the release and native rows.
    // Damage receipts must account for both sides of the split on the next hit.
    fn fortified_hit(mut d: Duel, slot: AbilitySlot, target: CastTarget, fort: f32) -> Vec<Event> {
        let mut history = Vec::new();
        d.cast(slot, target);
        for _ in 0..3 * TICK_HZ {
            let events = d.world.step();
            let released = released_slot(&events, slot);
            if released {
                d.heroes[0].fortified_health = fort;
            }
            d.check(&events);
            history.extend(events);
            if released {
                let hp = d.heroes[0].hp;
                let hit = d.world.apply_true_damage(1, 40.);
                d.check(&hit);
                assert_eq!(d.paid[0].fortified_absorbed, 20.);
                assert_eq!(d.heroes[0].hp, hp - 20.);
                assert_eq!(d.heroes[0].fortified_health, fort - 20.);
                return history;
            }
        }
        panic!("missing fortified grant");
    }

    #[test]
    fn kensho_banks_four_seconds_of_weapon_scaled_fortification() {
        let d = duel("Kensei");
        let fort = (30. + d.world.entities[0].weapon_power() * 0.5) * 4.;
        fortified_hit(d, AbilitySlot::B, point(3.), fort);
    }

    #[test]
    fn polite_company_includes_both_defenses_and_the_max_health_share() {
        let d = duel("Phinn");
        let caster = &d.world.entities[0];
        let fort = 100. + d.heroes[0].max_hp * 0.05 + (caster.armor() + caster.shield()) * 0.18;
        fortified_hit(d, AbilitySlot::B, CastTarget::SelfCast, fort);
    }

    // 8033dd36 #4723, #23061 and #32153. Windup pauses the walk, but
    // only release charges the energy account, even on a miss.
    fn walking_spire(rank: u8, cost: f32, x: f32) -> (Duel, Vec<Event>) {
        let mut d = face_enemy(lane_duel("Reim", [rank, 1, 0]), "Reim");
        let start = d.world.entities.position(0);
        d.world
            .command(1, Command::MoveTo(Position { x: 8., y: 4. }))
            .unwrap();
        d.step();
        let origin = d.world.entities.position(0);
        assert_ne!(start, origin);
        let balance = d.heroes[0].energy;
        let mut events = cast(&mut d, AbilitySlot::A, point(x));
        assert_eq!(d.world.entities.position(0), origin);
        let windup = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::CastStarted {
                        source: 1,
                        slot: AbilitySlot::A,
                        energy_spent: None,
                        ..
                    })
                )
            })
            .unwrap();
        let debit = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::CastReleased {
                        source: 1,
                        slot: AbilitySlot::A,
                        energy_spent: Some(actual),
                        ..
                    }) if *actual == cost
                )
            })
            .unwrap();
        assert!(windup < debit);
        assert_eq!(d.heroes[0].energy, balance - cost);
        events.extend((0..2 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, cost);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::HeroAbility(HeroAbilityEvent::WinterSpireProjectile { source: 1, .. })
                ))
                .count(),
            1
        );
        (d, events)
    }

    #[test]
    fn walking_winter_spire_miss_has_no_fortified_credit() {
        let (d, events) = walking_spire(3, 40., -4.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.heroes[0].fortified_health, 0.);
    }

    #[test]
    fn walking_spire_shatter_credits_fortification_without_another_debit() {
        let (d, events) = walking_spire(4, 45., 3.);
        assert!(impacts(&events).len() >= 2);
        let gained: f32 = events
            .iter()
            .filter_map(|e| match e {
                Event::HeroAbility(HeroAbilityEvent::ReimFortified {
                    source: 1, amount, ..
                }) => Some(*amount),
                _ => None,
            })
            .sum();
        assert!(gained > 0.);
        assert_eq!(d.heroes[0].fortified_health, gained);
    }

    #[test]
    fn overdriven_walking_spire_keeps_the_extended_aim_on_a_miss() {
        let (_, events) = walking_spire(5, 50., -7.);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::HeroAbility(HeroAbilityEvent::WinterSpireProjectile { point, .. })
                if point.x == -7.
        )));
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn unpaid_spire_rejection_keeps_the_walk_and_balance() {
        let mut w = lane_duel("Reim", [3, 1, 0]);
        w.entities.set_energy(0, 39.);
        let mut d = face_enemy(w, "Reim");
        d.world
            .command(1, Command::MoveTo(Position { x: 8., y: 4. }))
            .unwrap();
        d.step();
        let origin = d.world.entities.position(0);
        assert!(
            d.world
                .command(
                    1,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: point(3.)
                    }
                )
                .is_err()
        );
        let events = d.step();
        assert_ne!(d.world.entities.position(0), origin);
        assert_eq!(d.heroes[0].energy, 39.);
        assert!(!released_slot(&events, AbilitySlot::A));
    }

    #[test]
    fn gwen_overdrive_prepays_immunity_without_healing() {
        let mut d = face_enemy(lane_duel("Gwen", [1, 5, 1]), "Gwen");
        let hp = d.heroes[0].hp;
        let mut events = cast(&mut d, AbilitySlot::B, CastTarget::SelfCast);
        events.extend((0..3 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 80.);
        assert_eq!(hp, d.heroes[0].hp);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn hellrazor_miss_is_paid_even_without_a_weakness_target() {
        let mut d = face_enemy(lane_duel("Hero009", [1, 1, 2]), "Hero009");
        let events = through_impact(&mut d, AbilitySlot::C, -7.);
        assert_payment(&events, 70.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn wolfs_maw_miss_charges_without_pulling_a_target() {
        let events = through_impact(&mut duel("Yates"), AbilitySlot::A, -5.);
        assert_payment(&events, 80.);
        assert!(impacts(&events).is_empty());
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove { actor: 2, .. })))
        );
    }

    #[test]
    fn forced_accord_whiff_never_refunds_energy() {
        let mut d = face_enemy(lane_duel("Phinn", [1, 1, 3]), "Phinn");
        let events = through_impact(&mut d, AbilitySlot::C, -7.);
        assert_payment(&events, 60.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn crushing_strike_debits_only_the_rank_two_release() {
        let mut d = face_enemy(lane_duel("Leo", [2, 1, 2]), "Leo");
        let events = through_impact(&mut d, AbilitySlot::A, 3.);
        assert_payment(&events, 45.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn glimmershot_hero_hit_does_not_refund_the_energy_payment() {
        let mut d = face_enemy(lane_duel("Kestrel", [2, 1, 1]), "Kestrel");
        let events = through_impact(&mut d, AbilitySlot::A, 6.);
        assert_payment(&events, 35.);
        assert_eq!(impacts(&events).len(), 2);
    }

    #[test]
    fn law_of_the_claw_expiry_cannot_bill_an_untriggered_bleed() {
        let mut d = face_enemy(lane_duel("Fortress", [1, 5, 1]), "Fortress");
        let mut events = cast(&mut d, AbilitySlot::B, CastTarget::Entity(2));
        events.extend((0..6 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 70.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn empty_binding_mine_keeps_rank_three_payment_after_arming() {
        let mut d = face_enemy(lane_duel("Ylva", [1, 1, 3]), "Ylva");
        let mut events = through_impact(&mut d, AbilitySlot::C, -4.);
        events.extend((0..TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 70.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn walking_amael_backstep_does_not_pay_for_each_leg() {
        let mut d = duel("Amael");
        d.world
            .command(1, Command::MoveTo(Position { x: 8., y: 4. }))
            .unwrap();
        d.step();
        let events = through_impact(&mut d, AbilitySlot::B, 6.);
        assert_payment(&events, 50.);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove { actor: 1, .. })))
        );
    }

    fn through_impact(d: &mut Duel, slot: AbilitySlot, x: f32) -> Vec<Event> {
        let mut events = cast(d, slot, point(x));
        for _ in 0..2 * TICK_HZ {
            events.extend(d.step());
        }
        events
    }

    #[test]
    fn bad_mojo_splash_does_not_rebill_the_primary_hit() {
        let mut d = face_enemy(lane_duel("Baptiste", [2, 1, 1]), "Baptiste");
        let events = through_impact(&mut d, AbilitySlot::A, 5.);
        assert_payment(&events, 45.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn troublemaker_charges_once_for_the_dash_and_empowerment() {
        let mut d = face_enemy(lane_duel("Reza", [1, 2, 1]), "Reza");
        let events = through_impact(&mut d, AbilitySlot::B, 6.);
        assert_payment(&events, 75.);
        assert_eq!(impacts(&events).len(), 1);
        assert_eq!(d.world.entities.position(0).x, 6.);
    }

    #[test]
    fn bloodsong_pays_one_rank_two_cost_for_three_unequal_swings() {
        let mut d = face_enemy(lane_duel("Glaive", [1, 1, 2]), "Glaive");
        let mut events = cast(&mut d, AbilitySlot::C, CastTarget::SelfCast);
        events.extend((0..TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 25.);
        let hits = impacts(&events);
        assert_eq!(hits.len(), 3);
        assert!(hits[0] > hits[1] && hits[1] > hits[2]);
    }

    #[test]
    fn forward_barrage_spends_only_on_opening_even_when_every_shot_misses() {
        let mut d = face_enemy(lane_duel("Skye", [2, 1, 1]), "Skye");
        let mut events = cast(&mut d, AbilitySlot::A, point(-7.));
        events.extend((0..4 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 50.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.world.actor_ability_recast_stage(1, AbilitySlot::A), None);
    }

    #[test]
    fn dead_mans_rush_debits_once_before_the_barrier_absorbs_a_hit() {
        let mut d = face_enemy(lane_duel("Hero009", [2, 1, 1]), "Hero009");
        d.cast(AbilitySlot::A, CastTarget::Entity(2));
        let events = d.world.step();
        assert!(released_slot(&events, AbilitySlot::A));
        assert_payment(&events, 50.);
        // The rank-two grant is implicit in the release, with no separate shield event.
        d.heroes[0].barrier += 200.;
        d.check(&events);
        let hp = d.heroes[0].hp;
        assert_eq!(d.heroes[0].barrier, 200.);
        let hit = d.world.apply_true_damage(1, 75.);
        d.check(&hit);
        assert_eq!((d.heroes[0].hp, d.heroes[0].barrier), (hp, 125.));
        assert_eq!(d.paid[0].barrier_absorbed, 75.);
    }

    #[test]
    fn three_ring_circus_pays_for_the_opening_hit_and_heals_once() {
        let mut w = lane_duel("Ozo", [2, 1, 1]);
        w.entities.set_hp(0, 200.);
        let mut d = face_enemy(w, "Ozo");
        let events = cast(&mut d, AbilitySlot::A, CastTarget::Entity(2));
        assert_payment(&events, 55.);
        assert_eq!(impacts(&events).len(), 1);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Combat(CombatEvent::Heal { target: 1, .. })))
                .count(),
            1
        );
        assert!(d.paid[0].hp_gained > 0.);
    }

    #[test]
    fn shimmer_blade_miss_pays_for_the_dagger_without_granting_a_blink() {
        let mut d = face_enemy(lane_duel("Anka", [2, 1, 1]), "Anka");
        let events = through_impact(&mut d, AbilitySlot::A, -6.);
        assert_payment(&events, 45.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.world.actor_ability_recast_stage(1, AbilitySlot::A), None);
    }

    #[test]
    fn ion_cannon_charges_before_the_warning_and_pays_nothing_on_impact() {
        let mut d = face_enemy(lane_duel("Baron", [1, 1, 2]), "Baron");
        let mut events = cast(&mut d, AbilitySlot::C, point(3.));
        assert_payment(&events, 125.);
        events.extend((0..2 * TICK_HZ).flat_map(|_| d.step()));
        assert!(impacts(&events).is_empty());
        events.extend((0..2 * TICK_HZ).flat_map(|_| d.step()));
        assert_eq!(impacts(&events).len(), 1);
        assert_payment(&events, 125.);
    }

    #[test]
    fn law_of_the_claw_debits_one_targeted_strike_before_bleed() {
        let mut d = face_enemy(lane_duel("Fortress", [1, 2, 1]), "Fortress");
        let events = cast(&mut d, AbilitySlot::B, CastTarget::Entity(2));
        assert_payment(&events, 55.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.heroes[1].hp < d.heroes[1].max_hp);
    }

    #[test]
    fn jawbreaker_expiration_without_a_punch_never_refunds_the_cost() {
        let mut d = face_enemy(lane_duel("Tony", [2, 1, 1]), "Tony");
        let mut events = cast(&mut d, AbilitySlot::A, CastTarget::SelfCast);
        events.extend((0..5 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 45.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn binding_mine_arms_after_payment_and_hits_only_once() {
        let mut d = face_enemy(lane_duel("Ylva", [1, 1, 2]), "Ylva");
        let mut events = cast(&mut d, AbilitySlot::C, point(3.));
        assert_payment(&events, 60.);
        events.extend((0..TICK_HZ).flat_map(|_| d.step()));
        assert!(impacts(&events).is_empty());
        events.extend((0..3 * TICK_HZ).flat_map(|_| d.step()));
        assert_eq!(impacts(&events).len(), 1);
        assert_payment(&events, 60.);
    }

    #[test]
    fn suppressing_fire_overdrive_spends_once_for_six_pulses() {
        let mut d = face_enemy(lane_duel("SAW", [1, 5, 1]), "SAW");
        let mut events = cast(&mut d, AbilitySlot::B, point(6.));
        let mut hits = Vec::new();
        for tick in 1..=2 * TICK_HZ {
            let frame = d.step();
            for amount in impacts(&frame) {
                assert!(amount > 0.);
                hits.push(tick);
            }
            events.extend(frame);
        }
        assert_payment(&events, 80.);
        assert_eq!(hits, [1, 8, 14, 21, 28, 34]);
    }

    #[test]
    fn suppressing_fire_hits_do_not_charge_again_for_each_pulse() {
        let mut d = face_enemy(lane_duel("SAW", [1, 2, 1]), "SAW");
        let events = through_impact(&mut d, AbilitySlot::B, 6.);
        assert_payment(&events, 50.);
        let hits = impacts(&events);
        assert!(hits.len() > 1);
        assert!(hits.iter().all(|&amount| amount > 0.));
        assert!(d.heroes[1].hp < d.heroes[1].max_hp);
    }

    #[test]
    fn rocket_ride_recoil_and_projectile_share_one_energy_debit() {
        let mut d = face_enemy(lane_duel("Warhawk", [2, 1, 1]), "Warhawk");
        let events = through_impact(&mut d, AbilitySlot::A, 6.);
        assert_payment(&events, 35.);
        assert_eq!(impacts(&events).len(), 1);
        assert_eq!(d.world.entities.position(0).x, -4.);
    }

    #[test]
    fn core_collapse_miss_pays_full_cost_before_overdrive() {
        let mut d = face_enemy(lane_duel("Celeste", [1, 4, 1]), "Celeste");
        let events = through_impact(&mut d, AbilitySlot::B, -5.);
        assert_payment(&events, 100.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.heroes[1].hp, d.heroes[1].max_hp);
    }

    #[test]
    fn heliogenesis_debits_once_before_delayed_contact() {
        let mut d = face_enemy(lane_duel("Celeste", [3, 1, 1]), "Celeste");
        let mut events = cast(&mut d, AbilitySlot::A, point(3.));
        assert_payment(&events, 40.);
        assert!(impacts(&events).is_empty());
        events.extend((0..TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&events, 40.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn chakram_miss_spends_stamina_only_once_across_both_legs() {
        let mut d = duel("Idris");
        let events = through_impact(&mut d, AbilitySlot::B, -6.);
        let debits: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Progression(ProgressionEvent::SecondaryResource {
                    id: 1, delta, ..
                }) if *delta < 0. => Some(*delta),
                _ => None,
            })
            .collect();
        assert_eq!(debits, [-30.]);
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn kinetic_dash_charges_for_movement_without_a_free_shot() {
        let mut d = face_enemy(lane_duel("Kinetic", [1, 2, 1]), "Kinetic");
        let events = through_impact(&mut d, AbilitySlot::B, -4.);
        assert_payment(&events, 55.);
        assert_eq!(d.world.entities.position(0).x, -4.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn pouncy_fun_hits_the_locked_enemy_once_at_each_cost_extreme() {
        for (rank, cost) in [(1, 30.), (5, 50.)] {
            let mut d = face_enemy(lane_duel("Koshka", [rank, 1, 1]), "Koshka");
            let events = cast(&mut d, AbilitySlot::A, CastTarget::Entity(2));
            assert_payment(&events, cost);
            assert_eq!(impacts(&events).len(), 1);
            assert!(d.heroes[1].hp < d.heroes[1].max_hp);
        }
    }

    #[test]
    fn agent_of_wrath_self_cast_prepays_the_whole_stack() {
        let mut d = face_enemy(lane_duel("Adagio", [1, 2, 1]), "Adagio");
        let events = cast(&mut d, AbilitySlot::B, CastTarget::Entity(1));
        assert_payment(&events, 130.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
    }

    #[test]
    fn heliogenesis_miss_still_debits_one_star() {
        let mut d = face_enemy(lane_duel("Celeste", [3, 1, 1]), "Celeste");
        let events = through_impact(&mut d, AbilitySlot::A, -6.);
        assert_payment(&events, 40.);
        assert!(impacts(&events).is_empty());
        assert_eq!(d.heroes[1].hp, d.heroes[1].max_hp);
    }

    #[test]
    fn overdriven_core_collapse_still_hits_at_zero_energy() {
        let mut w = lane_duel("Celeste", [1, 5, 1]);
        w.entities.set_energy(0, 0.);
        let mut d = face_enemy(w, "Celeste");
        let events = through_impact(&mut d, AbilitySlot::B, 3.);
        assert_eq!(impacts(&events).len(), 1);
        assert_eq!(d.heroes[0].energy, d.paid[0].energy_gained);
    }

    #[test]
    fn buckshot_charges_for_the_cone_once_per_cast() {
        for (rank, cost) in [(1, 50.), (5, 70.)] {
            let mut d = face_enemy(lane_duel("Gwen", [rank, 1, 1]), "Gwen");
            let events = through_impact(&mut d, AbilitySlot::A, 5.);
            assert_payment(&events, cost);
            assert_eq!(impacts(&events).len(), 1);
        }
    }

    #[test]
    fn fish_food_debits_before_the_delayed_blast() {
        let mut d = face_enemy(lane_duel("Lorelai", [2, 1, 1]), "Lorelai");
        let events = cast(&mut d, AbilitySlot::A, point(3.));
        assert_payment(&events, 70.);
        assert!(impacts(&events).is_empty());
        let mut all = events;
        all.extend((0..2 * TICK_HZ).flat_map(|_| d.step()));
        assert_payment(&all, 70.);
        let snaps: Vec<_> = all
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    effect: halcyon_sim::ImpactEffect::LorelaiFishFood { snap, .. },
                    ..
                }) => Some(*snap),
                _ => None,
            })
            .collect();
        assert_eq!(
            snaps,
            [true, false, false, false, false, false, false, false]
        );
    }

    #[test]
    fn discord_note_and_hit_share_a_single_debit() {
        let mut d = face_enemy(lane_duel("Viola", [1, 2, 1]), "Viola");
        let events = through_impact(&mut d, AbilitySlot::B, 6.);
        assert_payment(&events, 25.);
        assert_eq!(impacts(&events).len(), 1);
    }

    // Enemy 03FB / 0416 pairs. Both spear animations share a single
    // prepaid event. The ledger reconciles the launch and subsequent ticks
    // even when the input has to be projected onto the current cast range.
    fn spear_balance(origin: [u32; 2], aim: [u32; 3], rank: u8, talent: u8, cost: f32) {
        let mut w = lane_duel("Varya", [rank, 1, 1]);
        w.set_named_talent(
            1,
            Some((
                "Talent_Varya_TalentA",
                std::num::NonZeroU8::new(talent).unwrap(),
            )),
            GameData::builtin(),
        )
        .unwrap();
        let [x, y] = origin.map(f32::from_bits);
        let origin = Position { x, y };
        w.entities.set_position(0, origin);
        w.entities.set_energy(0, cost);
        let [x, height, y] = w
            .project_cast_point(
                1,
                AbilitySlot::A,
                w.ground_height(origin),
                aim.map(f32::from_bits),
            )
            .unwrap();
        assert_eq!(height.to_bits(), aim[1]);
        let target = CastTarget::Point(Position { x, y });
        let mut d = Duel::new(w, Arena::Aral, "Varya");
        d.cast(AbilitySlot::A, target);
        let opening = d.step();
        assert_eq!(d.heroes[0].energy, 0.);
        let mut events = opening;
        events.extend((0..3 * TICK_HZ).flat_map(|_| d.step()));
        let payments: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted {
                    source: 1,
                    target,
                    cost,
                }) => Some((target, cost)),
                _ => None,
            })
            .collect();
        assert_eq!(payments, [(target, cost)]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::CastReleased {
                        source: 1,
                        slot: AbilitySlot::A,
                        energy_spent: None,
                        ..
                    })
                ))
                .count(),
            1
        );
    }

    #[test]
    fn spear_2bec_7907_brush_edge() {
        spear_balance(
            [0xc0400064, 0x4116528a],
            [0xc15b3fb4, 0x3d192e1f, 0x4121c34b],
            3,
            1,
            475.,
        );
    }

    #[test]
    fn spear_2bec_15283_rank_three_long_aim() {
        spear_balance(
            [0xc099bd4c, 0x41145ce6],
            [0xc1805836, 0x3b800648, 0x403b696a],
            3,
            1,
            475.,
        );
    }

    #[test]
    fn spear_2bec_48865_downhill() {
        spear_balance(
            [0xc299103e, 0x41737ceb],
            [0xc27cebea, 0x3d2829f8, 0x410f16ed],
            5,
            1,
            375.,
        );
    }

    #[test]
    fn spear_2bec_52024_uphill() {
        spear_balance(
            [0xc295359c, 0x41bb2ead],
            [0xc2a03190, 0x3ee5f8e6, 0x4195b6c7],
            5,
            1,
            375.,
        );
    }

    #[test]
    fn spear_ff8a_81236_max_talent_long_aim() {
        spear_balance(
            [0x4037b74b, 0x4105f27b],
            [0xc18ad95d, 0x3b77eee0, 0x408cddd8],
            5,
            20,
            375.,
        );
    }

    #[test]
    fn orbital_center_consumes_the_last_energy_before_impact() {
        let hits = exact_balance("Baron", AbilitySlot::C, point(3.), 150., 70);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn orbital_edge_consumes_the_same_energy_as_center() {
        let hits = exact_balance("Baron", AbilitySlot::C, point(7.), 150., 70);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn grenade_fuse_expires_on_target_without_rebilling() {
        let hits = exact_balance("Warhawk", AbilitySlot::B, point(3.), 60., 110);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn empty_grenade_spends_the_last_energy_through_expiry() {
        let hits = exact_balance("Warhawk", AbilitySlot::B, point(-5.), 60., 110);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn rocket_recoil_keeps_the_debit_after_a_miss() {
        let hits = exact_balance("Warhawk", AbilitySlot::A, point(-6.), 50., 40);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn active_camo_at_exact_cost_runs_through_mist_expiry() {
        let hits = exact_balance("Kestrel", AbilitySlot::B, CastTarget::SelfCast, 140., 200);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn overdrive_star_debits_before_formation_and_expiry() {
        let hits = exact_balance("Celeste", AbilitySlot::A, point(3.), 50., 210);
        assert_eq!(hits.len(), 1, "{hits:?}");
    }

    #[test]
    fn overdrive_star_miss_uses_the_last_energy() {
        let hits = exact_balance("Celeste", AbilitySlot::A, point(-7.), 50., 210);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn binding_return_miss_does_not_refund_the_outbound_shot() {
        let hits = exact_balance("Magnus", AbilitySlot::B, point(-7.), 100., 45);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn oblivion_miss_keeps_the_last_energy_spent() {
        let hits = exact_balance("Magnus", AbilitySlot::C, point(-8.), 150., 50);
        assert_eq!(hits.len(), 0, "{hits:?}");
    }

    #[test]
    fn spear_prepayment_falls_at_overdrive_even_when_the_projectile_misses() {
        for (rank, expected) in [(4, 475.), (5, 375.)] {
            let mut d = face_enemy(lane_duel("Varya", [rank, 1, 1]), "Varya");
            let events = through_impact(&mut d, AbilitySlot::A, -6.);
            let costs: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted {
                        source: 1,
                        cost,
                        ..
                    }) => Some(*cost),
                    _ => None,
                })
                .collect();
            assert_eq!(costs, [expected]);
            assert!(impacts(&events).is_empty());
        }
    }

    #[test]
    fn on_point_refund_and_barrier_are_each_applied_once_on_contact() {
        let mut d = duel("Blackfeather");
        d.cast(AbilitySlot::B, point(5.));
        let mut changes = Vec::new();
        for _ in 0..TICK_HZ {
            let frame = d.world.step();
            let released = released_slot(&frame, AbilitySlot::B);
            if released {
                d.heroes[0].barrier = 125.;
            }
            d.check(&frame);
            for event in frame {
                if let Event::Progression(ProgressionEvent::SecondaryResource {
                    id: 1, delta, ..
                }) = event
                    && delta.abs() > 1.
                {
                    changes.push(delta);
                }
            }
            if released {
                break;
            }
        }
        assert_eq!(changes, [-60., 40.]);
        let hp = d.heroes[0].hp;
        let hit = d.world.apply_true_damage(1, 150.);
        d.check(&hit);
        assert_eq!(d.paid[0].barrier_absorbed, 125.);
        assert_eq!(d.heroes[0].hp, hp - 25.);
    }

    #[test]
    fn combat_roll_only_spends_ranked_stamina_on_an_empty_lane() {
        for (rank, cost) in [(1, 25.), (2, 20.), (3, 15.)] {
            let mut d = face_enemy(lane_duel("Lance", [1, 1, rank]), "Lance");
            let events = through_impact(&mut d, AbilitySlot::C, -3.);
            let charges: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        delta,
                        ..
                    }) if *delta < 0. => Some(*delta),
                    _ => None,
                })
                .collect();
            assert_eq!(charges, [-cost]);
            assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
            assert!(impacts(&events).is_empty());
        }
    }

    // Native energy curves from abilities.json. Count every contact over
    // both legs of a shot, including misses which still consume the cost.

    #[test]
    fn gust_charges_once_on_a_direct_hit() {
        let mut d = face_enemy(lane_duel("Karas", [2, 1, 1]), "Karas");
        let events = through_impact(&mut d, AbilitySlot::A, 5.);
        assert_payment(&events, 65.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn twister_pays_once_for_the_crossing_and_landing() {
        let mut d = face_enemy(lane_duel("Karas", [1, 2, 1]), "Karas");
        let events = through_impact(&mut d, AbilitySlot::B, 6.);
        assert_payment(&events, 70.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn razor_wind_misses_pay_for_one_volley() {
        let mut d = face_enemy(lane_duel("Karas", [1, 1, 2]), "Karas");
        let events = through_impact(&mut d, AbilitySlot::C, -6.);
        assert_payment(&events, 140.);
        assert_eq!(impacts(&events).len(), 0);
    }

    #[test]
    fn mystic_missile_pays_the_overdrive_cost_on_a_miss() {
        let mut d = face_enemy(lane_duel("Magnus", [5, 1, 1]), "Magnus");
        let events = through_impact(&mut d, AbilitySlot::A, -6.);
        assert_payment(&events, 60.);
        assert_eq!(impacts(&events).len(), 0);
    }

    #[test]
    fn mystic_binding_pays_once_for_both_legs() {
        let mut d = face_enemy(lane_duel("Magnus", [1, 2, 1]), "Magnus");
        let events = through_impact(&mut d, AbilitySlot::B, 5.);
        assert_payment(&events, 70.);
        assert_eq!(impacts(&events).len(), 2);
    }

    #[test]
    fn oblivion_charges_only_on_cast_before_delayed_damage() {
        let mut d = face_enemy(lane_duel("Magnus", [1, 1, 2]), "Magnus");
        let events = through_impact(&mut d, AbilitySlot::C, 5.);
        assert_payment(&events, 125.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn knife_fan_miss_pays_once_for_all_five_daggers() {
        let mut d = face_enemy(lane_duel("Anka", [1, 2, 1]), "Anka");
        let events = through_impact(&mut d, AbilitySlot::B, -6.);
        assert_payment(&events, 40.);
        assert_eq!(impacts(&events).len(), 0);
    }

    #[test]
    fn plasma_driver_spends_one_overdrive_charge_on_contact() {
        let mut d = face_enemy(lane_duel("Kinetic", [5, 1, 1]), "Kinetic");
        let events = through_impact(&mut d, AbilitySlot::A, 5.);
        assert_payment(&events, 35.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn aces_high_overdrive_debits_the_discounted_cost_on_a_miss() {
        let mut d = face_enemy(lane_duel("Gwen", [1, 1, 3]), "Gwen");
        let events = through_impact(&mut d, AbilitySlot::C, -6.);
        assert_payment(&events, 70.);
        assert_eq!(impacts(&events).len(), 0);
    }

    // Exercise both targeted and untargeted rank-two releases on each
    // map. Observe the whole roster because Rise assigns the first five
    // seats to one team. Regeneration can overlap even a short windup.
    fn map_payment(arena: Arena, hero: &str, slot: AbilitySlot, cost: f32) {
        map_cast(arena, hero, slot, cost, |foe| match hero {
            "Grumpjaw" | "Koshka" => CastTarget::Entity(foe),
            "Sayoc" | "Ishtar" => CastTarget::SelfCast,
            "Phinn" | "Lorelai" => point(3.),
            _ => point(-4.),
        });
    }

    // Count damage to the selected opponent only. The opposing seat varies
    // by arena and projectiles may also hit a lane wave during the five seconds.
    fn map_cast(
        arena: Arena,
        hero: &str,
        slot: AbilitySlot,
        cost: f32,
        aim: impl FnOnce(u32) -> CastTarget,
    ) -> usize {
        let mut w = arena.world_with_heroes(&[(0, hero)]);
        if arena == Arena::Blitz {
            for _ in 0..BLITZ_PREP_TICKS {
                w.step();
            }
        }
        let actor = w.entities[0].id;
        let foe = (1..arena.seats())
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        w.entities.set_ability_ranks(0, [2; 3]);
        let origin = Position { x: 0., y: 4. };
        w.entities.set_position(0, origin);
        w.entities.set_position(foe, Position { x: 3., ..origin });
        let victim = w.entities[foe].id;
        let target = aim(victim);
        let mut roster = ledger::Roster::observe(&w, arena, hero);
        w.command(actor, Command::Cast { slot, target }).unwrap();
        let mut events = vec![];
        for _ in 0..5 * TICK_HZ {
            let frame = w.step();
            roster.check(&w, &frame);
            events.extend(frame);
        }
        let releases = events.iter().filter(|e| {
            matches!(e, Event::Combat(CombatEvent::CastReleased { source, slot: cast, .. })
                if *source == actor && *cast == slot)
        });
        assert_eq!(releases.count(), 1);
        assert_payment(&events, cost);
        events
            .iter()
            .filter(|e| {
                matches!(e,
                    Event::Combat(CombatEvent::Damage {source, target, ..})
                        if *source == actor && *target == victim
                )
            })
            .count()
    }

    // The barrier marker carries duration, not size. Malene B1 at rank
    // two grants 120 + 0.6 CP for three seconds (no items in these rooms).
    fn light_barrier(arena: Arena) {
        let mut w = arena.world_with_heroes(&[(0, "Malene")]);
        if arena == Arena::Blitz {
            for _ in 0..BLITZ_PREP_TICKS {
                w.step();
            }
        }
        w.entities.set_ability_ranks(0, [2; 3]);
        w.entities.set_position(0, Position { x: 0., y: 4. });
        let mut d = Duel::new(w, arena, "Malene");
        d.cast(AbilitySlot::B, CastTarget::SelfCast);
        let mut events = vec![];
        let mut expires = None;
        for _ in 0..4 * TICK_HZ {
            let frame = d.world.step();
            if expires == Some(d.world.tick) {
                d.heroes[0].barrier = 0.;
            }
            for event in &frame {
                if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                    && buff.kind == halcyon_sim::SimBuffKind::Barrier
                {
                    assert_eq!(
                        (buff.target, buff.source, buff.remaining_seconds),
                        (1, 1, 3.)
                    );
                    assert!(expires.replace(d.world.tick + 3 * TICK_HZ).is_none());
                    d.heroes[0].barrier = 120.;
                }
            }
            d.check(&frame);
            events.extend(frame);
        }
        assert!(expires.is_some_and(|end| end < d.world.tick));
        assert_payment(&events, 70.);
    }

    macro_rules! map_casts {
        ($mode:ident, $arena:ident) => {
            mod $mode {
                use super::*;
                #[test]
                fn kaiten_prepays_the_crossing() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Sayoc", AbilitySlot::A, 55., |foe| {
                            CastTarget::Entity(foe)
                        }),
                        1
                    );
                }
                #[test]
                fn x_retsu_prepays_the_wound() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Sayoc", AbilitySlot::C, 100., |foe| {
                            CastTarget::Entity(foe)
                        }),
                        4
                    );
                }
                #[test]
                fn hellrazor_miss_keeps_the_initial_debit() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Hero009", AbilitySlot::C, 70., |_| point(
                            -6.
                        )),
                        0
                    );
                }
                #[test]
                fn pulse_charges_once_through_slow_expiry() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Vox", AbilitySlot::B, 70., |_| {
                            CastTarget::SelfCast
                        }),
                        0
                    );
                }
                #[test]
                fn rocket_leap_miss_still_pays_for_landing() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Joule", AbilitySlot::A, 115., |_| point(-5.)),
                        0
                    );
                }
                #[test]
                fn lotus_strike_leaves_the_second_lunge_unspent() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Kensei", AbilitySlot::A, 25., |_| point(-3.)),
                        0
                    );
                }
                #[test]
                fn grumpy_swipe_miss_never_refunds_the_dash() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Grumpjaw", AbilitySlot::A, 60., |_| point(
                            -5.
                        )),
                        0
                    );
                }
                #[test]
                fn unused_pursuit_expires_without_refund() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Catherine", AbilitySlot::A, 40., |_| {
                            CastTarget::SelfCast
                        }),
                        0
                    );
                }
                #[test]
                fn fairy_dust_prepays_six_pulses_and_detonation() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Flicker", AbilitySlot::B, 70., |_| {
                            CastTarget::SelfCast
                        }),
                        7
                    );
                }
                #[test]
                fn arcane_passage_charges_once_for_both_ends() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Lyra", AbilitySlot::C, 175., |_| point(-5.)),
                        0
                    );
                }
                #[test]
                fn discord_miss_still_charges_for_the_note() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Viola", AbilitySlot::B, 25., |_| point(-6.)),
                        0
                    );
                }
                #[test]
                fn skedaddle_expiry_preserves_the_debit() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Gwen", AbilitySlot::B, 65., |_| {
                            CastTarget::SelfCast
                        }),
                        0
                    );
                }
                #[test]
                fn unused_arc_recursion_dash_expires_without_rebilling() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Varya", AbilitySlot::B, 200., |_| {
                            CastTarget::SelfCast
                        }),
                        0
                    );
                }
                #[test]
                fn hook_and_chain_miss_bills_once() {
                    assert_eq!(
                        map_cast(
                            Arena::$arena,
                            "Churnwalker",
                            AbilitySlot::A,
                            20.,
                            |_| point(-6.)
                        ),
                        0
                    );
                }
                #[test]
                fn caustic_blessing_miss_prepays_the_field() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Silvernail", AbilitySlot::B, 45., |_| point(
                            -5.
                        )),
                        0
                    );
                }
                #[test]
                fn gust_bills_one_direct_contact() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Karas", AbilitySlot::A, 65., |_| point(5.)),
                        1
                    );
                }
                #[test]
                fn twister_crossing_and_landing_share_one_payment() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Karas", AbilitySlot::B, 70., |_| point(6.)),
                        1
                    );
                }
                #[test]
                fn razor_wind_miss_still_pays_for_the_volley() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Karas", AbilitySlot::C, 140., |_| point(-6.)),
                        0
                    );
                }
                #[test]
                fn binding_pays_once_across_outbound_and_return() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Magnus", AbilitySlot::B, 70., |_| point(5.)),
                        2
                    );
                }
                #[test]
                fn oblivion_prepays_the_delayed_blast() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Magnus", AbilitySlot::C, 125., |_| point(3.)),
                        1
                    );
                }
                #[test]
                fn knife_fan_miss_bills_one_cast() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Anka", AbilitySlot::B, 40., |_| point(-6.)),
                        0
                    );
                }
                #[test]
                fn core_collapse_pays_once_before_stun() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Celeste", AbilitySlot::B, 100., |_| point(
                            3.
                        )),
                        1
                    );
                }
                #[test]
                fn heliogenesis_miss_cannot_refund_the_star() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Celeste", AbilitySlot::A, 35., |_| point(
                            -4.
                        )),
                        0
                    );
                }
                #[test]
                fn nightmare_warning_and_sleep_share_one_payment() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Samuel", AbilitySlot::C, 130., |_| point(3.)),
                        1
                    );
                }
                #[test]
                fn binding_mine_arms_without_a_second_debit() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Ylva", AbilitySlot::C, 60., |_| point(-4.)),
                        0
                    );
                }
                #[test]
                fn active_camo_arming_never_rebills() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Kestrel", AbilitySlot::B, 110., |_| {
                            CastTarget::SelfCast
                        }),
                        0
                    );
                }
                #[test]
                fn seed_growth_does_not_rebill_the_caster() {
                    assert_eq!(
                        map_cast(Arena::$arena, "Petal", AbilitySlot::A, 40., |_| point(-4.)),
                        0
                    );
                }
                #[test]
                fn hangry_is_charged_once_through_the_attack_window() {
                    map_payment(Arena::$arena, "Grumpjaw", AbilitySlot::B, 40.);
                }
                #[test]
                fn kaku_does_not_rebill_at_the_end_of_stealth() {
                    map_payment(Arena::$arena, "Sayoc", AbilitySlot::B, 50.);
                }
                #[test]
                fn stake_arming_and_expiry_share_the_initial_debit() {
                    map_payment(Arena::$arena, "Silvernail", AbilitySlot::A, 35.);
                }
                #[test]
                fn missed_shockwave_has_no_second_debit() {
                    map_payment(Arena::$arena, "Vox", AbilitySlot::C, 100.);
                }
                #[test]
                fn quibble_pays_before_the_slow() {
                    map_payment(Arena::$arena, "Phinn", AbilitySlot::A, 45.);
                }
                #[test]
                fn fish_food_pays_once_for_blast_and_pool() {
                    map_payment(Arena::$arena, "Lorelai", AbilitySlot::A, 70.);
                }
                #[test]
                fn whirl_pays_once_through_haste_and_slow_expiry() {
                    map_payment(Arena::$arena, "Ishtar", AbilitySlot::B, 65.);
                }
                #[test]
                fn light_barrier_and_haste_share_one_debit() {
                    light_barrier(Arena::$arena);
                }
                #[test]
                fn frenzy_channel_ticks_do_not_repeat_the_cost() {
                    map_payment(Arena::$arena, "Koshka", AbilitySlot::C, 150.);
                }
                #[test]
                fn plasma_dash_keeps_the_charge_window_prepaid() {
                    map_payment(Arena::$arena, "Kinetic", AbilitySlot::B, 55.);
                }
                #[test]
                fn trouble_dash_and_empowerment_share_one_debit() {
                    map_payment(Arena::$arena, "Reza", AbilitySlot::B, 75.);
                }
                #[test]
                fn trampoline_seed_and_jump_share_one_debit() {
                    map_payment(Arena::$arena, "Petal", AbilitySlot::B, 85.);
                }
            }
        };
    }
    map_casts!(fold_payments, HalcyonFold);
    map_casts!(rise_payments, SovereignsRise);
    map_casts!(blitz_payments, Blitz);
    map_casts!(lane_payments, Aral);

    #[test]
    fn x_retsu_rank_two_charges_once_for_burst_and_full_wound() {
        let hits = ranked_payment("Sayoc", AbilitySlot::C, CastTarget::Entity(2), 100., 61);
        assert_eq!(hits.len(), 4);
        assert!(hits[0] > hits[1]);
        assert_eq!(hits[1..], [hits[1]; 3]);
    }
    #[test]
    fn kaiten_still_pays_when_it_crosses_the_victim() {
        let hits = ranked_payment("Sayoc", AbilitySlot::A, CastTarget::Entity(2), 55., 25);
        assert_eq!(hits.len(), 1);
    }
    #[test]
    fn missed_hellrazor_return_is_free() {
        assert!(ranked_payment("Hero009", AbilitySlot::C, point(-6.), 70., 55).is_empty());
    }
    #[test]
    fn shockwave_and_resonance_use_one_energy_debit() {
        let hits = ranked_payment("Vox", AbilitySlot::C, point(6.), 100., 50);
        assert_eq!(hits.len(), 2);
        assert!(hits[1] > hits[0]);
    }
    #[test]
    fn pulse_slow_does_not_debit_health() {
        assert!(ranked_payment("Vox", AbilitySlot::B, CastTarget::SelfCast, 70., 30).is_empty());
    }
    #[test]
    fn rocket_leap_miss_preserves_the_rank_two_resource_charge() {
        assert!(ranked_payment("Joule", AbilitySlot::A, point(-5.), 115., 25).is_empty());
    }
    #[test]
    fn lotus_strike_timeout_has_no_extra_debit() {
        assert!(ranked_payment("Kensei", AbilitySlot::A, point(-3.), 25., 155).is_empty());
    }
    #[test]
    fn grumpy_swipe_miss_neither_damages_nor_refunds() {
        assert!(ranked_payment("Grumpjaw", AbilitySlot::A, point(-5.), 60., 40).is_empty());
    }

    fn ranked_dash(hero: &str, slot: AbilitySlot, target: CastTarget, cost: f32) {
        let mut ranks = [1; 3];
        ranks[slot as usize] = 2;
        let mut d = face_enemy(lane_duel(hero, ranks), hero);
        let events = cast(&mut d, slot, target);
        assert_payment(&events, cost);
        let moves: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    speed,
                    duration_seconds,
                    ..
                }) => Some((speed, duration_seconds)),
                _ => None,
            })
            .collect();
        assert_eq!(moves, [(16., 3. / 16.)], "{hero} {slot:?}");
        for _ in 0..TICK_HZ {
            let frame = d.step();
            assert!(!released_slot(&frame, slot));
        }
    }

    #[test]
    fn pursuit_expiry_does_not_refund_an_unused_stun() {
        let hits = ranked_payment("Catherine", AbilitySlot::A, CastTarget::SelfCast, 40., 42);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn stormguard_prepays_the_entire_burn() {
        let mut d = face_enemy(lane_duel("Catherine", [2; 3]), "Catherine");
        let mut events = cast(&mut d, AbilitySlot::B, CastTarget::SelfCast);
        // The native bubble burns at one-second intervals through expiry.
        for tick in 1..=5 * TICK_HZ {
            let frame = d.step();
            let due = tick.is_multiple_of(TICK_HZ) && tick <= 4 * TICK_HZ;
            assert_eq!(impacts(&frame).len(), usize::from(due), "tick {tick}");
            events.extend(frame);
        }
        assert_payment(&events, 50.);
    }

    #[test]
    fn fairy_dust_pays_once_for_pulses_and_detonation() {
        let hits = ranked_payment("Flicker", AbilitySlot::B, CastTarget::SelfCast, 70., 70);
        assert_eq!(hits.len(), 7);
    }

    #[test]
    fn arcane_passage_charges_once_for_two_portals() {
        let hits = ranked_payment("Lyra", AbilitySlot::C, point(-5.), 175., 185);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn discord_miss_still_pays_for_the_note() {
        let hits = ranked_payment("Viola", AbilitySlot::B, point(-6.), 25., 30);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn skedaddle_expiry_leaves_the_rank_two_debit_intact() {
        let hits = ranked_payment("Gwen", AbilitySlot::B, CastTarget::SelfCast, 65., 50);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn twirly_death_barrier_and_empowerment_share_the_payment() {
        let mut d = face_enemy(lane_duel("Koshka", [2; 3]), "Koshka");
        d.cast(AbilitySlot::B, CastTarget::SelfCast);
        let mut events = d.world.step();
        assert!(released_slot(&events, AbilitySlot::B));
        // BARRIER_PER_HIT rank two, one enemy hero, no crystal power.
        d.heroes[0].barrier = 45.;
        d.check(&events);
        let hp = d.heroes[0].hp;
        let hit = d.world.apply_true_damage(1, 55.);
        d.check(&hit);
        assert_eq!(d.paid[0].barrier_absorbed, 45.);
        assert_eq!(d.heroes[0].hp, hp - 10.);
        events.extend((0..90).flat_map(|_| d.step()));
        assert_payment(&events, 40.);
        assert_eq!(impacts(&events).len(), 1);
    }

    #[test]
    fn caustic_blessing_prepays_the_flask_and_full_field() {
        let hits = ranked_payment("Silvernail", AbilitySlot::B, point(3.), 45., 100);
        assert_eq!(hits.len(), 9);
    }

    #[test]
    fn core_collapse_rank_two_pays_before_stun() {
        let hits = ranked_payment("Celeste", AbilitySlot::B, point(3.), 100., 30);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn seed_arming_and_sprouting_have_no_second_debit() {
        let hits = ranked_payment("Petal", AbilitySlot::A, point(-4.), 40., 32);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn nightmare_warning_and_sleep_share_a_debit() {
        let hits = ranked_payment("Samuel", AbilitySlot::C, point(3.), 130., 40);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn nightmare_miss_does_not_refund_the_warning() {
        let hits = ranked_payment("Samuel", AbilitySlot::C, point(-6.), 130., 40);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn arc_recursion_timeout_does_not_bill_the_unspent_dash() {
        let hits = ranked_payment("Varya", AbilitySlot::B, CastTarget::SelfCast, 200., 70);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn grumpy_charges_once_before_the_rank_two_dash() {
        ranked_dash("Grumpjaw", AbilitySlot::A, point(3.), 60.);
    }

    #[test]
    fn hangry_lunge_spends_energy_without_a_second_attack_debit() {
        ranked_dash("Grumpjaw", AbilitySlot::B, CastTarget::Entity(2), 40.);
    }

    #[test]
    fn pouncy_fun_accounts_for_the_entire_lunge_and_impact() {
        ranked_dash("Koshka", AbilitySlot::A, CastTarget::Entity(2), 35.);
    }

    #[test]
    fn jet_cyclone_keeps_the_dash_and_damage_on_one_payment() {
        ranked_dash("Leo", AbilitySlot::B, point(3.), 50.);
    }

    #[test]
    fn lotus_strike_first_lunge_pays_once_before_recast() {
        ranked_dash("Kensei", AbilitySlot::A, point(3.), 25.);
    }

    #[test]
    fn path_of_the_ronin_pays_once_after_windup() {
        ranked_dash("Kensei", AbilitySlot::C, point(3.), 120.);
    }

    #[test]
    fn hook_and_chain_has_one_debit_on_a_miss() {
        let mut d = face_enemy(lane_duel("Churnwalker", [2, 1, 1]), "Churnwalker");
        let events = through_impact(&mut d, AbilitySlot::A, -6.);
        assert_payment(&events, 20.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn wolfs_maw_charges_once_for_contact_and_pull() {
        let mut d = face_enemy(lane_duel("Yates", [2, 1, 1]), "Yates");
        let events = through_impact(&mut d, AbilitySlot::A, 5.);
        assert_payment(&events, 80.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.world.entities.position(1).x < 3.);
    }

    #[test]
    fn active_camo_does_not_rebill_on_arming_or_expiration() {
        let mut d = face_enemy(lane_duel("Kestrel", [1, 2, 1]), "Kestrel");
        let mut events = cast(&mut d, AbilitySlot::B, CastTarget::SelfCast);
        for _ in 0..7 * TICK_HZ {
            events.extend(d.step());
        }
        assert_payment(&events, 110.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn dance_pays_once_for_contact_and_slow() {
        let mut d = duel("Inara");
        let events = cast(&mut d, AbilitySlot::A, CastTarget::SelfCast);
        assert_payment(&events, 30.);
        assert!(!impacts(&events).is_empty());
    }

    #[test]
    fn hellfire_impact_and_four_burns_share_one_payment() {
        let mut d = duel("Ringo");
        let mut events = cast(&mut d, AbilitySlot::C, CastTarget::Entity(2));
        for _ in 0..5 * TICK_HZ {
            events.extend(d.step());
        }
        assert_payment(&events, 100.);
        let hits = impacts(&events);
        assert_eq!(hits.len(), 5);
        assert_eq!(&hits[1..], &[55.; 4]);
    }

    #[test]
    fn caustic_blessing_delays_the_burst_without_rebilling_for_pulses() {
        let mut d = duel("Silvernail");
        let mut events = cast(&mut d, AbilitySlot::B, point(3.));
        for _ in 0..11 {
            events.extend(d.step());
        }
        assert!(impacts(&events).is_empty());
        events.extend(d.step());
        assert_eq!(impacts(&events).len(), 1);
        for _ in 0..2 * TICK_HZ {
            events.extend(d.step());
        }
        assert_payment(&events, 40.);
        assert!(impacts(&events).len() > 1);
    }

    #[test]
    fn one_shot_one_kill_miss_debits_only_the_shooter() {
        let events = through_impact(&mut duel("Kestrel"), AbilitySlot::C, -8.);
        assert_payment(&events, 140.);
        assert!(impacts(&events).is_empty());
    }

    #[test]
    fn forced_accord_charges_once_for_the_return_trip() {
        let mut d = duel("Phinn");
        let events = through_impact(&mut d, AbilitySlot::C, 7.);
        assert_payment(&events, 60.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.world.entities.position(1).x < 3.);
    }

    #[test]
    fn polite_company_transfers_the_defense_share_without_rebilling() {
        let mut d = duel("Phinn");
        // The grant publishes a timed marker, not the shield value.
        // Price rank one from the pre-cast stats and the native Phinn B row.
        let defense = d.world.entities[0].armor() + d.world.entities[0].shield();
        let fort = 100. + 0.05 * d.heroes[0].max_hp + 0.18 * defense;
        d.cast(AbilitySlot::B, CastTarget::SelfCast);
        let mut events = vec![];
        let mut grants = 0;
        let mut expiry = None;
        for _ in 0..4 * TICK_HZ {
            let frame = d.world.step();
            if expiry == Some(d.world.tick) {
                d.heroes[0].fortified_health = 0.;
            }
            for event in &frame {
                if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                    && buff.target == 1
                    && buff.source == 1
                    && buff.kind == halcyon_sim::SimBuffKind::PhinnPoliteCompanyFortify
                {
                    assert_eq!(buff.remaining_seconds, 2.);
                    d.heroes[0].fortified_health = fort;
                    expiry = Some(d.world.tick + 2 * TICK_HZ);
                    grants += 1;
                }
            }
            d.check(&frame);
            events.extend(frame);
        }
        assert_eq!(grants, 1);
        assert_eq!(d.heroes[0].fortified_health, 0.);
        assert_payment(&events, 40.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.world.entities.position(1).x < 3.);
    }

    #[test]
    fn badaboom_knockback_and_self_buffs_share_one_debit() {
        let mut d = duel("Tony");
        let events = through_impact(&mut d, AbilitySlot::C, 1.);
        assert_payment(&events, 100.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.world.entities.position(1).x > 3.);
    }

    #[test]
    fn rocket_leap_outer_ring_debits_once_for_the_displacement() {
        let mut d = duel("Joule");
        let events = through_impact(&mut d, AbilitySlot::A, 0.25);
        assert_payment(&events, 100.);
        assert_eq!(impacts(&events).len(), 1);
        assert!(d.world.entities.position(1).x > 3.);
    }
}

mod solo_contacts {
    use super::*;
    use halcyon_sim::ImpactEffect::{Standard, VaryaChainPrimary, VaryaChainSecondary};
    use ledger::Duel;

    fn opening(hero: &str, enemy: &str, items: &[BasicItem], assisted: bool) -> World {
        let mut w = Arena::SovereignsRise.world_with_heroes(&[(0, hero), (5, enemy), (6, enemy)]);
        if assisted {
            w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        }
        w.configure_solo_rise_owner(0);
        for &item in items {
            w.purchase(1, item).unwrap();
        }
        w.tick = 35 * TICK_HZ;
        w.entities.set_position(0, Position::default());
        w.entities.set_position(5, Position { x: 1., y: 0. });
        w
    }

    fn swing(mut w: World, hero: &str, enemy: &str) -> Vec<Event> {
        let target = w.entities[5].id;
        w.command(1, Command::Attack(target)).unwrap();
        let mut d = Duel::new(w, Arena::SovereignsRise, hero);
        d.heroes[1] = ShadowHero::observe(&d.world, Arena::SovereignsRise, 5, enemy);
        let mut out = Vec::new();
        let mut reveals = 0;
        for _ in 0..2 * TICK_HZ {
            let events = d.step();
            reveals += usize::from(d.world.attack_revealed_this_tick(0));
            let done = events.iter().any(|e| {
                matches!(e, Event::Combat(CombatEvent::Damage {
                source: 1, effect, ..
            }) if *effect == if hero == "Varya" { VaryaChainPrimary } else { Standard })
            });
            out.extend(events);
            if done {
                assert_eq!(reveals, 1, "{out:?}");
                return out;
            }
        }
        panic!("no impact: {out:?}");
    }

    fn damage(events: &[Event]) -> Vec<(u32, halcyon_sim::ImpactEffect, u32)> {
        events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    effect,
                    amount,
                    ..
                }) => Some((target, effect, (-amount).to_bits())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn varya_baron_debits_one_chain_for_three_distinct_operands() {
        let w = opening("Varya", "Baron", &[BasicItem::CrystalBit; 2], true);
        let events = swing(w, "Varya", "Baron");
        // c65272bb #23154, #23297, #23300.
        assert_eq!(
            damage(&events),
            [
                (6, Standard, 0xc2c0_2614),
                (6, VaryaChainPrimary, 0xc280_ecf6),
                (6, Standard, 0xbf4b_2cb3),
            ]
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::HeroAbility(HeroAbilityEvent::VaryaChainSpent {
                        source: 1,
                        amount: 170.
                    })
                ))
                .count(),
            1
        );
    }

    #[test]
    fn varya_bounce_pays_crystal_only_without_a_second_weapon_hit() {
        let mut w = opening("Varya", "Baron", &[BasicItem::CrystalBit; 2], true);
        w.entities.set_position(6, Position { x: 2., y: 0. });

        let hits = damage(&swing(w, "Varya", "Baron"));
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[3], (7, VaryaChainSecondary, 0xc280_ecf6));
    }

    #[test]
    fn varya_second_level_chain_gains_twelve_assisted_crystal_damage() {
        let mut w = opening("Varya", "Baron", &[BasicItem::CrystalBit; 2], true);
        w.practice_add_levels(1, 1).unwrap();
        let hits = damage(&swing(w, "Varya", "Baron"));
        assert_eq!(
            hits[1],
            (6, VaryaChainPrimary, (-9000_f32 / 121.).to_bits())
        );
    }

    #[test]
    fn unassisted_varya_has_no_solo_crystal_multiplier() {
        let w = opening("Varya", "Baron", &[], false);
        let hits = damage(&swing(w, "Varya", "Baron"));
        assert_eq!(
            hits[1],
            (6, VaryaChainPrimary, (-3700_f32 / 121.).to_bits())
        );
    }

    fn banner(level: u8, expected: u32) {
        let mut w = opening("Inara", "Idris", &[BasicItem::StormguardBanner], true);
        for seat in [0, 5] {
            w.practice_add_levels(w.entities[seat].id, level - 1)
                .unwrap();
        }
        let events = swing(w, "Inara", "Idris");
        assert_eq!(damage(&events), [(6, Standard, expected)]);
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Item(ItemEvent::ItemCooldownUpdated { actor: 1, .. })
        )));
    }

    #[test]
    fn ready_banner_on_idris_pays_only_the_level_one_basic() {
        banner(1, 0xc284_0000);
    }

    #[test]
    fn ready_banner_never_adds_a_level_two_true_hit_on_idris() {
        banner(2, 0xc28a_54f5);
    }
}
