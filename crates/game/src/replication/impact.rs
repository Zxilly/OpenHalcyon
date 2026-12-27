//! How a simulation contact appears to a viewer. The impact word, damage
//! class and critical byte are independent. The seat adapter still decides
//! whether the viewer is entitled to the hit or its source.
use halcyon_protocol::HealthImpactType;
use halcyon_sim::{DamageOrigin, DamagePresentation, DamageSchool, ImpactEffect, Kind, World};

pub(crate) const STANDARD_PRESENTATION: u16 = 5;
pub(crate) const LANCE_SPEAR_SECONDARY: u16 = 69;
pub(crate) const LANCE_WALL: u16 = 10;
pub(crate) const LORELAI_FISH_FOOD: u16 = 458;
const CHAKRAM_PRESENTATION: u16 = 74;
pub(crate) const VARYA_CHAIN_PRIMARY_PRESENTATION: u16 = 1;
pub(crate) const VARYA_CHAIN_SECONDARY_PRESENTATION: u16 = 0;
pub(crate) const VARYA_SPELL_BEAM_PRESENTATION: u16 = 74;
const VOX_RESONANCE_PRESENTATION: u16 = 1;
pub(crate) const CRYSTAL_ABILITY_PRESENTATION: u16 = 10;
pub(crate) const SECONDARY_ABILITY_PRESENTATION: u16 = 2;
pub(crate) const YLVA_BINDING_MINE_PRESENTATION: u16 = 1034;
const MAGNUS_DISC_PRESENTATION: u16 = 74;
const TURRET_BASIC: u16 = 0;
const BONUS_HIT: u16 = 1;
const SECOND_COMPONENT: u16 = 3;
const ACHILLES_SHOT: u16 = 8;
const LANCE_ROLLOUT: u16 = 8;
const YLVA_CHARGED_SHOT: u16 = 11;
const EMPOWERED_STRIKE: u16 = 15;
pub(crate) const PERSISTENT_DAMAGE: u16 = 16;
const WEAPON_SPLASH: u16 = 65;
const AREA_CRYSTAL: u16 = 66;
const TWISTED_BONUS_CLEAVE: u16 = 67;
pub(crate) const ROSE_WEAPON: u16 = 79;
pub(crate) const ROSE_CRYSTAL: u16 = 67;
const AREA_IMPACT: u16 = 74;
const TWISTED_CLEAVE: u16 = 75;
const SOLAR_STORM: u16 = 138;
const SKYE_VOLLEY: u16 = 394;
const PULSEWEAVE_BURST: u16 = 0;

/// A late rule may need to decorate an impact only after this connection
/// actually received it. Keep the simulation identity with the offset in
/// this frame. Multiple equal contacts retain distinct delivery positions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Delivered {
    pub(crate) source: u32,
    pub(crate) target: u32,
    pub(crate) effect: ImpactEffect,
    pub(crate) component: DamageOrigin,
    /// First message of the same contact on this seat, including its sight cue.
    pub(crate) first: usize,
    /// A late sight grant follows Travel but precedes 253 cancellation.
    pub(crate) sight: usize,
    pub(crate) offset: usize,
}

/// A prefix may be visible only to some players. Its position is meaningful
/// only for the exact simulation event that owns it, even if the hit is dropped.
#[derive(Clone, Copy)]
pub(crate) struct Prelude {
    pub(super) event: usize,
    pub(super) first: usize,
    pub(super) before_cancel: Option<usize>,
}

/// One target response actually delivered on this connection. An absolute
/// meter update for that same hit precedes the response (00 #83061..64).
#[derive(Clone, Copy)]
pub(crate) struct TargetFeedback {
    pub(crate) event: usize,
    pub(crate) source: u32,
    pub(crate) target: u32,
    pub(crate) offset: usize,
}

impl TargetFeedback {
    pub(super) fn on_seat(mut self, base: usize) -> Self {
        self.offset += base;
        self
    }

    pub(crate) fn equipment(
        last: Option<Self>,
        batch: &mut super::Batch,
        event: usize,
        item: &halcyon_sim::ItemEvent,
        updates: impl IntoIterator<Item = halcyon_protocol::Message>,
    ) {
        if let Some(last) = last
            && last.event + 1 == event
            && last.offset + 1 == batch.len()
            && matches!(*item,halcyon_sim::ItemEvent::EquipmentCapacity {
                actor, impact_target: Some(target), ..
            } if (actor,target) == (last.source,last.target))
        {
            batch.splice(last.offset..last.offset, updates);
        } else {
            batch.extend(updates);
        }
    }
}

