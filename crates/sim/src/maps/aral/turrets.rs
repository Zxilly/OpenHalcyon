//! ARAL and Rise turret contacts. Damage amplification belongs to the turret and
//! starts at a confirmed hit. It is shared across targets until it expires.
use super::*;
use crate::maps::sovereigns_5v5::Map5v5State;
use crate::{CombatEvent, DamageSchool, ImpactEffect};
use serde::Deserialize;

// ff8a37e1: 0451 clocks and 10 Hz pulses locate the first two 0434
// batches at 240.1 and 360.1 s. The longer match also has 480.1 and
// 600.1 s. No stock match in the sample covers a fifth level increment.
const PULSE_OFFSET: u64 = TICK_HZ / 10;
const LEVEL_TICKS: [u64; 4] = [
    240 * TICK_HZ + PULSE_OFFSET,
    360 * TICK_HZ + PULSE_OFFSET,
    480 * TICK_HZ + PULSE_OFFSET,
    600 * TICK_HZ + PULSE_OFFSET,
];

const AMPLIFICATION: f32 = 0.625;
const MAX_STACKS: u8 = 2;
const RAMP_TIME: u64 = 4 * TICK_HZ;
const MARK_TIME: u64 = 3 * TICK_HZ;
// 35 observed falls. 041E follows 0430 by 2.28..2.40 seconds.
// The edge lies around 7.7 units for hero centers.
const BLAST_DELAY: u64 = 23 * TICK_HZ / 10;
const BLAST_RADIUS: f32 = 7.;
const BLAST_FRACTION: f32 = 0.25;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum TurretEffect {
    Attackable {
        attacker: u32,
        instance: u32,
        ticks: u64,
    },
    Amplify {
        instance: u32,
        ticks: u64,
        delta: f32,
        /// Active grants after this hit, capped at `MAX_STACKS`.
        stacks: u8,
    },
    Reset {
        delta: f32,
    },
    Fall {
        instance: u32,
    },
}

#[derive(Serialize, Default)]
pub(super) struct Turrets {
    ramps: Vec<Ramp>,
    marks: Vec<Mark>,
    blasts: Vec<Blast>,
}

#[derive(Clone, Serialize)]
pub(crate) struct Ramp {
    tower: u32,
    /// The hit that opened the ramp. c65272bb checkpoints keep naming it
    /// (9671 at 60.015) after later live grants used fresh instances.
    instance: u32,
    stacks: u8,
    until: u64,
}

#[derive(Serialize)]
struct Mark {
    tower: u32,
    attacker: u32,
    instance: u32,
    until: u64,
}

#[derive(Clone, Copy, Serialize)]
struct Blast {
    tower: u32,
    due: u64,
}

impl Turrets {
    pub(super) fn is_empty(&self) -> bool {
        self.ramps.is_empty() && self.marks.is_empty() && self.blasts.is_empty()
    }
}

fn contact(out: &mut Vec<Event>, tower: u32, change: TurretEffect) {
    out.push(CombatEvent::AralTurret { tower, change }.into());
}

fn ramps<'a>(
    layout: &'a mut Layout,
    rise: Option<&'a mut Map5v5State>,
) -> Option<&'a mut Vec<Ramp>> {
    match layout {
        Layout::Aral { stage, .. } => Some(&mut stage.turrets.ramps),
        _ => rise.map(|map| &mut map.turret_ramps),
    }
}

impl Ramp {
    fn bonus(&self) -> f32 {
        AMPLIFICATION * f32::from(self.stacks)
    }

    fn reset(&self, out: &mut Vec<Event>) {
        contact(
            out,
            self.tower,
            TurretEffect::Reset {
                delta: -self.bonus(),
            },
        );
    }
}

/// Turret and VainTurret use half the mean of armor and shield.
/// At level four Baptiste has 45 armor, 30.911 shield (#7554).
fn mitigate(raw: f32, armor: f32, shield: f32) -> f32 {
    raw * 100. / (100. + (armor + shield) * 0.25)
}

