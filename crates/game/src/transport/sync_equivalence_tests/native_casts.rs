//! Decode the same completed cast on all four routes. Rank scaling belongs to
//! the simulation. Here the ordered effects and the restored bars must agree.
use super::*;
use measurements::{Step, actions};
use rank_transitions::{place, self_order};

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Point,
    Target,
    Anchor,
    Energy,
    Secondary,
    Barrier,
    FortifiedHealth,
    Cooldown,
    Adjust,
    Impact,
    Compact,
    Extended,
    Spawn,
    Push,
}
use Effect::*;

impl From<&Step> for Effect {
    fn from(step: &Step) -> Self {
        match step {
            Step::Point(..) => Point,
            Step::Target(..) => Target,
            Step::Cooldown(..) => Cooldown,
            Step::Adjust(..) => Adjust,
            Step::Energy(..) => Energy,
            Step::Secondary(..) => Secondary,
            Step::Barrier(..) => Barrier,
            Step::FortifiedHealth(..) => FortifiedHealth,
            Step::Compact(..) => Compact,
            Step::Extended(..) => Extended,
            Step::Impact(..) => Impact,
            Step::Spawn(..) => Spawn,
            Step::Push(..) => Push,
            Step::Anchor(..) => Anchor,
        }
    }
}

async fn assert_cast(mut d: Duel, start: usize, expected: &[Effect]) {
    let stream = actions(&d, start);
    let actual: Vec<_> = stream.iter().map(|(_, step)| Effect::from(step)).collect();
    assert_eq!(actual, expected);
    let [live, seek, observer, reconnect] = snapshots(&mut d).await;
    for (route, model) in [(Seek, seek), (Observer, observer), (Reconnect, reconnect)] {
        for actor in [OWNER, ENEMY, 1502] {
            let bars = |model: &WireClientModel| {
                let a = &model.actors[&actor];
                [a.hp, a.energy, a.barrier, a.fortified].map(f32::to_bits)
            };
            assert_eq!(bars(&model), bars(&live), "{route:?} actor {actor}");
        }
    }
}

fn prepare(hero: &str, slot: AbilitySlot, rank: u8) -> (Duel, usize) {
    let mut d = Duel::new(SoloBotsFold, hero, 1.5);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_ability_ranks(0, [rank, rank, rank.min(3)]);
    }
    let start = d.seat.history.len();
    match (hero, slot) {
        ("Petal", C) => {
            cast(&mut d, A, 1.);
            walk(&mut d, 25);
            self_order(&mut d, C);
        }
        ("Silvernail", A) => {
            cast(&mut d, A, 4.);
            walk(&mut d, 12);
            cast(&mut d, A, -4.);
        }
        ("Ringo", B) | ("Sanfeng", C) => self_order(&mut d, slot),
        ("Alpha" | "Baptiste", B) => d.order(Command::Cast {
            slot,
            target: CastTarget::Entity(d.victim),
        }),
        ("Magnus", C) => {
            cast(&mut d, A, 4.);
            walk(&mut d, 13);
            cast(&mut d, C, 1.5);
        }
        ("Kinetic" | "Caine" | "Anka", _) => cast(&mut d, slot, 6.),
        ("Vox", A) => {
            self_order(&mut d, B);
            walk(&mut d, 10);
            cast(&mut d, A, 3.);
        }
        _ => cast(&mut d, slot, 1.5),
    }
    let ticks = match (hero, slot) {
        ("Baptiste", B) => 54,
        ("Sanfeng", C) => 48,
        ("Magnus", C) => 34,
        _ => 24,
    };
    walk(&mut d, ticks);
    (d, start)
}

