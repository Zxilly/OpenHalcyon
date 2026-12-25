//! Native ability metadata from the shipped abilities.json.
//! Curves repeat the last available rank. Startup can describe a later
//! animation phase, so the kit still decides when the cast takes effect.
use crate::AbilityParameter;
use crate::combat_content::{Ability, AbilityVariable};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeAbilityMeta {
    pub ability_id: &'static str,
    pub cooldown_key: u32,
    pub max_rank: u8,
    pub cooldown_var: Option<&'static str>,
    pub cooldowns: Option<[f32; 5]>,
    pub energy_cost_var: Option<&'static str>,
    pub energy_costs: Option<[f32; 5]>,
    pub range_var: Option<&'static str>,
    pub range: Option<[f32; 5]>,
    pub startup_var: Option<&'static str>,
    pub startup: Option<[f32; 5]>,
}

const fn cmp_str(a: &str, b: &str) -> i8 {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let min_len = if a.len() < b.len() { a.len() } else { b.len() };
    let mut i = 0;
    while i < min_len {
        if a[i] < b[i] {
            return -1;
        }
        if a[i] > b[i] {
            return 1;
        }
        i += 1;
    }
    if a.len() < b.len() {
        -1
    } else if a.len() > b.len() {
        1
    } else {
        0
    }
}

#[must_use]
pub const fn native_ability(ability_id: &str) -> Option<&'static NativeAbilityMeta> {
    let mut lo = 0;
    let mut hi = NATIVE_ABILITIES.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let cmp = cmp_str(NATIVE_ABILITIES[mid].ability_id, ability_id);
        if cmp < 0 {
            lo = mid + 1;
        } else if cmp > 0 {
            hi = mid;
        } else {
            return Some(&NATIVE_ABILITIES[mid]);
        }
    }
    None
}

#[must_use]
pub const fn native_ability_by_key(cooldown_key: u32) -> Option<&'static NativeAbilityMeta> {
    let mut i = 0;
    while i < NATIVE_ABILITIES.len() {
        if NATIVE_ABILITIES[i].cooldown_key == cooldown_key {
            return Some(&NATIVE_ABILITIES[i]);
        }
        i += 1;
    }
    None
}

#[must_use]
pub const fn native_cooldowns(ability_id: &str) -> Option<[f32; 5]> {
    match native_ability(ability_id) {
        Some(meta) => meta.cooldowns,
        None => None,
    }
}

#[must_use]
pub const fn native_energy_costs(ability_id: &str) -> Option<[f32; 5]> {
    match native_ability(ability_id) {
        Some(meta) => meta.energy_costs,
        None => None,
    }
}

#[must_use]
pub const fn native_range(ability_id: &str) -> Option<[f32; 5]> {
    match native_ability(ability_id) {
        Some(meta) => meta.range,
        None => None,
    }
}

#[must_use]
pub const fn native_startup(ability_id: &str) -> Option<[f32; 5]> {
    match native_ability(ability_id) {
        Some(meta) => meta.startup,
        None => None,
    }
}

pub(crate) fn curve(ability: &Ability, var: &AbilityVariable) -> Option<[f32; 5]> {
    let ranks = var
        .ranks
        .as_deref()
        .filter(|r| !r.is_empty())
        .unwrap_or(std::slice::from_ref(&var.base));
    let len = ranks.len().min(ability.max_rank_guess.clamp(1, 5) as usize);
    ranks[..len]
        .iter()
        .all(|x| x.is_finite())
        .then(|| std::array::from_fn(|i| ranks[i.min(len - 1)]))
}

pub(crate) fn stat(ability: &Ability, param: AbilityParameter) -> Option<&AbilityVariable> {
    const COOLDOWN: u32 = 44;
    const ENERGY_COST: u32 = 54;
    const RANGE: u32 = 56;
    let label = match param {
        AbilityParameter::Cooldown => COOLDOWN,
        AbilityParameter::EnergyCost => ENERGY_COST,
        AbilityParameter::Range => RANGE,
        _ => return None,
    };
    // On charge-based abilities Cooldown2 has label 44, but the slot
    // cooldown is the longer refill time named Cooldown.
    ability
        .variables
        .iter()
        .filter_map(|v| {
            let named = v.name.eq_ignore_ascii_case(param.as_str())
                || (label == ENERGY_COST && v.name.eq_ignore_ascii_case("Energy_Cost"));
            if !named && v.stat_label_id != label {
                return None;
            }
            if label == ENERGY_COST && !curve(ability, v)?.iter().any(|&x| x > 0.) {
                return None;
            }
            Some(((named, v.stat_label.is_some()), v))
        })
        .max_by_key(|&(priority, _)| priority)
        .map(|(_, v)| v)
}

pub(crate) fn startup_var(ability: &Ability) -> Option<&AbilityVariable> {
    ability.variables.iter().find(|v| {
        let name = v.name.to_ascii_lowercase().replace([' ', '_'], "");
        if name.contains("slow")
            || name.contains("amount")
            || !(name.contains("startup") || name.contains("castdelay"))
        {
            return false;
        }
        curve(ability, v).is_some_and(|r| r.iter().any(|&x| x > 0.))
    })
}

pub(crate) fn startup(ability: &Ability) -> Option<[f32; 5]> {
    startup_var(ability).and_then(|v| curve(ability, v))
}

