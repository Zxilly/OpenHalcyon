//! Native statistics columns populated from this room's authoritative simulation.
use crate::replication::messages::wire_id;
use halcyon_protocol::{Message, PlayerStatistics, StatisticsReport, TeamStatistics};
use halcyon_sim::{BasicItem, Kind, PlayerScore, TeamScore, World};
use std::io;

const EMPTY_ITEM: u32 = 0x0000_ffff;

// 048D body +0x590..+0x5dc, nineteen network-order words. Android
// 0x82d8fc calls 0x82d980 (zero-fill and sentinels), copies 0x64c bytes
// FROM the packet, then calls 0x81dfc0. Its final loop swaps words
// 356..375 into 0x2b09f78 + 4*i. The initializer's sole caller is this
// receive case. The two ratios at 0x81d594 and 0x81d5ec use the four
// floats preceding this array in memory (body +0x63c), not these words.
// Windows 4.13.0 0x4d4f92 calls 0x4c3a70. The loop at 0x4c4110 stores
// ntohl(body[356+i]) at 0x1e6fa88 + 4*i. The store is the only direct
// code reference to that array. Neither client identifies a producer.
//
// index   body   c65272bb   seven full ARAL reports (min..max)
//     0   0590       5032   1906..2117
//     1   0594         87     77..178
//     2   0598        422    246..394
//     3   059c        367    172..275
//     4   05a0         32     15..54
//     5   05a4         13      6..41
//     6   05a8          0      0
//     7   05ac         15      6..17
//     8   05b0          0      0
//     9   05b4          0      0
//    10   05b8          0      0
//    11   05bc          0      0
//    12   05c0          0      0
//    13   05c4          0      0
//    14   05c8          0      0
//    15   05cc          0      0
//    16   05d0       1335      0
//    17   05d4        622      0
//    18   05d8        252      0
//
// No producer or gameplay mapping has been identified. Keep unavailable
// values zero, including the observed zeros whose purpose is also unknown.
const UNAVAILABLE_AUXILIARY_WORDS: [u32; 19] = [0; 19];

#[derive(Clone, Copy)]
#[repr(u8)]
enum ItemBuild {
    Unspecified = 0,
    Weapon = 1,
    Crystal = 2,
    Support = 3,
    Hybrid = 4,
}

fn completed_build(score: &PlayerScore) -> ([u32; 10], ItemBuild) {
    use BasicItem::*;
    let mut items = [EMPTY_ITEM; 10];
    let (mut weapon, mut crystal, mut support) = (0, 0, 0);
    for (slot, item) in items.iter_mut().zip(score.completed_items()) {
        *slot = item.template();
        // The weapon and crystal pages in the delivered item stores each
        // contain nine completed items. Boots count with other utility items.
        match item {
            Sorrowblade | SerpentMask | Spellsword | PoisonedShiv | BreakingPoint | TensionBow
            | Bonesaw | TornadoTrigger | TyrantsMonocle => weapon += 1,
            Shatterglass | Spellfire | Frostburn | DragonsEye | Clockwork | BrokenMyth
            | EveOfHarvest | Aftershock | AlternatingCurrent => crystal += 1,
            _ => support += 1,
        }
    }
    // Reconstructs the 52 occupied slots in the ARAL and Rise references,
    // including empty histories, ties with boots and one mixed build.
    let build = if weapon > 0 && crystal > 0 {
        ItemBuild::Hybrid
    } else if support > weapon.max(crystal) {
        ItemBuild::Support
    } else if crystal > 0 {
        ItemBuild::Crystal
    } else {
        ItemBuild::Weapon
    };
    (items, build)
}