pub(crate) fn shot(
    victim: &crate::Entity,
    max_hp: f32,
    weapon: f32,
    armor: f32,
    shield: f32,
) -> f32 {
    // Measured effective defenses versus turrets. Across #3948..#5705
    // and the later level 3/4 volleys in ARAL 04, both turret templates
    // use the same fractions of max health, independent of remaining HP.
    let defense = match EntityTemplate::from_raw(victim.type_id) {
        Some(EntityTemplate::RangedMinion) => 0.,
        Some(EntityTemplate::LeadMinion) => 181.2,
        Some(EntityTemplate::TankMinion) => 53.2,
        _ => return mitigate(weapon, armor, shield),
    };
    max_hp * 0.8 * 100. / (100. + defense)
}

impl Room<'_> {
    pub fn aral_turret_level_tick(&self) -> bool {
        self.is_aral_lane() && LEVEL_TICKS.contains(&self.tick)
    }

    pub(super) fn advance_aral_turret_levels(&mut self) {
        if !self.aral_turret_level_tick() {
            return;
        }
        for i in 0..self.entities.len() {
            if self.entities[i].kind == Kind::Tower {
                // Fallen towers remain declared and receive the same 0434.
                // Growth adds 13 armor/shield, zero HP or attack damage.
                let level = self.entities.level(i);
                self.entities.apply_growth(i, 1);
                self.entities.set_level_accounted(
                    i,
                    level + 1,
                    crate::ecs::actors::SilentProgressionReason::AralTurretSchedule,
                );
            }
        }
    }

    /// Fold, Blitz and legacy Solo still count releases on the combat clock.
    pub(crate) fn uses_launch_turret_ramp(&self) -> bool {
        !self.is_5v5_enabled() && !matches!(self.layout, Layout::Validation | Layout::Aral { .. })
    }

    fn turret_contacts(&self) -> (&[Ramp], &[Mark]) {
        match (&self.layout, &self.map_5v5) {
            (Layout::Aral { stage, .. }, _) => (&stage.turrets.ramps, &stage.turrets.marks),
            (_, Some(map)) => (&map.turret_ramps, &[]),
            _ => (&[], &[]),
        }
    }

    pub(crate) fn turret_multiplier(&self, tower: u32) -> f32 {
        let (ramps, _) = self.turret_contacts();
        ramps
            .iter()
            .find(|r| r.tower == tower && r.until > self.tick)
            .map_or(1., |r| 1. + r.bonus())
    }

    /// The tower answers an enemy hero's hit with a three second marker. Each
    /// contact has a fresh instance and the previous one is never cancelled.
    /// Only ARAL restores active markers in snapshots, so only it keeps them.
    pub(crate) fn mark_turret_attacker(
        &mut self,
        tower: u32,
        attacker: u32,
        output: &mut crate::ecs::progression::ImpactSpan<'_>,
    ) {
        let instance = if self.map_5v5.is_some() {
            // Rise buff instances must stay disjoint from actor ids and fixed map auras.
            self.next_effect_instance()
        } else {
            let id = self.state.next_id;
            self.state.next_id += 1;
            id
        };
        let room = &mut *self.state;
        if let Layout::Aral { stage, .. } = &mut room.layout {
            let marks = &mut stage.turrets.marks;
            marks.retain(|m| (m.tower, m.attacker) != (tower, attacker));
            marks.push(Mark {
                tower,
                attacker,
                instance,
                until: room.tick + MARK_TIME,
            });
        }
        // 04 #78446..49 and #90532..36. The tower answers before
        // Rona's rage, either attacker's B adjustment and Bonesaw.
        output.target_feedback(CombatEvent::AralTurret {
            tower,
            change: TurretEffect::Attackable {
                attacker,
                instance,
                ticks: MARK_TIME,
            },
        });
    }

    /// A tower's own hit on a hero raises its damage, in ARAL and on Rise.
    /// Solo #12579, #13127: buff 193 follows each 041E on a hero, not the 0415.
    pub(crate) fn amplify_turret(
        &mut self,
        tower: u32,
        output: &mut crate::ecs::progression::ImpactSpan<'_>,
    ) {
        let live = self.index(tower).is_some_and(|i| self.entities.hp(i) > 0.);
        let instance = if matches!(self.layout, Layout::Aral { .. }) {
            let id = self.next_id;
            self.next_id += 1;
            id
        } else if self.map_5v5.is_some() {
            // Rise buff instances must not shift actor ids.
            self.next_effect_instance()
        } else {
            return;
        };
        let room = &mut *self.state;
        let Some(ramps) = ramps(&mut room.layout, room.map_5v5.as_deref_mut()) else {
            return;
        };
        let tick = room.tick;
        let until = tick + RAMP_TIME;
        // In-flight hits after 0430 (#27811 in 01, #48828 in 07)
        // still send 193, but cannot restart the dead tower's modifiers.
        let previous = if !live {
            MAX_STACKS
        } else if let Some(ramp) = ramps.iter_mut().find(|r| r.tower == tower) {
            ramp.until = until;
            let old = ramp.stacks;
            ramp.stacks = (old + 1).min(MAX_STACKS);
            old
        } else {
            ramps.push(Ramp {
                tower,
                instance,
                stacks: 1,
                until,
            });
            0
        };
        contact(
            output.tail(),
            tower,
            TurretEffect::Amplify {
                instance,
                ticks: RAMP_TIME,
                delta: if previous == MAX_STACKS {
                    0.
                } else {
                    AMPLIFICATION
                },
                stacks: (previous + 1).min(MAX_STACKS),
            },
        );
    }

    /// Every fallen tower drops its ramp. The delayed blast is ARAL's.
    pub(crate) fn turret_fall(&mut self, tower: u32, events: &mut Vec<Event>) {
        let room = &mut *self.state;
        if let Some(ramps) = ramps(&mut room.layout, room.map_5v5.as_deref_mut())
            && let Some(i) = ramps.iter().position(|r| r.tower == tower)
        {
            ramps.remove(i).reset(events);
        }
        let Layout::Aral { stage, .. } = &mut room.layout else {
            return;
        };
        let state = &mut stage.turrets;
        state.marks.retain(|m| m.tower != tower);
        let instance = room.next_id;
        room.next_id += 1;
        state.blasts.push(Blast {
            tower,
            due: room.tick + BLAST_DELAY,
        });
        contact(events, tower, TurretEffect::Fall { instance });
    }

    pub fn active_turret_effects(&self) -> Vec<(u32, TurretEffect)> {
        let (ramps, marks) = self.turret_contacts();
        let mut out = Vec::new();
        for r in ramps {
            if self.tick < r.until {
                out.push((
                    r.tower,
                    TurretEffect::Amplify {
                        instance: r.instance,
                        ticks: r.until - self.tick,
                        delta: r.bonus(),
                        stacks: r.stacks,
                    },
                ));
            }
        }
        for m in marks {
            if self.tick < m.until
                && self
                    .index(m.attacker)
                    .is_some_and(|i| self.entities.hp(i) > 0.)
            {
                out.push((
                    m.tower,
                    TurretEffect::Attackable {
                        attacker: m.attacker,
                        instance: m.instance,
                        ticks: m.until - self.tick,
                    },
                ));
            }
        }
        out
    }

    /// Only time ends a standing tower's ramp. Solo #14789 and #15218: minions
    /// take the amplified shot, and #16038 resets 4 s after the last hero hit.
    pub(crate) fn advance_turrets(&mut self, events: &mut Vec<Event>) {
        let room = &mut *self.state;
        let tick = room.tick;
        if let Some(ramps) = ramps(&mut room.layout, room.map_5v5.as_deref_mut()) {
            ramps.retain(|r| {
                if r.until > tick {
                    return true;
                }
                r.reset(events);
                false
            });
        }
        let Layout::Aral { stage, .. } = &mut room.layout else {
            return;
        };
        let state = &mut stage.turrets;
        state.marks.retain(|m| m.until > tick);
        // The entries are in death order. More than one tower can fall
        // in one frame. Resolve all delayed effects in that same order.
        let due = state.blasts.partition_point(|b| b.due <= tick);
        if due == 0 {
            return;
        }
        let blasts = state.blasts.drain(..due).collect::<Vec<_>>();
        for blast in blasts {
            self.aral_turret_blast(blast.tower, events);
        }
    }

    fn aral_turret_blast(&mut self, tower: u32, events: &mut Vec<Event>) {
        let Some(i) = self.index(tower) else {
            return;
        };
        let team = self.entities[i].team;
        let pos = self.entities.position(i);
        // ARAL 06 #10387..10391: minions first, then enemy heroes.
        // The counter-source remains the fallen tower, even after gold
        // has already been paid. This hit cannot re-arm 193.
        for target in (0..self.entities.len()).rev() {
            let actor = &self.entities[target];
            if actor.team == team
                || !matches!(actor.kind, Kind::Hero | Kind::Minion)
                || self.entities.hp(target) <= 0.
                || self.is_untargetable(target)
                || pos.dist(self.entities.position(target))
                    > BLAST_RADIUS + crate::ecs::world::basic_attack_collision_radius(actor)
            {
                continue;
            }
            let raw = (self.entities.hp(target) * BLAST_FRACTION).round();
            let (amount, school) = if actor.kind == Kind::Minion {
                (raw, DamageSchool::True)
            } else {
                let bonus = self.kit_bonus_stats(target);
                let armor = crate::items::actives::armor_with_shred(
                    actor,
                    self.entities.item_runtime(target),
                    self.tick,
                );
                let armor = (armor + bonus.armor_flat) * (1. + bonus.armor_pct);
                let shield = (actor.stats.shield + bonus.shield_flat) * (1. + bonus.shield_pct);
                (mitigate(raw, armor, shield), DamageSchool::Crystal)
            };
            self.hurt_with_effect(
                tower,
                team,
                target,
                amount,
                (school, ImpactEffect::TurretExplosion),
                events,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, World};

    fn setup() -> (World, usize) {
        setup_with("Baptiste", "Magnus")
    }

    fn setup_with(first: &str, third: &str) -> (World, usize) {
        let data = GameData::builtin();
        let mut world = World::from_data(76, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        for (i, k) in [(0, first), (2, third), (3, "Vox")] {
            world.select_hero(i, k, data).unwrap();
        }
        world.use_aral_lane().unwrap();
        world.install_map_data(data).unwrap();
        world.set_external_bot_driver(true);
        let tower = world.index(ARAL_FIRST_STATIC_ACTOR + 15).unwrap();
        world.tick = 30 * TICK_HZ;
        (world, tower)
    }

    #[test]
    fn aral_turret_feedback_precedes_each_attack_reward_on_repeat_hits() {
        use crate::{AbilitySlot, BasicItem, HeroAbilityEvent, ItemEvent, ProgressionEvent};

        let (mut w, victim) = setup_with("Ardan", "Hero016");
        w.enable_independent_bonesaw_stacks();
        w.enable_builtin_hero_kits();
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 10_000);
        w.purchase(1, BasicItem::Bonesaw).unwrap();
        for i in [0, 2] {
            w.entities.set_ability_ranks(i, [1, 5, 1]);
        }
        let tower = w.entities[victim].id;
        let mut events = Vec::new();
        for i in [0, 2, 2, 0] {
            let source = w.entities[i].id;
            let hit = w.basic_hit_with_critical(
                source,
                0,
                victim,
                55.,
                (DamageSchool::Weapon, false),
                &mut events,
            );
            w.kit_on_basic_impact(i, victim, 55., false, hit);
        }
        // ARAL 04 #90532..36 (Ardan) and #78446..49 (Rona).
        assert_eq!(events.len(), 16, "{events:?}");
        for (hit, attacker) in events.as_chunks::<4>().0.iter().zip([1, 3, 3, 1]) {
            assert!(matches!(hit[0], Event::Combat(CombatEvent::Damage {
                source, target, ..
            }) if source == attacker && target == tower));
            assert!(matches!(hit[1], Event::Combat(CombatEvent::AralTurret {
                tower: id, change: TurretEffect::Attackable { attacker: source, .. }
            }) if source == attacker && id == tower));
            if attacker == 1 {
                assert!(matches!(&hit[2..], [
                    Event::HeroAbility(HeroAbilityEvent::BloodForBloodReduction {
                        source: 1, seconds: 0.8,
                    }),
                    Event::Item(ItemEvent::BonesawApplied { source: 1, target, .. }),
                ] if *target == tower));
            } else {
                assert!(matches!(
                    &hit[2..],
                    [
                        Event::Progression(ProgressionEvent::Bloodrage { id: 3, delta: 8. }),
                        Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
                            source: 3,
                            slot: AbilitySlot::B,
                            seconds: 1.,
                        }),
                    ]
                ));
            }
        }
    }

    #[test]
    fn aral_turret_levels_change_weapon_and_crystal_defense_on_the_wire_tick() {
        // ARAL 00 #71309 and #93888. A bare level-ten Lance hits template
        // 300 after the first 0434. At level twelve he hits 301 after two.
        for (slot, level, play, expected) in [(5, 10, 352, 111.37931), (4, 12, 454, 112.974686)] {
            let data = GameData::builtin();
            let mut w = World::from_data(78, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[1, 0, 1, 0, 1, 0]).unwrap();
            w.select_hero(0, "Lance", data).unwrap();
            w.use_aral_lane().unwrap();
            w.install_map_data(data).unwrap();
            w.set_external_bot_driver(true);
            let tower = ARAL_FIRST_STATIC_ACTOR + slot;
            let i = w.index(tower).unwrap();
            let fallen = w.index(ARAL_FIRST_STATIC_ACTOR + 7).unwrap();
            for j in 0..w.entities.len() {
                if w.entities[j].kind == Kind::Tower && i != j {
                    w.entities.set_hp(j, 0.);
                }
            }
            w.entities.apply_growth(0, level - 4);
            w.entities.set_level(0, level);
            for (epoch, second) in [240, 360].into_iter().enumerate() {
                if second > play {
                    break;
                }
                w.tick = second * TICK_HZ;
                w.step();
                assert_eq!(w.entities.level(i), epoch as u8 + 1);
                w.step();
                let defense = 45. + 13. * epoch as f32;
                for t in [fallen, i] {
                    assert_eq!(w.entities.level(t), epoch as u8 + 2);
                    assert_eq!(
                        (w.entities[t].stats.armor, w.entities[t].stats.shield),
                        (defense, defense)
                    );
                }
                assert_eq!(w.entities.hp(fallen), 0.);
            }
            w.tick = play * TICK_HZ;
            let pos = w.entities.position(i);
            w.entities.set_position(
                0,
                Position {
                    x: pos.x + 2.,
                    y: pos.y,
                },
            );
            w.order(0, Command::Attack(tower)).unwrap();
            let hit = (0..2 * TICK_HZ)
                .find_map(|_| {
                    w.step().into_iter().find_map(|e| match e {
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            target,
                            amount,
                            ..
                        }) if target == tower => Some(amount),
                        _ => None,
                    })
                })
                .unwrap();
            assert!((hit - expected).abs() < 0.0001, "{slot} {level} {hit}");
        }
    }

    fn rise_tower() -> (World, usize) {
        let data = GameData::builtin();
        let mut w = World::from_data(2, 10, data).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        w.set_external_bot_driver(true);
        w.tick = crate::SOVEREIGNS_5V5_PREP_TICKS + 1;
        let tower = w
            .entities
            .iter()
            .position(|e| {
                e.team != w.entities[0].team && e.type_id == EntityTemplate::OuterTurret5v5.as_raw()
            })
            .unwrap();
        (w, tower)
    }

    #[test]
    fn rise_turret_damage_follows_the_published_ramp_across_minions() {
        let (mut w, i) = rise_tower();
        let tower = w.entities[i].id;
        let hero = w.entities[0].id;
        let home = w.entities.position(0);
        let mut near = w.entities.position(i);
        near.x += 3. * (home.x - near.x).signum();
        let minion = w.spawn_with_stats(
            w.entities[0].team,
            Kind::Minion,
            Stats::new(EntityTemplate::MinionRange5v5, 2000., 0., 0., 0., 0.),
            home,
            false,
        );
        let m = w.index(minion).unwrap();
        let mut losses = Vec::new();
        for (target, bonus) in [(hero, 0.625), (minion, 0.625), (hero, 1.25)] {
            let victim = w.index(target).unwrap();
            w.entities.set_position(0, home);
            w.entities.set_position(m, home);
            w.entities.set_position(victim, near);
            w.order(i, Command::Attack(target)).unwrap();
            let full = w.entities.max_hp(victim);
            for _ in 0..3 * TICK_HZ {
                // Start at full health and sample HP at impact, before regeneration.
                w.entities.set_hp(victim, full);
                let events = w.step();
                if let Some(hp) = events.iter().find_map(|e| match e {
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target: id,
                        hp,
                        ..
                    }) if *source == tower && *id == target => Some(*hp),
                    _ => None,
                }) {
                    losses.push(full - hp);
                    break;
                }
            }
            assert!(w.active_turret_effects().iter().any(|(id, effect)| *id == tower &&
                matches!(effect, TurretEffect::Amplify { delta, .. } if *delta == bonus)));
        }
        let [first, ranged, next] = losses[..] else {
            panic!("{losses:?}")
        };
        assert!(first > 0.);
        assert!((ranged - 380. * 1.625).abs() < 0.001, "{losses:?}");
        assert!((next - first * 1.625).abs() < 0.001, "{losses:?}");
    }

    #[test]
    fn rise_shield_contacts_stack_and_refresh_without_hp_loss() {
        let (mut w, i) = rise_tower();
        let tower = w.entities[i].id;
        let team = w.entities[i].team;
        let hp = w.entities.hp(0);
        let until = w.tick + 3 * RAMP_TIME;
        let status = w.entities.status_mut(0);
        status.barrier = 1000.;
        status.barrier_until = until;
        let mut instances = Vec::new();
        for (damage, grant, count) in [(100., 0.625, 1), (162.5, 0.625, 2), (225., 0., 2)] {
            let mut events = Vec::new();
            w.hurt_basic(tower, team, 0, 100., DamageSchool::Weapon, &mut events);
            assert_eq!(w.entities.hp(0), hp);
            assert!(
                matches!(events.as_slice(), [
                Event::Combat(CombatEvent::Damage { amount: 0., presentation: Some(p), .. }),
                Event::Combat(CombatEvent::AralTurret { tower: id,
                    change: TurretEffect::Amplify { delta, ticks: RAMP_TIME, .. } }),
            ] if p.absorbed == damage && *id == tower && *delta == grant),
                "{events:?}"
            );
            let Event::Combat(CombatEvent::AralTurret {
                change:
                    TurretEffect::Amplify {
                        instance, stacks, ..
                    },
                ..
            }) = events[1]
            else {
                panic!("{events:?}")
            };
            assert_eq!(stacks, count);
            assert!(!instances.contains(&instance));
            instances.push(instance);
            // Live grants use fresh handles; the active effect keeps the first.
            assert_eq!(
                w.active_turret_effects(),
                [(
                    tower,
                    TurretEffect::Amplify {
                        instance: instances[0],
                        ticks: RAMP_TIME,
                        delta: 0.625 * f32::from(count),
                        stacks: count,
                    }
                )]
            );
            w.tick += RAMP_TIME - 1;
            w.advance_turrets(&mut events);
            assert_eq!(events.len(), 2);
        }
        w.tick += 1;
        let mut events = Vec::new();
        w.advance_turrets(&mut events);
        assert!(
            matches!(events.as_slice(), [Event::Combat(CombatEvent::AralTurret {
            tower: id, change: TurretEffect::Reset { delta: -1.25 }
        })] if *id == tower)
        );
        assert_eq!(w.turret_multiplier(tower), 1.);
        assert!(w.active_turret_effects().is_empty());
    }

    #[test]
    fn aral_turret_shots_stack_only_on_confirmed_hits_and_expire_after_four_seconds() {
        let (mut w, i) = setup();
        let tower = w.entities[i].id;
        let pos = w.entities.position(i);
        w.entities.set_position(
            0,
            Position {
                x: pos.x - 6.,
                y: pos.y,
            },
        );
        w.order(i, Command::Attack(1)).unwrap();
        let mut shots = 0;
        for _ in 0..9 * TICK_HZ {
            w.entities.set_hp(0, 1100.);
            let events = w.step();
            for ev in &events {
                match *ev {
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target: 1,
                        amount,
                        ..
                    }) if source == tower => {
                        // ARAL 06 #7554, #8169. 300 versus 45 and 30.911.
                        let value = [252.148, 409.74048, 567.33295][shots];
                        assert!((amount - value).abs() < 0.002, "{amount} vs {value}");
                        shots += 1;
                    }
                    Event::Combat(CombatEvent::AralTurret {
                        tower: id,
                        change: TurretEffect::Amplify { delta, ticks, .. },
                    }) if id == tower => {
                        assert!(shots > 0);
                        assert_eq!(delta, if shots > 2 { 0. } else { 0.625 });
                        assert_eq!(ticks, 80);
                    }
                    _ => {}
                }
            }
            assert_eq!(w.turret_multiplier(tower), [1., 1.625, 2.25, 2.25][shots]);
            if shots == 3 {
                break;
            }
        }
        assert_eq!(shots, 3);
        w.entities.set_position(0, Position::default());
        for _ in 0..79 {
            w.step();
            assert_eq!(w.turret_multiplier(tower), 2.25);
        }
        assert!(matches!(
            w.active_turret_effects().as_slice(),
            [(
                _,
                TurretEffect::Amplify {
                    delta: 1.25,
                    ticks: 1,
                    ..
                }
            )]
        ));
        let reset = w.step();
        assert!(reset.iter().any(|e|matches!(e,Event::Combat(CombatEvent::AralTurret{tower:id,change:TurretEffect::Reset{delta:-1.25}})if *id==tower)));
        assert_eq!(w.turret_multiplier(tower), 1.);
    }

    #[test]
    fn aral_turret_formula_matches_level_and_template_changes() {
        let (mut w, i) = setup();
        let tower = w.entities[i].id;
        for (index, levels, base, scale, expected) in [
            (0, 0, 300., 1., 252.148),
            (0, 0, 300., 1.625, 409.74048),
            (2, 0, 300., 2.25, 576.69635),
            (0, 1, 300., 1., 247.65349),
            (2, 1, 300., 1., 252.14746),
            (2, 0, 300., 1.625, 409.73962),
            (2, 1, 300., 1., 248.11844),
            (0, 1, 400., 1., 324.42188),
            (0, 0, 400., 1.625, 527.18555),
            (3, 2, 400., 1., 330.8246),
            (3, 0, 400., 1.625, 537.58997),
        ] {
            if levels != 0 {
                w.entities.apply_growth(index, levels);
            }
            let target = &w.entities[index];
            let got = shot(
                target,
                w.entities.vitals(index).max_hp,
                base,
                target.armor(),
                target.shield(),
            ) * scale;
            assert!(
                (got - expected).abs() < 0.002,
                "hero {index} {got} != {expected}"
            );
        }
        let mut events = Vec::new();
        let mut impact = crate::ecs::progression::ImpactSpan::new(&mut events);
        w.amplify_turret(tower, &mut impact);
        w.amplify_turret(tower, &mut impact);
        for (template, hp, expected) in [
            (EntityTemplate::RangedMinion, 406., 324.8),
            (EntityTemplate::TankMinion, 496., 259.00784),
            (EntityTemplate::LeadMinion, 794., 225.88905),
            (EntityTemplate::LeadMinion, 1066., 303.2717),
            (EntityTemplate::LeadMinion, 1338., 380.65434),
            (EntityTemplate::TankMinion, 688., 359.26892),
            (EntityTemplate::RangedMinion, 518., 414.4),
        ] {
            let id = w.spawn_with_stats(
                0,
                Kind::Minion,
                Stats::new(template, 2000., 0., 0., 0., 0.),
                Position::default(),
                true,
            );
            let j = w.index(id).unwrap();
            let damage = shot(&w.entities[j], hp, 300., 0., 0.);
            assert!(
                (damage - expected).abs() < 0.001,
                "{template:?} {damage} vs {expected}"
            );
            w.hurt_basic(tower, 1, j, damage, DamageSchool::Weapon, &mut vec![]);
            assert!((2000. - w.entities.hp(j) - expected * 2.25).abs() < 0.001);
            assert_eq!(w.turret_multiplier(tower), 2.25);
        }
    }

    #[test]
    fn rise_turret_attackable_marker_uses_disjoint_effect_namespace_without_shifting_next_id() {
        let mut world = World::new(7, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world.use_sovereigns_rise_5v5(None).unwrap();
        let tower = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower && e.team == 1)
            .unwrap()
            .id;
        let attacker = world.entities[7].id;
        // Place next_id directly on Idris (seat 7) RiverAuraChecker's fixed wire ID (6534).
        let colliding_next_id = 6534 - 1499;
        world.next_id = colliding_next_id;
        let mut events = Vec::new();
        let mut impact = crate::ecs::progression::ImpactSpan::new(&mut events);
        world.mark_turret_attacker(tower, attacker, &mut impact);
        assert_eq!(
            world.next_id, colliding_next_id,
            "5v5 Rise turret attackable marker must not consume next_id"
        );
        let instance = events
            .iter()
            .find_map(|ev| match *ev {
                Event::Combat(CombatEvent::AralTurret {
                    change: TurretEffect::Attackable { instance, .. },
                    ..
                }) => Some(instance),
                _ => None,
            })
            .expect("expected TurretEffect::Attackable");
        assert!(
            instance >= 0x3400_0000,
            "5v5 Rise turret marker must use disjoint effect namespace, got {instance:#x}"
        );
        assert_ne!(instance + 1499, 6534);
    }
}
