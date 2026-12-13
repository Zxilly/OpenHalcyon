//! Sovereign's Rise first clear. The intended camp is public map geometry.
//! An attack target exists only when the team can actually see a monster.

use super::ThreatAssessment;
use crate::maps::sovereigns_5v5::{
    CAMP_LEASH_RADIUS, CAMP_SPAWN_TICK, CampKind5v5, NORMAL_CAMP_RESPAWN_TICKS,
};
use crate::{Kind, Position, Room};
use halcyon_data::EntityTemplate;
use serde::Serialize;

// c65272bb slots 17 and 21 scout the weapon-side camps before the spawn.
// Both then clear bears, crystal and the healing camp in that quadrant.
// At 118.28 s the first side reaches its gold camp.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub(super) enum OpeningCamp {
    #[default]
    ScoutWeapon,
    ScoutHealing,
    ScoutGold,
    Bears,
    Crystal,
    Healing,
    Gold,
    Done,
}

impl OpeningCamp {
    fn next(self) -> Self {
        match self {
            Self::ScoutWeapon => Self::ScoutHealing,
            Self::ScoutHealing => Self::ScoutGold,
            Self::ScoutGold => Self::Bears,
            Self::Bears => Self::Crystal,
            Self::Crystal => Self::Healing,
            Self::Healing => Self::Gold,
            Self::Gold | Self::Done => Self::Done,
        }
    }

    fn contains(self, template: u16) -> bool {
        matches!(
            (self, EntityTemplate::from_raw(template)),
            (Self::Bears, Some(EntityTemplate::BigBear))
                | (Self::Crystal, Some(EntityTemplate::CrystalTreant))
                | (
                    Self::Healing,
                    Some(EntityTemplate::HealingTreant | EntityTemplate::SmallBear)
                )
                | (Self::Gold, Some(EntityTemplate::GoldTreant))
        )
    }
}