/// Computes the `0x048D` interaction rate for a seat.
///
/// Retail ARAL deducts the full initial `0x0433` respawn timer on each death
/// from the common match clock (`world.tick / TICK_HZ`), including fractional
/// pre-10-minute timers and timers still running at settlement.
fn interaction_rate(world: &World, score: &PlayerScore) -> f32 {
    if world.is_aral_lane() {
        if score.interactions == 0 {
            return 0.;
        }
        let match_seconds = world.tick as f64 / halcyon_sim::TICK_HZ as f64;
        let alive_seconds = match_seconds - score.respawn_seconds_charged;
        if alive_seconds <= 0. {
            return 0.;
        }
        (f64::from(score.interactions) * 60. / alive_seconds) as f32
    } else {
        score.average_interactions_per_minute_alive()
    }
}

pub(crate) fn snapshot(world: &World) -> io::Result<Message> {
    statistics_report(world)?.encode()
}

fn statistics_report(world: &World) -> io::Result<StatisticsReport> {
    let mut players = Vec::new();
    // Match the player-info stream: each actual hero in reserved seat order, including bots.
    for hero in world.entities.iter().filter(|e| e.kind == Kind::Hero) {
        let score = world
            .player_score(hero.id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing hero statistics"))?;
        // The archive confirms purchase history on ARAL and Rise. Blitz
        // and Fold retain their current-inventory settlement contract.
        let (items, build) = if world.is_aral_lane() || world.is_5v5_enabled() {
            completed_build(score)
        } else {
            let mut items = [EMPTY_ITEM; 10];
            for (slot, held) in items.iter_mut().zip(&hero.inventory) {
                *slot = held.kind.template();
            }
            (items, ItemBuild::Unspecified)
        };
        players.push(PlayerStatistics {
            player: u32::from(wire_id(hero.id)),
            team: hero.team + 1,
            slot_flag: 255,
            damage_to_heroes: score.damage_to_heroes,
            weapon_damage_to_heroes: score.weapon_damage_to_heroes,
            crystal_damage_to_heroes: score.crystal_damage_to_heroes,
            true_damage_to_heroes: score.true_damage_to_heroes,
            damage_to_structures: score.damage_to_structures,
            // 048D tracks the exact proximity awards. Counter 45 rounds each
            // contribution separately and passive income is excluded.
            ambient_gold_input: world.ambient_gold(hero.id).map_or(0., |a| a.total()),
            lane_farm_at_five: u16::try_from(score.lane_last_hits_at_five.unwrap_or(0))
                .unwrap_or(u16::MAX),
            net_worth_at_five: u16::try_from(score.net_worth_at_five.unwrap_or(0))
                .unwrap_or(u16::MAX),
            deaths_by_turret: u8::try_from(score.turret_deaths).unwrap_or(u8::MAX),
            jungle_farm_at_five: u16::try_from(score.jungle_last_hits_at_five).unwrap_or(u16::MAX),
            counter_jungle_farm: 0,
            scout_cam_uses: u8::try_from(score.scout_cam_uses).unwrap_or(u8::MAX),
            smurf_score: 0.,
            average_interactions_per_minute_alive: interaction_rate(world, score),
            item_build: build as u8,
            items,
        });
    }
    let damage = world.structure_damage();
    let ratio_inputs = [
        damage.towers.others,
        damage.towers.minions,
        damage.crystals.others,
        damage.crystals.minions,
    ];
    let teams = std::array::from_fn(|i| {
        team_statistics(&world.team_scores()[i], i as u8 + 1, world.is_aral_lane())
    });
    Ok(StatisticsReport {
        players,
        teams,
        auxiliary_words: UNAVAILABLE_AUXILIARY_WORDS,
        minion_damage_ratio_inputs: ratio_inputs.map(f32::to_bits),
    })
}

fn team_statistics(score: &TeamScore, team: u8, aral: bool) -> TeamStatistics {
    let five = score.at_five.unwrap_or_default();
    let ten = score.at_ten.unwrap_or_default();
    let five_kills = score.structure_kills_at_five.unwrap_or_default();
    let ten_kills = score.structure_kills_at_ten.unwrap_or_default();
    TeamStatistics {
        team,
        average_net_worth_at_five: five.average_net_worth as f32,
        average_level_at_five: five.average_level as f32,
        average_net_worth_at_ten: ten.average_net_worth as f32,
        average_level_at_ten: ten.average_level as f32,
        hero_kills_at_five: u8::try_from(five.hero_kills).unwrap_or(u8::MAX),
        hero_kills_at_ten: u8::try_from(ten.hero_kills).unwrap_or(u8::MAX),
        first_armory_kill_time: score.first_enemy_armory_kill_seconds.unwrap_or(0.) as f32,
        // All seven ARAL reports leave the tier times blank, including
        // games with all five turrets on one side destroyed.
        first_outer_turret_kill_time: if aral {
            0.
        } else {
            score.first_enemy_outer_tower_kill_seconds.unwrap_or(0.) as f32
        },
        // 0630 / 0634 / 063A count towers at five minutes, ten minutes
        // and game end. The crystal contributes damage but no extra kill.
        byte_630: u8::try_from(five_kills.towers).unwrap_or(u8::MAX),
        structure_kills_at_ten: u8::try_from(ten_kills.towers).unwrap_or(u8::MAX),
        structure_kills: u8::try_from(score.structure_kills.towers).unwrap_or(u8::MAX),
        first_blackclaw_capture_time: score.first_blackclaw_capture_seconds.unwrap_or(0.) as f32,
        first_ghostwing_capture_time: score.first_ghostwing_capture_seconds.unwrap_or(0.) as f32,
        blackclaw_captures: u8::try_from(score.blackclaw_captures).unwrap_or(u8::MAX),
        ghostwing_captures: u8::try_from(score.ghostwing_captures).unwrap_or(u8::MAX),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Fields;
    use halcyon_sim::{CombatEvent, Event};

    // Exercise the native subrange independently of the codec's column
    // layout. Only the auxiliary words come from the original recording.
    fn check_auxiliary_block(world: &World, captured: [u32; 19]) {
        const AUXILIARY_START: usize = 0x590;
        const TEAM_AVERAGES_START: usize = 0x5dc;
        let mut report = statistics_report(world).unwrap();
        let original = report.encode().unwrap();
        for (index, observed) in captured.iter().enumerate() {
            if *observed == 0 {
                assert_eq!(report.auxiliary_words[index], 0, "word {index}");
            }
        }
        report.auxiliary_words = captured;
        let msg = report.encode().unwrap();
        let mut expected = original.body;
        expected[AUXILIARY_START..TEAM_AVERAGES_START]
            .copy_from_slice(captured.map(u32::to_be_bytes).as_flattened());
        assert_eq!(msg.body, expected);
        let Fields::MatchStatistics(decoded) = msg.fields().unwrap() else {
            panic!("expected match statistics");
        };
        assert_eq!(decoded.auxiliary_words(), captured);
    }

    #[test]
    fn rise_auxiliary_block_preserves_the_three_trailing_integers() {
        let mut world = World::new(17, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        // c65272bb, vgr_decoded.jsonl line 43115, chunk 13. Read the
        // captured bytes independently of the server's report writer.
        const CAPTURE: [u8; 76] = [
            0, 0, 0x13, 0xa8, 0, 0, 0, 0x57, 0, 0, 1, 0xa6, 0, 0, 1, 0x6f, 0, 0, 0, 0x20, 0, 0, 0,
            0x0d, 0, 0, 0, 0, 0, 0, 0, 0x0f, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0x37, 0, 0, 2, 0x6e, 0, 0, 0, 0xfc,
        ];
        let mut message = snapshot(&world).unwrap();
        message.body[0x590..0x5dc].copy_from_slice(&CAPTURE);
        let Fields::MatchStatistics(decoded) = message.fields().unwrap() else {
            panic!("expected match statistics");
        };
        let words = decoded.auxiliary_words();
        assert_eq!(
            words,
            [
                5032, 87, 422, 367, 32, 13, 0, 15, 0, 0, 0, 0, 0, 0, 0, 0, 1335, 622, 252,
            ]
        );
        check_auxiliary_block(&world, words);
    }

    #[test]
    fn aral_auxiliary_blocks_preserve_the_gap_and_zero_tail() {
        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        // Full packets.bin reports in archive order. The JSONL previews
        // stop after 46 body bytes, before this block.
        for prefix in [
            [2105, 178, 394, 275, 17, 9, 0, 9],   // ff8a37e1 #100612
            [2103, 88, 312, 211, 33, 10, 0, 14],  // 8033dd36 #45314
            [1966, 103, 254, 199, 15, 6, 0, 6],   // b98d3255 #29524
            [1922, 155, 246, 172, 18, 8, 0, 8],   // 8454884c #100983
            [1906, 77, 276, 206, 36, 14, 0, 12],  // 36d93919 #22627
            [2102, 112, 356, 234, 33, 10, 0, 12], // 2becf48d #54153
            [2117, 119, 322, 208, 54, 41, 0, 17], // 2f7085e8 #43425
        ] {
            let mut captured = [0; 19];
            captured[..prefix.len()].copy_from_slice(&prefix);
            check_auxiliary_block(&world, captured);
        }
    }

    #[test]
    fn aral_tower_columns_are_independent_of_crystal_damage_and_tier_times() {
        // ARAL 00: 2007 and 2006 fall before minute five, with 2005,
        // 2004, 2003 and crystal 2001 falling afterwards. ARAL 04 reaches
        // minute ten with all five fallen but the crystal still standing.
        for (at_five, ten_minutes, expected) in [(2, false, [2, 0, 5]), (0, true, [0, 5, 5])] {
            let mut score = TeamScore::default();
            score.structure_kills.towers = at_five;
            score.structure_kills_at_five = Some(score.structure_kills);
            score.structure_kills.towers = 5;
            score.structure_kills_at_ten = ten_minutes.then_some(score.structure_kills);
            score.structure_kills.crystals = 1;
            score.first_enemy_outer_tower_kill_seconds = Some(87.);
            let team = team_statistics(&score, 2, true);
            assert_eq!(
                [
                    team.byte_630,
                    team.structure_kills_at_ten,
                    team.structure_kills
                ],
                expected
            );
            assert_eq!(team.first_outer_turret_kill_time, 0.);
            assert_eq!(
                team_statistics(&score, 2, false).first_outer_turret_kill_time,
                87.
            );
        }
    }

    #[test]
    fn player_info_actor_ids_items_and_teams_follow_the_real_roster() {
        for humans in [1, 6] {
            let mut world = World::new(17, humans);
            if humans == 6 {
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[1, 1, 1, 0, 0, 0]).unwrap();
            }
            world.entities.set_gold(0, 1000);
            world.purchase(1, BasicItem::SixSins).unwrap();
            let msg = snapshot(&world).unwrap();
            let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
                panic!()
            };
            for (seat, hero) in world
                .entities
                .iter()
                .filter(|e| e.kind == Kind::Hero)
                .enumerate()
            {
                let row = report.slot(seat).unwrap();
                assert_eq!(
                    (row.player, row.team, row.slot_flag),
                    (u32::from(wire_id(hero.id)), hero.team + 1, 255)
                );
            }
            let used = if humans == 6 { 6 } else { 10 };
            assert_eq!(report.slot(used).unwrap().player, u32::MAX);
            let row = report.slot(0).unwrap();
            assert_eq!(row.items[0], BasicItem::SixSins.template());
            assert_eq!(row.items[1..], [0xffff; 9]);
            assert_eq!(row.item_build, 0);
            assert_eq!(report.auxiliary_words(), [0; 19]);
        }
    }

    #[test]
    fn rise_records_completed_items_even_when_only_a_component_is_still_held() {
        let mut world = World::new(17, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities.set_gold(0, 50_000);
        let item = world.purchase(1, BasicItem::Shatterglass).unwrap().granted;
        world.sell_item(1, item.instance).unwrap();
        world.purchase(1, BasicItem::WeaponBlade).unwrap();
        let message = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = message.fields().unwrap() else {
            panic!()
        };
        let first = report.slot(0).unwrap();
        assert_eq!(first.items[0], 465);
        assert_eq!(first.items[1..], [0xffff; 9]);
        assert_eq!(first.item_build, 2);
    }

    #[test]
    fn aral_completed_builds_keep_sold_items_and_group_repeated_purchases() {
        use BasicItem::*;
        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        // 048D+0x300 and +0x580 extracts from ARAL 00 and 04. The
        // Stormcrown is sold before the seventh completed purchase.
        let cases: &[(u8, &[BasicItem], &[u32])] = &[
            (
                2,
                &[
                    AlternatingCurrent,
                    SeraphicShell,
                    EveOfHarvest,
                    BrokenMyth,
                    AlternatingCurrent,
                ],
                &[509, 509, 539, 511, 496],
            ),
            (
                1,
                &[
                    Stormcrown,
                    SerpentMask,
                    BreakingPoint,
                    Pulseweave,
                    JourneyBoots,
                    Bonesaw,
                    Sorrowblade,
                ],
                &[519, 479, 507, 533, 489, 482, 464],
            ),
            (
                3,
                &[
                    DragonsEye,
                    AlternatingCurrent,
                    HalcyonChargers,
                    FountainOfRenewal,
                    SlumberingHusk,
                ],
                &[523, 509, 490, 487, 525],
            ),
            (
                4,
                &[
                    HalcyonChargers,
                    Shatterglass,
                    Shatterglass,
                    Spellfire,
                    SeraphicShell,
                    PoisonedShiv,
                ],
                &[490, 465, 465, 522, 539, 520],
            ),
            (1, &[SixSins, WeaponInfusion], &[]),
            (2, &[HalcyonChargers, Spellfire], &[490, 522]),
        ];
        for (seat, &(_, purchases, _)) in cases.iter().enumerate() {
            world.entities.set_gold(seat, 50_000);
            let actor = seat as u32 + 1;
            for &item in purchases {
                let held = world.purchase(actor, item).unwrap().granted;
                if item == Stormcrown {
                    world.sell_item(actor, held.instance).unwrap();
                }
            }
        }
        let message = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = message.fields().unwrap() else {
            panic!()
        };
        for (seat, &(build, _, expected)) in cases.iter().enumerate() {
            let row = report.slot(seat).unwrap();
            assert_eq!(&row.items[..expected.len()], expected);
            assert!(
                row.items[expected.len()..]
                    .iter()
                    .all(|item| *item == 0xffff)
            );
            assert_eq!(row.item_build, build);
        }
    }

    #[test]
    fn repurchases_do_not_overflow_the_ten_slots_or_the_adjacent_build() {
        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 50_000);
        world.entities.set_gold(1, 50_000);
        world.purchase(2, BasicItem::Sorrowblade).unwrap();
        // Synthetic overflow case. The longest recorded history is seven.
        for turn in 0..11 {
            let item = if turn % 2 == 0 {
                BasicItem::AlternatingCurrent
            } else {
                BasicItem::Shatterglass
            };
            let held = world.purchase(1, item).unwrap().granted;
            world.sell_item(1, held.instance).unwrap();
        }
        let message = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = message.fields().unwrap() else {
            panic!()
        };
        assert_eq!(
            report.slot(0).unwrap().items,
            [509, 509, 509, 509, 509, 465, 465, 465, 465, 465]
        );
        let second = report.slot(1).unwrap();
        assert_eq!(second.items[0], 464);
        assert_eq!(second.items[1..], [0xffff; 9]);
    }

    #[test]
    fn report_counts_only_authorized_scout_cam_deployments_in_the_owning_seat() {
        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let point = world.entities.position(0);
        let totem = halcyon_sim::AralStarter::VisionTotem.grant();
        let deploy = halcyon_sim::Command::DeployVisionTotem {
            instance: totem.instance,
            point,
        };
        world.command(1, deploy).unwrap();
        world.tick += 140 * halcyon_sim::TICK_HZ;
        world.command(1, deploy).unwrap();
        assert!(world.command(1, deploy).is_err());
        let trap = world.purchase(1, BasicItem::ScoutTrap).unwrap().granted;
        world
            .command(
                1,
                halcyon_sim::Command::DeployScoutTrap {
                    instance: trap.instance,
                },
            )
            .unwrap();
        world
            .command(
                2,
                halcyon_sim::Command::DeployVisionTotem {
                    instance: totem.instance,
                    point: world.entities.position(1),
                },
            )
            .unwrap();
        assert_eq!(world.player_score(1).unwrap().scout_cam_uses, 2);
        let message = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = message.fields().unwrap() else {
            panic!("expected match statistics");
        };
        assert_eq!(report.slot(0).unwrap().scout_cam_uses, 2);
        assert_eq!(report.slot(1).unwrap().scout_cam_uses, 1);
        assert_eq!(report.slot(2).unwrap().scout_cam_uses, 0);
    }

    #[test]
    fn interaction_rate_is_zero_until_a_hero_acts() {
        use halcyon_sim::{Command, Position, TICK_HZ};
        let mut world = World::new(17, 1);
        let rates = |world: &World| {
            let msg = snapshot(world).unwrap();
            let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
                panic!("expected match statistics");
            };
            assert_eq!(report.auxiliary_words(), [0; 19]);
            std::array::from_fn::<_, 10, _>(|i| {
                report
                    .slot(i)
                    .unwrap()
                    .average_interactions_per_minute_alive
            })
        };
        for _ in 0..30 * TICK_HZ {
            world.step();
        }
        assert_eq!(rates(&world), [0.; 10]);

        let id = world.entities[0].id;
        // Holding the current order is not an interaction.
        let standing = world.entities.view(0).order();
        world.command(id, standing).unwrap();
        assert_eq!(rates(&world), [0.; 10]);

        let from = world.entities.position(0);
        let order = Command::MoveTo(Position {
            x: from.x + 1.,
            y: from.y,
        });
        world.command(id, order).unwrap();
        world.command(id, order).unwrap();
        // One action in half a minute alive.
        let active: Vec<_> = rates(&world).into_iter().filter(|r| *r != 0.).collect();
        assert_eq!(active, [2.]);
    }

    #[tokio::test]
    async fn bots_report_actions_not_planner_ticks_and_an_afk_seat_reports_zero() {
        use halcyon_sim::TICK_HZ;
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.seats[0].peers = Default::default();
        for _ in 0..90 * TICK_HZ {
            room.tick();
        }
        let rates: Vec<_> = room
            .world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Hero)
            .map(|e| {
                let score = room.world.player_score(e.id).unwrap();
                (e.bot, score.average_interactions_per_minute_alive())
            })
            .collect();
        assert!(rates.iter().any(|(bot, _)| !bot), "{rates:?}");
        // The planner resubmits an order several times a second.
        assert!(
            rates.iter().all(|&(bot, rate)| if bot {
                rate > 0. && rate < 120.
            } else {
                rate == 0.
            }),
            "{rates:?}"
        );
    }

    #[test]
    fn completed_match_reports_its_actual_damage_and_crystal_loss() {
        // The bots can leave all tower damage to minions. Order one hero
        // to hit the opposing tower before handing the seat back to the AI.
        let mut world = World::new(17, 1);
        let tower = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.team != world.entities[0].team)
            .unwrap();
        let mut start = world.entities.position(tower);
        start.x -= 1.;
        world.entities.set_position(0, start);
        let attack = halcyon_sim::Command::Attack(world.entities[tower].id);
        world.command(world.entities[0].id, attack).unwrap();
        let mut observed = [0_f32; 4];
        let mut checked_tower_only = false;
        while world.winner.is_none() && world.tick < 100_000 {
            for event in world.step() {
                let Event::Combat(CombatEvent::Damage {
                    target,
                    amount,
                    presentation: Some(damage),
                    ..
                }) = event
                else {
                    continue;
                };
                let Some(victim) = world.entities.gameplay_index(target) else {
                    continue;
                };
                let pair = match world.entities[victim].kind {
                    Kind::Tower => 0,
                    Kind::Crystal => 2,
                    _ => continue,
                };
                let minion = usize::from(damage.source_kind == Some(Kind::Minion));
                observed[pair + minion] += amount;
            }
            if observed[0] > 0. && !world.entities[0].bot {
                world.entities[0].bot = true;
            }
            // c65272bb surrendered after the outer towers took damage.
            // Both crystal words stay zero until an actual crystal impact.
            if !checked_tower_only && observed[0] > 0. && observed[1] > 0. {
                let msg = snapshot(&world).unwrap();
                let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
                    panic!("expected match statistics");
                };
                let sums = report.minion_damage_ratio_inputs().map(f32::from_bits);
                assert_eq!(sums, [observed[0], observed[1], 0., 0.]);
                checked_tower_only = true;
            }
        }
        assert!(checked_tower_only);
        let winner = usize::from(world.winner.expect("crystal defeat"));
        let msg = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
            panic!()
        };
        let team = report.team(winner).unwrap();
        let truth = &world.team_scores()[winner];
        assert_eq!(
            u32::from(team.structure_kills),
            truth.structure_kills.towers
        );
        assert_eq!(truth.structure_kills.crystals, 1);
        let sums = report.minion_damage_ratio_inputs().map(f32::from_bits);
        assert_eq!(sums, observed);
        assert!(sums[2] + sums[3] > 0.);
        assert_eq!(
            team.first_outer_turret_kill_time,
            truth.first_enemy_outer_tower_kill_seconds.unwrap_or(0.) as f32
        );
        assert!((0..10).any(|i| report.slot(i).unwrap().damage_to_heroes > 0.));
        assert!((0..10).any(|i| {
            report
                .slot(i)
                .unwrap()
                .average_interactions_per_minute_alive
                > 0.
        }));
    }

    #[test]
    fn aral_interaction_rates_deduct_full_initial_respawn_timers_and_recover_one_clock() {
        use halcyon_sim::{Command, Position, TICK_HZ};

        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();

        // Advance to a non-integer-tick respawn duration (< 6 minutes), then give
        // three heroes distinct actions and death histories:
        // - seat 0 (actor 1): acts, dies at t=30.65s (fractional 0433 timer), respawns, acts again
        // - seat 1 (actor 2): acts, never dies
        // - seat 2 (actor 3): acts, dies 5s before settlement and is STILL DEAD at 0x048D
        // - seat 3 (actor 4): never acts -> rate 0.0
        for _ in 0..20 * TICK_HZ {
            world.step();
        }
        let move_hero = |world: &mut World, seat: usize, dx: f32| {
            let id = world.entities[seat].id;
            let pos = world.entities.position(seat);
            world
                .command(
                    id,
                    Command::MoveTo(Position {
                        x: pos.x + dx,
                        y: pos.y,
                    }),
                )
                .unwrap();
        };
        for step in 1..=5 {
            move_hero(&mut world, 0, step as f32 * 0.5);
            move_hero(&mut world, 1, step as f32 * 0.5);
            move_hero(&mut world, 2, step as f32 * 0.5);
        }

        // Advance to t = 30.65s (tick 613), where ARAL initial respawn timer is fractional
        // (~12.128472s, whereas respawn_ticks is ceil(12.128472 * 20) = 243 ticks = 12.15s).
        while world.tick < 613 {
            world.step();
        }
        // Move seat 0 off the protected ARAL spawn platform before lethal damage.
        world.entities.set_position(0, Position { x: 0., y: 0. });
        let lethal = world.entities.max_hp(0) * 10.;
        let _ = world.apply_true_damage(world.entities[0].id, lethal);
        let first_timer = world
            .respawn_seconds(world.entities[0].id)
            .expect("seat 0 dead with initial 0433 timer");
        assert!(
            (first_timer * TICK_HZ as f32).fract() > 0.01,
            "expected fractional initial respawn timer, got {first_timer}"
        );

        // Step past seat 0's respawn, then issue another action.
        for _ in 0..30 * TICK_HZ {
            world.step();
        }
        assert!(world.entities.hp(0) > 0.);
        move_hero(&mut world, 0, 1.5);

        // Kill seat 2 with only 5s left before settlement; its full ~14.2s timer must still count.
        world.entities.set_position(2, Position { x: 0., y: 0. });
        let lethal_seat2 = world.entities.max_hp(2) * 10.;
        let _ = world.apply_true_damage(world.entities[2].id, lethal_seat2);
        let late_timer = world
            .respawn_seconds(world.entities[2].id)
            .expect("seat 2 dead with initial 0433 timer");
        for _ in 0..5 * TICK_HZ {
            world.step();
        }
        assert!(
            world.entities.hp(2) <= 0.,
            "seat 2 must still be dead at 048D"
        );

        let msg = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
            panic!("expected match statistics");
        };

        let elapsed = world.tick as f64 / TICK_HZ as f64;
        let timers = [f64::from(first_timer), 0.0, f64::from(late_timer)];
        let mut clocks = Vec::new();
        for (seat, charged) in timers.into_iter().enumerate() {
            let rate = report
                .slot(seat)
                .unwrap()
                .average_interactions_per_minute_alive;
            assert!(rate > 0., "seat {seat} expected positive rate, got {rate}");
            let count = (f64::from(rate) * (elapsed - charged) / 60.0).round();
            assert_eq!(
                count as u32,
                world
                    .player_score(world.entities[seat].id)
                    .unwrap()
                    .interactions
            );
            clocks.push(60.0 * count / f64::from(rate) + charged);
        }
        assert_eq!(
            report
                .slot(3)
                .unwrap()
                .average_interactions_per_minute_alive,
            0.
        );

        let min_clock = clocks.iter().copied().fold(f64::INFINITY, f64::min);
        let max_clock = clocks.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(
            (max_clock - min_clock) / max_clock <= 1e-6,
            "ARAL interaction clocks diverged: {clocks:?} (elapsed={elapsed})"
        );
    }

    #[test]
    fn aral_interaction_rate_returns_zero_when_charged_respawn_exceeds_match_clock() {
        use halcyon_sim::{Command, Position, TICK_HZ};

        let mut world = World::new(17, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();

        for _ in 0..2 * TICK_HZ {
            world.step();
        }
        let id = world.entities[0].id;
        let pos = world.entities.position(0);
        world
            .command(
                id,
                Command::MoveTo(Position {
                    x: pos.x + 1.,
                    y: pos.y,
                }),
            )
            .unwrap();
        // Move off the protected ARAL spawn platform and die at t=2s with a >10s initial timer
        // so elapsed - respawn_seconds_charged < 0.
        world.entities.set_position(0, Position { x: 0., y: 0. });
        let lethal = world.entities.max_hp(0) * 10.;
        let _ = world.apply_true_damage(id, lethal);
        assert!(world.respawn_seconds(id).is_some());
        assert!(world.player_score(id).unwrap().respawn_seconds_charged >= 10.);

        let msg = snapshot(&world).unwrap();
        let Fields::MatchStatistics(report) = msg.fields().unwrap() else {
            panic!("expected match statistics");
        };
        assert_eq!(
            report
                .slot(0)
                .unwrap()
                .average_interactions_per_minute_alive,
            0.
        );
    }
}
