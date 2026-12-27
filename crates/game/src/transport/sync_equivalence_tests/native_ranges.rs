//! Aim at the rank-two endpoint, with the victim centered on it. Travel time,
//! payment, presentation and the resulting client values are independent checks.
use super::*;
use rank_delivery::rank_two;

struct Endpoint {
    hero: &'static str,
    slot: AbilitySlot,
    queue: KnownQueue,
    range: f32,
    play: (u64, usize, u8),
    cost: Option<(u64, usize, u32, u8)>,
    cooldown: Option<(u64, usize, u32, f32)>,
    hits: &'static [(u64, u32, u16, u8)],
    energy: u32,
    hp: u32,
}

async fn endpoint(path: Route, case: Endpoint) {
    let mut d = rank_two(case.queue, case.hero);
    d.seat.room.lock().unwrap().world.entities.set_position(
        d.enemy,
        Position {
            x: case.range,
            y: 0.,
        },
    );
    cast(&mut d, case.slot, case.range);
    walk(&mut d, 36);
    let (tick, index, selector) = case.play;
    let height = match case.queue {
        SoloBots => 0,
        CasualAral => 0x3d192e1f,
        _ => FLOOR,
    };
    let release = batch(&d.seat, tick);
    point_play(&release[index], selector, [case.range.to_bits(), height, 0]);
    if let Some((at, i, bits, set_mode)) = case.cost {
        assert_eq!(
            batch(&d.seat, at)[i],
            ResourceChange {
                actor: OWNER,
                index: ActorResource::Energy.raw(),
                value: f32::from_bits(bits),
                set_mode,
                flags: [1, 0]
            }
            .message()
        );
    }
    if let Some((at, i, key, seconds)) = case.cooldown {
        cooldown(&batch(&d.seat, at)[i], key, seconds);
    }
    let target = u32::from(wire_id(d.victim));
    let expected: Vec<_> = case
        .hits
        .iter()
        .map(|&(at, bits, word, byte)| (at, bits, word, byte, 0))
        .collect();
    let actual: Vec<_> = impacts(&d.seat, OWNER, target)
        .into_iter()
        .map(|(t, value, w, b, f)| (t, value.to_bits(), w, b, f))
        .collect();
    assert_eq!(actual, expected);
    let launch = match (case.hero, case.slot) {
        ("Caine", C) => Some((0x95982642, 195, 16)),
        ("Anka", A) => Some((0x3e3270a0, 174, 17)),
        ("Kinetic", A) => Some((0x52913acf, 145, 17)),
        _ => None,
    };
    if let Some((profile, operand, slot)) = launch {
        let Fields::Projectile(ProjectileAction::FirePoint(p)) = release[5].fields().unwrap()
        else {
            panic!("missing point projectile")
        };
        assert_eq!(
            (
                p.projectile,
                p.profile_word,
                p.values.map(f32::to_bits),
                p.operand,
                p.slots
            ),
            (
                2200,
                profile,
                [case.range.to_bits(), 0, 0, 0],
                operand,
                [slot; 2]
            )
        );
    }
    if case.queue == CasualAral {
        assert_eq!(
            grant_at(release, Def::Revealed, OWNER, 30000, 0x4066),
            index + 2
        );
    }
    let twister = case.hero == "Karas" && case.slot == B;
    if twister {
        // FORWARD_DASH_DISTANCE = 7. The movement follows the point play one tick later.
        let m = &batch(&d.seat, 707)[11];
        assert!(m.is(Opcode::AutoMoveTo));
        assert_eq!(
            m.forced_move().unwrap(),
            ForcedMove {
                actor: OWNER,
                mode: ForcedMoveMode::Dash,
                speed: f32::from_bits(0x41af00a5),
                destination: [7., f32::from_bits(height), 0.]
            }
        );
    }
    let (_, model) = view(&mut d, path).await;
    assert_eq!(model.actors[&OWNER].energy.to_bits(), case.energy);
    assert_eq!(model.actors[&target].hp.to_bits(), case.hp);
    if twister {
        assert_eq!(
            model.actors[&OWNER].position,
            [
                if path == Live { 0. } else { 7. },
                f32::from_bits(height),
                0.
            ]
        );
    }
}

async fn anka_dagger(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Anka",
            slot: A,
            queue: SoloBotsFold,
            range: 10.,
            play: (702, 2, 0),
            cost: Some((702, 4, 0x431b0000, 1)),
            cooldown: Some((702, 3, 0x232a20b9, 12.)),
            hits: &[(710, 0xc226aaab, 10, 1)],
            energy: 0x431d999a,
            hp: 0x442f2da7,
        },
    )
    .await;
}

async fn anka_knives(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Anka",
            slot: B,
            queue: BlitzBotsSolo,
            range: 8.,
            play: (702, 2, 2),
            cost: Some((702, 4, 0x44020000, 1)),
            cooldown: Some((702, 3, 0x202a1c00, 7.)),
            hits: &[(707, 0xc256a076, 10, 1)],
            energy: 0x44030ccd,
            hp: 0x44e8dc44,
        },
    )
    .await;
}