fn support(hero: &str, slot: AbilitySlot, rank: u8) -> (Duel, usize) {
    // Neither event kit is draftable. Install its native template before the
    // opening declaration while keeping the corresponding Blitz roster stats.
    let mut d = match hero {
        "Hero057" => {
            Duel::with_setup(BlitzBotsSolo, "Ringo", 2., |w| {
                w.entities[0].type_id = EntityTemplate::Hero057.as_raw();
            })
            .0
        }
        "LanceBallLance" => {
            Duel::with_setup(BlitzBotsSolo, "Lance", 2., |w| {
                w.entities[0].type_id = EntityTemplate::LanceBallLance.as_raw();
            })
            .0
        }
        _ => Duel::new(SoloBotsFold, hero, 2.),
    };
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_ability_ranks(0, [rank, rank, rank.min(3)]);
        if matches!((hero, slot), ("Grace", C) | ("Lorelai", C)) {
            e.set_position(2, Position { x: 1., y: 0. });
            e.set_hp(2, 100.);
        }
    }
    let start = d.seat.history.len();
    if hero == "Churnwalker" {
        place(&d, d.enemy, 5.);
        cast(&mut d, A, 8.);
        walk(&mut d, 16);
    }
    match (hero, slot) {
        ("Churnwalker", B) => self_order(&mut d, slot),
        ("Amael", A) => {
            self_order(&mut d, A);
            walk(&mut d, 29);
            cast(&mut d, A, 11.);
        }
        ("Grace" | "Lorelai", C) => d.order(Command::Cast {
            slot,
            target: CastTarget::Entity(3),
        }),
        _ => cast(&mut d, slot, 3.),
    }
    let ticks = match (hero, slot) {
        ("Grace", C) => 42,
        ("Yates", C) => 38,
        ("LanceBallLance", _) => 10,
        _ => 25,
    };
    walk(&mut d, ticks);
    (d, start)
}

#[tokio::test]
async fn targeted_dash_spends_health_and_hits_twice() {
    let (d, start) = prepare("Alpha", B, 1);
    assert_cast(
        d,
        start,
        &[
            Target, Compact, Compact, Cooldown, Compact, Impact, Impact, Compact, Compact,
        ],
    )
    .await;
}

#[tokio::test]
async fn tether_and_returning_soul() {
    let (d, start) = prepare("Baptiste", B, 5);
    assert_cast(
        d,
        start,
        &[
            Target, Compact, Compact, Cooldown, Energy, Compact, Extended, Compact, Impact,
            Compact, Impact, Energy, Energy,
        ],
    )
    .await;
}

#[tokio::test]
async fn self_cast_before_regeneration() {
    let (d, start) = prepare("Ringo", B, 1);
    assert_cast(d, start, &[Target, Cooldown, Energy, Compact, Energy]).await;
}

#[tokio::test]
async fn projectile_marks_the_victim() {
    let (d, start) = prepare("Anka", A, 5);
    assert_cast(
        d,
        start,
        &[Point, Cooldown, Energy, Compact, Impact, Compact, Energy],
    )
    .await;
}

#[tokio::test]
async fn secondary_resource_before_barrier() {
    let (d, start) = prepare("Idris", A, 1);
    assert_cast(
        d,
        start,
        &[
            Point, Compact, Compact, Compact, Compact, Compact, Point, Compact, Secondary,
            Secondary, Barrier, Compact,
        ],
    )
    .await;
}

#[tokio::test]
async fn knockback_during_stamina_payment() {
    let (d, start) = prepare("Lance", B, 1);
    assert_cast(
        d,
        start,
        &[
            Point, Compact, Secondary, Secondary, Push, Compact, Cooldown, Compact, Secondary,
            Impact, Secondary, Secondary, Secondary, Secondary, Secondary, Secondary, Secondary,
            Secondary, Secondary, Secondary, Secondary,
        ],
    )
    .await;
}

#[tokio::test]
async fn two_stakes_form_a_tripwire() {
    let (d, start) = prepare("Silvernail", A, 5);
    assert_cast(
        d,
        start,
        &[
            Point, Spawn, Cooldown, Energy, Point, Spawn, Cooldown, Energy, Energy, Compact,
            Compact, Compact, Impact,
        ],
    )
    .await;
}

#[tokio::test]
async fn push_then_fortification() {
    let (d, start) = prepare("Sanfeng", C, 3);
    assert_cast(
        d,
        start,
        &[
            Target,
            Push,
            Compact,
            Cooldown,
            Compact,
            Impact,
            FortifiedHealth,
        ],
    )
    .await;
}

