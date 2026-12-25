//! Runtime Pillar #4 guardrail: every health, energy and gold change on a
//! hero must be explained by the events the simulation publishes.
//!
//! A shadow client starts from the authoritative bars and only learns from
//! events, the way a delta-driven wire client does. On every whole second it
//! must agree with the simulation (minus any Rise regen still owed to the
//! next one-second pulse). Wave 4's Lifespring/Fountain drift on 5v5 Rise, a
//! silent `hp` write with no replication event, fails this test immediately.

use halcyon_data::GameData;
use halcyon_sim::{
    BasicItem, CombatEvent, Command, Event, HeroAbilityEvent, ItemEvent, ItemTarget,
    LifecycleEvent, Position, ProgressionEvent, TICK_HZ, World,
};

const SUBJECT: usize = 0;
const SUBJECT_HERO: &str = "Ringo";
/// Long enough for several regen pulses, flask/potion windows and income settles.
const OBSERVED_SECONDS: u64 = 10;
/// Float accumulation over twenty per-tick additions.
const BAR_TOLERANCE: f32 = 0.05;
const DRAINED_MAX_HP: f32 = 5000.;
const DRAINED_HP: f32 = 1500.;
const DRAINED_MAX_ENERGY: f32 = 2000.;
const DRAINED_ENERGY: f32 = 200.;
const STARTING_GOLD: u32 = 20_000;
/// Starter Healing Flask instance held by seat 0 in ARAL and Blitz.
const STARTER_FLASK_INSTANCE: u32 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arena {
    HalcyonFold,
    Aral,
    Blitz,
    SovereignsRise,
}

impl Arena {
    const ALL: [Self; 4] = [
        Self::HalcyonFold,
        Self::Aral,
        Self::Blitz,
        Self::SovereignsRise,
    ];

    const fn seats(self) -> usize {
        match self {
            Self::SovereignsRise => 10,
            _ => 6,
        }
    }

    const fn teams(self) -> &'static [u8] {
        match self {
            Self::SovereignsRise => &[0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            _ => &[0, 1, 0, 1, 0, 1],
        }
    }