async fn caine_execution(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Caine",
            slot: C,
            queue: CasualAral,
            range: 10.,
            play: (702, 0, 2),
            cost: None,
            cooldown: None,
            hits: &[(706, 0xc3139ee6, 15, 0), (706, 0xc318c68a, 10, 1)],
            energy: 0x0,
            hp: 0x445ab2cd,
        },
    )
    .await;
}

async fn gwen_aces_high(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Gwen",
            slot: C,
            queue: SoloBots,
            range: 14.,
            play: (702, 3, 3),
            cost: Some((702, 2, 0xc2aa0000, 0)),
            cooldown: Some((713, 0, 0x37422281, 75.)),
            hits: &[(727, 0xc3bb3333, 5, 0)],
            energy: 0x42b86666,
            hp: 0x43b0cccd,
        },
    )
    .await;
}

async fn kinetic_plasma(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Kinetic",
            slot: A,
            queue: BlitzBotsSolo,
            range: 11.,
            play: (702, 2, 0),
            cost: Some((702, 4, 0x439a8000, 1)),
            cooldown: Some((702, 3, 0x20c55737, 2.8)),
            hits: &[(711, 0xc2e493da, 10, 1)],
            energy: 0x439d2ccd,
            hp: 0x44e1480a,
        },
    )
    .await;
}

async fn karas_gust(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Karas",
            slot: A,
            queue: SoloBotsFold,
            range: 7.5,
            play: (702, 3, 0),
            cost: Some((702, 5, 0x437f0000, 1)),
            cooldown: Some((702, 4, 0x6caed088, 11.)),
            hits: &[(714, 0xc2e95555, 10, 1)],
            energy: 0x4380d852,
            hp: 0x441c6da7,
        },
    )
    .await;
}

async fn karas_twister(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Karas",
            slot: B,
            queue: CasualAral,
            range: 7.,
            play: (706, 1, 1),
            cost: Some((706, 0, 0xc28c0000, 0)),
            cooldown: None,
            hits: &[(712, 0xc2b754a7, 10, 1)],
            energy: 0x43a4ec5a,
            hp: 0x448770ca,
        },
    )
    .await;
}

async fn karas_devils_dust(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Karas",
            slot: C,
            queue: SoloBots,
            range: 10.,
            play: (702, 4, 2),
            cost: Some((702, 3, 0xc30c0000, 0)),
            cooldown: Some((702, 5, 0x6eaed3ae, 60.)),
            hits: &[
                (709, 0xc326aaab, 10, 1),
                (712, 0xc326aaab, 10, 1),
                (716, 0xc326aaab, 10, 1),
                (720, 0xc3652aab, 10, 1),
            ],
            energy: 0x4336b0a4,
            hp: 0x0,
        },
    )
    .await;
}

async fn magnus_missile(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Magnus",
            slot: A,
            queue: BlitzBotsSolo,
            range: 10.,
            play: (702, 2, 0),
            cost: Some((707, 1, 0x4413c000, 1)),
            cooldown: Some((707, 0, 0x8ac40c19, 6.)),
            hits: &[(716, 0xc2bbcc68, 10, 1)],
            energy: 0x44150d71,
            hp: 0x44e3d482,
        },
    )
    .await;
}

async fn magnus_chronodriver(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Magnus",
            slot: B,
            queue: CasualAral,
            range: 10.,
            play: (702, 1, 1),
            cost: Some((702, 0, 0xc28c0000, 0)),
            cooldown: None,
            hits: &[(719, 0xc298c68a, 74, 1), (723, 0xc298c68a, 74, 1)],
            energy: 0x43cdced9,
            hp: 0x447f9a85,
        },
    )
    .await;
}

async fn magnus_oblivion(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Magnus",
            slot: C,
            queue: SoloBotsFold,
            range: 22.,
            play: (702, 3, 2),
            cost: Some((702, 5, 0x437f0000, 1)),
            cooldown: Some((702, 4, 0x88c408f3, 75.)),
            hits: &[(722, 0xc39c4000, 10, 1)],
            energy: 0x438143d7,
            hp: 0x43d54000,
        },
    )
    .await;
}

async fn malene_light(path: Route) {
    endpoint(
        path,
        Endpoint {
            hero: "Malene",
            slot: A,
            queue: SoloBots,
            range: 9.,
            play: (702, 3, 0),
            cost: Some((702, 2, 0xc2480000, 0)),
            cooldown: Some((707, 0, 0xb66b221b, 15.)),
            hits: &[(720, 0xc2af0000, 10, 1)],
            energy: 0x437d3333,
            hp: 0x4420e99a,
        },
    )
    .await;
}
delivery_routes!(
    anka_dagger,
    anka_knives,
    caine_execution,
    gwen_aces_high,
    kinetic_plasma,
    karas_gust,
    karas_twister,
    karas_devils_dust,
    magnus_missile,
    magnus_chronodriver,
    magnus_oblivion,
    malene_light
);