// Regenerate with python scripts/audit_protocol_tables.py --write-ability-table
#[expect(clippy::large_const_arrays, reason = "public compile-time table, borrowed by the lookup functions")]
#[rustfmt::skip]
pub const NATIVE_ABILITIES: [NativeAbilityMeta; 277] = [
    NativeAbilityMeta { ability_id: "Ability__Adagio__A", cooldown_key: 0xdd767e13, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 135.0, 150.0, 165.0, 180.0]), range_var: Some("Range"), range: Some([7.5, 7.5, 7.5, 7.5, 7.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Adagio__B", cooldown_key: 0xde767fa6, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([9.0, 9.0, 9.0, 9.0, 9.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([105.0, 130.0, 155.0, 180.0, 205.0]), range_var: Some("Range"), range: Some([7.5, 7.5, 7.5, 7.5, 7.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Adagio__C", cooldown_key: 0xdf768139, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([100.0, 80.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([140.0, 190.0, 240.0, 240.0, 240.0]), range_var: Some("EffectRadius"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Alpha__A", cooldown_key: 0xb5dc2aea, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 6.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 12.0]), startup_var: Some("Startup Animation Delay"), startup: Some([0.1, 0.1, 0.1, 0.1, 0.1]) },
    NativeAbilityMeta { ability_id: "Ability__Alpha__B", cooldown_key: 0xb4dc2957, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([5.0, 4.5, 4.0, 3.5, 3.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Alpha__C", cooldown_key: 0xb3dc27c4, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([85.0, 75.0, 65.0, 65.0, 65.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: Some("Explosion Startup"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Alpha__Dash", cooldown_key: 0x0a1b3083, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([160.0, 160.0, 160.0, 160.0, 160.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Alpha__SelfDestruct", cooldown_key: 0x49d725bb, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__AlwaysDisabled", cooldown_key: 0x6e02d3f6, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Amael__A", cooldown_key: 0x60482b06, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 8.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Amael__A_Cancel", cooldown_key: 0xe7fc3f5d, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 8.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Amael__B", cooldown_key: 0x5f482973, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 6.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([50.0, 60.0, 70.0, 80.0, 90.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Amael__C", cooldown_key: 0x5e4827e0, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 65.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([80.0, 95.0, 110.0, 110.0, 110.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Anka__A", cooldown_key: 0x232a20b9, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 12.0, 12.0, 12.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 12.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Anka__A2", cooldown_key: 0xe6513ad1, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Anka__B", cooldown_key: 0x202a1c00, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.0, 6.0, 5.0, 4.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 40.0, 50.0, 60.0, 70.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Anka__C", cooldown_key: 0x212a1d93, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([100.0, 80.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([70.0, 80.0, 90.0, 90.0, 90.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ardan__A", cooldown_key: 0xd575f970, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([17.0, 16.0, 15.0, 14.0, 12.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ardan__B", cooldown_key: 0xd875fe29, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 19.0, 18.0, 17.0, 16.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ardan__C", cooldown_key: 0xd775fc96, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([120.0, 105.0, 90.0, 90.0, 90.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Baptiste__A", cooldown_key: 0x7511f55e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([4.0, 3.8, 3.6, 3.4, 3.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Baptiste__B", cooldown_key: 0x7411f3cb, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([17.0, 16.0, 15.0, 14.0, 13.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Baptiste__C", cooldown_key: 0x7311f238, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 65.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 80.0, 100.0, 100.0, 100.0]), range_var: Some("Range"), range: Some([22.0, 22.0, 22.0, 22.0, 22.0]), startup_var: Some("CAST_DELAY"), startup: Some([0.7, 0.7, 0.7, 0.7, 0.7]) },
    NativeAbilityMeta { ability_id: "Ability__Baptiste__EmpoweredAltAttack", cooldown_key: 0xdfdfcb06, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Baron__A", cooldown_key: 0x865ec0c2, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([5.0, 4.5, 4.0, 3.5, 2.5]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([20.0, 30.0, 40.0, 50.0, 60.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("Startup Delay"), startup: Some([0.2, 0.2, 0.2, 0.2, 0.2]) },
    NativeAbilityMeta { ability_id: "Ability__Baron__B", cooldown_key: 0x855ebf2f, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 19.0, 18.0, 17.0, 14.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([130.0, 140.0, 150.0, 160.0, 170.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: Some("MinDist Startup Delay"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Baron__C", cooldown_key: 0x845ebd9c, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: Some("Range"), range: Some([200.0, 200.0, 200.0, 200.0, 200.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Baron__QuickAttack", cooldown_key: 0x5dc99ae6, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Blackfeather__A", cooldown_key: 0xc23a943a, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([9.0, 8.5, 8.0, 7.5, 7.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Blackfeather__B", cooldown_key: 0xc13a92a7, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 3.5]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 9.0]), startup_var: Some("StartupDelay"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Blackfeather__C", cooldown_key: 0xc03a9114, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([40.0, 30.0, 20.0, 20.0, 20.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Caine__A", cooldown_key: 0x332de7e0, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 10.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 9.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Caine__B", cooldown_key: 0x362dec99, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([18.0, 17.0, 16.0, 15.0, 12.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([3.9, 3.9, 3.9, 3.9, 3.9]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Caine__C", cooldown_key: 0x352deb06, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([20.0, 18.0, 16.0, 16.0, 16.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Caine__NoAmmo", cooldown_key: 0xba121030, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([6.4, 6.4, 6.4, 6.4, 6.4]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Catherine__A", cooldown_key: 0x72c2bc67, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([16.0, 15.0, 14.0, 13.0, 12.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 40.0, 50.0, 60.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Catherine__A_DefaultAttack", cooldown_key: 0xc101835d, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Catherine__B", cooldown_key: 0x73c2bdfa, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([13.0, 12.5, 12.0, 11.5, 11.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Catherine__B_ReflectDamage", cooldown_key: 0x1557095d, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Catherine__C", cooldown_key: 0x74c2bf8d, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 80.0, 70.0, 70.0, 70.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 140.0, 160.0, 160.0, 160.0]), range_var: Some("Range"), range: Some([11.0, 11.0, 11.0, 11.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Celeste__A", cooldown_key: 0x5bfabeaf, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([2.8, 2.6, 2.4, 2.2, 1.8]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Celeste__B", cooldown_key: 0x5cfac042, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 9.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 0.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Celeste__C", cooldown_key: 0x5dfac1d5, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 65.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([150.0, 175.0, 200.0, 200.0, 200.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Churnwalker__A", cooldown_key: 0xe65fcfc6, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([5.0, 4.5, 4.0, 3.5, 3.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([20.0, 20.0, 20.0, 20.0, 20.0]), range_var: Some("Range"), range: Some([8.5, 8.5, 8.5, 8.5, 9.5]), startup_var: Some("Startup Delay"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Churnwalker__B", cooldown_key: 0xe55fce33, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 8.0, 8.0, 8.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([75.0, 75.0, 75.0, 75.0, 75.0]), range_var: None, range: None, startup_var: Some("Startup Delay"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Churnwalker__C", cooldown_key: 0xe45fcca0, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([75.0, 75.0, 75.0, 75.0, 75.0]), range_var: None, range: None, startup_var: Some("StartupDelay"), startup: Some([0.7, 0.7, 0.7, 0.7, 0.7]) },
    NativeAbilityMeta { ability_id: "Ability__Churnwalker__SpideypersonTalentDash", cooldown_key: 0x1522617c, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__DoNothing", cooldown_key: 0x1ae17ba3, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Flicker__A", cooldown_key: 0x2c5dd12e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 4.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 40.0, 50.0, 60.0, 70.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("PreCastDelay"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Flicker__B", cooldown_key: 0x2b5dcf9b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 7.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("Range"), range: Some([4.0, 4.0, 4.0, 4.0, 4.0]), startup_var: Some("PreCastDelay"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Flicker__C", cooldown_key: 0x2a5dce08, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([100.0, 80.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: None, range: None, startup_var: Some("PRE_CAST_DELAY"), startup: Some([1.0, 1.0, 1.0, 1.0, 1.0]) },
    NativeAbilityMeta { ability_id: "Ability__Fortress__A", cooldown_key: 0xd800987e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([7.0, 7.0, 7.0, 7.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Fortress__B", cooldown_key: 0xd70096eb, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 55.0, 60.0, 65.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Fortress__C", cooldown_key: 0xd6009558, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([120.0, 110.0, 100.0, 100.0, 100.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 140.0, 160.0, 160.0, 160.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Glaive__A", cooldown_key: 0x1dcee1b0, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([24.0, 22.0, 20.0, 18.0, 14.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([110.0, 120.0, 130.0, 140.0, 150.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Glaive__A_KnockbackDefAttack", cooldown_key: 0x53b8b0cf, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Glaive__A_Talent_AfterburnAnyDistance", cooldown_key: 0x5ceafff0, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([22.0, 20.0, 18.0, 16.0, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([110.0, 120.0, 130.0, 140.0, 150.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Glaive__B", cooldown_key: 0x20cee669, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.0, 8.0, 7.0, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([20.0, 25.0, 30.0, 35.0, 40.0]), range_var: Some("Range"), range: Some([3.0, 3.0, 3.0, 3.0, 3.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Glaive__C", cooldown_key: 0x1fcee4d6, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([16.0, 16.0, 16.0, 16.0, 16.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([20.0, 25.0, 30.0, 30.0, 30.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grace__A", cooldown_key: 0x2985e68e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 12.0, 12.0, 12.0, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 60.0, 60.0, 60.0, 60.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grace__B", cooldown_key: 0x2885e4fb, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([80.0, 90.0, 100.0, 110.0, 120.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grace__C", cooldown_key: 0x2785e368, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__A", cooldown_key: 0x0e5f6713, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 60.0, 70.0, 80.0, 90.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("Startup Duration"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__B", cooldown_key: 0x0f5f68a6, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([7.0, 7.0, 7.0, 7.0, 7.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 40.0, 50.0, 60.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__B_FrenzyAttack", cooldown_key: 0xce71ffdd, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__C", cooldown_key: 0x105f6a39, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 60.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 60.0, 70.0, 70.0, 70.0]), range_var: Some("Range"), range: Some([4.0, 4.0, 4.0, 4.0, 4.0]), startup_var: Some("Startup Delay"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__C_SpitOut", cooldown_key: 0x2b5b9210, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Grumpjaw__Eat", cooldown_key: 0x65afdeaa, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Gwen__A", cooldown_key: 0x35421f5b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([7.0, 6.5, 6.0, 5.5, 4.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 55.0, 60.0, 65.0, 70.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: Some("Startup Delay"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Gwen__B", cooldown_key: 0x364220ee, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([19.0, 17.0, 15.0, 13.0, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Gwen__C", cooldown_key: 0x37422281, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 85.0, 70.0, 70.0, 70.0]), range_var: Some("Range"), range: Some([14.0, 14.0, 14.0, 14.0, 14.0]), startup_var: Some("Startup Delay"), startup: Some([0.6, 0.6, 0.6, 0.6, 0.6]) },
    NativeAbilityMeta { ability_id: "Ability__Gwen__PerkAttack", cooldown_key: 0x448a44e8, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero057__A", cooldown_key: 0xbb35a2ba, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 8.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([30.0, 30.0, 30.0, 30.0, 30.0]), range_var: Some("RANGE"), range: Some([9.5, 9.5, 9.5, 9.5, 9.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero057__AltAttack", cooldown_key: 0x06e28ace, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero057__B", cooldown_key: 0xba35a127, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([20.0, 18.0, 16.0, 14.0, 12.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([30.0, 30.0, 30.0, 30.0, 30.0]), range_var: Some("RANGE"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero057__B_LeapOff", cooldown_key: 0x243333e7, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero057__C", cooldown_key: 0xb9359f94, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([60.0, 59.85, 59.7, 59.7, 59.7]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([1.0, 1.0, 1.0, 1.0, 1.0]), range_var: None, range: None, startup_var: Some("START_UP_DELAY"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Hero062__A", cooldown_key: 0x7b906036, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero062__AltAttack", cooldown_key: 0x87a6e38a, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero062__B", cooldown_key: 0x7a905ea3, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero062__C", cooldown_key: 0x79905d10, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero999__A", cooldown_key: 0x8da44489, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero999__AltAttack", cooldown_key: 0xe46815c9, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero999__B", cooldown_key: 0x8aa43fd0, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Hero999__C", cooldown_key: 0x8ba44163, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__A", cooldown_key: 0x5fb5ebfd, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([13.0, 12.0, 11.0, 10.0, 8.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__A_Blink", cooldown_key: 0x81133edc, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__A_Dash", cooldown_key: 0x80748c1e, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__B", cooldown_key: 0x5cb5e744, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.5, 8.0, 7.5, 7.0, 5.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__C", cooldown_key: 0x5db5e8d7, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([110.0, 90.0, 70.0, 70.0, 70.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: Some("Leap Startup Duration"), startup: Some([0.2, 0.2, 0.2, 0.2, 0.2]) },
    NativeAbilityMeta { ability_id: "Ability__Idris__C_LeapOff", cooldown_key: 0x892412d7, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Idris__RangedAttackEmpowered", cooldown_key: 0xaa7c6e99, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Inara__A", cooldown_key: 0xcc77f07b, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 4.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 0.0]), range_var: Some("RANGE"), range: Some([5.0, 5.0, 5.0, 5.0, 5.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Inara__B", cooldown_key: 0xcd77f20e, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 8.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 60.0, 60.0, 60.0, 60.0]), range_var: Some("RANGE"), range: Some([5.0, 5.0, 5.0, 5.0, 5.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Inara__C", cooldown_key: 0xce77f3a1, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: Some("RANGE"), range: Some([14.0, 14.0, 14.0, 14.0, 14.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Inara__C2", cooldown_key: 0x99d47069, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Inara__JungleAttack", cooldown_key: 0x06467fe9, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ishtar__A", cooldown_key: 0xbacfdf2d, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([15.0, 14.0, 13.0, 12.0, 9.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([20.0, 25.0, 30.0, 35.0, 40.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ishtar__B", cooldown_key: 0xb7cfda74, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 9.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ishtar__C", cooldown_key: 0xb8cfdc07, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([85.0, 75.0, 65.0, 65.0, 65.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Joule__A", cooldown_key: 0x0e7626a1, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([15.0, 14.0, 13.0, 12.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 115.0, 130.0, 145.0, 160.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Joule__B", cooldown_key: 0x0b7621e8, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([3.0, 2.8, 2.6, 2.4, 2.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([50.0, 55.0, 60.0, 65.0, 35.0]), range_var: Some("RANGE"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Joule__C", cooldown_key: 0x0c76237b, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Karas__A", cooldown_key: 0x6caed088, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: Some("Range"), range: Some([7.0, 7.5, 8.0, 8.5, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Karas__A_Cancel", cooldown_key: 0xe35746ab, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([100.0, 100.0, 100.0, 100.0, 100.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Karas__B", cooldown_key: 0x6faed541, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([13.0, 12.0, 11.0, 10.0, 9.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Karas__C", cooldown_key: 0x6eaed3ae, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 60.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 140.0, 160.0, 160.0, 160.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kensei__A", cooldown_key: 0x73495d6f, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 7.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([25.0, 25.0, 25.0, 25.0, 25.0]), range_var: Some("RANGE"), range: Some([3.1, 3.1, 3.1, 3.1, 3.1]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kensei__B", cooldown_key: 0x74495f02, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([14.0, 12.0, 10.0, 8.0, 6.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([3.5, 3.5, 3.5, 3.5, 3.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kensei__C", cooldown_key: 0x75496095, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([70.0, 55.0, 40.0, 40.0, 40.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 120.0, 140.0, 140.0, 140.0]), range_var: Some("RANGE"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kestrel__A", cooldown_key: 0x648cc878, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([-1.0, -1.0, -1.0, -1.0, -1.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: None, range: None, startup_var: Some("FireStartupDelay"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Kestrel__B", cooldown_key: 0x678ccd31, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 110.0, 120.0, 130.0, 140.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kestrel__C", cooldown_key: 0x668ccb9e, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([50.0, 40.0, 30.0, 30.0, 30.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([140.0, 155.0, 170.0, 170.0, 170.0]), range_var: None, range: None, startup_var: Some("StartupDuration"), startup: Some([0.7, 0.7, 0.7, 0.7, 0.7]) },
    NativeAbilityMeta { ability_id: "Ability__Kinetic__A", cooldown_key: 0x20c55737, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([3.0, 2.8, 2.6, 2.4, 2.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([15.0, 20.0, 25.0, 30.0, 35.0]), range_var: Some("RANGE"), range: Some([11.0, 11.0, 11.0, 11.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kinetic__B", cooldown_key: 0x21c558ca, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([20.0, 18.0, 16.0, 14.0, 12.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([50.0, 55.0, 60.0, 65.0, 70.0]), range_var: Some("RANGE"), range: Some([4.5, 4.5, 4.5, 4.5, 4.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Kinetic__C", cooldown_key: 0x22c55a5d, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: Some("RANGE"), range: Some([20.0, 20.0, 20.0, 20.0, 20.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Koshka__A", cooldown_key: 0x68862e1f, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 6.0, 6.0, 6.0, 5.5]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Koshka__B", cooldown_key: 0x69862fb2, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 6.0, 6.0, 6.0, 5.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 40.0, 50.0, 60.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Koshka__C", cooldown_key: 0x6a863145, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 65.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 150.0, 180.0, 180.0, 180.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Koshka__Fakeout", cooldown_key: 0x36c7a4f7, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 20.0, 20.0, 20.0, 20.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Koshka__TwirlEmpoweredAttack", cooldown_key: 0xd3698b9c, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Krul__A", cooldown_key: 0xec35bb90, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 7.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([45.0, 50.0, 55.0, 60.0, 65.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Krul__B", cooldown_key: 0xef35c049, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([45.0, 50.0, 55.0, 60.0, 65.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Krul__C", cooldown_key: 0xee35beb6, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([55.0, 70.0, 85.0, 85.0, 85.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__LanceBall_Lance__A", cooldown_key: 0xcd979010, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([6.0, 6.0, 6.0, 6.0, 6.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([4.5, 4.5, 4.5, 4.5, 4.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__LanceBall_Lance__B", cooldown_key: 0xd09794c9, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 10.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([4.5, 4.5, 4.5, 4.5, 4.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__LanceBall_Lance__C", cooldown_key: 0xcf979336, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([4.0, 4.0, 4.0, 4.0, 4.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([5.0, 5.0, 5.0, 5.0, 5.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__LanceBall_Lance__ThrowBall", cooldown_key: 0xda2aad0e, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Lance__A", cooldown_key: 0x1bae277b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([11.0, 10.0, 9.0, 8.0, 6.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Lance__B", cooldown_key: 0x1cae290e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([9.0, 8.5, 8.0, 7.5, 7.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: Some("StartupTime"), startup: Some([0.2, 0.2, 0.2, 0.2, 0.2]) },
    NativeAbilityMeta { ability_id: "Ability__Lance__C", cooldown_key: 0x1dae2aa1, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([5.0, 4.0, 3.0, 3.0, 3.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: Some("Empowered Attack Startup Duration"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Lance__EmpoweredAttack", cooldown_key: 0x1e7bd5ea, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Leo__A", cooldown_key: 0x588d47da, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 5.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: None, range: None, startup_var: Some("CAST_DELAY"), startup: Some([0.6, 0.6, 0.6, 0.6, 0.6]) },
    NativeAbilityMeta { ability_id: "Ability__Leo__AltAttack", cooldown_key: 0x0bc1e72e, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Leo__B", cooldown_key: 0x578d4647, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("CAST_DELAY"), startup: Some([0.6, 0.6, 0.6, 0.6, 0.6]) },
    NativeAbilityMeta { ability_id: "Ability__Leo__C", cooldown_key: 0x568d44b4, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([80.0, 65.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: Some("RANGE"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Leo__C_Cyclone", cooldown_key: 0x9ba58ffa, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Lorelai__A", cooldown_key: 0x70760f00, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 10.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 9.5]), startup_var: Some("STARTUP_DELAY"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Lorelai__B", cooldown_key: 0x737613b9, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.0, 8.0, 7.0, 5.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([50.0, 60.0, 70.0, 80.0, 40.0]), range_var: None, range: None, startup_var: Some("STARTUP_DELAY"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Lorelai__C", cooldown_key: 0x72761226, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Lyra__A", cooldown_key: 0x589c2e36, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([80.0, 100.0, 120.0, 140.0, 160.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 12.0]), startup_var: Some("Startup"), startup: Some([0.2, 0.2, 0.2, 0.2, 0.2]) },
    NativeAbilityMeta { ability_id: "Ability__Lyra__A_Detonate", cooldown_key: 0x88fc307f, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Lyra__B", cooldown_key: 0x579c2ca3, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([18.0, 17.0, 16.0, 15.0, 12.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: None, range: None, startup_var: Some("Startup"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Lyra__C", cooldown_key: 0x569c2b10, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 80.0, 70.0, 70.0, 70.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([150.0, 175.0, 200.0, 200.0, 200.0]), range_var: Some("Range"), range: Some([10.0, 20.0, 30.0, 30.0, 30.0]), startup_var: Some("Startup Delay"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Magnus__A", cooldown_key: 0x8ac40c19, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([6.0, 6.0, 6.0, 6.0, 4.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([10.0, 10.0, 10.0, 10.0, 12.0]), startup_var: Some("CAST_DELAY"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Magnus__B", cooldown_key: 0x87c40760, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([14.0, 13.0, 12.0, 11.0, 10.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("RANGE"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: Some("CAST_DELAY"), startup: Some([0.3, 0.3, 0.3, 0.3, 0.3]) },
    NativeAbilityMeta { ability_id: "Ability__Magnus__C", cooldown_key: 0x88c408f3, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: Some("RANGE"), range: Some([22.0, 22.0, 22.0, 22.0, 22.0]), startup_var: Some("CAST_DELAY"), startup: Some([1.0, 1.0, 1.0, 1.0, 1.0]) },
    NativeAbilityMeta { ability_id: "Ability__Malene__A1", cooldown_key: 0xb66b221b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([16.0, 15.0, 14.0, 13.0, 12.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 35.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Malene__A2", cooldown_key: 0xb76b23ae, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 35.0]), range_var: Some("RANGE"), range: Some([8.5, 8.5, 8.5, 8.5, 8.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Malene__B1", cooldown_key: 0x26728e30, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 12.0, 12.0, 12.0, 12.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Malene__B2", cooldown_key: 0x297292e9, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 19.0, 18.0, 17.0, 14.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([80.0, 90.0, 100.0, 110.0, 120.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Malene__C1", cooldown_key: 0x42707bad, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.0, 4.0, 3.0, 2.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Malene__C2", cooldown_key: 0x3f7076f4, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.0, 4.0, 3.0, 2.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Miho__A", cooldown_key: 0x6e3e86d5, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([18.0, 17.5, 17.0, 16.5, 16.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Miho__B", cooldown_key: 0x6b3e821c, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.0, 10.0, 9.0, 5.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Miho__B_CancelStance", cooldown_key: 0x695662c3, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Miho__B_Slash", cooldown_key: 0xab2dbbae, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Miho__C", cooldown_key: 0x6c3e83af, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 80.0, 70.0, 70.0, 70.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([25.0, 25.0, 25.0, 25.0, 25.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__A1", cooldown_key: 0x9642af03, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 5.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 55.0, 60.0, 65.0, 75.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__A2", cooldown_key: 0x9742b096, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__A3", cooldown_key: 0x9842b229, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__B", cooldown_key: 0xf8b0c799, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 7.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__B_EndingAttack", cooldown_key: 0x30925501, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__B_FinalBounce", cooldown_key: 0x194040ee, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__B_IntermediateBounce", cooldown_key: 0x556412df, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__B_QueueBounce", cooldown_key: 0xdf0e28ad, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__C", cooldown_key: 0xf7b0c606, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 50.0, 30.0, 30.0, 30.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 120.0, 120.0, 120.0, 120.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ozo__C_Finisher", cooldown_key: 0x9b26b893, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Petal__A", cooldown_key: 0xbc69ead2, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([2.0, 2.0, 2.0, 2.0, 2.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 40.0, 40.0, 40.0, 40.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Petal__B", cooldown_key: 0xbb69e93f, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([15.0, 14.5, 14.0, 13.5, 12.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([80.0, 85.0, 90.0, 95.0, 100.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Petal__C", cooldown_key: 0xba69e7ac, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([30.0, 25.0, 20.0, 20.0, 20.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 40.0, 40.0, 40.0, 40.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Phinn__A", cooldown_key: 0x4d70217f, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.0, 8.0, 7.0, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: None, range: None, startup_var: Some("StartupDelay"), startup: Some([0.8, 0.8, 0.8, 0.8, 0.8]) },
    NativeAbilityMeta { ability_id: "Ability__Phinn__B", cooldown_key: 0x4e702312, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("StartupDelay"), startup: Some([0.8, 0.8, 0.8, 0.8, 0.8]) },
    NativeAbilityMeta { ability_id: "Ability__Phinn__C", cooldown_key: 0x4f7024a5, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 60.0, 60.0, 60.0, 60.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Reim__A", cooldown_key: 0x59e6b9c5, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([4.0, 3.5, 3.0, 2.5, 2.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Reim__B", cooldown_key: 0x56e6b50c, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: Some("Range"), range: Some([4.5, 4.5, 4.5, 4.5, 4.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Reim__C", cooldown_key: 0x57e6b69f, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Reza__A", cooldown_key: 0xac1bd834, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([5.0, 4.5, 4.0, 3.5, 3.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([7.5, 7.5, 7.5, 7.5, 9.5]), startup_var: Some("STARTUP_DELAY"), startup: Some([0.2, 0.2, 0.2, 0.2, 0.2]) },
    NativeAbilityMeta { ability_id: "Ability__Reza__B", cooldown_key: 0xaf1bdced, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([15.0, 14.0, 13.0, 12.0, 10.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 75.0, 90.0, 105.0, 120.0]), range_var: None, range: None, startup_var: Some("DASH_STARTUP_DELAY"), startup: Some([0.1, 0.1, 0.1, 0.1, 0.1]) },
    NativeAbilityMeta { ability_id: "Ability__Reza__C", cooldown_key: 0xae1bdb5a, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([90.0, 70.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([150.0, 175.0, 200.0, 200.0, 200.0]), range_var: Some("RADIUS"), range: Some([5.0, 5.0, 5.0, 5.0, 5.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Reza__C_NetherformAttack", cooldown_key: 0x61bdc0bb, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ringo__A", cooldown_key: 0xc8d51d33, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([9.0, 8.5, 8.0, 7.5, 7.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ringo__B", cooldown_key: 0xc9d51ec6, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 8.0, 8.0, 8.0, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ringo__C", cooldown_key: 0xcad52059, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 80.0, 70.0, 70.0, 70.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 115.0, 130.0, 130.0, 130.0]), range_var: Some("Range"), range: Some([13.0, 13.0, 13.0, 13.0, 13.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ringo__CritAttack_DoubleDown", cooldown_key: 0xcbc86c9c, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__A", cooldown_key: 0xf5ad3202, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 10.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__B", cooldown_key: 0xf4ad306f, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([14.0, 14.0, 14.0, 14.0, 12.0]), energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([5.0, 5.0, 5.0, 5.0, 5.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__BAttackOverride", cooldown_key: 0x97d2ac77, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__B_FollowUp", cooldown_key: 0xac755e28, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__C", cooldown_key: 0xf3ad2edc, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 10.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Rona__CancelWhirlwind", cooldown_key: 0xa59da1ad, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__SAW__A", cooldown_key: 0xc5bc842d, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([13.0, 12.0, 11.0, 10.0, 9.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__SAW__B", cooldown_key: 0xc2bc7f74, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([15.0, 15.0, 15.0, 15.0, 13.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__SAW__B_Cancel", cooldown_key: 0x6f135def, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__SAW__C", cooldown_key: 0xc3bc8107, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([25.0, 20.0, 15.0, 15.0, 15.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 40.0, 40.0, 40.0, 40.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__SAW__Shank", cooldown_key: 0xab2c210f, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Samuel__A", cooldown_key: 0x81077edd, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([4.0, 4.0, 4.0, 4.0, 3.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("Range"), range: Some([10.0, 10.0, 10.0, 10.0, 10.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Samuel__A_Empowered", cooldown_key: 0x0030758c, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 60.0, 70.0, 80.0, 90.0]), range_var: Some("Range"), range: Some([12.0, 12.0, 12.0, 12.0, 12.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Samuel__B", cooldown_key: 0x7e077a24, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([26.0, 26.0, 26.0, 26.0, 26.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([120.0, 160.0, 200.0, 240.0, 280.0]), range_var: Some("Range"), range: Some([14.0, 18.0, 22.0, 26.0, 30.0]), startup_var: Some("Cast Delay"), startup: Some([0.4, 0.4, 0.4, 0.4, 0.4]) },
    NativeAbilityMeta { ability_id: "Ability__Samuel__C", cooldown_key: 0x7f077bb7, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 130.0, 160.0, 160.0, 160.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Samuel__EmpoweredAttack", cooldown_key: 0xcc517230, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Sanfeng__A", cooldown_key: 0xf4d7b676, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 10.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Sanfeng__B", cooldown_key: 0xf3d7b4e3, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([10.0, 10.0, 10.0, 10.0, 10.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Sanfeng__C", cooldown_key: 0xf2d7b350, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([100.0, 80.0, 60.0, 60.0, 60.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__A", cooldown_key: 0x34787a08, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 3.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: Some("Range"), range: Some([7.0, 7.0, 7.0, 7.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__A1", cooldown_key: 0xd2a867bb, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 3.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__B", cooldown_key: 0x37787ec1, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__B1", cooldown_key: 0x42afd3d0, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: Some("Range"), range: Some([6.0, 6.0, 6.0, 6.0, 6.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__C", cooldown_key: 0x36787d2e, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([60.0, 50.0, 40.0, 40.0, 40.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 120.0, 140.0, 140.0, 140.0]), range_var: Some("RANGE"), range: Some([7.0, 7.0, 7.0, 7.0, 7.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__C1", cooldown_key: 0xdeacf7cd, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([1.0, 1.0, 1.0, 1.0, 1.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Shin__C2", cooldown_key: 0xdbacf314, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([60.0, 50.0, 40.0, 30.0, 20.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 120.0, 140.0, 160.0, 180.0]), range_var: Some("Range"), range: Some([7.5, 7.5, 7.5, 7.5, 7.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Silvernail__A", cooldown_key: 0x5f70e4bf, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([8.0, 8.0, 8.0, 8.0, 7.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("RANGE"), range: Some([8.5, 8.5, 8.5, 8.5, 8.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Silvernail__B", cooldown_key: 0x6070e652, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 5.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Silvernail__C", cooldown_key: 0x6170e7e5, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([60.0, 45.0, 30.0, 30.0, 30.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 70.0, 80.0, 80.0, 80.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Silvernail__CritFastAttack", cooldown_key: 0xa97b876a, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([6.4, 6.4, 6.4, 6.4, 6.4]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Silvernail__DefaultFastAttack", cooldown_key: 0xd449840b, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([6.4, 6.4, 6.4, 6.4, 6.4]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skaarf__A", cooldown_key: 0x4d996070, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 5.5, 5.0, 4.5, 4.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("SHOT_SPEED"), range: Some([14.5, 14.5, 14.5, 14.5, 14.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skaarf__B", cooldown_key: 0x50996529, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([9.0, 8.5, 8.0, 7.5, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skaarf__C", cooldown_key: 0x4f996396, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skaarf__Talent_FlashFire", cooldown_key: 0x5cdb3e3e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 45.0, 30.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__A", cooldown_key: 0x43a890d8, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([6.0, 6.0, 6.0, 6.0, 5.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__A_Cancel", cooldown_key: 0xa96ad0fb, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__B", cooldown_key: 0x46a89591, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([16.0, 14.0, 12.0, 10.0, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([70.0, 70.0, 70.0, 70.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__C", cooldown_key: 0x45a893fe, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([30.0, 24.0, 18.0, 18.0, 18.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([70.0, 90.0, 110.0, 110.0, 110.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__LeftDefaultAttack", cooldown_key: 0x5d761081, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Skye__RightDefaultAttack", cooldown_key: 0xf862e08e, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__A", cooldown_key: 0xf3cf80c5, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([9.0, 9.0, 9.0, 9.0, 7.5]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([55.0, 55.0, 55.0, 55.0, 0.0]), range_var: Some("Range"), range: Some([3.5, 3.5, 3.5, 3.5, 3.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__B", cooldown_key: 0xf0cf7c0c, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 12.0, 12.0, 12.0, 10.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__C", cooldown_key: 0xf1cf7d9f, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 17.5, 15.0, 15.0, 15.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([80.0, 100.0, 120.0, 120.0, 120.0]), range_var: Some("Range"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__C_TalentB", cooldown_key: 0x059a156c, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__C_TalentC", cooldown_key: 0x069a16ff, max_rank: 3, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__MortalStrike", cooldown_key: 0xbc4e5cf3, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Taka__MortalStrike_Crit", cooldown_key: 0x658a7080, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Tony__A", cooldown_key: 0x8a6cc9b4, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([12.0, 12.0, 12.0, 12.0, 12.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Tony__A1", cooldown_key: 0x6e413c5f, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Tony__A2", cooldown_key: 0x6f413df2, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Tony__A3", cooldown_key: 0x70413f85, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Tony__B", cooldown_key: 0x8d6cce6d, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([20.0, 18.0, 16.0, 14.0, 12.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([80.0, 90.0, 100.0, 110.0, 120.0]), range_var: Some("RANGE"), range: Some([8.0, 8.0, 8.0, 8.0, 8.0]), startup_var: Some("STARTUP_DELAY"), startup: Some([0.8, 0.8, 0.8, 0.8, 0.8]) },
    NativeAbilityMeta { ability_id: "Ability__Tony__C", cooldown_key: 0x8c6cccda, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([80.0, 70.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: Some("KNOCKAWAY_DISTANCE"), range: Some([8.0, 13.0, 18.0, 18.0, 18.0]), startup_var: Some("STARTUP_DELAY"), startup: Some([0.5, 0.5, 0.5, 0.5, 0.5]) },
    NativeAbilityMeta { ability_id: "Ability__Varya__A", cooldown_key: 0x1219260b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([7.0, 6.5, 6.0, 5.5, 4.5]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([475.0, 475.0, 475.0, 475.0, 375.0]), range_var: Some("Range"), range: Some([12.0, 12.0, 12.0, 12.0, 14.0]), startup_var: Some("DEFAULT_STARTUP"), startup: Some([1.1, 1.1, 1.1, 1.1, 1.1]) },
    NativeAbilityMeta { ability_id: "Ability__Varya__A_Default", cooldown_key: 0xc680a751, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__A_Queue", cooldown_key: 0x61944933, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__A_Quick", cooldown_key: 0xa0ab2583, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__B", cooldown_key: 0x1319279e, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([24.0, 23.0, 22.0, 21.0, 20.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([200.0, 200.0, 200.0, 200.0, 200.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__B_Move", cooldown_key: 0x230c5b7a, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([4.5, 4.5, 4.5, 4.5, 6.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__B_Move_Charged", cooldown_key: 0xfc0c42c1, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([4.5, 4.5, 4.5, 4.5, 6.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__B_Move_Default", cooldown_key: 0xf9e67a48, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: Some("Range"), range: Some([4.5, 4.5, 4.5, 4.5, 6.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Varya__C", cooldown_key: 0x14192931, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([90.0, 75.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([300.0, 450.0, 600.0, 600.0, 600.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__A", cooldown_key: 0x16fa5609, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([4.0, 4.0, 4.0, 4.0, 3.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([20.0, 25.0, 30.0, 35.0, 40.0]), range_var: Some("Range"), range: Some([11.0, 11.0, 11.0, 11.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__B", cooldown_key: 0x13fa5150, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([4.0, 4.0, 4.0, 4.0, 3.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([20.0, 25.0, 30.0, 35.0, 40.0]), range_var: Some("Range"), range: Some([11.0, 11.0, 11.0, 11.0, 11.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__C", cooldown_key: 0x14fa52e3, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([22.0, 18.0, 14.0, 14.0, 14.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 60.0, 60.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__C0", cooldown_key: 0xd9106229, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([22.0, 18.0, 14.0, 14.0, 14.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 60.0, 60.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__C2", cooldown_key: 0xd7105f03, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([18.0, 15.0, 12.0, 9.0, 6.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__C3", cooldown_key: 0xd6105d70, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([22.0, 18.0, 14.0, 10.0, 6.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Viola__C4", cooldown_key: 0xdd106875, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([22.0, 18.0, 14.0, 10.0, 6.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 50.0, 60.0, 70.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Vox__A", cooldown_key: 0x19616cf9, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([7.0, 6.5, 6.0, 5.5, 4.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: None, range: None, startup_var: Some("Dash Startup"), startup: Some([0.1, 0.1, 0.1, 0.1, 0.1]) },
    NativeAbilityMeta { ability_id: "Ability__Vox__B", cooldown_key: 0x16616840, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 8.0, 8.0, 8.0, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([60.0, 70.0, 80.0, 90.0, 100.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Vox__C", cooldown_key: 0x176169d3, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 60.0, 50.0, 50.0, 50.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Vox__DashAndFire_AnimateAndFire", cooldown_key: 0x55e9ac04, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Vox__DashAndFire_Dash", cooldown_key: 0xd8dfc10c, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Vox__DashToLocation", cooldown_key: 0x2e104210, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__A", cooldown_key: 0xd4b6d94b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([12.0, 11.5, 11.0, 10.5, 9.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([30.0, 35.0, 40.0, 45.0, 50.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__B", cooldown_key: 0xd5b6dade, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([20.0, 19.0, 18.0, 17.0, 15.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([40.0, 45.0, 50.0, 55.0, 60.0]), range_var: Some("RANGE"), range: Some([9.0, 9.0, 9.0, 9.0, 9.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__B_Detonate", cooldown_key: 0x16f33ae7, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([3.0, 3.0, 3.0, 3.0, 3.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__C", cooldown_key: 0xd6b6dc71, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([70.0, 65.0, 60.0, 60.0, 60.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 125.0, 150.0, 150.0, 150.0]), range_var: Some("RANGE"), range: Some([18.0, 18.0, 18.0, 18.0, 18.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__C_Aim", cooldown_key: 0x26d709ff, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: Some("RANGE"), range: Some([18.0, 18.0, 18.0, 18.0, 18.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__C_Fire", cooldown_key: 0x176f592e, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Warhawk__Enhanced_BasicAttack", cooldown_key: 0x9b56d1e7, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Yates__A", cooldown_key: 0xd2eff7a4, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([18.0, 17.0, 16.0, 15.0, 12.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([80.0, 80.0, 80.0, 80.0, 80.0]), range_var: Some("RANGE"), range: Some([9.5, 9.5, 9.5, 9.5, 9.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Yates__A_Recoil", cooldown_key: 0x786ccb1b, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([0.0, 0.0, 0.0, 0.0, 0.0]), energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Yates__B", cooldown_key: 0xd5effc5d, max_rank: 5, cooldown_var: Some("COOLDOWN"), cooldowns: Some([16.0, 15.0, 14.0, 13.0, 11.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([60.0, 65.0, 70.0, 75.0, 80.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Yates__C", cooldown_key: 0xd4effaca, max_rank: 3, cooldown_var: Some("COOLDOWN"), cooldowns: Some([100.0, 90.0, 80.0, 80.0, 80.0]), energy_cost_var: Some("ENERGY COST"), energy_costs: Some([100.0, 100.0, 100.0, 100.0, 100.0]), range_var: Some("RANGE"), range: Some([180.0, 180.0, 180.0, 180.0, 180.0]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ylva__A", cooldown_key: 0x649508d4, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([8.0, 7.5, 7.0, 6.5, 6.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([25.0, 30.0, 35.0, 40.0, 45.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ylva__A_Cancel", cooldown_key: 0x0e57b04f, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ylva__B", cooldown_key: 0x67950d8d, max_rank: 5, cooldown_var: Some("Cooldown"), cooldowns: Some([10.0, 9.5, 9.0, 8.5, 8.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([25.0, 30.0, 35.0, 40.0, 45.0]), range_var: Some("Range"), range: Some([5.5, 5.5, 5.5, 5.5, 7.5]), startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ylva__C", cooldown_key: 0x66950bfa, max_rank: 3, cooldown_var: Some("Cooldown"), cooldowns: Some([25.0, 20.0, 15.0, 15.0, 15.0]), energy_cost_var: Some("Energy Cost"), energy_costs: Some([50.0, 60.0, 70.0, 70.0, 70.0]), range_var: None, range: None, startup_var: None, startup: None },
    NativeAbilityMeta { ability_id: "Ability__Ylva__Talent_ShatteredFang", cooldown_key: 0xd0ab390a, max_rank: 5, cooldown_var: None, cooldowns: None, energy_cost_var: None, energy_costs: None, range_var: None, range: None, startup_var: None, startup: None },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AbilityForm, AbilitySlot, GameData, HydratedAbilityCatalog, all_hero_ability_profiles,
        fnv1a_32_const,
    };
    use std::collections::HashSet;

    #[test]
    fn native_ids_and_keys_are_unique_and_ordered() {
        let mut keys = HashSet::new();
        assert!(
            NATIVE_ABILITIES
                .windows(2)
                .all(|w| w[0].ability_id < w[1].ability_id)
        );
        for entry in &NATIVE_ABILITIES {
            assert!(keys.insert(entry.cooldown_key));
            assert_eq!(entry.cooldown_key, fnv1a_32_const(entry.ability_id));
            assert_eq!(native_ability_by_key(entry.cooldown_key), Some(entry));
        }
        assert!(native_ability("missing").is_none());
        assert!(native_ability_by_key(0).is_none());
    }

    #[test]
    fn native_lookups_are_const_evaluable() {
        const ADAGIO_A: &NativeAbilityMeta = native_ability("Ability__Adagio__A").unwrap();
        const BY_KEY: &NativeAbilityMeta = native_ability_by_key(ADAGIO_A.cooldown_key).unwrap();
        const CDS: [f32; 5] = native_cooldowns("Ability__Adagio__A").unwrap();
        const COSTS: [f32; 5] = native_energy_costs("Ability__Adagio__A").unwrap();
        const RANGE: [f32; 5] = native_range("Ability__Adagio__A").unwrap();
        const STARTUP: [f32; 5] = native_startup("Ability__Baron__A").unwrap();
        assert_eq!(ADAGIO_A.ability_id, "Ability__Adagio__A");
        assert_eq!(BY_KEY.ability_id, "Ability__Adagio__A");
        assert_eq!(CDS, [12.0, 11.0, 10.0, 9.0, 8.0]);
        assert_eq!(COSTS, [120.0, 135.0, 150.0, 165.0, 180.0]);
        assert_eq!(RANGE, [7.5; 5]);
        assert_eq!(STARTUP, [0.2; 5]);
    }

    #[test]
    fn every_native_curve_matches_builtin_content() {
        let mut ids = HashSet::new();
        for ability in GameData::builtin()
            .combat_content()
            .heroes()
            .flat_map(|h| &h.abilities)
        {
            let id = ability.ability_id.as_str();
            assert!(ids.insert(id));
            let meta = native_ability(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(meta.max_rank, ability.max_rank_guess.clamp(1, 5) as u8);
            let cooldown = stat(ability, AbilityParameter::Cooldown);
            let energy = stat(ability, AbilityParameter::EnergyCost);
            let range = stat(ability, AbilityParameter::Range);
            let windup = startup_var(ability);
            assert_eq!(meta.cooldown_var, cooldown.map(|v| v.name.as_str()), "{id}");
            assert_eq!(
                meta.energy_cost_var,
                energy.map(|v| v.name.as_str()),
                "{id}"
            );
            assert_eq!(meta.range_var, range.map(|v| v.name.as_str()), "{id}");
            assert_eq!(meta.startup_var, windup.map(|v| v.name.as_str()), "{id}");
            let ranks = |v| curve(ability, v);
            for (compiled, runtime) in [
                (native_cooldowns(id), cooldown.and_then(ranks)),
                (native_energy_costs(id), energy.and_then(ranks)),
                (native_range(id), range.and_then(ranks)),
                (native_startup(id), startup(ability)),
            ] {
                assert_eq!(compiled.is_some(), runtime.is_some(), "{id}");
                if let (Some(a), Some(b)) = (compiled, runtime) {
                    assert!(
                        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-4),
                        "{id}: {a:?} != {b:?}"
                    );
                }
            }
        }
        assert_eq!(ids.len(), 277);
        assert_eq!(ids.len(), NATIVE_ABILITIES.len());
    }

    #[test]
    fn compiled_and_hydrated_slots_preserve_wire_timers() {
        let compiled = HydratedAbilityCatalog::default();
        let hydrated = HydratedAbilityCatalog::from_game_data(GameData::builtin());
        let mut count = 0;
        for profile in all_hero_ability_profiles() {
            for form in [AbilityForm::Primary, AbilityForm::Alternate] {
                if form == AbilityForm::Alternate && profile.alt.is_none() {
                    continue;
                }
                for slot in AbilitySlot::ALL {
                    count += 1;
                    let spec = profile.slot(slot, u8::from(form == AbilityForm::Alternate));
                    let id = spec.ability_id;
                    let meta = native_ability(id).unwrap_or_else(|| panic!("missing {id}"));
                    if spec.cooldown_var.eq_ignore_ascii_case("Cooldown") {
                        assert_eq!(meta.cooldowns, Some(spec.cooldowns), "{id}");
                    }
                    assert_eq!(hydrated.get(id).unwrap().startup, meta.startup, "{id}");
                    for catalog in [&compiled, &hydrated] {
                        assert_eq!(
                            catalog.slot_cooldowns(profile.type_id(), slot, form),
                            spec.cooldowns,
                            "{id}"
                        );
                        assert_eq!(
                            catalog.slot_energy_costs(profile.type_id(), slot, form),
                            meta.energy_costs,
                            "{id}"
                        );
                    }
                }
            }
        }
        assert_eq!(count, 186);
    }
}