#[tokio::test]
async fn marked_target_receives_follow_up() {
    let (d, start) = prepare("Magnus", C, 3);
    assert_cast(
        d,
        start,
        &[
            Point, Cooldown, Energy, Compact, Impact, Compact, Point, Cooldown, Energy, Energy,
            Compact, Impact, Energy,
        ],
    )
    .await;
}

#[tokio::test]
async fn two_cooldowns_for_one_payment() {
    let (d, start) = prepare("Kinetic", B, 1);
    assert_cast(
        d,
        start,
        &[Point, Cooldown, Cooldown, Energy, Compact, Energy],
    )
    .await;
}

#[tokio::test]
async fn each_contact_adjusts_the_cooldown() {
    let (d, start) = prepare("Caine", A, 1);
    assert_cast(
        d,
        start,
        &[
            Point, Cooldown, Compact, Compact, Impact, Compact, Adjust, Compact, Compact, Impact,
            Compact, Adjust, Compact, Cooldown, Compact, Impact, Compact, Adjust,
        ],
    )
    .await;
}

#[tokio::test]
async fn resonance_precedes_the_dash_shots() {
    let (d, start) = prepare("Vox", A, 1);
    assert_cast(
        d,
        start,
        &[
            Target, Cooldown, Energy, Compact, Compact, Point, Point, Cooldown, Energy, Target,
            Energy, Compact, Impact, Impact, Compact, Compact,
        ],
    )
    .await;
}

#[tokio::test]
async fn seed_detonation_after_regeneration() {
    let (d, start) = prepare("Petal", C, 3);
    assert_cast(
        d,
        start,
        &[
            Point, Cooldown, Energy, Compact, Energy, Push, Compact, Compact, Impact, Target,
            Cooldown, Energy, Energy,
        ],
    )
    .await;
}

#[tokio::test]
async fn ally_target_heals_after_two_guards() {
    let (d, start) = support("Grace", C, 3);
    assert_cast(
        d,
        start,
        &[
            Target, Compact, Compact, Compact, Cooldown, Cooldown, Cooldown, Energy, Compact,
            Compact, Impact,
        ],
    )
    .await;
}

#[tokio::test]
async fn chain_adjustment_precedes_forced_move() {
    let (d, start) = support("Churnwalker", B, 5);
    assert_cast(
        d,
        start,
        &[
            Point, Cooldown, Energy, Compact, Compact, Impact, Adjust, Target, Energy, Compact,
            Impact, Push, Compact, Cooldown, Energy, Compact, Impact, Compact, Impact, Energy,
            Compact, Impact,
        ],
    )
    .await;
}

#[tokio::test]
async fn ally_target_requires_an_anchor() {
    let (d, start) = support("Lorelai", C, 1);
    assert_cast(
        d,
        start,
        &[Target, Anchor, Compact, Cooldown, Energy, Compact, Energy],
    )
    .await;
}

#[tokio::test]
async fn event_kit_on_a_standard_roster() {
    let (d, start) = support("Hero057", A, 1);
    assert_cast(
        d,
        start,
        &[Point, Cooldown, Energy, Compact, Impact, Energy],
    )
    .await;
}

#[tokio::test]
async fn event_push_precedes_play() {
    let (d, start) = support("LanceBallLance", B, 1);
    assert_cast(d, start, &[Push, Point, Cooldown]).await;
}

#[tokio::test]
async fn charge_and_point_release() {
    let (d, start) = support("Amael", A, 1);
    assert_cast(
        d,
        start,
        &[
            Target, Compact, Energy, Compact, Compact, Energy, Compact, Point, Energy, Cooldown,
            Extended, Anchor, Compact, Impact, Push, Compact, Energy,
        ],
    )
    .await;
}

#[tokio::test]
async fn barrier_follows_landing() {
    let (d, start) = support("Yates", C, 3);
    assert_cast(
        d,
        start,
        &[
            Point, Push, Compact, Cooldown, Energy, Compact, Compact, Compact, Compact, Impact,
            Barrier, Energy,
        ],
    )
    .await;
}