    fn world(self) -> World {
        let data = GameData::builtin();
        let seats = u8::try_from(self.seats()).expect("seat count fits a byte");
        let mut world = World::from_data(71, seats, data).unwrap();
        if self != Self::SovereignsRise {
            world.use_six_human_roster().unwrap();
        }
        world.assign_teams(self.teams()).unwrap();
        world.enable_builtin_hero_kits();
        for seat in 0..self.seats() {
            world.select_hero(seat, SUBJECT_HERO, data).unwrap();
        }
        match self {
            Self::HalcyonFold => world.use_halcyon_fold().unwrap(),
            Self::Aral => world.use_aral_lane().unwrap(),
            Self::Blitz => world.use_blitz().unwrap(),
            Self::SovereignsRise => world.use_sovereigns_rise_5v5(Some(data)).unwrap(),
        }
        for seat in 0..self.seats() {
            world.entities[seat].bot = false;
        }
        world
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

/// One actor's bars as a delta-driven client reconstructs them.
#[derive(Clone, Copy, Debug)]
struct ShadowBars {
    hp: f32,
    energy: f32,
    gold: i64,
    /// A level, purchase or respawn republishes the whole hero this tick.
    resync: bool,
}

impl ShadowBars {
    fn observe(world: &World, index: usize) -> Self {
        Self {
            hp: world.entities.hp(index) - world.entities.pending_hp_regen(index),
            energy: world.entities.energy(index) - world.entities.pending_energy_regen(index),
            gold: i64::from(world.entities.gold(index)),
            resync: false,
        }
    }

    fn add_hp(&mut self, delta: f32, max_hp: f32) {
        if self.hp > 0. {
            self.hp = (self.hp + delta).clamp(0., max_hp);
        }
    }

    fn add_energy(&mut self, delta: f32, max_energy: f32) {
        self.energy = (self.energy + delta).clamp(0., max_energy);
    }
}

/// Totals that prove a scenario exercised the paths it claims to cover.
#[derive(Clone, Copy, Debug, Default)]
struct Coverage {
    hp_gained: f32,
    energy_gained: f32,
}

struct LedgerRun {
    world: World,
    label: String,
    subject_id: u32,
    shadow: ShadowBars,
    coverage: Coverage,
    mismatches: Vec<String>,
}

impl LedgerRun {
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
        let enemy = (0..arena.seats())
            .find(|&seat| arena.teams()[seat] != arena.teams()[SUBJECT])
            .expect("an enemy seat");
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
        let shadow = ShadowBars::observe(&world, SUBJECT);
        let mut run = Self {
            world,
            label: format!("{arena:?} {loadout:?}"),
            subject_id,
            shadow,
            coverage: Coverage::default(),
            mismatches: Vec::new(),
        };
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

    fn apply(&mut self, event: &Event) {
        let id = self.subject_id;
        let max_hp = self.world.entities.max_hp(SUBJECT);
        let max_energy = self.world.entities.max_energy(SUBJECT);
        let shadow = &mut self.shadow;
        match *event {
            Event::Combat(CombatEvent::Damage { target, hp, .. }) if target == id => {
                shadow.hp = hp;
            }
            Event::Combat(CombatEvent::Heal { target, amount, .. }) if target == id => {
                shadow.add_hp(amount, max_hp);
                self.coverage.hp_gained += amount;
            }
            Event::Progression(ProgressionEvent::HealthRegenerated { id: healed, delta })
                if healed == id =>
            {
                shadow.add_hp(delta, max_hp);
                self.coverage.hp_gained += delta;
            }
            Event::Progression(ProgressionEvent::EnergyRestored {
                id: restored,
                amount,
                ..
            }) if restored == id => {
                shadow.add_energy(amount, max_energy);
                self.coverage.energy_gained += amount;
            }
            Event::Item(ItemEvent::FlaskPulse { actor, energy, .. }) if actor == id => {
                shadow.add_energy(energy, max_energy);
                self.coverage.energy_gained += energy;
            }
            Event::Combat(
                CombatEvent::CastStarted {
                    source,
                    energy_spent: Some(spent),
                    ..
                }
                | CombatEvent::CastReleased {
                    source,
                    energy_spent: Some(spent),
                    ..
                },
            ) if source == id => shadow.add_energy(-spent, max_energy),
            Event::HeroAbility(HeroAbilityEvent::VaryaChainSpent { source, amount })
                if source == id =>
            {
                shadow.add_energy(-amount, max_energy);
            }
            Event::Progression(ProgressionEvent::GoldAward {
                id: paid, amount, ..
            }) if paid == id => shadow.gold += i64::from(amount),
            Event::Item(ItemEvent::Purchase(ref purchase)) if purchase.actor == id => {
                shadow.gold -= i64::from(purchase.paid);
                shadow.resync = true;
            }
            Event::Item(ItemEvent::ItemSold(ref sale)) if sale.actor == id => {
                shadow.gold = i64::from(sale.balance);
                shadow.resync = true;
            }
            Event::Progression(ProgressionEvent::Level { id: leveled, .. }) if leveled == id => {
                shadow.resync = true;
            }
            Event::Lifecycle(
                LifecycleEvent::Spawn { id: actor }
                | LifecycleEvent::Respawn { id: actor, .. }
                | LifecycleEvent::Death { id: actor, .. },
            ) if actor == id => shadow.resync = true,
            _ => {}
        }
    }

    fn step(&mut self) {
        let events = self.world.step();
        for event in &events {
            self.apply(event);
        }
        if std::mem::take(&mut self.shadow.resync) {
            let gold = self.shadow.gold;
            self.shadow = ShadowBars::observe(&self.world, SUBJECT);
            // Purchases and sales carry exact gold; keep checking it.
            self.shadow.gold = gold;
        }
        if self.world.tick.is_multiple_of(TICK_HZ) {
            self.compare();
        }
    }

    fn compare(&mut self) {
        let world = &self.world;
        let owed_hp = world.entities.pending_hp_regen(SUBJECT);
        let owed_energy = world.entities.pending_energy_regen(SUBJECT);
        let hp = world.entities.hp(SUBJECT) - owed_hp;
        let energy = world.entities.energy(SUBJECT) - owed_energy;
        let gold = i64::from(world.entities.gold(SUBJECT));
        let tick = world.tick;
        if (hp - self.shadow.hp).abs() > BAR_TOLERANCE {
            self.mismatches.push(format!(
                "{} tick {tick}: hp {hp} (owed {owed_hp}) but events explain {}",
                self.label, self.shadow.hp
            ));
            self.shadow.hp = hp;
        }
        if (energy - self.shadow.energy).abs() > BAR_TOLERANCE {
            self.mismatches.push(format!(
                "{} tick {tick}: energy {energy} (owed {owed_energy}) but events explain {}",
                self.label, self.shadow.energy
            ));
            self.shadow.energy = energy;
        }
        if gold != self.shadow.gold {
            self.mismatches.push(format!(
                "{} tick {tick}: gold {gold} but events explain {}",
                self.label, self.shadow.gold
            ));
            self.shadow.gold = gold;
        }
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
            let subject_id = world.entities[SUBJECT].id;
            let home = world.entities.position(SUBJECT);
            let enemy = (0..arena.seats())
                .find(|&seat| arena.teams()[seat] != arena.teams()[SUBJECT])
                .expect("an enemy seat");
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
            let mut run = LedgerRun {
                shadow: ShadowBars::observe(&world, SUBJECT),
                world,
                label: format!("{arena:?} MidSecond({missing})"),
                subject_id,
                coverage: Coverage::default(),
                mismatches: Vec::new(),
            };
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
        let subject_id = world.entities[SUBJECT].id;
        world.entities.set_max_hp(SUBJECT, DRAINED_MAX_HP);
        world.entities.set_hp(SUBJECT, DRAINED_HP);
        world.entities.set_max_energy(SUBJECT, DRAINED_MAX_ENERGY);
        world.entities.set_energy(SUBJECT, DRAINED_ENERGY);
        world.step();
        let run = LedgerRun {
            shadow: ShadowBars::observe(&world, SUBJECT),
            world,
            label: format!("{arena:?} Fountain"),
            subject_id,
            coverage: Coverage::default(),
            mismatches: Vec::new(),
        };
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