impl Delivered {
    pub(super) fn at(
        world: &World,
        event: &halcyon_sim::Event,
        batch: &super::Batch,
        start: usize,
    ) -> Option<Self> {
        let halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::Damage {
            source,
            target,
            effect,
            presentation,
            ..
        }) = *event
        else {
            return None;
        };
        // Only contacts with delivery-dependent projections require a record.
        let needed = matches!(effect, ImpactEffect::IdrisLatch | ImpactEffect::IdrisPulse)
            || (world.is_5v5_enabled() || world.is_aral_lane())
                && world.entities[world.entities.gameplay_index(source)?].type_id
                    == halcyon_data::EntityTemplate::Varya.as_raw();
        if !needed || !batch.get(start)?.is(halcyon_protocol::Opcode::HealthImpact) {
            return None;
        }
        let component = presentation.map_or(DamageOrigin::BasicAttack, |d| d.origin);
        if component == DamageOrigin::ItemProc {
            return None;
        }
        Some(Self {
            source,
            target,
            effect,
            component,
            first: start,
            sight: start,
            offset: start,
        })
    }

    pub(super) fn on_seat(mut self, base: usize, event: usize, prelude: Option<Prelude>) -> Self {
        self.offset += base;
        let prefix = prelude.filter(|p| p.event == event);
        self.first = prefix.map_or(self.offset, |p| p.first);
        self.sight = prefix.and_then(|p| p.before_cancel).unwrap_or(self.offset);
        debug_assert!(self.first <= self.sight && self.sight <= self.offset);
        self
    }
}

/// Only layout and attack timing matter here. Solo and shared controls use
/// the same style when they are on the same map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImpactMode {
    Aral,
    Rise,
    StandardBlitz,
    Other,
}

impl From<&World> for ImpactMode {
    fn from(world: &World) -> Self {
        if world.is_aral_lane() {
            Self::Aral
        } else if world.is_5v5_enabled() {
            Self::Rise
        } else if world.uses_standard_blitz_basic_attack_phases() {
            Self::StandardBlitz
        } else {
            Self::Other
        }
    }
}

