//! Numbered S→C records in ARAL 04, starting at 1. Set up each sequence
//! from the reconstructed HP and shield balance, then replay the observed
//! damage operands. Only 041E inputs are applied. Each green number and the
//! next HP balance are checks, never inputs to the next hit.
use super::*;
use crate::items::wounds::Cause;

struct Sequence(World);

impl Sequence {
    fn new(max: u32, hp: u32) -> Self {
        let mut w = world(4, 5);
        w.entities.set_max_hp(ARDAN, f32::from_bits(max));
        w.entities.set_hp(ARDAN, f32::from_bits(hp));
        Self(w)
    }

    fn wound(&mut self, duration: u64) {
        self.0
            .apply_aral_wound(2, ARDAN, duration, Cause::Ability, &mut Vec::new());
    }

    fn hit(&mut self, source: u32, effect: ImpactEffect, damage: u32, gift: u32, hp: u32) {
        let w = &mut self.0;
        let mut events = vec![];
        w.hurt_with_effect(
            source,
            1,
            ARDAN,
            f32::from_bits(damage),
            (DamageSchool::Crystal, effect),
            &mut events,
        );
        let mut amounts = events.iter().filter_map(|e| match e {
            Event::HeroAbility(HeroAbilityEvent::JuliasGift {
                source: 1,
                attacker,
                amount,
            }) if *attacker == source => Some(amount.to_bits()),
            _ => None,
        });
        assert_eq!(amounts.next(), Some(gift), "{effect:?}");
        assert_eq!(amounts.next(), None);
        assert_eq!(w.entities.hp(ARDAN).to_bits(), hp, "{effect:?}");
        if hp == 0 {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::Heal { .. })))
            );
            let death = events
                .iter()
                .position(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id: 1, .. })))
                .unwrap();
            assert!(
                events[..death]
                    .iter()
                    .any(|e| matches!(e, Event::HeroAbility(HeroAbilityEvent::JuliasGift { .. })))
            );
        }
    }
}

#[test]
fn damage_rounds_before_recovery_and_a_lethal_hit_stays_lethal() {
    // #10865..66. Crediting the green number first loses one ULP.
    let mut sequence = Sequence::new(0x44d3_91ec, 0x4483_071a);
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x4255_760c,
        0x40a4_f359,
        0x447a_00ba,
    );
    // #75342..92. The last burn sees the expiring reduction. The next
    // two hits share a larger, unpenalized heal. 69.98 - 79.16 is fatal
    // even though the client still displays +25.02 on the second impact.
    let mut sequence = Sequence::new(0x454d_80a4, 0x4327_7bdb);
    sequence.wound(1);
    sequence.0.tick += 1;
    sequence.hit(
        RINGO,
        ImpactEffect::SpellfireBurn,
        0x4164_b904,
        0x40e5_ddc8,
        0x4320_5f39,
    );
    sequence.0.tick += 2;
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x42e6_d3da,
        0x41c8_2bb7,
        0x428b_f586,
    );
    sequence.hit(RINGO, ImpactEffect::Standard, 0x429e_53a5, 0x41c8_2bb7, 0);
}

#[test]
fn a_new_wound_waits_one_step_and_refresh_preserves_the_original_start() {
    // #51956..94. The last two components follow the 041C reduction.
    let mut sequence = Sequence::new(0x452f_ac29, 0x450f_3901);
    sequence.hit(
        2,
        ImpactEffect::Standard,
        0x42df_7f7a,
        0x4084_ea1d,
        0x4508_7f7a,
    );
    sequence.hit(
        2,
        ImpactEffect::Standard,
        0x4287_faa6,
        0x4084_ea1d,
        0x4504_821a,
    );
    sequence.wound(20);
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x42f9_43fc,
        0x4084_ea1d,
        0x44f9_f4de,
    );
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x4269_2399,
        0x4084_ea1d,
        0x44f3_30ab,
    );
    // #23312..13 distinguishes both multiplying by 0.67 and rounding
    // the penalty before adding it. Repeat with a synthetic refresh.
    for refresh in [false, true] {
        let mut sequence = Sequence::new(0x44e8_0666, 0x44ad_d79f);
        sequence.wound(10);
        sequence.0.tick += 1;
        if refresh {
            sequence.wound(20);
        }
        sequence.hit(
            2,
            ImpactEffect::Standard,
            0x40ef_188e,
            0x401f_ac09,
            0x44ad_385c,
        );
    }
}

#[test]
fn scheduled_area_or_burn_pulses_can_take_a_new_sample_in_the_same_step() {
    // #14865..75. Rona's landing, then a Hellfire Brew burn.
    let mut sequence = Sequence::new(0x44d3_91ec, 0x43f1_a125);
    sequence.hit(
        2,
        ImpactEffect::RonaIntoTheFray,
        0x424a_28d8,
        0x411a_ca62,
        0x43dd_325d,
    );
    sequence.hit(
        RINGO,
        ImpactEffect::RingoHellfireBurn,
        0x423b_9999,
        0x4120_0576,
        0x43ca_bf56,
    );
    // #37380..98. Two absorbed components heal before the ground ruptures.
    let mut sequence = Sequence::new(0x4508_77ae, 0x446f_8dee);
    guard(&mut sequence.0, ARDAN, 95.);
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x417f_31d4,
        0x411c_d566,
        0x4472_0144,
    );
    sequence.hit(
        RINGO,
        ImpactEffect::Standard,
        0x4266_6bef,
        0x411c_d566,
        0x4474_749a,
    );
    sequence.hit(
        2,
        ImpactEffect::RonaRupturedGround,
        0x4299_ff2c,
        0x411a_5302,
        0x4468_fa7a,
    );
    // #64909..21. Same caster and same damage word, distinct pool stages.
    let mut sequence = Sequence::new(0x454d_80a4, 0x4531_6d94);
    let fish = |snap| ImpactEffect::LorelaiFishFood { snap, reveal: None };
    sequence.hit(2, fish(true), 0x41f9_fe67, 0x4065_fc6b, 0x452f_b316);
    sequence.hit(2, fish(false), 0x40fd_53b7, 0x4074_2551, 0x452f_7175);
    // #84819..31. A lane hit followed by a whirlwind payment and damage.
    let mut sequence = Sequence::new(0x4586_0052, 0x4573_1e2f);
    sequence.hit(
        11523,
        ImpactEffect::Standard,
        0x41bb_cce0,
        0x404b_dac9,
        0x4571_d98c,
    );
    sequence.hit(
        2,
        ImpactEffect::RonaRedMist,
        0x42fe_cc43,
        0x4056_3e36,
        0x456a_18ba,
    );
    // #71821..43. The two components of one whirlwind share HP.
    let mut sequence = Sequence::new(0x454d_80a4, 0x448d_0d8c);
    sequence.hit(
        2,
        ImpactEffect::RonaRedMist,
        0x41cf_cf38,
        0x418a_3729,
        0x448b_f72c,
    );
    sequence.hit(
        2,
        ImpactEffect::RonaRedMist,
        0x431d_7e52,
        0x418a_3729,
        0x4474_e07d,
    );
}