impl Room<'_> {
    /// Keep a targeted support with a ranged laner instead of assigning
    /// them the only solo lane by seat order. Swap two undrafted bots,
    /// leaving the opening jungler and every lane's head count intact.
    pub(super) fn rise_lane_side(&self, index: usize) -> i8 {
        use crate::heroes::engine::CastTargeting;

        let side = self.entities.solo_side(index);
        let hero = &self.entities[index];
        if !self.is_5v5_enabled()
            || !self.has_rise_side_lanes()
            || !hero.bot
            || self.draft_jungle_5v5(index).is_some()
        {
            return side;
        }
        let team = hero.team;
        let allies = || {
            self.entities
                .iter()
                .take(10)
                .enumerate()
                .filter(|(_, e)| e.team == team && e.kind == Kind::Hero)
        };
        let support = |i: usize| {
            crate::heroes::kits::kit_spec(self.entities[i].type_id).is_some_and(|kit| {
                [kit.a.targeting, kit.b.targeting]
                    .into_iter()
                    .any(|target| {
                        matches!(
                            target,
                            CastTargeting::TargetAlly | CastTargeting::TargetAllyOrSelf
                        )
                    })
            })
        };
        let Some((captain, _)) = allies().find(|&(i, e)| {
            e.bot
                && self.draft_jungle_5v5(i).is_none()
                && support(i)
                && !allies().any(|(j, _)| {
                    i != j && self.entities.solo_side(j) == self.entities.solo_side(i)
                })
        }) else {
            return side;
        };
        let jungler = self.rise_jungler(team);
        if jungler == Some(captain) {
            return side;
        }
        let partner = allies().find(|&(i, e)| {
            Some(i) != jungler
                && e.stats.range >= 4.
                && !support(i)
                && allies().any(|(j, other)| {
                    j != i
                        && Some(j) != jungler
                        && other.bot
                        && self.draft_jungle_5v5(j).is_none()
                        && self.entities.solo_side(i) == self.entities.solo_side(j)
                        && !support(j)
                })
        });
        if let Some((carry, _)) = partner {
            let duo_side = self.entities.solo_side(carry);
            if index == captain {
                return duo_side;
            }
            if index != carry && side == duo_side {
                return self.entities.solo_side(captain);
            }
        }
        side
    }

    pub(super) fn rise_opening_active(&self) -> bool {
        self.is_5v5_enabled() && self.tick < CAMP_SPAWN_TICK + NORMAL_CAMP_RESPAWN_TICKS
    }

    /// Pick one stable volunteer even when several shop as junglers.
    /// Respect explicit human picks and never take a drafted lane away.
    /// Use starting stats and spawn slots so that buying, dying or moving
    /// during the clear cannot hand the route to a different hero.
    pub(super) fn rise_jungler(&self, team: u8) -> Option<usize> {
        if !self.is_5v5_enabled() {
            return None;
        }
        let home = self.layout.objective(team);
        let (bears, _) = self.opening_site(home, OpeningCamp::Bears)?;
        let candidates = self
            .entities
            .iter()
            .take(10)
            .enumerate()
            .filter(|(i, hero)| {
                hero.kind == Kind::Hero
                    && hero.team == team
                    && self.draft_jungle_5v5(*i).unwrap_or(hero.bot)
            });
        candidates
            .max_by(|&(i, a), &(j, b)| {
                let priority = |idx| {
                    (
                        self.draft_jungle_5v5(idx) == Some(true),
                        self.is_5v5_jungler(idx),
                        self.bot_brains.on_opening_clear(self.entities[idx].id),
                    )
                };
                // Clearing two monsters depends on sustained output. Compare
                // initial basic attacks, not a laner's purchases or XP lead.
                let damage_per_second = |idx: usize| {
                    let hero = &self.entities[idx];
                    let levels = f32::from(self.entities.level(idx).saturating_sub(1));
                    let weapon = hero.stats.weapon
                        - hero.item_stats.bonus_weapon
                        - hero.stats.growth.weapon * levels;
                    weapon.max(0.) * hero.base_attack_speed(1).unwrap_or(1.)
                };
                let distance = |idx: usize| {
                    self.layout
                        .home(self.entities[idx].id, team, Kind::Hero)
                        .dist(bears)
                };
                priority(i)
                    .cmp(&priority(j))
                    .then_with(|| damage_per_second(i).total_cmp(&damage_per_second(j)))
                    .then_with(|| a.stats.hp.total_cmp(&b.stats.hp))
                    .then_with(|| distance(j).total_cmp(&distance(i)))
                    .then_with(|| b.id.cmp(&a.id))
            })
            .map(|(idx, _)| idx)
    }

    fn opening_site(&self, home: Position, camp: OpeningCamp) -> Option<(Position, [Position; 2])> {
        let kind = match camp {
            OpeningCamp::ScoutWeapon => CampKind5v5::WeaponTreant,
            OpeningCamp::Bears => CampKind5v5::BigBearPair,
            OpeningCamp::Crystal => CampKind5v5::CrystalTreant,
            OpeningCamp::ScoutHealing | OpeningCamp::Healing => CampKind5v5::HealingAndSmallBear,
            OpeningCamp::ScoutGold | OpeningCamp::Gold => CampKind5v5::GoldTreant,
            OpeningCamp::Done => return None,
        };
        let (_, _, spawns) = self
            .camp_locations_5v5()
            .filter(|(k, center, _)| *k == kind && center.x.signum() == home.x.signum())
            .filter(|(_, center, _)| match camp {
                OpeningCamp::ScoutHealing => center.y.signum() != home.x.signum(),
                OpeningCamp::Healing => center.y.signum() == home.x.signum(),
                _ => true,
            })
            .min_by(|a, b| a.1.dist(home).total_cmp(&b.1.dist(home)))?;
        let [a, b] = spawns;
        Some((
            Position {
                x: (a.x + b.x) * 0.5,
                y: (a.y + b.y) * 0.5,
            },
            spawns,
        ))
    }

    pub(super) fn rise_opening_plan(
        &self,
        hero_idx: usize,
        threat: &ThreatAssessment,
        camp: &mut OpeningCamp,
    ) -> Option<(Option<u32>, Position)> {
        if threat.nearby_enemy_heroes > 0 || threat.in_enemy_turret_range {
            return None;
        }
        let hero = &self.entities[hero_idx];
        let pos = self.entities.position(hero_idx);
        let home = self.layout.objective(hero.team);
        while let Some((center, spawns)) = self.opening_site(home, *camp) {
            if matches!(
                *camp,
                OpeningCamp::ScoutWeapon | OpeningCamp::ScoutHealing | OpeningCamp::ScoutGold
            ) {
                // Move by arrival, not a replay timestamp. If the scout was
                // delayed by combat, resume at bears on the public spawn.
                if self.tick >= CAMP_SPAWN_TICK {
                    *camp = OpeningCamp::Bears;
                } else if pos.dist(center) <= 1.5 {
                    *camp = camp.next();
                } else {
                    return Some((None, center));
                }
                continue;
            }
            if self.tick >= CAMP_SPAWN_TICK {
                let mut best = None;
                for (i, monster) in self.entities.iter().enumerate() {
                    if monster.kind != Kind::Neutral
                        || !self.bot_can_target(hero.team, i)
                        || !camp.contains(monster.type_id)
                    {
                        continue;
                    }
                    let point = self.entities.position(i);
                    if !spawns
                        .iter()
                        .any(|spawn| spawn.dist(point) <= CAMP_LEASH_RADIUS)
                        || !self.is_position_reachable(pos, point)
                    {
                        continue;
                    }
                    let rank = pos.dist(point)
                        + 3. * self.entities.hp(i) / self.entities.max_hp(i).max(1.);
                    if best.is_none_or(|(score, id, _)| (rank, monster.id) < (score, id)) {
                        best = Some((rank, monster.id, point));
                    }
                }
                if let Some((_, id, point)) = best {
                    return Some((Some(id), point));
                }
                // An empty view from across a wall is not evidence of a
                // clear. Walk to the actual spawn before moving on.
                if self.tick > CAMP_SPAWN_TICK && pos.dist(center) <= hero.stats.sight() * 0.5 {
                    if let Some(blind) = spawns.into_iter().find(|&point| {
                        self.native_navigation
                            .as_ref()
                            .is_some_and(|map| !map.can_see(pos, point))
                    }) {
                        return Some((None, blind));
                    }
                    *camp = camp.next();
                    continue;
                }
            }
            return Some((None, center));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, MacroMode, TICK_HZ, World};
    use halcyon_data::GameData;

    fn roster() -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(2, 10, data).unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1, 0, 1, 0, 1]).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for (seat, hero) in [
            "Tony", "Inara", "Inara", "Tony", "Ardan", "Ardan", "Varya", "Varya", "Ringo", "Ringo",
        ]
        .into_iter()
        .enumerate()
        {
            world.select_hero(seat, hero, data).unwrap();
            world.entities[seat].bot = true;
        }
        world.set_external_bot_driver(true);
        world
    }

    #[test]
    fn rise_lane_pair_keeps_targeted_support_in_reach_without_moving_a_drafted_hero() {
        let mut w = roster();
        let sides = |world: &World| [0, 2, 4, 6, 8].map(|i| world.rise_lane_side(i));
        let original = [0, -1, 1, 0, -1];
        w.set_5v5_jungle_assignment(0, true);
        // Ardan starts alone on top. Inara can cover that lane while
        // Ardan and Ringo take bottom and the jungle and mid stay intact.
        let paired = [0, 1, -1, 0, -1];
        assert_eq!(sides(&w), paired);
        w.entities.set_hp(8, 0.);
        assert_eq!(sides(&w), paired);
        w.entities[2].bot = false;
        assert_eq!(sides(&w), original);
        w.entities[2].bot = true;
        w.set_5v5_jungle_assignment(2, false);
        assert_eq!(sides(&w), original);

        let mut w = roster();
        w.set_5v5_jungle_assignment(0, true);
        w.select_hero(4, "Adagio", GameData::builtin()).unwrap();
        assert_eq!(sides(&w), paired);
        w.set_5v5_jungle_assignment(4, false);
        assert_eq!(sides(&w), original);
        w.configure_aram_mid_only(2000, 3).unwrap();
        assert_eq!(sides(&w), [0; 5]);
    }

    #[test]
    fn rise_jungle_selects_one_role_per_side_and_honours_draft_overrides() {
        let mut world = roster();
        for team in [0, 1] {
            let selected = world.rise_jungler(team).unwrap();
            assert!(world.is_5v5_jungler(selected));
            let other = (0..10)
                .find(|&i| {
                    i != selected && world.entities[i].team == team && world.is_5v5_jungler(i)
                })
                .unwrap();
            world.entities.set_position(other, Position::default());
            world.entities.set_hp(selected, 0.);
            world.entities[other].stats.weapon += 90.;
            world.entities[other].item_stats.bonus_weapon += 90.;
            assert_eq!(world.rise_jungler(team), Some(selected));
            world.set_5v5_jungle_assignment(selected, false);
            assert_eq!(world.rise_jungler(team), Some(other));
            let human = usize::from(team) + 4;
            world.entities[human].bot = false;
            world.set_5v5_jungle_assignment(human, true);
            assert_eq!(world.rise_jungler(team), Some(human));
        }
        world.configure_aram_mid_only(2000, 3).unwrap();
        assert_eq!(world.rise_jungler(0), None);
        assert_eq!(world.rise_jungler(1), None);
    }

    #[test]
    fn rise_jungle_does_not_start_a_clear_after_the_hero_has_crossed_mid() {
        for team in [0, 1] {
            let mut world = roster();
            let hero = world.rise_jungler(team).unwrap();
            world.entities.retain(|e| e.kind == Kind::Hero);
            world.tick = crate::SOVEREIGNS_5V5_PREP_TICKS;
            let forward = if team == 0 { 1. } else { -1. };
            // A brief step back across mid must not restart a skipped clear.
            for x in [5. * forward, -forward] {
                world.entities.set_position(hero, Position { x, y: 0. });
                let threat = world.evaluate_threat(hero);
                let bb = world.step_bot_macro_bt(hero, &threat);
                assert_eq!(bb.mode, MacroMode::LanePush);
                world.tick += TICK_HZ;
            }
        }
    }

    #[test]
    fn rise_jungle_scouts_the_own_weapon_side_then_holds_at_bears() {
        let mut world = roster();
        world.tick = crate::SOVEREIGNS_5V5_PREP_TICKS;
        for team in [0, 1] {
            let assigned = world.rise_jungler(team).unwrap();
            let mut farmers = 0;
            for i in (0..10).filter(|i| i % 2 == usize::from(team)) {
                let threat = world.evaluate_threat(i);
                let bb = world.step_bot_macro_bt(i, &threat);
                if bb.mode == MacroMode::JungleFarm {
                    farmers += 1;
                    assert_eq!(i, assigned);
                    assert_eq!(bb.focus_entity, None);
                    let side = if team == 0 { -1. } else { 1. };
                    // Public move destinations of 1517 and 1521, c65272bb
                    // 15.03–41.18 s. The underlying map is mirrored.
                    let mut bb = bb;
                    for (x, y) in [
                        (24.29, -28.34),
                        (18.80, -42.82),
                        (34.21, -14.71),
                        (34.46, 16.69),
                    ] {
                        assert_eq!(bb.focus_entity, None);
                        assert!((bb.anchor.x - side * x).abs() < 0.02, "{bb:?}");
                        assert!((bb.anchor.y - side * y).abs() < 0.02, "{bb:?}");
                        let threat = world.evaluate_threat(i);
                        assert!(matches!(
                            world.decide_with_context(i, &bb, &threat),
                            Command::MoveTo(_)
                        ));
                        world.entities.set_position(i, bb.anchor);
                        let threat = world.evaluate_threat(i);
                        bb = world.step_bot_macro_bt(i, &threat);
                    }
                    assert_eq!(
                        world.decide_with_context(i, &bb, &world.evaluate_threat(i)),
                        Command::Stop
                    );
                }
            }
            assert_eq!(farmers, 1);
        }
    }

    #[test]
    fn rise_jungle_ignores_hidden_occupants_and_clears_both_bears_before_rotating() {
        let mut world = roster();
        let hero = world.rise_jungler(0).unwrap();
        // No allied towers providing remote sight of this camp.
        world.entities.retain(|e| e.kind == Kind::Hero);
        let home = world.layout.objective(0);
        let (bears, spawns) = world.opening_site(home, OpeningCamp::Bears).unwrap();
        world.tick = CAMP_SPAWN_TICK + 1;
        let evaluate = |w: &mut World| {
            let threat = w.evaluate_threat(hero);
            w.step_bot_macro_bt(hero, &threat)
        };
        let unknown = evaluate(&mut world);
        assert_eq!((unknown.focus_entity, unknown.anchor), (None, bears));
        let ids = spawns.map(|pos| {
            let id = world.spawn_with_stats(
                crate::maps::native_camps::NEUTRAL_TEAM,
                Kind::Neutral,
                world.entities[hero].stats,
                pos,
                false,
            );
            let monster = world.index(id).unwrap();
            world.entities[monster].type_id = EntityTemplate::BigBear.as_raw();
            assert!(!world.visible_index(0, monster));
            id
        });
        let hidden = evaluate(&mut world);
        assert_eq!((hidden.focus_entity, hidden.anchor), (None, bears));
        world.entities.set_position(hero, bears);
        for _ in 0..2 {
            let bb = evaluate(&mut world);
            let target = bb.focus_entity.unwrap();
            assert!(ids.contains(&target));
            assert_eq!(
                world.decide_with_context(hero, &bb, &world.evaluate_threat(hero)),
                Command::Attack(target)
            );
            let monster = world.index(target).unwrap();
            world.entities.set_hp(monster, 0.);
            world.tick += TICK_HZ;
        }
        for expected in [
            OpeningCamp::Crystal,
            OpeningCamp::Healing,
            OpeningCamp::Gold,
        ] {
            let bb = evaluate(&mut world);
            assert_eq!(bb.mode, MacroMode::JungleFarm);
            assert_eq!(bb.focus_entity, None);
            assert_eq!(bb.anchor, world.opening_site(home, expected).unwrap().0);
            if expected == OpeningCamp::Healing {
                assert!(bb.anchor.y < 0.);
            }
            world.entities.set_position(hero, bb.anchor);
            world.tick += TICK_HZ;
        }
        assert_eq!(evaluate(&mut world).mode, MacroMode::LanePush);
    }

    #[test]
    fn rise_jungle_uses_jawbreaker_only_for_a_visible_camp_in_reach() {
        use crate::{AbilitySlot, CastTarget};

        let mut world = roster();
        world.enable_builtin_hero_kits();
        world.entities.retain(|e| e.kind == Kind::Hero);
        world.set_5v5_jungle_assignment(0, true);
        world.entities.set_ability_ranks(0, [1, 1, 1]);
        world.tick = CAMP_SPAWN_TICK + 1;
        let home = world.layout.objective(0);
        let (bears, spawns) = world.opening_site(home, OpeningCamp::Bears).unwrap();
        let id = world.spawn_with_stats(
            crate::maps::native_camps::NEUTRAL_TEAM,
            Kind::Neutral,
            world.entities[0].stats,
            spawns[0],
            false,
        );
        let monster = world.index(id).unwrap();
        world.entities[monster].type_id = EntityTemplate::BigBear.as_raw();
        let threat = ThreatAssessment::default();
        assert!(!world.visible_index(0, monster));
        assert_eq!(world.rise_camp_cast(0, monster, &threat), None);
        let far = Position {
            x: spawns[0].x + 6.,
            y: spawns[0].y,
        };
        world.entities.set_position(0, far);
        assert_eq!(world.rise_camp_cast(0, monster, &threat), None);
        world.entities.set_position(0, bears);
        let bb = world.step_bot_macro_bt(0, &threat);
        assert_eq!(bb.focus_entity, Some(id));
        let decide = |w: &World| w.decide_with_context(0, &bb, &threat);
        assert_eq!(
            decide(&world),
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast
            }
        );
        let mut contested = threat;
        contested.nearby_enemy_heroes = 1;
        assert_eq!(world.rise_camp_cast(0, monster, &contested), None);
        world.set_5v5_jungle_assignment(0, false);
        assert_eq!(decide(&world), Command::Attack(id));
        world.set_5v5_jungle_assignment(0, true);
        world.entities.cooldown_mut(0)[AbilitySlot::A.idx()] = world.tick + TICK_HZ;
        assert_eq!(decide(&world), Command::Attack(id));
        world.entities.cooldown_mut(0)[AbilitySlot::A.idx()] = 0;
        let hp = world.entities.hp(monster);
        world.entities.set_hp(monster, 1.);
        assert_eq!(decide(&world), Command::Attack(id));
        world.entities.set_hp(monster, hp);
        world
            .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        assert_eq!(decide(&world), Command::Attack(id));
        world.entities.set_position(2, bears);
        world.set_5v5_jungle_assignment(0, false);
        world.set_5v5_jungle_assignment(2, true);
        world.entities.set_ability_ranks(2, [1, 1, 1]);
        assert_eq!(world.rise_camp_cast(2, monster, &threat), None);
    }

    #[test]
    fn rise_jungle_suspends_for_a_teamfight_then_resumes_the_current_camp() {
        let mut world = roster();
        let hero = world.rise_jungler(0).unwrap();
        let ally = (0..10)
            .find(|&i| i != hero && world.entities[i].team == 0)
            .unwrap();
        let enemy = 1;
        let enemy_home = world.entities.position(enemy);
        world.entities.retain(|e| e.kind == Kind::Hero);
        let (weapon, _) = world
            .opening_site(world.layout.objective(0), OpeningCamp::ScoutWeapon)
            .unwrap();
        world.entities.set_position(hero, weapon);
        world.tick = crate::SOVEREIGNS_5V5_PREP_TICKS;
        let evaluate = |world: &mut World| {
            let threat = world.evaluate_threat(hero);
            world.step_bot_macro_bt(hero, &threat)
        };
        let scouting = evaluate(&mut world);
        assert_eq!(scouting.mode, MacroMode::JungleFarm);
        assert_ne!(scouting.anchor, weapon);
        world.entities.set_position(ally, weapon);
        world.entities.set_position(enemy, weapon);
        world.tick += TICK_HZ;
        assert_eq!(evaluate(&mut world).mode, MacroMode::Teamfight);
        world.entities.set_position(enemy, enemy_home);
        world.tick += TICK_HZ;
        let resumed = evaluate(&mut world);
        assert_eq!(
            (resumed.mode, resumed.anchor),
            (MacroMode::JungleFarm, scouting.anchor)
        );
    }

    #[test]
    fn rise_jungle_yields_to_danger_and_does_not_change_other_maps() {
        let mut world = roster();
        let hero = world.rise_jungler(1).unwrap();
        world.tick = CAMP_SPAWN_TICK;
        let mut threat = world.evaluate_threat(hero);
        let mut camp = OpeningCamp::Bears;
        threat.nearby_enemy_heroes = 1;
        assert!(world.rise_opening_plan(hero, &threat, &mut camp).is_none());
        threat.nearby_enemy_heroes = 0;
        threat.in_enemy_turret_range = true;
        assert!(world.rise_opening_plan(hero, &threat, &mut camp).is_none());
        assert_eq!(camp, OpeningCamp::Bears);
        world.entities.set_hp(hero, 1.);
        let retreat = world.step_bot_macro_bt(hero, &threat);
        assert_eq!(retreat.mode, MacroMode::Retreat);
        world.tick = CAMP_SPAWN_TICK + NORMAL_CAMP_RESPAWN_TICKS;
        assert!(!world.rise_opening_active());
        let fold = World::new(1, 6);
        assert!(!fold.rise_opening_active());
        assert_eq!(fold.rise_jungler(0), None);
    }
}