/// Shared sight cues attached to the impact. A dedicated effect (mine,
/// beam, etc.) can supply its own animation instead. No cue grants vision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SightCue {
    None,
    Contact,
    HeroContact,
    OncePerPair,
    Gust(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImpactStyle {
    pub word: u16,
    pub kind: HealthImpactType,
    pub critical: bool,
    pub sight: SightCue,
}

impl ImpactStyle {
    pub fn resolve(
        mode: ImpactMode,
        effect: ImpactEffect,
        damage: Option<DamagePresentation>,
    ) -> Self {
        use ImpactEffect::*;
        use ImpactMode::*;
        let crystal = damage.is_some_and(|d| {
            d.origin == DamageOrigin::Ability && d.school == DamageSchool::Crystal
        });
        let ordinary = if crystal {
            CRYSTAL_ABILITY_PRESENTATION
        } else {
            STANDARD_PRESENTATION
        };
        // c65272bb includes 67 outer-turret hits with word 0. An ordinary
        // jungle attack retains word 5 even though both use class 3.
        let turret = matches!(mode, Aral | Rise)
            && damage.is_some_and(|d| d.source_kind == Some(Kind::Tower));
        let base = Self {
            word: ordinary,
            kind: damage.map_or(HealthImpactType::Weapon, impact_type),
            critical: damage.is_some_and(|d| d.critical),
            sight: SightCue::None,
        };
        let aral_hit = if mode == Aral {
            base.cue(SightCue::Contact)
        } else {
            base
        };
        // Short sight that ARAL and Solo Rise share.
        let sighted_hit = if matches!(mode, Aral | Rise) {
            base.cue(SightCue::Contact)
        } else {
            base
        };
        match effect {
            YlvaCrimsonFang => aral_hit.word(CRYSTAL_ABILITY_PRESENTATION),
            YlvaCrimsonFangFollowup | AmaelDash { reveal: None } => {
                base.word(SECONDARY_ABILITY_PRESENTATION)
            }
            YlvaBindingMine => base.word(YLVA_BINDING_MINE_PRESENTATION),
            // 8033dd36: both partial shots send word 1. Both full shots send
            // word 11, after a sight pair.
            YlvaChargeShot {
                fully_charged: false,
            } => base.word(BONUS_HIT),
            YlvaChargeShot {
                fully_charged: true,
            } => aral_hit.word(YLVA_CHARGED_SHOT),
            // Idris Sweep and Pulse share word 10 but use different schools.
            IdrisPulse | IdrisSweep if mode != Rise => base
                .word(CRYSTAL_ABILITY_PRESENTATION)
                .cue(SightCue::HeroContact),
            AmaelDash { reveal: Some(_) } | IdrisPulse | IdrisSweep => {
                base.word(CRYSTAL_ABILITY_PRESENTATION)
            }
            LanceStrike {
                secondary: true, ..
            } => base.word(LANCE_SPEAR_SECONDARY),
            // ff8a37e1 #32388, #93769. One grant on a turret, a pair on a hero.
            LanceImpale => sighted_hit.word(AREA_IMPACT),
            // ARAL 04 #70725..70733 includes both snap and piranha hits.
            LorelaiFishFood { .. } => base.word(LORELAI_FISH_FOOD),
            // ARAL opens its contact before the damage. Elsewhere both
            // components of one hit share a single pair of grants.
            LanceWall if mode == Rise => base.word(LANCE_WALL).cue(SightCue::OncePerPair),
            LanceWall => base.word(LANCE_WALL),
            LanceRollBonus {
                follows_weapon: true,
            } => base.word(BONUS_HIT),
            LanceRollBonus {
                follows_weapon: false,
            } => base.word(STANDARD_PRESENTATION),
            // ARAL 02 #18419..21, #26353..55, #27860 and #28913..15. A hero
            // gets the pair of short reciprocal sight grants, a minion none.
            LanceRollout => sighted_hit
                .word(LANCE_ROLLOUT)
                .class(HealthImpactType::Weapon),
            // ARAL 02 #27457..61. Both minions have 74/crystal. Only
            // the hero receives a pair of short reciprocal sight grants.
            InaraBanishingKick | InaraDanceOfLeaves if mode == Aral => aral_hit.word(AREA_IMPACT),
            IdrisChakram => base.word(CHAKRAM_PRESENTATION).cue(SightCue::Contact),
            CelesteSolarStorm { .. } => base.word(SOLAR_STORM),
            SkyeVolley => base.word(SKYE_VOLLEY),
            RingoHellfireBurn => base
                .word(PERSISTENT_DAMAGE)
                .class(HealthImpactType::Crystal),
            IdrisLatch | SkaarfBurn | SpellfireBurn | ReimFrost | CelesteYoungStar => {
                base.word(PERSISTENT_DAMAGE)
            }
            AlternatingCurrent | Aftershock | RingoTwirlingSilver | IdrisCrystalAttack => {
                base.word(BONUS_HIT)
            }
            PulseweaveBurst => base.word(PULSEWEAVE_BURST),
            TurretExplosion if damage.is_some_and(|d| d.school == DamageSchool::True) => base
                .word(CRYSTAL_ABILITY_PRESENTATION)
                .class(HealthImpactType::True),
            TurretExplosion => base.word(CRYSTAL_ABILITY_PRESENTATION),
            // Dedicated effects above retain their own word for structure sources.
            _ if turret => base.word(TURRET_BASIC),
            GlaiveCleave => base.word(WEAPON_SPLASH),
            GlaiveTwistedCleave => base.word(TWISTED_CLEAVE),
            GlaiveTwistedBonusCleave => base.word(TWISTED_BONUS_CLEAVE),
            GlaiveTwistedBonus | ArdanStrikeCrystal | FoesplitterCrystal | VoxZoomCrystal => {
                base.word(SECOND_COMPONENT)
            }
            // 8033dd36 #11184..85.
            CaineBullet => sighted_hit.word(EMPOWERED_STRIKE),
            GlaiveTwistedStroke | GlaiveAfterburn => base.word(EMPOWERED_STRIKE),
            TonyFinalPunch if mode == Rise => base.word(EMPOWERED_STRIKE),
            // ARAL 00 #8419..26 and Rise c65272bb share all three words.
            AlphaCoreStrike if matches!(mode, Rise | Aral) => base.word(EMPOWERED_STRIKE),
            AlphaCoreBlast if matches!(mode, Rise | Aral) => base.word(SECOND_COMPONENT),
            AlphaCoreSplash if matches!(mode, Rise | Aral) => base.word(AREA_IMPACT),
            AlphaDirectiveWeapon | GwenWeapon => base.word(AREA_IMPACT).cue(SightCue::Contact),
            AlphaDirectiveCrystal | GwenCrystal => base.word(AREA_CRYSTAL),
            BaronRocketSplash if matches!(mode, Rise | StandardBlitz) => {
                base.word(WEAPON_SPLASH).class(HealthImpactType::Weapon)
            }
            // 32 Dance pairs in c65272bb have one pair of 62s then 74/weapon
            // and 66/crystal. Mortar is a single 74/crystal contact.
            InaraDanceOfLeaves if mode == Rise => base
                .word(if crystal { AREA_CRYSTAL } else { AREA_IMPACT })
                .cue(SightCue::OncePerPair),
            BaronMortar if mode == Rise => base.word(AREA_IMPACT).cue(SightCue::Contact),
            ChillWinds | WinterSpire | AmaelKick | AmaelSuperKick { .. } | BaptisteShade => {
                let class = if damage.is_some() {
                    base.kind
                } else {
                    HealthImpactType::Crystal
                };
                base.word(AREA_IMPACT).class(class)
            }
            RonaIntoTheFray | RonaRupturedGround | RonaRedMist | SkyeMissile => {
                base.word(AREA_IMPACT)
            }
            RingoAchillesShot => sighted_hit
                .word(ACHILLES_SHOT)
                .class(HealthImpactType::Crystal),
            Magnus { trigger, .. } => {
                use halcyon_sim::MagnusTrigger::*;
                aral_hit.word(match trigger {
                    Binding | Spread => MAGNUS_DISC_PRESENTATION,
                    MysticMissile | Oblivion => CRYSTAL_ABILITY_PRESENTATION,
                })
            }
            VoxBolt | VoxPerk => base.word(VOX_RESONANCE_PRESENTATION),
            VoxZoomWeapon | ArdanStrikeWeapon => aral_hit.word(EMPOWERED_STRIKE),
            FoesplitterWeapon => base.word(EMPOWERED_STRIKE),
            FoesplitterFollowup => aral_hit.word(CRYSTAL_ABILITY_PRESENTATION),
            VaryaChainPrimary => base.word(VARYA_CHAIN_PRIMARY_PRESENTATION),
            VaryaChainSecondary => base.word(VARYA_CHAIN_SECONDARY_PRESENTATION),
            VaryaSpearHop { .. } | VaryaArc => base.word(VARYA_SPELL_BEAM_PRESENTATION),
            // 00 #35208..12 and #35472..75. Overlapping circles in
            // one wave share a marker and its pair of 62s.
            VaryaStrike if mode == Aral => base.cue(SightCue::OncePerPair),
            StormguardHit if matches!(mode, Rise | Aral) => base.word(BONUS_HIT),
            // ARAL trap 6163. The owner gets credit for a device hit.
            ScoutTrap => base
                .word(BONUS_HIT)
                .class(HealthImpactType::StructureOrJungle),
            KarasWind { gust_ticks, .. } if mode == Aral => base.cue(SightCue::Gust(gust_ticks)),
            InaraBanishingKick => sighted_hit,
            VoxWave | ArdanVanguard => aral_hit,
            Standard
            | LyraSigilPulse { .. }
            | LyraSigilBurst
            | LyraBulwark
            | Valkyrie
            | RingoHellfireImpact
            | SpikedBrewSplash
            | BaronRocketSplash
            | KarasWind { .. }
            | VaryaSpear
            | VaryaStrike
            | BaronMortar
            | InaraDanceOfLeaves
            | LanceStrike {
                secondary: false, ..
            }
            | StormguardHit
            | AlphaCoreStrike
            | AlphaCoreBlast
            | AlphaCoreSplash
            | TonyFinalPunch
            | SkyeBarrage { .. }
            | BaptisteBadMojo { .. }
            | CelesteField { .. } => base,
        }
    }

    fn word(self, word: u16) -> Self {
        Self { word, ..self }
    }

    fn class(self, kind: HealthImpactType) -> Self {
        Self { kind, ..self }
    }

    fn cue(self, sight: SightCue) -> Self {
        Self { sight, ..self }
    }
}

fn impact_type(damage: DamagePresentation) -> HealthImpactType {
    match damage.source_kind {
        Some(Kind::Tower | Kind::Armory | Kind::Crystal | Kind::Neutral) => {
            HealthImpactType::StructureOrJungle
        }
        Some(Kind::Minion) => HealthImpactType::Minion,
        _ => match damage.school {
            DamageSchool::Crystal => HealthImpactType::Crystal,
            DamageSchool::Weapon => HealthImpactType::Weapon,
            DamageSchool::True => HealthImpactType::True,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ylva_charge_shot_separates_partial_and_full_words() {
        let crystal = DamagePresentation {
            origin: DamageOrigin::Ability,
            school: DamageSchool::Crystal,
            source_kind: Some(Kind::Hero),
            critical: false,
            basic_projectile_release_tick: None,
            unclamped_hp_damage: 37.13872,
            absorbed: 0.,
            shield_before: Default::default(),
            shield_after: Default::default(),
        };
        for (mode, full_cue) in [
            (ImpactMode::Aral, SightCue::Contact),
            (ImpactMode::Rise, SightCue::None),
        ] {
            for (fully_charged, word, sight) in [
                (false, BONUS_HIT, SightCue::None),
                (true, YLVA_CHARGED_SHOT, full_cue),
            ] {
                assert_eq!(
                    ImpactStyle::resolve(
                        mode,
                        ImpactEffect::YlvaChargeShot { fully_charged },
                        Some(crystal),
                    ),
                    ImpactStyle {
                        word,
                        kind: HealthImpactType::Crystal,
                        critical: false,
                        sight,
                    }
                );
            }
        }
    }

    /// Original impacts on Glaive, Amael, a minion and Glaive again.
    #[test]
    fn lance_rollout_matches_the_recorded_weapon_impacts() {
        use halcyon_protocol::ImpactBody;
        use halcyon_sim::{CombatEvent, Event};
        let mut aral = World::new(3, 6);
        aral.use_six_human_roster().unwrap();
        aral.use_aral_lane().unwrap();
        let id = |wire| wire - u32::from(crate::replication::wire_id(0));
        let rows: Vec<_> = crate::modes::aral::fixtures::indexed(include_str!(
            "../modes/aral/fixtures/lance_rollout.tsv"
        ))
        .filter(|(_, _, m)| m.is(crate::Opcode::HealthImpact))
        .collect();
        assert_eq!(
            rows.iter().map(|(_, n, _)| *n).collect::<Vec<_>>(),
            [18421, 26355, 27860, 28915]
        );
        for (_, n, original) in rows {
            let impact = ImpactBody::read_body(&original.body).unwrap();
            let hit = DamagePresentation {
                origin: DamageOrigin::Ability,
                school: DamageSchool::Weapon,
                source_kind: Some(Kind::Hero),
                critical: false,
                basic_projectile_release_tick: None,
                unclamped_hp_damage: -impact.operand,
                absorbed: 0.,
                shield_before: Default::default(),
                shield_after: Default::default(),
            };
            let mut out = Vec::new();
            crate::replication::messages::append_combat(
                &mut out,
                &aral,
                &Event::Combat(CombatEvent::Damage {
                    projectile: None,
                    effect: ImpactEffect::LanceRollout,
                    presentation: Some(hit),
                    source: id(impact.source),
                    target: id(impact.target),
                    amount: -impact.operand,
                    hp: 100.,
                }),
                |_| true,
            );
            let [mut sent]: [_; 1] = out.try_into().unwrap();
            sent.pad_transport_body();
            assert_eq!(sent, original, "#{n}");
            for (mode, sight) in [
                (ImpactMode::Aral, SightCue::Contact),
                (ImpactMode::Rise, SightCue::Contact),
            ] {
                assert_eq!(
                    ImpactStyle::resolve(mode, ImpactEffect::LanceRollout, Some(hit)),
                    ImpactStyle {
                        word: LANCE_ROLLOUT,
                        kind: HealthImpactType::Weapon,
                        critical: false,
                        sight,
                    }
                );
            }
        }
    }

    #[test]
    fn celeste_young_star_and_idris_crystal_attack_resolve_official_words() {
        let crystal = DamagePresentation {
            origin: DamageOrigin::Ability,
            school: DamageSchool::Crystal,
            source_kind: Some(Kind::Hero),
            critical: false,
            basic_projectile_release_tick: None,
            unclamped_hp_damage: 130.0,
            absorbed: 0.,
            shield_before: Default::default(),
            shield_after: Default::default(),
        };
        for mode in [ImpactMode::Aral, ImpactMode::Rise] {
            assert_eq!(
                ImpactStyle::resolve(mode, ImpactEffect::CelesteYoungStar, Some(crystal)),
                ImpactStyle {
                    word: PERSISTENT_DAMAGE,
                    kind: HealthImpactType::Crystal,
                    critical: false,
                    sight: SightCue::None,
                }
            );
            assert_eq!(
                ImpactStyle::resolve(mode, ImpactEffect::IdrisCrystalAttack, Some(crystal)),
                ImpactStyle {
                    word: BONUS_HIT,
                    kind: HealthImpactType::Crystal,
                    critical: false,
                    sight: SightCue::None,
                }
            );
        }
    }

    #[test]
    fn celeste_young_star_dot_hits_hero_minion_and_turret_with_word_sixteen() {
        use halcyon_protocol::ImpactBody;
        use halcyon_sim::{AbilitySlot, CastTarget, Command, Event, Position};
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(0, "Celeste", data).unwrap();
        world.entities.set_ability_ranks(0, [5, 1, 1]);
        world.entities[0].item_stats.crystal = 100.0;
        let celeste = world.entities[0].id;
        world
            .set_named_talent(
                celeste,
                Some(("Talent_Celeste_YoungStar", std::num::NonZeroU8::MIN)),
                data,
            )
            .unwrap();
        let turret_idx = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.team == 1 && e.kind == Kind::Tower)
            .min_by(|(a, _), (b, _)| {
                world
                    .entities
                    .position(*a)
                    .x
                    .total_cmp(&world.entities.position(*b).x)
            })
            .map(|(i, _)| i)
            .expect("enemy outer turret");
        let turret_pos = world.entities.position(turret_idx);
        let turret_id = world.entities[turret_idx].id;
        let enemy_hero_idx = world
            .entities
            .iter()
            .position(|e| e.team == 1 && e.kind == Kind::Hero)
            .expect("enemy hero");
        let enemy_hero_id = world.entities[enemy_hero_idx].id;
        world.entities.set_position(
            0,
            Position {
                x: turret_pos.x - 5.0,
                y: turret_pos.y,
            },
        );
        world.entities.set_position(enemy_hero_idx, turret_pos);
        world.entities.set_hp(enemy_hero_idx, 5000.0);
        world.entities.set_hp(turret_idx, 5000.0);
        world
            .command(
                celeste,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(turret_pos),
                },
            )
            .unwrap();
        let mut turret_dot = 0usize;
        let mut hero_dot = 0usize;
        for _ in 0..60 {
            let events = world.step();
            for event in &events {
                if let Event::Combat(halcyon_sim::CombatEvent::Damage {
                    source,
                    target,
                    effect: ImpactEffect::CelesteYoungStar,
                    ..
                }) = *event
                    && source == celeste
                {
                    let mut out = Vec::new();
                    crate::replication::messages::append_combat(&mut out, &world, event, |_| true);
                    let impact = out
                        .iter()
                        .find_map(|m| {
                            m.is(crate::Opcode::HealthImpact)
                                .then(|| ImpactBody::read_body(&m.body).unwrap())
                        })
                        .expect("YoungStar 0x041E");
                    assert_eq!(impact.word, PERSISTENT_DAMAGE);
                    assert_eq!(impact.impact_type(), HealthImpactType::Crystal);
                    assert_eq!(impact.flag, 0);
                    assert!(impact.operand < 0.0);
                    if target == turret_id {
                        turret_dot += 1;
                    } else if target == enemy_hero_id {
                        hero_dot += 1;
                    }
                }
            }
        }
        assert!(
            turret_dot >= 2,
            "expected YoungStar DoT on turret, got {turret_dot}"
        );
        assert!(
            hero_dot >= 2,
            "expected YoungStar DoT on hero, got {hero_dot}"
        );
    }
}
