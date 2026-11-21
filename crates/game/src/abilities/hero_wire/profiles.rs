//! Declarative wire-replication profiles for all 61 heroes in `HERO_SLOT_PROFILES`
//! (covering all 57 playable draft heroes plus the 4 special/prototype templates).

use halcyon_protocol::FlyoutText;
use halcyon_sim::{AbilitySlot, NativeItemStat};

#[cfg(test)]
pub(super) const NON_PLAYABLE_TYPE_IDS: [u16; 4] = [
    435, // Hero057
    912, // Hero062
    914, // Hero999
    443, // LanceBall_Lance
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectileKind {
    Directed { piercing: bool, returning: bool },
    Point,
    Tracked,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectileWireSpec {
    pub kind: ProjectileKind,
    pub speed: f32,
    pub range: f32,
    pub radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZoneKind {
    GroundAoE,
    DelayedBlast,
    Trap,
    RingArena,
    Tether,
    ChannelZone,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ZoneWireSpec {
    pub kind: ZoneKind,
    pub radius: f32,
    pub seconds: f32,
    pub self_anchored: bool,
    pub ring_segments: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MotionKind {
    Dash,
    Blink,
    BackwardHop,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MotionWireSpec {
    pub kind: MotionKind,
    pub range: f32,
    pub speed: f32,
    pub bounce_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuffTarget {
    SelfCaster,
    AllyOrSelf,
    AllAllies,
    EnemyTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuffKind {
    Speed,
    AttackSpeed,
    Barrier,
    FortifiedHealth,
    Stealth,
    Untargetable,
    EmpowerAttacks,
    HealOverTime,
    Stasis,
    DamageReduction,
    StatBoost,
    CleanseImmune,
    FormSwap,
    Reveal,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BuffWireSpec {
    pub target: BuffTarget,
    pub kind: BuffKind,
    pub duration: f32,
    pub stat: Option<(NativeItemStat, f32)>,
    pub flyout: Option<FlyoutText>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CcKind {
    Stun,
    Root,
    Slow,
    Silence,
    Fear,
    Sleep,
    Taunt,
    MortalWound,
    Reveal,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct HitEffectSpec {
    pub cc: Option<(CcKind, f32)>,
    pub flyout: Option<FlyoutText>,
    pub knockback_dist: f32,
    pub bounce_height: f32,
    pub bounce_duration: f32,
    pub heal_pulse: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RecastWireSpec {
    pub window_seconds: f32,
    pub override_selector: u8,
    pub cd_on_recast: bool,
    pub motion: Option<MotionWireSpec>,
    pub zone: Option<ZoneWireSpec>,
    pub projectile: Option<ProjectileWireSpec>,
    pub hit: Option<HitEffectSpec>,
    pub buffs: &'static [BuffWireSpec],
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SlotWireSpec {
    pub ability_id: &'static str,
    pub cooldowns: [f32; 5],
    pub projectile: Option<ProjectileWireSpec>,
    pub zone: Option<ZoneWireSpec>,
    pub motion: Option<MotionWireSpec>,
    pub buffs: &'static [BuffWireSpec],
    pub hit: Option<HitEffectSpec>,
    pub recast: Option<RecastWireSpec>,
    pub has_charges: bool,
    pub is_channel: bool,
    pub resets_slots: &'static [AbilitySlot],
}

impl SlotWireSpec {
    const fn new(ability_id: &'static str, cooldowns: [f32; 5]) -> Self {
        Self {
            ability_id,
            cooldowns,
            projectile: None,
            zone: None,
            motion: None,
            buffs: &[],
            hit: None,
            recast: None,
            has_charges: false,
            is_channel: false,
            resets_slots: &[],
        }
    }

    const fn proj(mut self, kind: ProjectileKind, speed: f32, range: f32, radius: f32) -> Self {
        self.projectile = Some(ProjectileWireSpec {
            kind,
            speed,
            range,
            radius,
        });
        self
    }

    const fn zone(
        mut self,
        kind: ZoneKind,
        radius: f32,
        seconds: f32,
        self_anchored: bool,
    ) -> Self {
        self.zone = Some(ZoneWireSpec {
            kind,
            radius,
            seconds,
            self_anchored,
            ring_segments: 0,
        });
        self
    }

    const fn ring_arena(mut self, radius: f32, seconds: f32, segments: u8) -> Self {
        self.zone = Some(ZoneWireSpec {
            kind: ZoneKind::RingArena,
            radius,
            seconds,
            self_anchored: false,
            ring_segments: segments,
        });
        self
    }

    const fn motion(
        mut self,
        kind: MotionKind,
        range: f32,
        speed: f32,
        bounce_height: f32,
    ) -> Self {
        self.motion = Some(MotionWireSpec {
            kind,
            range,
            speed,
            bounce_height,
        });
        self
    }

    const fn buffs(mut self, buffs: &'static [BuffWireSpec]) -> Self {
        self.buffs = buffs;
        self
    }

    const fn hit(mut self, hit: HitEffectSpec) -> Self {
        self.hit = Some(hit);
        self
    }

    const fn recast(mut self, recast: RecastWireSpec) -> Self {
        self.recast = Some(recast);
        self
    }

    const fn charges(mut self) -> Self {
        self.has_charges = true;
        self
    }

    const fn channel(mut self) -> Self {
        self.is_channel = true;
        self
    }

    const fn resets(mut self, slots: &'static [AbilitySlot]) -> Self {
        self.resets_slots = slots;
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct HeroWireProfile {
    pub type_id: u16,
    pub a: SlotWireSpec,
    pub b: SlotWireSpec,
    pub c: SlotWireSpec,
    pub alt: Option<[SlotWireSpec; 3]>,
}

impl HeroWireProfile {
    pub(super) const fn slot(&self, slot: AbilitySlot, form: u8) -> &SlotWireSpec {
        if form != 0
            && let Some(alt) = &self.alt
        {
            return match slot {
                AbilitySlot::A => &alt[0],
                AbilitySlot::B => &alt[1],
                AbilitySlot::C => &alt[2],
            };
        }
        match slot {
            AbilitySlot::A => &self.a,
            AbilitySlot::B => &self.b,
            AbilitySlot::C => &self.c,
        }
    }
}

const fn cd3(r1: f32, r2: f32, r3: f32) -> [f32; 5] {
    [r1, r2, r3, r3, r3]
}

const fn cd1(v: f32) -> [f32; 5] {
    [v, v, v, v, v]
}

const fn hit_cc(cc: CcKind, secs: f32, flyout: Option<FlyoutText>) -> HitEffectSpec {
    HitEffectSpec {
        cc: Some((cc, secs)),
        flyout,
        knockback_dist: 0.0,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: false,
    }
}

const fn hit_kb(cc: Option<(CcKind, f32)>, kb: f32, flyout: Option<FlyoutText>) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout,
        knockback_dist: kb,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: false,
    }
}

const fn hit_bounce(cc: Option<(CcKind, f32)>, kb: f32, height: f32, dur: f32) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout: None,
        knockback_dist: kb,
        bounce_height: height,
        bounce_duration: dur,
        heal_pulse: false,
    }
}

const fn hit_heal(cc: Option<(CcKind, f32)>) -> HitEffectSpec {
    HitEffectSpec {
        cc,
        flyout: None,
        knockback_dist: 0.0,
        bounce_height: 0.0,
        bounce_duration: 0.0,
        heal_pulse: true,
    }
}

const fn buff(target: BuffTarget, kind: BuffKind, duration: f32) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: None,
        flyout: None,
    }
}

const fn buff_stat(
    target: BuffTarget,
    kind: BuffKind,
    duration: f32,
    stat: NativeItemStat,
    delta: f32,
) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: Some((stat, delta)),
        flyout: None,
    }
}

const fn buff_fly(
    target: BuffTarget,
    kind: BuffKind,
    duration: f32,
    flyout: FlyoutText,
) -> BuffWireSpec {
    BuffWireSpec {
        target,
        kind,
        duration,
        stat: None,
        flyout: Some(flyout),
    }
}

const DIR: ProjectileKind = ProjectileKind::Directed {
    piercing: false,
    returning: false,
};
const PIERCE: ProjectileKind = ProjectileKind::Directed {
    piercing: true,
    returning: false,
};
const BOOMERANG: ProjectileKind = ProjectileKind::Directed {
    piercing: true,
    returning: true,
};
const POINT_PROJ: ProjectileKind = ProjectileKind::Point;
const TRACKED: ProjectileKind = ProjectileKind::Tracked;

const RESET_AB: &[AbilitySlot] = &[AbilitySlot::A, AbilitySlot::B];

static PROFILES: [HeroWireProfile; 61] =
    [
        // 1. Anka (429)
        HeroWireProfile {
            type_id: 429,
            a: SlotWireSpec::new("Ability__Anka__A", [12.0, 12.0, 12.0, 12.0, 8.0])
                .proj(DIR, 25.0, 10.0, 1.0)
                .hit(hit_kb(
                    Some((CcKind::Slow, 1.5)),
                    0.0,
                    Some(FlyoutText::Slowed),
                ))
                .recast(RecastWireSpec {
                    window_seconds: 3.5,
                    override_selector: 1,
                    cd_on_recast: true,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Blink,
                        range: 14.0,
                        speed: 32.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: None,
                    buffs: &[buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        1.5,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.25,
                    )],
                }),
            b: SlotWireSpec::new("Ability__Anka__B", [8.0, 7.0, 6.0, 5.0, 4.0])
                .proj(PIERCE, 24.0, 8.0, 1.6)
                .zone(ZoneKind::GroundAoE, 4.0, 0.25, true),
            c: SlotWireSpec::new("Ability__Anka__C", cd3(100.0, 80.0, 60.0))
                .motion(MotionKind::Blink, 6.0, 26.0, 0.0)
                .zone(ZoneKind::GroundAoE, 3.5, 0.6, false)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::Untargetable,
                    0.6,
                    FlyoutText::Invulnerable,
                )]),
            alt: None,
        },
        // 2. Baron (261)
        HeroWireProfile {
            type_id: 261,
            a: SlotWireSpec::new("Ability__Baron__A", [5.0, 4.5, 4.0, 3.5, 2.5])
                .proj(POINT_PROJ, 12.0, 8.0, 3.0)
                .zone(ZoneKind::DelayedBlast, 3.0, 1.2, false)
                .hit(hit_cc(CcKind::Slow, 1.8, Some(FlyoutText::Slowed)))
                .charges(),
            b: SlotWireSpec::new("Ability__Baron__B", [20.0, 19.0, 18.0, 17.0, 14.0])
                .motion(MotionKind::Dash, 10.0, 22.0, 2.5)
                .buffs(&[
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        1.5,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.35,
                    ),
                    buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 2.0),
                ]),
            c: SlotWireSpec::new("Ability__Baron__C", cd3(80.0, 70.0, 60.0))
                .proj(POINT_PROJ, 28.0, 200.0, 5.0)
                .zone(ZoneKind::DelayedBlast, 5.0, 1.3, false)
                .hit(hit_cc(CcKind::Reveal, 3.0, None)),
            alt: None,
        },
        // 3. Caine (915)
        HeroWireProfile {
            type_id: 915,
            a: SlotWireSpec::new("Ability__Caine__A", [14.0, 13.0, 12.0, 11.0, 10.0])
                .proj(PIERCE, 28.0, 8.0, 1.6)
                .zone(ZoneKind::ChannelZone, 3.5, 0.5, false)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed)))
                .charges(),
            b: SlotWireSpec::new("Ability__Caine__B", [18.0, 17.0, 16.0, 15.0, 12.0])
                .motion(MotionKind::Dash, 3.9, 18.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::AttackSpeed,
                    3.0,
                    NativeItemStat::AttackSpeed,
                    0.3,
                )]),
            c: SlotWireSpec::new("Ability__Caine__C", cd3(20.0, 18.0, 16.0))
                .proj(DIR, 36.0, 10.0, 1.2)
                .hit(hit_cc(CcKind::MortalWound, 2.0, Some(FlyoutText::Executed))),
            alt: None,
        },
        // 4. Gwen (395)
        HeroWireProfile {
            type_id: 395,
            a: SlotWireSpec::new("Ability__Gwen__A", [7.0, 6.5, 6.0, 5.5, 4.0])
                .proj(PIERCE, 26.0, 10.0, 2.0)
                .zone(ZoneKind::GroundAoE, 3.5, 0.25, false)
                .hit(hit_cc(CcKind::Slow, 2.0, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Gwen__B", [19.0, 17.0, 15.0, 13.0, 10.0]).buffs(&[
                buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::CleanseImmune,
                    1.0,
                    FlyoutText::Cleansed,
                ),
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    3.6,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.35,
                ),
            ]),
            c: SlotWireSpec::new("Ability__Gwen__C", cd3(90.0, 75.0, 60.0))
                .proj(DIR, 22.0, 14.0, 1.3)
                .hit(hit_cc(CcKind::Stun, 1.5, None)),
            alt: None,
        },
        // 5. Idris (273)
        HeroWireProfile {
            type_id: 273,
            a: SlotWireSpec::new("Ability__Idris__A", [13.0, 12.0, 11.0, 10.0, 8.0])
                .motion(MotionKind::Dash, 5.5, 22.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 1.5)]),
            b: SlotWireSpec::new("Ability__Idris__B", [8.5, 8.0, 7.5, 7.0, 5.0])
                .proj(BOOMERANG, 16.0, 11.0, 1.1),
            c: SlotWireSpec::new("Ability__Idris__C", cd3(110.0, 90.0, 70.0))
                .motion(MotionKind::Dash, 6.0, 26.0, 1.5)
                .buffs(&[
                    buff_fly(
                        BuffTarget::SelfCaster,
                        BuffKind::Stasis,
                        2.0,
                        FlyoutText::Stasis,
                    ),
                    buff(BuffTarget::SelfCaster, BuffKind::Untargetable, 2.0),
                ])
                .recast(RecastWireSpec {
                    window_seconds: 2.0,
                    override_selector: 5,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 6.0,
                        speed: 24.0,
                        bounce_height: 1.5,
                    }),
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::GroundAoE,
                        radius: 3.5,
                        seconds: 0.25,
                        self_anchored: true,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
                    buffs: &[],
                }),
            alt: None,
        },
        // 6. Inara (440)
        HeroWireProfile {
            type_id: 440,
            a: SlotWireSpec::new("Ability__Inara__A", [6.0, 5.5, 5.0, 4.5, 4.0])
                .zone(ZoneKind::GroundAoE, 3.5, 0.25, true)
                .hit(hit_heal(Some((CcKind::Slow, 1.2)))),
            b: SlotWireSpec::new("Ability__Inara__B", [12.0, 11.5, 11.0, 10.5, 8.0])
                .proj(DIR, 22.0, 5.0, 1.6)
                .hit(hit_kb(
                    Some((CcKind::Slow, 1.5)),
                    4.5,
                    Some(FlyoutText::Slowed),
                )),
            c: SlotWireSpec::new("Ability__Inara__C", cd3(90.0, 75.0, 60.0))
                .buffs(&[buff_stat(
                    BuffTarget::AllAllies,
                    BuffKind::Speed,
                    4.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.4,
                )])
                .recast(RecastWireSpec {
                    window_seconds: 4.0,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 8.0,
                        speed: 30.0,
                        bounce_height: 0.0,
                    }),
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::GroundAoE,
                        radius: 2.2,
                        seconds: 0.25,
                        self_anchored: true,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: None,
                    buffs: &[],
                }),
            alt: None,
        },
        // 7. Kestrel (267)
        HeroWireProfile {
            type_id: 267,
            a: SlotWireSpec::new("Ability__Kestrel__A", cd1(2.4))
                .proj(DIR, 26.0, 10.0, 0.9)
                .charges(),
            b: SlotWireSpec::new("Ability__Kestrel__B", [10.0, 10.0, 10.0, 10.0, 8.0])
                .zone(ZoneKind::Trap, 3.0, 12.0, false)
                .buffs(&[
                    buff(BuffTarget::SelfCaster, BuffKind::Stealth, 4.0),
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        4.0,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.25,
                    ),
                ])
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            c: SlotWireSpec::new("Ability__Kestrel__C", cd3(50.0, 40.0, 30.0))
                .proj(DIR, 38.0, 200.0, 1.3)
                .hit(hit_cc(CcKind::Reveal, 3.0, None)),
            alt: None,
        },
        // 8. Kinetic (420)
        HeroWireProfile {
            type_id: 420,
            a: SlotWireSpec::new("Ability__Kinetic__A", [3.0, 2.8, 2.6, 2.4, 2.0])
                .proj(DIR, 26.0, 11.0, 0.9)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Kinetic__B", [20.0, 18.0, 16.0, 14.0, 12.0])
                .motion(MotionKind::Dash, 4.5, 20.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 3.0)]),
            c: SlotWireSpec::new("Ability__Kinetic__C", cd3(80.0, 70.0, 60.0))
                .proj(DIR, 32.0, 20.0, 1.2)
                .channel(),
            alt: None,
        },
        // 9. Koshka (245)
        HeroWireProfile {
            type_id: 245,
            a: SlotWireSpec::new("Ability__Koshka__A", [6.0, 6.0, 6.0, 6.0, 5.5])
                .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.3,
                )]),
            b: SlotWireSpec::new("Ability__Koshka__B", [6.0, 6.0, 6.0, 6.0, 5.0])
                .zone(ZoneKind::GroundAoE, 3.9, 0.35, true)
                .buffs(&[
                    buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5),
                    buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
                ]),
            c: SlotWireSpec::new("Ability__Koshka__C", cd3(80.0, 65.0, 50.0))
                .motion(MotionKind::Dash, 6.0, 26.0, 0.0)
                .zone(ZoneKind::ChannelZone, 2.2, 1.8, false)
                .hit(hit_cc(CcKind::Stun, 1.8, None))
                .channel(),
            alt: None,
        },
        // 10. Miho (919)
        HeroWireProfile {
            type_id: 919,
            a: SlotWireSpec::new("Ability__Miho__A", [18.0, 17.5, 17.0, 16.5, 16.0])
                .motion(MotionKind::Dash, 9.0, 28.0, 0.0)
                .zone(ZoneKind::GroundAoE, 2.5, 0.3, true)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::CleanseImmune,
                    0.8,
                    FlyoutText::Cleansed,
                )]),
            b: SlotWireSpec::new("Ability__Miho__B", [12.0, 11.0, 10.0, 9.0, 5.0])
                .proj(PIERCE, 22.0, 9.0, 1.5)
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 3,
                    cd_on_recast: true,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 9.0,
                        speed: 26.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: None,
                    buffs: &[buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::AttackSpeed,
                        3.0,
                        NativeItemStat::AttackSpeed,
                        0.3,
                    )],
                }),
            c: SlotWireSpec::new("Ability__Miho__C", cd3(90.0, 80.0, 70.0))
                .proj(PIERCE, 26.0, 25.0, 2.0)
                .hit(hit_cc(CcKind::Stun, 1.5, None)),
            alt: None,
        },
        // 11. Reza (403)
        HeroWireProfile {
            type_id: 403,
            a: SlotWireSpec::new("Ability__Reza__A", [5.0, 4.5, 4.0, 3.5, 3.0])
                .proj(DIR, 15.0, 9.5, 1.0),
            b: SlotWireSpec::new("Ability__Reza__B", [15.0, 14.0, 13.0, 12.0, 10.0])
                .motion(MotionKind::Dash, 6.0, 24.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0)])
                .charges(),
            c: SlotWireSpec::new("Ability__Reza__C", cd3(90.0, 70.0, 50.0))
                .motion(MotionKind::Blink, 7.5, 28.0, 0.0)
                .zone(ZoneKind::GroundAoE, 4.0, 0.8, false)
                .buffs(&[
                    buff_fly(
                        BuffTarget::SelfCaster,
                        BuffKind::Untargetable,
                        0.8,
                        FlyoutText::Invulnerable,
                    ),
                    buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 5.0),
                ]),
            alt: None,
        },
        // 12. Ringo (243)
        HeroWireProfile {
            type_id: 243,
            a: SlotWireSpec::new("Ability__Ringo__A", [9.0, 8.5, 8.0, 7.5, 7.0])
                .proj(TRACKED, 26.0, 8.0, 0.8)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Ringo__B", cd1(8.0)).buffs(&[
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::AttackSpeed,
                    4.0,
                    NativeItemStat::AttackSpeed,
                    0.5,
                ),
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    4.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                ),
            ]),
            c: SlotWireSpec::new("Ability__Ringo__C", cd3(90.0, 80.0, 70.0))
                .proj(TRACKED, 18.0, 13.0, 2.2)
                .zone(ZoneKind::GroundAoE, 3.0, 3.0, false)
                .hit(hit_cc(CcKind::Reveal, 3.0, None)),
            alt: None,
        },
        // 13. SAW (250)
        HeroWireProfile {
            type_id: 250,
            a: SlotWireSpec::new("Ability__SAW__A", [13.0, 12.0, 11.0, 10.0, 9.0]).buffs(&[
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    4.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.4,
                ),
                buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
            ]),
            b: SlotWireSpec::new("Ability__SAW__B", [15.0, 15.0, 15.0, 15.0, 13.0])
                .proj(PIERCE, 28.0, 10.5, 1.8)
                .zone(ZoneKind::ChannelZone, 4.5, 2.0, true)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed)))
                .channel(),
            c: SlotWireSpec::new("Ability__SAW__C", cd3(25.0, 20.0, 15.0))
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::EmpowerAttacks,
                    6.0,
                    NativeItemStat::WeaponPower,
                    40.0,
                )])
                .charges(),
            alt: None,
        },
        // 14. Silvernail (432)
        HeroWireProfile {
            type_id: 432,
            a: SlotWireSpec::new("Ability__Silvernail__A", [8.0, 8.0, 8.0, 8.0, 7.0])
                .hit(hit_cc(CcKind::Silence, 1.5, None))
                .charges(),
            b: SlotWireSpec::new("Ability__Silvernail__B", [8.0, 7.5, 7.0, 6.5, 5.0])
                .zone(ZoneKind::GroundAoE, 4.0, 2.5, false)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Silvernail__C", cd3(60.0, 45.0, 30.0))
                .proj(DIR, 24.0, 9.0, 1.2)
                .hit(hit_kb(Some((CcKind::Stun, 1.2)), 4.5, None)),
            alt: None,
        },
        // 15. Sayoc / Taka (256)
        HeroWireProfile {
            type_id: 256,
            a: SlotWireSpec::new("Ability__Taka__A", [9.0, 9.0, 9.0, 9.0, 7.5])
                .motion(MotionKind::Dash, 4.5, 22.0, 1.2)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::Untargetable,
                    0.5,
                    FlyoutText::Invulnerable,
                )]),
            b: SlotWireSpec::new("Ability__Taka__B", [12.0, 12.0, 12.0, 12.0, 10.0]).buffs(&[
                buff(BuffTarget::SelfCaster, BuffKind::Stealth, 3.2),
                buff(BuffTarget::SelfCaster, BuffKind::HealOverTime, 3.0),
                buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    3.2,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                ),
            ]),
            c: SlotWireSpec::new("Ability__Taka__C", cd3(20.0, 17.5, 15.0))
                .motion(MotionKind::Dash, 8.0, 30.0, 0.0)
                .hit(hit_cc(CcKind::MortalWound, 3.0, None)),
            alt: None,
        },
        // 16. Vox (258)
        HeroWireProfile {
            type_id: 258,
            a: SlotWireSpec::new("Ability__Vox__A", [7.0, 6.5, 6.0, 5.5, 4.0])
                .motion(MotionKind::Dash, 3.8, 22.0, 0.0)
                .proj(TRACKED, 26.0, 6.0, 0.8),
            b: SlotWireSpec::new("Ability__Vox__B", [8.0, 8.0, 8.0, 8.0, 6.0])
                .zone(ZoneKind::GroundAoE, 8.0, 0.5, true)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Vox__C", cd3(70.0, 60.0, 50.0))
                .proj(PIERCE, 20.0, 12.0, 2.2)
                .zone(ZoneKind::DelayedBlast, 3.5, 0.8, false)
                .hit(hit_cc(CcKind::Silence, 1.4, None)),
            alt: None,
        },
        // 17. Ylva (436)
        HeroWireProfile {
            type_id: 436,
            a: SlotWireSpec::new("Ability__Ylva__A", [8.0, 7.5, 7.0, 6.5, 6.0])
                .motion(MotionKind::Dash, 5.5, 24.0, 0.0)
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            b: SlotWireSpec::new("Ability__Ylva__B", [10.0, 9.5, 9.0, 8.5, 8.0])
                .motion(MotionKind::BackwardHop, 4.5, 20.0, 1.0)
                .proj(DIR, 22.0, 7.5, 1.2)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Ylva__C", cd3(25.0, 20.0, 15.0))
                .zone(ZoneKind::Trap, 3.2, 20.0, false)
                .hit(hit_cc(CcKind::Root, 1.5, Some(FlyoutText::Rooted)))
                .charges(),
            alt: None,
        },
        // 18. Adagio (244)
        HeroWireProfile {
            type_id: 244,
            a: SlotWireSpec::new("Ability__Adagio__A", [12.0, 11.0, 10.0, 9.0, 8.0])
                .zone(ZoneKind::GroundAoE, 4.2, 3.0, false)
                .buffs(&[
                    buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 3.0),
                    buff(BuffTarget::SelfCaster, BuffKind::Speed, 1.5),
                ])
                .hit(hit_heal(Some((CcKind::Slow, 1.5)))),
            b: SlotWireSpec::new("Ability__Adagio__B", cd1(9.0)).buffs(&[buff_stat(
                BuffTarget::AllyOrSelf,
                BuffKind::EmpowerAttacks,
                6.0,
                NativeItemStat::WeaponPower,
                35.0,
            )]),
            c: SlotWireSpec::new("Ability__Adagio__C", cd3(100.0, 80.0, 60.0))
                .zone(ZoneKind::DelayedBlast, 9.0, 2.0, true)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.0)])
                .hit(hit_cc(CcKind::Stun, 2.0, None))
                .channel(),
            alt: None,
        },
        // 19. Ardan (257)
        HeroWireProfile {
            type_id: 257,
            a: SlotWireSpec::new("Ability__Ardan__A", [17.0, 16.0, 15.0, 14.0, 12.0])
                .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
                .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
                .buffs(&[
                    buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0),
                    buff_stat(
                        BuffTarget::AllyOrSelf,
                        BuffKind::Speed,
                        1.5,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.3,
                    ),
                ])
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Ardan__B", [20.0, 19.0, 18.0, 17.0, 16.0])
                .motion(MotionKind::Dash, 7.0, 26.0, 0.0)
                .hit(hit_kb(None, 2.0, None)),
            c: SlotWireSpec::new("Ability__Ardan__C", cd3(120.0, 105.0, 90.0))
                .motion(MotionKind::Dash, 8.0, 22.0, 2.0)
                .ring_arena(4.6, 3.5, 8)
                .hit(hit_cc(CcKind::Stun, 1.4, None)),
            alt: None,
        },
        // 20. Catherine (242)
        HeroWireProfile {
            type_id: 242,
            a: SlotWireSpec::new("Ability__Catherine__A", [16.0, 15.0, 14.0, 13.0, 12.0])
                .buffs(&[
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        3.0,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.35,
                    ),
                    buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
                ])
                .hit(hit_cc(CcKind::Stun, 1.0, None)),
            b: SlotWireSpec::new("Ability__Catherine__B", [13.0, 12.5, 12.0, 11.5, 11.0])
                .zone(ZoneKind::GroundAoE, 4.2, 3.5, true)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::Barrier,
                    3.5,
                    FlyoutText::Blocked,
                )]),
            c: SlotWireSpec::new("Ability__Catherine__C", cd3(90.0, 80.0, 70.0))
                .proj(PIERCE, 28.0, 11.0, 3.2)
                .zone(ZoneKind::GroundAoE, 4.0, 0.4, false)
                .hit(hit_kb(Some((CcKind::Silence, 2.5)), 2.0, None)),
            alt: None,
        },
        // 21. Churnwalker (408)
        HeroWireProfile {
            type_id: 408,
            a: SlotWireSpec::new("Ability__Churnwalker__A", [5.0, 4.5, 4.0, 3.5, 3.0])
                .proj(DIR, 26.0, 9.5, 1.0)
                .zone(ZoneKind::Tether, 9.5, 4.5, true),
            b: SlotWireSpec::new("Ability__Churnwalker__B", cd1(8.0))
                .zone(ZoneKind::GroundAoE, 6.0, 0.4, true)
                .hit(hit_kb(None, -3.5, None)),
            c: SlotWireSpec::new("Ability__Churnwalker__C", cd3(80.0, 70.0, 60.0))
                .motion(MotionKind::Dash, 12.0, 26.0, 1.5)
                .hit(hit_cc(CcKind::Stun, 1.5, None)),
            alt: None,
        },
        // 22. Flicker (393)
        HeroWireProfile {
            type_id: 393,
            a: SlotWireSpec::new("Ability__Flicker__A", [6.0, 5.5, 5.0, 4.5, 4.0])
                .proj(POINT_PROJ, 20.0, 8.0, 2.0)
                .zone(ZoneKind::GroundAoE, 2.0, 2.0, false)
                .hit(hit_cc(CcKind::Root, 1.8, Some(FlyoutText::Rooted))),
            b: SlotWireSpec::new("Ability__Flicker__B", [12.0, 11.0, 10.0, 9.0, 7.0])
                .zone(ZoneKind::GroundAoE, 4.0, 3.0, true)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Flicker__C", cd3(100.0, 80.0, 60.0)).buffs(&[
                buff(BuffTarget::AllAllies, BuffKind::Stealth, 8.0),
                buff_stat(
                    BuffTarget::AllAllies,
                    BuffKind::Speed,
                    8.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                ),
            ]),
            alt: None,
        },
        // 23. Fortress (259)
        HeroWireProfile {
            type_id: 259,
            a: SlotWireSpec::new("Ability__Fortress__A", [10.0, 9.5, 9.0, 8.5, 8.0])
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.4,
                )])
                .hit(hit_cc(CcKind::Slow, 1.0, None)),
            b: SlotWireSpec::new("Ability__Fortress__B", [10.0, 9.5, 9.0, 8.5, 8.0])
                .proj(TRACKED, 28.0, 3.5, 0.8)
                .hit(hit_cc(CcKind::MortalWound, 2.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Fortress__C", cd3(120.0, 110.0, 100.0))
                .zone(ZoneKind::GroundAoE, 5.0, 10.0, true)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 8.0)]),
            alt: None,
        },
        // 24. Grace (406)
        HeroWireProfile {
            type_id: 406,
            a: SlotWireSpec::new("Ability__Grace__A", [12.0, 12.0, 12.0, 12.0, 10.0])
                .motion(MotionKind::Dash, 7.0, 26.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::DamageReduction, 2.5)])
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed)))
                .charges(),
            b: SlotWireSpec::new("Ability__Grace__B", [10.0, 10.0, 10.0, 10.0, 8.0])
                .zone(ZoneKind::DelayedBlast, 3.5, 0.8, true)
                .hit(hit_cc(CcKind::Stun, 1.3, None)),
            c: SlotWireSpec::new("Ability__Grace__C", cd3(80.0, 70.0, 60.0))
                .proj(TRACKED, 24.0, 9.0, 1.0)
                .buffs(&[
                    buff(BuffTarget::AllyOrSelf, BuffKind::DamageReduction, 1.8),
                    buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 1.8),
                ])
                .hit(hit_heal(None))
                .channel()
                .resets(RESET_AB),
            alt: None,
        },
        // 25. Lance (275)
        HeroWireProfile {
            type_id: 275,
            a: SlotWireSpec::new("Ability__Lance__A", [11.0, 10.0, 9.0, 8.0, 6.0])
                .motion(MotionKind::Dash, 7.5, 24.0, 0.0)
                .hit(hit_cc(CcKind::Root, 1.2, Some(FlyoutText::Rooted))),
            b: SlotWireSpec::new("Ability__Lance__B", [9.0, 8.5, 8.0, 7.5, 7.0])
                .proj(PIERCE, 22.0, 4.5, 2.0)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::DamageReduction,
                    1.5,
                    FlyoutText::Blocked,
                )])
                .hit(hit_kb(Some((CcKind::Stun, 1.1)), 5.0, None)),
            c: SlotWireSpec::new("Ability__Lance__C", cd3(5.0, 4.0, 3.0))
                .motion(MotionKind::Dash, 5.0, 24.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 2.5)]),
            alt: None,
        },
        // 26. Lorelai (409)
        HeroWireProfile {
            type_id: 409,
            a: SlotWireSpec::new("Ability__Lorelai__A", [12.0, 11.5, 11.0, 10.5, 10.0])
                .proj(POINT_PROJ, 20.0, 9.5, 2.4)
                .zone(ZoneKind::DelayedBlast, 2.4, 0.85, false)
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            b: SlotWireSpec::new("Ability__Lorelai__B", [10.0, 9.0, 8.0, 7.0, 5.0])
                .proj(POINT_PROJ, 22.0, 9.0, 3.2)
                .zone(ZoneKind::GroundAoE, 3.2, 6.0, false)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed)))
                .charges(),
            c: SlotWireSpec::new("Ability__Lorelai__C", cd3(90.0, 75.0, 60.0))
                .proj(TRACKED, 28.0, 12.0, 1.2)
                .buffs(&[
                    buff_fly(
                        BuffTarget::AllyOrSelf,
                        BuffKind::CleanseImmune,
                        0.6,
                        FlyoutText::Cleansed,
                    ),
                    buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 4.0),
                ]),
            alt: None,
        },
        // 27. Lyra (269)
        HeroWireProfile {
            type_id: 269,
            a: SlotWireSpec::new("Ability__Lyra__A", [14.0, 13.0, 12.0, 11.0, 10.0])
                .proj(POINT_PROJ, 20.0, 12.0, 3.5)
                .zone(ZoneKind::GroundAoE, 3.5, 4.0, false)
                .buffs(&[buff(BuffTarget::AllyOrSelf, BuffKind::HealOverTime, 4.0)])
                .hit(hit_heal(None))
                .recast(RecastWireSpec {
                    window_seconds: 4.0,
                    override_selector: 1,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::DelayedBlast,
                        radius: 3.5,
                        seconds: 0.05,
                        self_anchored: false,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_heal(Some((CcKind::Slow, 1.0)))),
                    buffs: &[buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        1.5,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.25,
                    )],
                }),
            b: SlotWireSpec::new("Ability__Lyra__B", [18.0, 17.0, 16.0, 15.0, 12.0])
                .zone(ZoneKind::RingArena, 5.5, 2.5, true)
                .hit(hit_cc(CcKind::Silence, 1.5, Some(FlyoutText::Blocked))),
            c: SlotWireSpec::new("Ability__Lyra__C", cd3(90.0, 80.0, 70.0))
                .motion(MotionKind::Blink, 20.0, 40.0, 0.0)
                .zone(ZoneKind::GroundAoE, 2.5, 3.5, false)
                .buffs(&[buff_stat(
                    BuffTarget::AllAllies,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                )]),
            alt: None,
        },
        // 28. Phinn (279)
        HeroWireProfile {
            type_id: 279,
            a: SlotWireSpec::new("Ability__Phinn__A", [10.0, 9.0, 8.0, 7.0, 6.0])
                .zone(ZoneKind::DelayedBlast, 3.2, 0.65, false)
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            b: SlotWireSpec::new("Ability__Phinn__B", [10.0, 9.5, 9.0, 8.5, 8.0])
                .zone(ZoneKind::GroundAoE, 6.0, 0.4, true)
                .buffs(&[buff(BuffTarget::AllAllies, BuffKind::FortifiedHealth, 3.5)])
                .hit(hit_kb(None, -3.0, None)),
            c: SlotWireSpec::new("Ability__Phinn__C", cd3(90.0, 75.0, 60.0))
                .proj(PIERCE, 26.0, 14.0, 1.6)
                .hit(hit_kb(Some((CcKind::Slow, 1.5)), -9.0, None)),
            alt: None,
        },
        // 29. Viola (924)
        HeroWireProfile {
            type_id: 924,
            a: SlotWireSpec::new("Ability__Viola__A", [4.0, 4.0, 4.0, 4.0, 3.0])
                .proj(TRACKED, 24.0, 11.0, 1.0)
                .buffs(&[buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0)])
                .charges(),
            b: SlotWireSpec::new("Ability__Viola__B", [4.0, 4.0, 4.0, 4.0, 3.0])
                .proj(DIR, 22.0, 11.0, 1.1)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed)))
                .charges(),
            c: SlotWireSpec::new("Ability__Viola__C", cd3(22.0, 18.0, 14.0))
                .zone(ZoneKind::GroundAoE, 6.5, 1.5, true)
                .buffs(&[buff_fly(
                    BuffTarget::AllAllies,
                    BuffKind::CleanseImmune,
                    2.0,
                    FlyoutText::Cleansed,
                )])
                .hit(hit_cc(CcKind::Sleep, 1.5, None))
                .recast(RecastWireSpec {
                    window_seconds: 5.0,
                    override_selector: 4,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::GroundAoE,
                        radius: 6.5,
                        seconds: 1.0,
                        self_anchored: true,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Silence, 1.5, None)),
                    buffs: &[],
                }),
            alt: None,
        },
        // 30. Yates (439)
        HeroWireProfile {
            type_id: 439,
            a: SlotWireSpec::new("Ability__Yates__A", [18.0, 17.0, 16.0, 15.0, 12.0])
                .proj(DIR, 26.0, 9.5, 1.0)
                .hit(hit_kb(Some((CcKind::Stun, 0.8)), -7.5, None)),
            b: SlotWireSpec::new("Ability__Yates__B", [16.0, 15.0, 14.0, 13.0, 11.0])
                .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.3,
                )])
                .hit(hit_cc(CcKind::Stun, 1.0, None)),
            c: SlotWireSpec::new("Ability__Yates__C", cd3(100.0, 90.0, 80.0))
                .motion(MotionKind::Blink, 180.0, 45.0, 3.5)
                .zone(ZoneKind::DelayedBlast, 4.5, 1.5, false)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 3.0)])
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed)))
                .channel(),
            alt: None,
        },
        // 31. Hero057 (435 - Prototype/Special)
        HeroWireProfile {
            type_id: 435,
            a: SlotWireSpec::new("Ability__Hero057__A", [12.0, 11.0, 10.0, 9.0, 8.0])
                .proj(DIR, 22.0, 9.5, 1.1)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Hero057__B", [20.0, 18.0, 16.0, 14.0, 12.0])
                .motion(MotionKind::Dash, 6.0, 24.0, 0.0)
                .buffs(&[buff_fly(
                    BuffTarget::AllyOrSelf,
                    BuffKind::Barrier,
                    2.5,
                    FlyoutText::Invulnerable,
                )])
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 2,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 6.0,
                        speed: 24.0,
                        bounce_height: 1.5,
                    }),
                    zone: None,
                    projectile: None,
                    hit: None,
                    buffs: &[],
                }),
            c: SlotWireSpec::new("Ability__Hero057__C", cd3(60.0, 59.85, 59.7))
                .zone(ZoneKind::GroundAoE, 4.0, 3.0, true)
                .buffs(&[buff(BuffTarget::AllAllies, BuffKind::DamageReduction, 3.0)]),
            alt: None,
        },
        // 32. Hero062 (912 - Prototype/Special)
        HeroWireProfile {
            type_id: 912,
            a: SlotWireSpec::new("Ability__Hero062__A", cd1(1.0)).proj(DIR, 20.0, 8.0, 1.1),
            b: SlotWireSpec::new("Ability__Hero062__B", cd1(1.0))
                .motion(MotionKind::Blink, 5.5, 25.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                )]),
            c: SlotWireSpec::new("Ability__Hero062__C", cd3(1.0, 1.0, 1.0)).zone(
                ZoneKind::GroundAoE,
                3.5,
                1.5,
                false,
            ),
            alt: None,
        },
        // 33. Hero999 (914 - Prototype/Special)
        HeroWireProfile {
            type_id: 914,
            a: SlotWireSpec::new("Ability__Hero999__A", cd1(1.0)).proj(DIR, 20.0, 8.0, 1.1),
            b: SlotWireSpec::new("Ability__Hero999__B", cd1(1.0))
                .motion(MotionKind::Blink, 5.5, 25.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                )]),
            c: SlotWireSpec::new("Ability__Hero999__C", cd3(1.0, 1.0, 1.0)).zone(
                ZoneKind::GroundAoE,
                3.5,
                1.5,
                false,
            ),
            alt: None,
        },
        // 34. LanceBall_Lance (443 - Special)
        HeroWireProfile {
            type_id: 443,
            a: SlotWireSpec::new("Ability__LanceBall_Lance__A", cd1(6.0))
                .proj(DIR, 20.0, 8.0, 1.1)
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 6.0,
                        speed: 22.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: Some(ProjectileWireSpec {
                        kind: DIR,
                        speed: 24.0,
                        range: 10.0,
                        radius: 1.0,
                    }),
                    hit: None,
                    buffs: &[],
                }),
            b: SlotWireSpec::new("Ability__LanceBall_Lance__B", cd1(10.0))
                .proj(PIERCE, 22.0, 4.5, 2.0)
                .hit(hit_kb(None, 5.0, None)),
            c: SlotWireSpec::new("Ability__LanceBall_Lance__C", cd3(4.0, 4.0, 4.0)).motion(
                MotionKind::Dash,
                5.0,
                24.0,
                0.0,
            ),
            alt: None,
        },
        // 35. Celeste (285)
        HeroWireProfile {
            type_id: 285,
            a: SlotWireSpec::new("Ability__Celeste__A", [2.8, 2.6, 2.4, 2.2, 1.8])
                .proj(POINT_PROJ, 22.0, 9.0, 2.0)
                .zone(ZoneKind::GroundAoE, 2.0, 4.0, false),
            b: SlotWireSpec::new("Ability__Celeste__B", [14.0, 13.0, 12.0, 11.0, 9.0])
                .proj(POINT_PROJ, 20.0, 7.5, 2.0)
                .zone(ZoneKind::DelayedBlast, 2.0, 0.85, false)
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            c: SlotWireSpec::new("Ability__Celeste__C", cd3(70.0, 65.0, 60.0))
                .proj(PIERCE, 24.0, 150.0, 2.2),
            alt: None,
        },
        // 36. Ishtar (922)
        HeroWireProfile {
            type_id: 922,
            a: SlotWireSpec::new("Ability__Ishtar__A", [15.0, 14.0, 13.0, 12.0, 9.0])
                .proj(PIERCE, 22.0, 8.0, 1.1)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Ishtar__B", [12.0, 11.5, 11.0, 10.5, 9.0])
                .zone(ZoneKind::GroundAoE, 3.5, 0.5, true)
                .hit(hit_kb(
                    Some((CcKind::Slow, 1.0)),
                    -2.5,
                    Some(FlyoutText::Slowed),
                )),
            c: SlotWireSpec::new("Ability__Ishtar__C", cd3(85.0, 75.0, 65.0))
                .zone(ZoneKind::GroundAoE, 4.5, 10.0, true)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 10.0)]),
            alt: None,
        },
        // 37. Karas (926)
        HeroWireProfile {
            type_id: 926,
            a: SlotWireSpec::new("Ability__Karas__A", [12.0, 11.0, 10.0, 9.0, 8.0])
                .proj(PIERCE, 24.0, 10.0, 1.1),
            b: SlotWireSpec::new("Ability__Karas__B", [13.0, 12.0, 11.0, 10.0, 9.0])
                .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.3,
                )]),
            c: SlotWireSpec::new("Ability__Karas__C", cd3(70.0, 60.0, 50.0))
                .zone(ZoneKind::ChannelZone, 5.5, 2.5, true)
                .channel(),
            alt: None,
        },
        // 38. Magnus (418)
        HeroWireProfile {
            type_id: 418,
            a: SlotWireSpec::new("Ability__Magnus__A", [6.0, 6.0, 6.0, 6.0, 4.0])
                .proj(DIR, 20.0, 12.0, 0.9),
            b: SlotWireSpec::new("Ability__Magnus__B", [14.0, 13.0, 12.0, 11.0, 10.0])
                .proj(PIERCE, 20.0, 10.0, 1.3)
                .hit(hit_cc(CcKind::Stun, 1.3, None)),
            c: SlotWireSpec::new("Ability__Magnus__C", cd3(90.0, 75.0, 60.0))
                .proj(POINT_PROJ, 22.0, 22.0, 4.0)
                .zone(ZoneKind::DelayedBlast, 4.0, 1.0, false),
            alt: None,
        },
        // 39. Malene (281 - Dual Form Light / Shadow)
        HeroWireProfile {
            type_id: 281,
            a: SlotWireSpec::new("Ability__Malene__A1", [16.0, 15.0, 14.0, 13.0, 12.0])
                .proj(DIR, 22.0, 9.0, 0.9)
                .hit(hit_cc(CcKind::Root, 1.4, Some(FlyoutText::Rooted))),
            b: SlotWireSpec::new("Ability__Malene__B1", cd1(12.0)).buffs(&[
                buff(BuffTarget::AllyOrSelf, BuffKind::Barrier, 3.0),
                buff_stat(
                    BuffTarget::AllyOrSelf,
                    BuffKind::Speed,
                    3.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                ),
            ]),
            c: SlotWireSpec::new("Ability__Malene__C1", [6.0, 5.0, 4.0, 3.0, 2.0]).buffs(&[buff(
                BuffTarget::SelfCaster,
                BuffKind::FormSwap,
                1.5,
            )]),
            alt: Some([
                SlotWireSpec::new("Ability__Malene__A2", [16.0, 15.0, 14.0, 13.0, 12.0])
                    .proj(PIERCE, 22.0, 9.0, 1.5)
                    .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
                SlotWireSpec::new("Ability__Malene__B2", cd1(12.0))
                    .zone(ZoneKind::GroundAoE, 3.0, 1.4, true)
                    .buffs(&[buff_fly(
                        BuffTarget::SelfCaster,
                        BuffKind::Untargetable,
                        1.4,
                        FlyoutText::Invulnerable,
                    )]),
                SlotWireSpec::new("Ability__Malene__C2", [6.0, 5.0, 4.0, 3.0, 2.0]).buffs(&[buff(
                    BuffTarget::SelfCaster,
                    BuffKind::FormSwap,
                    1.5,
                )]),
            ]),
        },
        // 40. Petal (246)
        HeroWireProfile {
            type_id: 246,
            a: SlotWireSpec::new("Ability__Petal__A", cd1(2.0))
                .proj(POINT_PROJ, 20.0, 6.0, 1.5)
                .zone(ZoneKind::Trap, 1.5, 45.0, false)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Petal__B", [15.0, 14.5, 14.0, 13.5, 12.0])
                .motion(MotionKind::Blink, 6.5, 24.0, 1.6)
                .buffs(&[
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::StatBoost,
                        5.0,
                        NativeItemStat::CrystalPower,
                        30.0,
                    ),
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::StatBoost,
                        5.0,
                        NativeItemStat::WeaponPower,
                        30.0,
                    ),
                ]),
            c: SlotWireSpec::new("Ability__Petal__C", cd3(30.0, 25.0, 20.0))
                .zone(ZoneKind::GroundAoE, 5.0, 0.5, true)
                .hit(hit_heal(Some((CcKind::Slow, 1.0))))
                .charges(),
            alt: None,
        },
        // 41. Samuel (276)
        HeroWireProfile {
            type_id: 276,
            a: SlotWireSpec::new("Ability__Samuel__A", [4.0, 4.0, 4.0, 4.0, 3.0])
                .proj(DIR, 22.0, 10.0, 1.0),
            b: SlotWireSpec::new("Ability__Samuel__B", cd1(26.0))
                .proj(POINT_PROJ, 12.0, 18.0, 4.0)
                .zone(ZoneKind::GroundAoE, 4.0, 8.0, false)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::HealOverTime, 4.0)]),
            c: SlotWireSpec::new("Ability__Samuel__C", cd3(90.0, 75.0, 60.0))
                .proj(POINT_PROJ, 18.0, 12.0, 4.0)
                .zone(ZoneKind::DelayedBlast, 4.0, 1.1, false)
                .hit(hit_cc(CcKind::Sleep, 2.2, None)),
            alt: None,
        },
        // 42. Hero010 / Skaarf (255)
        HeroWireProfile {
            type_id: 255,
            a: SlotWireSpec::new("Ability__Skaarf__A", [6.0, 5.5, 5.0, 4.5, 4.0])
                .proj(PIERCE, 20.0, 11.5, 1.0),
            b: SlotWireSpec::new("Ability__Skaarf__B", [9.0, 8.5, 8.0, 7.5, 6.0])
                .proj(POINT_PROJ, 20.0, 9.0, 3.2)
                .zone(ZoneKind::GroundAoE, 3.2, 4.5, false)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Skaarf__C", cd3(90.0, 75.0, 60.0))
                .zone(ZoneKind::ChannelZone, 7.5, 3.0, true)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 3.0)])
                .channel(),
            alt: None,
        },
        // 43. Skye (265)
        HeroWireProfile {
            type_id: 265,
            a: SlotWireSpec::new("Ability__Skye__A", cd1(6.0))
                .proj(DIR, 26.0, 9.0, 1.3)
                .zone(ZoneKind::ChannelZone, 5.5, 2.2, true)
                .channel(),
            b: SlotWireSpec::new("Ability__Skye__B", [16.0, 14.0, 12.0, 10.0, 6.0])
                .motion(MotionKind::Dash, 10.0, 26.0, 1.0)
                .proj(POINT_PROJ, 24.0, 8.0, 2.0),
            c: SlotWireSpec::new("Ability__Skye__C", cd3(30.0, 24.0, 18.0))
                .proj(POINT_PROJ, 22.0, 12.0, 3.5)
                .zone(ZoneKind::DelayedBlast, 3.5, 0.9, false)
                .hit(hit_cc(CcKind::Stun, 1.2, None))
                .charges(),
            alt: None,
        },
        // 44. Varya (413)
        HeroWireProfile {
            type_id: 413,
            a: SlotWireSpec::new("Ability__Varya__A", [7.0, 6.5, 6.0, 5.5, 4.5])
                .proj(PIERCE, 26.0, 12.0, 1.1),
            b: SlotWireSpec::new("Ability__Varya__B", [24.0, 23.0, 22.0, 21.0, 20.0])
                .motion(MotionKind::Blink, 6.5, 26.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.0)])
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 5,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Blink,
                        range: 6.5,
                        speed: 26.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: None,
                    buffs: &[],
                }),
            c: SlotWireSpec::new("Ability__Varya__C", cd3(90.0, 75.0, 60.0)).zone(
                ZoneKind::DelayedBlast,
                4.0,
                1.6,
                false,
            ),
            alt: None,
        },
        // 45. Warhawk (916)
        HeroWireProfile {
            type_id: 916,
            a: SlotWireSpec::new("Ability__Warhawk__A", [12.0, 11.5, 11.0, 10.5, 9.0])
                .proj(DIR, 22.0, 9.0, 1.2)
                .motion(MotionKind::BackwardHop, 3.5, 18.0, 0.8),
            b: SlotWireSpec::new("Ability__Warhawk__B", [20.0, 19.0, 18.0, 17.0, 15.0])
                .proj(POINT_PROJ, 20.0, 9.0, 2.8)
                .zone(ZoneKind::GroundAoE, 2.8, 3.5, false)
                .recast(RecastWireSpec {
                    window_seconds: 3.5,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::DelayedBlast,
                        radius: 2.8,
                        seconds: 0.05,
                        self_anchored: false,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_kb(Some((CcKind::Stun, 1.0)), 3.5, None)),
                    buffs: &[],
                }),
            c: SlotWireSpec::new("Ability__Warhawk__C", cd3(70.0, 65.0, 60.0))
                .proj(POINT_PROJ, 20.0, 18.0, 4.5)
                .zone(ZoneKind::GroundAoE, 4.5, 5.0, false)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            alt: None,
        },
        // 46. Amael (925)
        HeroWireProfile {
            type_id: 925,
            a: SlotWireSpec::new("Ability__Amael__A", [14.0, 13.0, 12.0, 11.0, 8.0])
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::Speed,
                    2.5,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.2,
                )])
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 10.0,
                        speed: 26.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_bounce(Some((CcKind::Stun, 1.1)), 4.5, 4.5, 0.8)),
                    buffs: &[],
                }),
            b: SlotWireSpec::new("Ability__Amael__B", [8.0, 7.5, 7.0, 6.5, 6.0])
                .motion(MotionKind::Dash, 7.0, 22.0, 0.0)
                .hit(hit_cc(CcKind::Stun, 0.8, None)),
            c: SlotWireSpec::new("Ability__Amael__C", cd3(80.0, 65.0, 50.0))
                .motion(MotionKind::Dash, 7.0, 24.0, 0.0)
                .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 6.0, 6.0, 1.0)),
            alt: None,
        },
        // 47. Alpha (268)
        HeroWireProfile {
            type_id: 268,
            a: SlotWireSpec::new("Ability__Alpha__A", [8.0, 7.5, 7.0, 6.5, 6.0])
                .motion(MotionKind::Dash, 10.0, 26.0, 0.0)
                .zone(ZoneKind::GroundAoE, 3.0, 0.3, false)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Alpha__B", [5.0, 4.5, 4.0, 3.5, 3.0]).motion(
                MotionKind::Dash,
                5.0,
                22.0,
                0.0,
            ),
            c: SlotWireSpec::new("Ability__Alpha__C", cd3(85.0, 75.0, 65.0))
                .zone(ZoneKind::DelayedBlast, 4.5, 3.0, true)
                .buffs(&[
                    buff(BuffTarget::SelfCaster, BuffKind::Barrier, 3.0),
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::Speed,
                        3.0,
                        NativeItemStat::MoveSpeedAmplifier,
                        0.25,
                    ),
                ]),
            alt: None,
        },
        // 48. Baptiste (399)
        HeroWireProfile {
            type_id: 399,
            a: SlotWireSpec::new("Ability__Baptiste__A", [4.0, 3.8, 3.6, 3.4, 3.0])
                .proj(DIR, 20.0, 7.5, 1.0)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Baptiste__B", [17.0, 16.0, 15.0, 14.0, 13.0])
                .proj(TRACKED, 26.0, 6.0, 0.8)
                .zone(ZoneKind::Tether, 4.5, 3.0, false)
                .buffs(&[buff(BuffTarget::EnemyTarget, BuffKind::Stasis, 3.0)])
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            c: SlotWireSpec::new("Ability__Baptiste__C", cd3(80.0, 65.0, 50.0))
                .proj(PIERCE, 18.0, 22.0, 3.0)
                .hit(hit_kb(
                    Some((CcKind::Fear, 1.5)),
                    4.0,
                    Some(FlyoutText::Feared),
                )),
            alt: None,
        },
        // 49. Blackfeather (280)
        HeroWireProfile {
            type_id: 280,
            a: SlotWireSpec::new("Ability__Blackfeather__A", [9.0, 8.5, 8.0, 7.5, 7.0])
                .motion(MotionKind::Dash, 6.0, 26.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::AllAllies,
                    BuffKind::Speed,
                    3.0,
                    NativeItemStat::MoveSpeedAmplifier,
                    0.25,
                )]),
            b: SlotWireSpec::new("Ability__Blackfeather__B", [6.0, 5.5, 5.0, 4.5, 3.5])
                .proj(PIERCE, 26.0, 7.5, 1.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5)])
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Blackfeather__C", cd3(40.0, 30.0, 20.0))
                .motion(MotionKind::Dash, 6.5, 28.0, 0.0)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::CleanseImmune,
                    0.7,
                    FlyoutText::Cleansed,
                )])
                .charges(),
            alt: None,
        },
        // 50. Glaive (249)
        HeroWireProfile {
            type_id: 249,
            a: SlotWireSpec::new("Ability__Glaive__A", [24.0, 22.0, 20.0, 18.0, 14.0])
                .motion(MotionKind::Dash, 8.0, 26.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0)])
                .hit(hit_kb(Some((CcKind::Stun, 1.1)), 7.0, None)),
            b: SlotWireSpec::new("Ability__Glaive__B", [10.0, 9.0, 8.0, 7.0, 6.0])
                .motion(MotionKind::Dash, 3.0, 20.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::EmpowerAttacks,
                    2.0,
                    NativeItemStat::CritChance,
                    0.35,
                )]),
            c: SlotWireSpec::new("Ability__Glaive__C", cd3(16.0, 16.0, 16.0))
                .zone(ZoneKind::GroundAoE, 5.4, 0.35, true)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::HealOverTime, 1.5)]),
            alt: None,
        },
        // 51. Grumpjaw (396)
        HeroWireProfile {
            type_id: 396,
            a: SlotWireSpec::new("Ability__Grumpjaw__A", [12.0, 11.0, 10.0, 9.0, 8.0])
                .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Grumpjaw__B", cd1(7.0))
                .motion(MotionKind::Dash, 5.0, 24.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::AttackSpeed,
                    4.0,
                    NativeItemStat::AttackSpeed,
                    0.6,
                )]),
            c: SlotWireSpec::new("Ability__Grumpjaw__C", cd3(70.0, 60.0, 50.0))
                .motion(MotionKind::Dash, 4.0, 22.0, 0.0)
                .hit(hit_kb(
                    Some((CcKind::Stun, 2.5)),
                    0.0,
                    Some(FlyoutText::Eaten),
                ))
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 5,
                    cd_on_recast: false,
                    motion: None,
                    zone: None,
                    projectile: Some(ProjectileWireSpec {
                        kind: DIR,
                        speed: 20.0,
                        range: 5.0,
                        radius: 1.5,
                    }),
                    hit: Some(hit_bounce(Some((CcKind::Slow, 1.0)), 4.5, 3.0, 0.7)),
                    buffs: &[],
                }),
            alt: None,
        },
        // 52. Joule (253)
        HeroWireProfile {
            type_id: 253,
            a: SlotWireSpec::new("Ability__Joule__A", [15.0, 14.0, 13.0, 12.0, 8.0])
                .motion(MotionKind::Dash, 10.0, 22.0, 3.0)
                .hit(hit_bounce(Some((CcKind::Stun, 1.3)), 0.0, 3.0, 0.7)),
            b: SlotWireSpec::new("Ability__Joule__B", [3.0, 2.8, 2.6, 2.4, 2.0])
                .proj(PIERCE, 35.0, 7.0, 1.1),
            c: SlotWireSpec::new("Ability__Joule__C", cd3(80.0, 70.0, 60.0))
                .proj(PIERCE, 40.0, 14.0, 1.8)
                .zone(ZoneKind::ChannelZone, 5.0, 1.5, true)
                .channel()
                .charges(),
            alt: None,
        },
        // 53. Kensei (412)
        HeroWireProfile {
            type_id: 412,
            a: SlotWireSpec::new("Ability__Kensei__A", [12.0, 11.0, 10.0, 9.0, 7.0])
                .motion(MotionKind::Dash, 3.5, 22.0, 0.0)
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Kensei__B", [14.0, 12.0, 10.0, 8.0, 6.0])
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5)]),
            c: SlotWireSpec::new("Ability__Kensei__C", cd3(70.0, 55.0, 40.0))
                .motion(MotionKind::Dash, 10.0, 28.0, 0.0)
                .hit(hit_bounce(Some((CcKind::Stun, 1.3)), 2.5, 3.0, 0.7)),
            alt: None,
        },
        // 54. Hero009 / Krul (254)
        HeroWireProfile {
            type_id: 254,
            a: SlotWireSpec::new("Ability__Krul__A", [10.0, 9.5, 9.0, 8.5, 7.0])
                .motion(MotionKind::Dash, 6.0, 22.0, 0.0)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::Barrier, 2.5)]),
            b: SlotWireSpec::new("Ability__Krul__B", [10.0, 10.0, 10.0, 10.0, 8.0])
                .proj(TRACKED, 28.0, 3.5, 0.8)
                .hit(hit_heal(None)),
            c: SlotWireSpec::new("Ability__Krul__C", cd3(80.0, 70.0, 60.0))
                .proj(BOOMERANG, 22.0, 12.0, 1.2)
                .hit(hit_cc(CcKind::Stun, 1.6, None)),
            alt: None,
        },
        // 55. Leo (913)
        HeroWireProfile {
            type_id: 913,
            a: SlotWireSpec::new("Ability__Leo__A", [8.0, 7.5, 7.0, 6.5, 5.0])
                .proj(PIERCE, 22.0, 3.8, 1.8)
                .zone(ZoneKind::GroundAoE, 3.8, 2.5, false),
            b: SlotWireSpec::new("Ability__Leo__B", [10.0, 9.5, 9.0, 8.5, 8.0])
                .motion(MotionKind::Dash, 8.0, 24.0, 0.0)
                .hit(hit_cc(CcKind::Taunt, 1.3, Some(FlyoutText::Taunted))),
            c: SlotWireSpec::new("Ability__Leo__C", cd3(80.0, 65.0, 50.0))
                .motion(MotionKind::Dash, 6.0, 24.0, 1.8)
                .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 4.0, 3.5, 0.8))
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 6.0,
                        speed: 24.0,
                        bounce_height: 1.5,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_kb(None, 3.5, None)),
                    buffs: &[],
                }),
            alt: None,
        },
        // 56. Ozo (274)
        HeroWireProfile {
            type_id: 274,
            a: SlotWireSpec::new("Ability__Ozo__A1", [8.0, 7.5, 7.0, 6.5, 5.0])
                .motion(MotionKind::Dash, 4.5, 22.0, 0.0)
                .hit(hit_heal(None))
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 1,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 4.5,
                        speed: 24.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_heal(None)),
                    buffs: &[],
                }),
            b: SlotWireSpec::new("Ability__Ozo__B", [10.0, 9.5, 9.0, 8.5, 7.0])
                .motion(MotionKind::Dash, 7.0, 22.0, 2.5)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.5)])
                .hit(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed)))
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 4,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 7.0,
                        speed: 24.0,
                        bounce_height: 2.8,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
                    buffs: &[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.5)],
                }),
            c: SlotWireSpec::new("Ability__Ozo__C", cd3(70.0, 50.0, 30.0))
                .motion(MotionKind::Dash, 10.0, 26.0, 0.0)
                .hit(hit_bounce(Some((CcKind::Stun, 1.2)), -4.5, 4.5, 0.8))
                .recast(RecastWireSpec {
                    window_seconds: 1.5,
                    override_selector: 9,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 10.0,
                        speed: 28.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_kb(Some((CcKind::Stun, 1.0)), -4.0, None)),
                    buffs: &[],
                }),
            alt: None,
        },
        // 57. Reim (266)
        HeroWireProfile {
            type_id: 266,
            a: SlotWireSpec::new("Ability__Reim__A", [4.0, 3.5, 3.0, 2.5, 2.0])
                .proj(POINT_PROJ, 20.0, 6.0, 2.0)
                .zone(ZoneKind::DelayedBlast, 2.0, 0.5, false),
            b: SlotWireSpec::new("Ability__Reim__B", [12.0, 11.5, 11.0, 10.5, 10.0])
                .zone(ZoneKind::GroundAoE, 4.5, 0.5, true)
                .hit(hit_cc(CcKind::Root, 1.2, Some(FlyoutText::Rooted))),
            c: SlotWireSpec::new("Ability__Reim__C", cd3(90.0, 75.0, 60.0))
                .proj(POINT_PROJ, 22.0, 14.0, 3.8)
                .zone(ZoneKind::DelayedBlast, 3.8, 1.0, false)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 3.0)])
                .hit(hit_cc(CcKind::Stun, 1.2, None)),
            alt: None,
        },
        // 58. Hero016 / Rona (260)
        HeroWireProfile {
            type_id: 260,
            a: SlotWireSpec::new("Ability__Rona__A", [12.0, 11.5, 11.0, 10.5, 10.0])
                .motion(MotionKind::Dash, 8.0, 22.0, 1.8)
                .zone(ZoneKind::GroundAoE, 3.5, 3.0, false)
                .buffs(&[buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 2.5)])
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            b: SlotWireSpec::new("Ability__Rona__B", [14.0, 14.0, 14.0, 14.0, 12.0])
                .motion(MotionKind::Dash, 5.0, 22.0, 0.0)
                .buffs(&[buff_stat(
                    BuffTarget::SelfCaster,
                    BuffKind::AttackSpeed,
                    3.0,
                    NativeItemStat::AttackSpeed,
                    0.4,
                )])
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 4,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::GroundAoE,
                        radius: 3.0,
                        seconds: 0.25,
                        self_anchored: true,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_cc(CcKind::MortalWound, 2.5, None)),
                    buffs: &[],
                }),
            c: SlotWireSpec::new("Ability__Rona__C", cd3(10.0, 10.0, 10.0))
                .zone(ZoneKind::ChannelZone, 3.2, 4.0, true)
                .buffs(&[
                    buff(BuffTarget::SelfCaster, BuffKind::FortifiedHealth, 4.0),
                    buff(BuffTarget::SelfCaster, BuffKind::DamageReduction, 4.0),
                ])
                .channel(),
            alt: None,
        },
        // 59. Sanfeng (446)
        HeroWireProfile {
            type_id: 446,
            a: SlotWireSpec::new("Ability__Sanfeng__A", cd1(10.0))
                .zone(ZoneKind::GroundAoE, 3.2, 1.2, true)
                .buffs(&[buff_fly(
                    BuffTarget::SelfCaster,
                    BuffKind::CleanseImmune,
                    1.2,
                    FlyoutText::Blocked,
                )]),
            b: SlotWireSpec::new("Ability__Sanfeng__B", cd1(10.0))
                .proj(PIERCE, 20.0, 9.0, 1.8)
                .hit(hit_cc(CcKind::Slow, 1.5, Some(FlyoutText::Slowed))),
            c: SlotWireSpec::new("Ability__Sanfeng__C", cd3(100.0, 80.0, 60.0))
                .zone(ZoneKind::GroundAoE, 6.5, 0.5, true)
                .hit(hit_kb(Some((CcKind::Stun, 1.6)), 3.0, None)),
            alt: None,
        },
        // 60. Shin (927)
        HeroWireProfile {
            type_id: 927,
            a: SlotWireSpec::new("Ability__Shin__A", [6.0, 5.5, 5.0, 4.5, 3.0])
                .proj(DIR, 24.0, 8.0, 1.0)
                .recast(RecastWireSpec {
                    window_seconds: 3.0,
                    override_selector: 3,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::GroundAoE,
                        radius: 3.0,
                        seconds: 0.5,
                        self_anchored: false,
                        ring_segments: 0,
                    }),
                    projectile: Some(ProjectileWireSpec {
                        kind: PIERCE,
                        speed: 24.0,
                        range: 8.0,
                        radius: 1.1,
                    }),
                    hit: Some(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
                    buffs: &[],
                }),
            b: SlotWireSpec::new("Ability__Shin__B", [8.0, 7.5, 7.0, 6.5, 6.0])
                .zone(ZoneKind::GroundAoE, 3.2, 2.5, false)
                .hit(hit_cc(CcKind::Root, 1.1, Some(FlyoutText::Rooted)))
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 4,
                    cd_on_recast: false,
                    motion: None,
                    zone: Some(ZoneWireSpec {
                        kind: ZoneKind::DelayedBlast,
                        radius: 3.2,
                        seconds: 0.05,
                        self_anchored: false,
                        ring_segments: 0,
                    }),
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Slow, 1.2, Some(FlyoutText::Slowed))),
                    buffs: &[],
                }),
            c: SlotWireSpec::new("Ability__Shin__C", cd3(60.0, 50.0, 40.0))
                .motion(MotionKind::Dash, 7.0, 24.0, 2.0)
                .zone(ZoneKind::GroundAoE, 4.0, 2.5, false)
                .hit(hit_cc(CcKind::Stun, 1.2, None))
                .recast(RecastWireSpec {
                    window_seconds: 2.5,
                    override_selector: 6,
                    cd_on_recast: false,
                    motion: Some(MotionWireSpec {
                        kind: MotionKind::Dash,
                        range: 5.0,
                        speed: 22.0,
                        bounce_height: 0.0,
                    }),
                    zone: None,
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Stun, 0.8, None)),
                    buffs: &[],
                }),
            alt: None,
        },
        // 61. Tony (397)
        HeroWireProfile {
            type_id: 397,
            a: SlotWireSpec::new("Ability__Tony__A", cd1(12.0))
                .buffs(&[
                    buff_stat(
                        BuffTarget::SelfCaster,
                        BuffKind::AttackSpeed,
                        4.0,
                        NativeItemStat::AttackSpeed,
                        0.4,
                    ),
                    buff(BuffTarget::SelfCaster, BuffKind::EmpowerAttacks, 4.0),
                ])
                .hit(hit_cc(CcKind::Stun, 0.8, None))
                .recast(RecastWireSpec {
                    window_seconds: 4.0,
                    override_selector: 1,
                    cd_on_recast: false,
                    motion: None,
                    zone: None,
                    projectile: None,
                    hit: Some(hit_cc(CcKind::Stun, 1.0, None)),
                    buffs: &[],
                }),
            b: SlotWireSpec::new("Ability__Tony__B", [20.0, 18.0, 16.0, 14.0, 12.0])
                .motion(MotionKind::Dash, 8.0, 24.0, 1.5)
                .zone(ZoneKind::GroundAoE, 3.5, 0.5, false)
                .hit(hit_cc(CcKind::Taunt, 1.5, Some(FlyoutText::Taunted))),
            c: SlotWireSpec::new("Ability__Tony__C", cd3(80.0, 70.0, 60.0))
                .motion(MotionKind::Dash, 9.0, 26.0, 0.0)
                .hit(hit_bounce(Some((CcKind::Stun, 1.2)), 5.0, 4.0, 0.8)),
            alt: None,
        },
    ];

pub(super) fn hero_wire_profile(type_id: u16) -> Option<&'static HeroWireProfile> {
    PROFILES.iter().find(|p| p.type_id == type_id)
}

#[cfg(test)]
pub(super) fn all_wire_profiles() -> &'static [HeroWireProfile] {
    &PROFILES
}

#[cfg(test)]
pub(super) fn playable_wire_profiles() -> impl Iterator<Item = &'static HeroWireProfile> {
    PROFILES
        .iter()
        .filter(|p| !NON_PLAYABLE_TYPE_IDS.contains(&p.type_id))
}
