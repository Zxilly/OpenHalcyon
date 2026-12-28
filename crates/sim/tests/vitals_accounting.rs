//! Production vitals, shield, progression, stat and secondary resource writes
//! must say how the client learns of them.
//!
//! Every health/energy or gold/level/XP/progression write outside `ecs/actors.rs`
//! goes through a `set_*_accounted` helper with a `SilentVitalsReason` or
//! `SilentProgressionReason`, or through a helper that emits its own event.
//! Direct writes to `HeroKitState.resource`, `Entity.stats`, and combat fields
//! on `Entity.item_stats` are restricted to audited owners so future silent
//! replication drift is caught at test time.

use std::fs;
use std::path::{Path, PathBuf};

use halcyon_data::items::StoreSettings;
use halcyon_data::{EntityTemplate, GameData};
use halcyon_sim::{
    AbilitySlot, BasicItem, CastTarget, Command, ItemTarget, Kind, Position, TICK_HZ, World,
    map_5v5::CAMP_SPAWN_TICK,
};

const RAW_VITALS_CALLS: [&str; 7] = [
    ".set_hp(",
    ".set_energy(",
    ".set_vitals(",
    ".vitals_mut(",
    ".set_max_hp(",
    ".set_max_energy(",
    ".set_shield_state(",
];
const RAW_PROGRESSION_CALLS: [&str; 6] = [
    ".set_gold(",
    ".set_level(",
    ".set_xp(",
    ".set_progression(",
    ".set_skill_points(",
    ".set_ability_ranks(",
];
/// Fields that `sync_shield_state` adds up into an actor's replicated shield.
const SHIELD_SOURCE_FIELDS: [&str; 12] = [
    ".barrier",
    ".barrier_until",
    ".alpha_detonation",
    ".flask_barrier",
    ".flask_until",
    ".reflex",
    ".slumbering_fortify_until",
    ".slumbering_fortified",
    ".fortified_until",
    ".fortified_health",
    ".fortified",
    ".rona_whirlwind_fortification",
];
/// Shop rules share a field name with the Reflex Block status.
const SHIELD_FIELD_LOOKALIKES: [&str; 1] = ["shop.reflex"];
const ASSIGNMENTS: [&str; 4] = ["=", "+=", "-=", "*="];
const IN_PLACE_CHANGES: [&str; 4] = [".take()", ".insert(", ".replace(", ".as_mut()"];
/// The files that may change a shield source; each must sync the shield afterwards.
const SHIELD_SOURCE_OWNERS: [&str; 18] = [
    "combat/status.rs",
    "ecs/progression/mitigation.rs",
    "heroes/engine/context.rs",
    "heroes/kits/warriors_brawlers.rs",
    "heroes/native/lorelai.rs",
    "heroes/native/reboot.rs",
    "heroes/native/reflex.rs",
    "heroes/native/reim.rs",
    "heroes/native/varya.rs",
    "heroes/native/yates.rs",
    "items/actives.rs",
    "items/hits.rs",
    "items/passives.rs",
    "items/shop/flask.rs",
    "maps/sovereigns_5v5.rs",
    "maps/sovereigns_5v5/backdoor.rs",
    "maps/sovereigns_5v5/treant_reward.rs",
    VITALS_OWNER,
];
const SECONDARY_RESOURCE_FIELD: &str = ".resource";
/// `HeroKitSpec::with_resource` assigns `ResourceKind` on a static kit spec, not runtime state.
const SECONDARY_RESOURCE_LOOKALIKES: [&str; 1] = ["self.resource = resource"];
/// Files permitted to assign `HeroKitState.resource` directly; all other callers
/// must route through `Room::set_kit_resource` or `HeroKitContext::{add,spend}_resource`.
const SECONDARY_RESOURCE_OWNERS: [&str; 4] = [
    "heroes/engine/context.rs",
    "heroes/engine/context/commit.rs",
    "heroes/kits/blood_for_blood.rs",
    "items/shop.rs",
];
/// Combat stat fields on `ItemStats` (excludes local cooldown timestamps and sprint timers).
const COMBAT_ITEM_STAT_FIELDS: [&str; 11] = [
    ".item_stats.bonus_weapon",
    ".item_stats.crystal",
    ".item_stats.attack_speed",
    ".item_stats.cooldown",
    ".item_stats.energy_regen",
    ".item_stats.armor_pierce",
    ".item_stats.shield_pierce",
    ".item_stats.move_speed_amp",
    ".item_stats.boot_speed",
    ".item_stats.crit_chance",
    ".item_stats.crit_damage",
];
/// Files permitted to assign `Entity.stats` (or its fields) or combat fields on
/// `Entity.item_stats`; each either runs at setup/reset or publishes a stat delta / item event.
const ACTOR_STAT_OWNERS: [&str; 13] = [
    VITALS_OWNER,
    "ecs/rules.rs",
    "ecs/world.rs",
    "items/actives.rs",
    "items/attack_items.rs",
    "items/infusions.rs",
    "items/passives.rs",
    "items/shop.rs",
    "maps/aral.rs",
    "maps/blitz.rs",
    "maps/fold_3v3.rs",
    "maps/sovereigns_5v5.rs",
    "maps/sovereigns_5v5/auras.rs",
];
/// Actor respawn timer mutations (`Actors::set_respawn` / `ActorViewMut::set_respawn`).
const RESPAWN_CALLS: [&str; 1] = [".set_respawn("];
const RESPAWN_OWNERS: [&str; 3] = [
    "ecs/progression/damage.rs",
    "ecs/progression/defeat.rs",
    "ecs/rules.rs",
];
/// Pending 1 Hz passive regen accumulators on `ActorCombatClock`.
const PENDING_REGEN_FIELDS: [&str; 2] = [".pending_hp_regen", ".pending_energy_regen"];
const PENDING_REGEN_OWNERS: [&str; 3] = ["ecs/components.rs", "ecs/progression.rs", "ecs/world.rs"];
/// Level-up / tier growth helpers that mutate max HP, max energy, and stats directly.
const GROWTH_CALLS: [&str; 4] = [
    ".apply_growth(",
    ".apply_level_up(",
    ".apply_aral_level(",
    ".apply_growth_with_hp_override(",
];
const GROWTH_OWNERS: [&str; 6] = [
    "ecs/ace.rs",
    "ecs/progression.rs",
    "ecs/rules.rs",
    "ecs/world.rs",
    "maps/aral/turrets.rs",
    "maps/blitz.rs",
];
/// Direct writes to ability slot cooldown deadlines (`cooldown_mut` or `rt.cooldown[slot] = ...`).
const COOLDOWN_OWNERS: [&str; 13] = [
    "combat/casting.rs",
    "combat/casting/cooldown.rs",
    "combat/casting/legacy.rs",
    "ecs/rules.rs",
    "heroes/engine/context.rs",
    "heroes/engine/context/commit.rs",
    "heroes/kits/blood_for_blood.rs",
    "heroes/kits/red_mist.rs",
    "heroes/kits/shimmer_strike.rs",
    "heroes/native/reboot.rs",
    "heroes/native/sigil.rs",
    "heroes/native/skedaddle.rs",
    "items/clockwork.rs",
];
/// Direct crowd-control and slow mutations on `Status`.
const CONTROL_STATUS_CALLS: [&str; 15] = [
    ".stun.apply(",
    ".stun.grant(",
    ".stun.clear(",
    ".stun.expire(",
    ".stun.set_unattributed(",
    ".root.apply(",
    ".root.clear(",
    ".silence.apply(",
    ".silence.clear(",
    ".slow_from(",
    ".slow_from_crystal(",
    ".clear_slow(",
    ".cleanse_controls(",
    ".clear_movement_impairments(",
    ".ability_slows.push(",
];
const CONTROL_STATUS_OWNERS: [&str; 15] = [
    "combat/mod.rs",
    "combat/status.rs",
    "ecs/buffs.rs",
    "ecs/control.rs",
    "ecs/world.rs",
    "heroes/engine/context.rs",
    "heroes/engine/effects.rs",
    "heroes/native/arcane_fire.rs",
    "heroes/native/bulwark.rs",
    "heroes/native/catherine.rs",
    "heroes/native/lorelai.rs",
    "heroes/native/skedaddle.rs",
    "heroes/native/yates.rs",
    "items/actives.rs",
    "maps/sovereigns_5v5.rs",
];
/// Non-event silent vitals/progression reason tokens that bypass runtime event emission.
/// Every remaining legacy/mode-specific silent reason is locked to its audited owner file.
const SPECIAL_SILENT_REASON_TOKENS: [&str; 6] = [
    "SilentVitalsReason::ValidationLayoutFountain",
    "SilentVitalsReason::NeutralTierUpgrade",
    "SilentVitalsReason::BlitzTalentDelta",
    "SilentProgressionReason::NeutralTierUpgrade",
    "SilentProgressionReason::AralTurretSchedule",
    "SilentProgressionReason::ObservedPurchaseMirror",
];
const SPECIAL_SILENT_REASON_OWNERS: [&str; 5] = [
    "ai/hero_policy.rs",
    "ecs/world.rs",
    "maps/aral/turrets.rs",
    "maps/blitz.rs",
    "maps/fold_3v3.rs",
];
const TEST_ATTRIBUTES: [&str; 2] = ["#[cfg(test)]", "#[test]"];
/// The only file allowed to touch the vitals component directly.
const VITALS_OWNER: &str = "ecs/actors.rs";

#[derive(Debug, PartialEq, Eq)]
struct Violation {
    line: usize,
    text: String,
}

/// Source with comments and string contents blanked, keeping every newline.
fn blank_non_code(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut at = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while at < bytes.len() {
        let rest = &source.as_bytes()[at..];
        let end = if rest.starts_with(b"//") {
            rest.iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |n| at + n)
        } else if rest.starts_with(b"/*") {
            let mut end = at + 2;
            let mut depth = 1_u32;
            while end + 1 < bytes.len() && depth > 0 {
                if &bytes[end..end + 2] == b"/*" {
                    depth += 1;
                    end += 2;
                } else if &bytes[end..end + 2] == b"*/" {
                    depth -= 1;
                    end += 2;
                } else {
                    end += 1;
                }
            }
            if depth > 0 { bytes.len() } else { end }
        } else if rest[0] == b'r'
            && let Some(hashes) = rest[1..].iter().position(|&b| b != b'#')
            && rest.get(1 + hashes) == Some(&b'"')
        {
            let mut end = at + 2 + hashes;
            while end < bytes.len() {
                if bytes[end] == b'"'
                    && bytes[end + 1..].len() >= hashes
                    && bytes[end + 1..end + 1 + hashes].iter().all(|&b| b == b'#')
                {
                    end += 1 + hashes;
                    break;
                }
                end += 1;
            }
            end.min(bytes.len())
        } else if rest[0] == b'"' {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != b'"' {
                end += if bytes[end] == 92 { 2 } else { 1 };
            }
            (end + 1).min(bytes.len())
        } else if rest.starts_with(b"b'\"'")
            || rest.starts_with(b"b'{'")
            || rest.starts_with(b"b'}'")
        {
            at + 4
        } else if rest.starts_with(b"'\"'") || rest.starts_with(b"'{'") || rest.starts_with(b"'}'")
        {
            at + 3
        } else {
            at += 1;
            continue;
        };
        blank(&mut out, at, end);
        at = end;
    }
    String::from_utf8(out).expect("blanking only writes ASCII spaces")
}

/// Drop each `#[cfg(test)]` or `#[test]` item and collect out-of-line test modules.
fn strip_test_items(code: &str) -> (String, Vec<String>) {
    let mut out = code.as_bytes().to_vec();
    let mut modules = Vec::new();
    let mut from = 0;
    while let Some((offset, attr)) = TEST_ATTRIBUTES
        .iter()
        .filter_map(|&attr| code[from..].find(attr).map(|pos| (pos, attr)))
        .min_by_key(|&(pos, _)| pos)
    {
        let start = from + offset;
        let body = start + attr.len();
        let mut depth = 0_i32;
        let mut end = code.len();
        for (idx, byte) in code[body..].bytes().enumerate() {
            match byte {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth -= 1,
                _ => {}
            }
            if depth == 0 && (byte == b'}' || byte == b';') {
                end = body + idx + 1;
                break;
            }
        }
        let item = code[body..end].trim();
        if let Some((_, name)) = item
            .strip_suffix(';')
            .and_then(|item| item.rsplit_once("mod "))
        {
            modules.push(name.trim().to_owned());
        }
        for byte in &mut out[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        from = end;
    }
    (
        String::from_utf8(out).expect("blanking keeps UTF-8 items whole"),
        modules,
    )
}

fn violations(source: &str) -> Vec<Violation> {
    call_violations(source, &RAW_VITALS_CALLS)
}

fn progression_violations(source: &str) -> Vec<Violation> {
    call_violations(source, &RAW_PROGRESSION_CALLS)
}

fn call_violations(source: &str, calls: &[&str]) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| calls.iter().any(|call| line.contains(call)))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

/// Whether a line of code assigns a shield source or changes it in place.
fn writes_shield_source(line: &str) -> bool {
    if SHIELD_FIELD_LOOKALIKES
        .iter()
        .any(|name| line.contains(name))
    {
        return false;
    }
    SHIELD_SOURCE_FIELDS.iter().any(|field| {
        line.match_indices(field).any(|(at, _)| {
            let rest = &line[at + field.len()..];
            if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_') {
                return false;
            }
            let operator = rest.split_whitespace().next().unwrap_or_default();
            ASSIGNMENTS.contains(&operator)
                || IN_PLACE_CHANGES
                    .iter()
                    .any(|change| rest.starts_with(change))
        })
    })
}

fn shield_source_writes(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| writes_shield_source(line))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

/// Whether `rest` begins with an assignment operator (`=`, `+=`, `-=`, `*=`, `/=`),
/// rejecting comparisons (`==`) and match arms (`=>`).
fn starts_with_assignment(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    if let Some(after) = trimmed.strip_prefix('=') {
        !after.starts_with('=') && !after.starts_with('>')
    } else {
        ["+=", "-=", "*=", "/="]
            .iter()
            .any(|op| trimmed.starts_with(op))
    }
}

/// Whether a line assigns `HeroKitState.resource` directly.
fn writes_secondary_resource(line: &str) -> bool {
    if SECONDARY_RESOURCE_LOOKALIKES
        .iter()
        .any(|name| line.contains(name))
    {
        return false;
    }
    line.match_indices(SECONDARY_RESOURCE_FIELD).any(|(at, _)| {
        let rest = &line[at + SECONDARY_RESOURCE_FIELD.len()..];
        if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_') {
            return false;
        }
        starts_with_assignment(rest)
    })
}

fn secondary_resource_writes(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| writes_secondary_resource(line))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

/// Skip zero or more `.ident` field segments following a root field access.
fn skip_field_chain(mut rest: &str) -> &str {
    while let Some(after_dot) = rest.strip_prefix('.') {
        let len = after_dot
            .find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
            .unwrap_or(after_dot.len());
        if len == 0 {
            break;
        }
        rest = &after_dot[len..];
    }
    rest
}

/// Whether a line assigns `Entity.stats` (or any field on it) or a combat field on `Entity.item_stats`.
fn writes_actor_stat(line: &str) -> bool {
    let writes_stats = line.match_indices(".stats").any(|(at, _)| {
        let rest = &line[at + ".stats".len()..];
        if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_') {
            return false;
        }
        starts_with_assignment(skip_field_chain(rest))
    });
    if writes_stats {
        return true;
    }
    let replaces_item_stats = line.match_indices(".item_stats").any(|(at, _)| {
        let rest = &line[at + ".item_stats".len()..];
        if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_' || next == '.') {
            return false;
        }
        starts_with_assignment(rest)
    });
    if replaces_item_stats {
        return true;
    }
    COMBAT_ITEM_STAT_FIELDS.iter().any(|field| {
        line.match_indices(field).any(|(at, _)| {
            let rest = &line[at + field.len()..];
            if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_') {
                return false;
            }
            starts_with_assignment(rest)
        })
    })
}

fn actor_stat_writes(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| writes_actor_stat(line))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

/// Whether a line mutates `pending_hp_regen` or `pending_energy_regen` directly
/// (either via assignment or `&mut ...pending_*` such as `std::mem::take`).
fn writes_pending_regen(line: &str) -> bool {
    PENDING_REGEN_FIELDS.iter().any(|field| {
        line.match_indices(field).any(|(at, _)| {
            let rest = &line[at + field.len()..];
            if rest.starts_with(|next: char| next.is_alphanumeric() || next == '_' || next == '(') {
                return false;
            }
            starts_with_assignment(rest) || line[..at].contains("&mut")
        })
    })
}

fn pending_regen_writes(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| writes_pending_regen(line))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

/// Whether a line mutates ability cooldown deadlines via `.cooldown_mut(` or `.cooldown[...] =`.
fn writes_cooldown(line: &str) -> bool {
    if line.contains(".cooldown_mut(") {
        return true;
    }
    line.match_indices(".cooldown[").any(|(at, _)| {
        let after = &line[at + ".cooldown[".len()..];
        let Some(close) = after.find(']') else {
            return false;
        };
        starts_with_assignment(&after[close + 1..])
    })
}

fn cooldown_writes(source: &str) -> Vec<Violation> {
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| writes_cooldown(line))
        .map(|(index, line)| Violation {
            line: index + 1,
            text: line.trim().to_owned(),
        })
        .collect()
}

fn assert_known_owners(
    owners: &[&str],
    skip_vitals_owner: bool,
    scan: impl Fn(&str) -> Vec<Violation>,
    message: &str,
) {
    let mut report = Vec::new();
    let mut idle_owners = owners.to_vec();
    idle_owners.retain(|owner| *owner != VITALS_OWNER);
    for (relative, source) in production_sources() {
        if skip_vitals_owner && relative == VITALS_OWNER {
            continue;
        }
        let writes = scan(&source);
        if owners.contains(&relative.as_str()) {
            if !writes.is_empty() {
                idle_owners.retain(|owner| *owner != relative);
            }
            continue;
        }
        for write in writes {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                write.line, write.text
            ));
        }
    }
    assert!(report.is_empty(), "{message}:\n{}", report.join("\n"));
    assert!(
        idle_owners.is_empty(),
        "audited owners that no longer write ({message}): {idle_owners:?}"
    );
}

fn rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("source directory is readable") {
        let path = entry.expect("directory entry is readable").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Where `mod name;` inside `file` puts its source: a file or a directory.
fn module_paths(file: &Path, name: &str) -> [PathBuf; 2] {
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let parent = file.parent().expect("source file has a directory");
    let base = if matches!(stem, "mod" | "lib" | "main") {
        parent.join(name)
    } else {
        parent.join(stem).join(name)
    };
    [base.with_extension("rs"), base]
}

fn is_test_path(relative: &str) -> bool {
    relative
        .split('/')
        .any(|part| part == "tests" || part == "tests.rs" || part.ends_with("_tests.rs"))
}

/// Every production file under `src` with its path relative to it.
fn production_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    files.sort();
    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|file| {
            let source = fs::read_to_string(&file).expect("source file is UTF-8");
            (file, source)
        })
        .collect();
    let test_modules: Vec<PathBuf> = sources
        .iter()
        .flat_map(|(file, source)| {
            let (_, modules) = strip_test_items(&blank_non_code(source));
            modules
                .into_iter()
                .flat_map(|name| module_paths(file, &name))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut production = Vec::new();
    for (file, source) in &sources {
        let relative = file.strip_prefix(&root).expect("file is under src");
        let relative = relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if is_test_path(&relative) || test_modules.iter().any(|module| file.starts_with(module)) {
            continue;
        }
        production.push((relative, source.clone()));
    }
    assert!(
        production.len() > 50,
        "only {} production files were scanned",
        production.len()
    );
    production
}

#[test]
fn production_shield_sources_have_known_owners() {
    let mut report = Vec::new();
    let mut idle_owners = SHIELD_SOURCE_OWNERS.to_vec();
    idle_owners.retain(|owner| *owner != VITALS_OWNER);
    for (relative, source) in production_sources() {
        let writes = shield_source_writes(&source);
        if SHIELD_SOURCE_OWNERS.contains(&relative.as_str()) {
            if !writes.is_empty() {
                idle_owners.retain(|owner| *owner != relative);
            }
            continue;
        }
        for write in writes {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                write.line, write.text
            ));
        }
    }
    assert!(
        report.is_empty(),
        "shield sources written outside their owners; sync the shield there and list the file:\n{}",
        report.join("\n")
    );
    assert!(
        idle_owners.is_empty(),
        "owners that no longer write: {idle_owners:?}"
    );
}

#[test]
fn the_shield_scan_reports_writes_and_ignores_reads() {
    let source = [
        "status.barrier = 1.;",
        "status.barrier_until",
        "if s.barrier == 1. {}",
        "status.reflex.take();",
        "shop.reflex = rule;",
        "kit.fortified_health -= 1.;",
    ]
    .join("\n");
    let lines: Vec<usize> = shield_source_writes(&source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [1, 4, 6]);
}

#[test]
fn production_secondary_resource_writes_have_known_owners() {
    let mut report = Vec::new();
    let mut idle_owners = SECONDARY_RESOURCE_OWNERS.to_vec();
    for (relative, source) in production_sources() {
        let writes = secondary_resource_writes(&source);
        if SECONDARY_RESOURCE_OWNERS.contains(&relative.as_str()) {
            if !writes.is_empty() {
                idle_owners.retain(|owner| *owner != relative);
            }
            continue;
        }
        for write in writes {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                write.line, write.text
            ));
        }
    }
    assert!(
        report.is_empty(),
        "secondary hero resource written outside audited owners; route through \
         Room::set_kit_resource / HeroKitContext::{{add,spend}}_resource so \
         ProgressionEvent::SecondaryResource or Bloodrage is emitted:\n{}",
        report.join("\n")
    );
    assert!(
        idle_owners.is_empty(),
        "secondary resource owners that no longer write: {idle_owners:?}"
    );
}

#[test]
fn the_secondary_resource_scan_reports_writes_and_ignores_reads() {
    let source = [
        "k.resource = 50.0;",
        "k.resource += 10.0;",
        "k.resource-=5.0;",
        "k.resource *= 0.5;",
        "k.resource /= 2.0;",
        "k.resource_initialized = true;",
        "if spec.resource == ResourceKind::Stamina {}",
        "self.resource = resource;",
        "match k.resource => {}",
    ]
    .join("\n");
    let lines: Vec<usize> = secondary_resource_writes(&source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [1, 2, 3, 4, 5]);
}

#[test]
fn production_actor_stat_writes_have_known_owners() {
    let mut report = Vec::new();
    let mut idle_owners = ACTOR_STAT_OWNERS.to_vec();
    for (relative, source) in production_sources() {
        let writes = actor_stat_writes(&source);
        if ACTOR_STAT_OWNERS.contains(&relative.as_str()) {
            if !writes.is_empty() {
                idle_owners.retain(|owner| *owner != relative);
            }
            continue;
        }
        for write in writes {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                write.line, write.text
            ));
        }
    }
    assert!(
        report.is_empty(),
        "actor combat stats written outside audited owners; emit CombatEvent::DynamicStatDelta \
         (or the matching item/setup event) and register the owner:\n{}",
        report.join("\n")
    );
    assert!(
        idle_owners.is_empty(),
        "actor stat owners that no longer write: {idle_owners:?}"
    );
}

#[test]
fn the_actor_stat_scan_reports_writes_and_ignores_reads_and_cooldowns() {
    let source = [
        "e.stats.weapon += 10.;",
        "e.stats.armor -= 5.;",
        "e.stats.shield = 20.;",
        "e.stats.speed *= 1.1;",
        "target.stats = replacement;",
        "e.item_stats = Default::default();",
        "h.item_stats.crystal += 40.;",
        "h.item_stats.attack_speed=0.25;",
        "if predicted <= e.stats.weapon => {}",
        "if e.stats.armor == 0. {}",
        "hero.item_stats.sprint_ready = 0;",
        "hero.item_stats.reflex_ready = None;",
        "hero.item_stats.infusion = Some(active);",
    ]
    .join("\n");
    let lines: Vec<usize> = actor_stat_writes(&source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn production_vitals_writes_are_accounted() {
    let mut report = Vec::new();
    for (relative, source) in production_sources() {
        if relative == VITALS_OWNER {
            continue;
        }
        for violation in violations(&source) {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                violation.line, violation.text
            ));
        }
    }
    assert!(
        report.is_empty(),
        "raw vitals writes in production code; use a set_*_accounted helper with a \
         SilentVitalsReason, or a helper that emits its event:\n{}",
        report.join("\n")
    );
}

#[test]
fn production_progression_writes_are_accounted() {
    let mut report = Vec::new();
    for (relative, source) in production_sources() {
        if relative == VITALS_OWNER {
            continue;
        }
        for violation in progression_violations(&source) {
            report.push(format!(
                "crates/sim/src/{relative}:{}: {}",
                violation.line, violation.text
            ));
        }
    }
    assert!(
        report.is_empty(),
        "raw progression writes in production code; use a set_*_accounted helper with a \
         SilentProgressionReason, or a helper that emits its event:\n{}",
        report.join("\n")
    );
}

#[test]
fn the_progression_scan_reports_raw_writes_and_ignores_accounted_ones() {
    let source = "fn a() {\n    room.entities.set_gold(0, 100);\n    actors\n        .set_level(0, 5);\n    view.set_xp(10.);\n    view.set_progression(p);\n    actors.set_gold_accounted(0, 100, reason);\n    actors.set_level_accounted(0, 5, reason);\n    actors.set_xp_accounted(0, 10., reason);\n    view.set_progression_accounted(p, reason);\n}\n";
    let lines: Vec<usize> = progression_violations(source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [2, 4, 5, 6]);
}

#[test]
fn the_scan_reports_raw_writes_and_ignores_accounted_ones() {
    let source = "fn a() {\n    room.entities.set_hp(0, 1.);\n    actors\n        .set_energy(0, 1.);\n    actors.set_hp_accounted(0, 1., reason);\n}\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [2, 4]);
}

#[test]
fn the_scan_ignores_tests_comments_and_strings_but_not_code_after_them() {
    let source = "// a.set_hp(0, 1.)\nconst A: &str = \".set_vitals(\";\n#[cfg(test)]\nmod tests {\n    fn b() { a.set_hp(0, 1.); }\n}\n#[test]\nfn standalone_test() { a.set_hp(0, 1.); }\nfn c() { a.set_vitals(0, v); }\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [9]);
}

#[test]
fn production_respawn_writes_have_known_owners() {
    assert_known_owners(
        &RESPAWN_OWNERS,
        true,
        |source| call_violations(source, &RESPAWN_CALLS),
        "respawn timer written outside audited owners; emit LifecycleEvent::Death or \
         ProgressionEvent::RespawnTimer and register the owner",
    );
}

#[test]
fn production_pending_regen_writes_have_known_owners() {
    assert_known_owners(
        &PENDING_REGEN_OWNERS,
        false,
        pending_regen_writes,
        "pending_hp_regen / pending_energy_regen written outside audited owners; \
         ensure every accumulated point flushes on the 1 Hz pulse and before level-up",
    );
}

#[test]
fn the_pending_regen_scan_reports_writes_and_ignores_reads() {
    let source = [
        "clock.pending_hp_regen += 1.5;",
        "clock.pending_energy_regen = 0.;",
        "std::mem::take(&mut clock.pending_hp_regen);",
        "let x = clock.pending_hp_regen;",
        "let y = world.entities.pending_hp_regen(0);",
        "if clock.pending_energy_regen == 0. {}",
    ]
    .join("\n");
    let lines: Vec<usize> = pending_regen_writes(&source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [1, 2, 3]);
}

#[test]
fn production_growth_calls_have_known_owners() {
    assert_known_owners(
        &GROWTH_OWNERS,
        true,
        |source| call_violations(source, &GROWTH_CALLS),
        "actor growth helper called outside audited owners; emit ProgressionEvent::Level \
         (or the matching tier/setup event) and register the owner",
    );
}

#[test]
fn production_cooldown_writes_have_known_owners() {
    assert_known_owners(
        &COOLDOWN_OWNERS,
        true,
        cooldown_writes,
        "ability cooldown written outside audited owners; ensure the cast or cooldown \
         reduction event replicates the deadline change and register the owner",
    );
}

#[test]
fn the_cooldown_scan_reports_writes_and_ignores_reads() {
    let source = [
        "self.entities.cooldown_mut(i)[0] = tick;",
        "rt.cooldown[slot.idx()] = ready;",
        "rt.cooldown[0] -= cut;",
        "if self.tick < rt.cooldown[slot.idx()] {}",
        "let rem = rt.cooldown[0].saturating_sub(tick);",
        "self.cooldown = cooldown;",
    ]
    .join("\n");
    let lines: Vec<usize> = cooldown_writes(&source)
        .iter()
        .map(|found| found.line)
        .collect();
    assert_eq!(lines, [1, 2, 3]);
}

#[test]
fn production_control_status_writes_have_known_owners() {
    assert_known_owners(
        &CONTROL_STATUS_OWNERS,
        true,
        |source| call_violations(source, &CONTROL_STATUS_CALLS),
        "crowd-control / slow status written outside audited owners; ensure ecs/buffs.rs \
         or a dedicated event replicates the effect and register the owner",
    );
}

#[test]
fn production_special_silent_reasons_have_known_owners() {
    assert_known_owners(
        &SPECIAL_SILENT_REASON_OWNERS,
        true,
        |source| call_violations(source, &SPECIAL_SILENT_REASON_TOKENS),
        "non-event SilentVitalsReason / SilentProgressionReason used outside audited owners; \
         prefer emitting an explicit simulation event instead of adding a new silent reason",
    );
}

const SUBJECT: usize = 0;
const ENEMY: usize = 1;
const ALLY: usize = 2;
/// Long enough for a cast's windup and flight.
const GRANT_LIMIT_TICKS: u64 = 5 * TICK_HZ;
/// Longer than any shield in the game.
const EXPIRY_LIMIT_TICKS: u64 = 30 * TICK_HZ;

#[derive(Clone, Copy, Debug)]
enum ShieldGrant {
    /// Cast an ability on the caster.
    OwnCast(AbilitySlot),
    /// Cast an ability on a teammate, who gets the shield.
    AllyCast(AbilitySlot),
    /// Cast an ability on the ground under the enemy.
    PointCast(AbilitySlot),
    /// Open a self-cast recast window, then recast on the enemy's position (Varya B).
    RecastPoint(AbilitySlot),
    ReflexBlock,
    Item(BasicItem),
    /// Hold the item and lose enough health for it to react.
    Burst(BasicItem),
    /// Activate the starter Healing Flask in an ARAL layout (pulsed path).
    HealingFlask,
    /// Activate the starter Healing Flask in a Blitz layout (continuous path).
    BlitzHealingFlask,
    /// Attack an enemy hero in ARAL to trigger native Reim Frostguard fortified health.
    AralBasicAttack,
    /// Wait for Solo Rise backdoor protection on an outer turret.
    SoloRiseBackdoor,
    /// Wait for Solo Rise backdoor protection on a 5v5 Armory (VainNode).
    SoloRiseArmoryBackdoor,
    /// Kill a 5v5 Healing Treant and wait for its barrier orb to land.
    HealingTreant,
}

/// A running match that checks every actor's shield after each step.
struct ShieldTrial {
    world: World,
    name: String,
    holder_override: Option<usize>,
}

impl ShieldTrial {
    fn start(hero: &str, grant: ShieldGrant) -> Self {
        let data = GameData::builtin();
        let world = match grant {
            ShieldGrant::HealingFlask | ShieldGrant::AralBasicAttack => {
                let mut w = World::from_data(51, 6, data).unwrap();
                w.use_six_human_roster().unwrap();
                w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                w.enable_builtin_hero_kits();
                for (seat, name) in [(SUBJECT, hero), (ENEMY, "Ringo"), (ALLY, "Catherine")] {
                    w.select_hero(seat, name, data).unwrap();
                }
                w.use_aral_lane().unwrap();
                for seat in 0..6 {
                    w.entities[seat].bot = false;
                    w.entities.set_level(seat, 12);
                    w.entities.set_ability_ranks(seat, [3, 3, 2]);
                    w.entities.set_max_energy(seat, 2000.);
                    w.entities.set_energy(seat, 2000.);
                    w.entities.set_max_hp(seat, 5000.);
                    w.entities.set_hp(seat, 4000.);
                    w.entities.set_gold(seat, 20_000);
                }
                w
            }
            ShieldGrant::BlitzHealingFlask => {
                let mut w = World::from_data(51, 6, data).unwrap();
                w.use_six_human_roster().unwrap();
                w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                w.enable_builtin_hero_kits();
                for (seat, name) in [(SUBJECT, hero), (ENEMY, "Ringo"), (ALLY, "Catherine")] {
                    w.select_hero(seat, name, data).unwrap();
                }
                w.use_blitz().unwrap();
                for seat in 0..6 {
                    w.entities[seat].bot = false;
                    w.entities.set_level(seat, 12);
                    w.entities.set_ability_ranks(seat, [3, 3, 2]);
                    w.entities.set_max_energy(seat, 2000.);
                    w.entities.set_energy(seat, 2000.);
                    w.entities.set_max_hp(seat, 5000.);
                    w.entities.set_hp(seat, 4000.);
                    w.entities.set_gold(seat, 20_000);
                }
                w
            }
            ShieldGrant::SoloRiseBackdoor
            | ShieldGrant::SoloRiseArmoryBackdoor
            | ShieldGrant::HealingTreant => {
                let mut w = World::from_data(51, 10, data).unwrap();
                w.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
                w.enable_builtin_hero_kits();
                w.select_hero(SUBJECT, hero, data).unwrap();
                w.use_sovereigns_rise_5v5(Some(data)).unwrap();
                w.configure_solo_rise_owner(SUBJECT);
                for seat in 0..10 {
                    w.entities[seat].bot = false;
                    w.entities.set_level(seat, 12);
                    w.entities.set_max_energy(seat, 2000.);
                    w.entities.set_energy(seat, 2000.);
                    w.entities.set_max_hp(seat, 5000.);
                    w.entities.set_hp(seat, 4000.);
                }
                w
            }
            _ => {
                let mut w = World::from_data(51, 3, data).unwrap();
                w.assign_teams(&[0, 1, 0]).unwrap();
                w.enable_builtin_hero_kits();
                if matches!(grant, ShieldGrant::Item(BasicItem::Aegis)) {
                    w.use_catalog_store(StoreSettings::Five);
                }
                for (seat, name) in [(SUBJECT, hero), (ENEMY, "Ringo"), (ALLY, "Catherine")] {
                    w.select_hero(seat, name, data).unwrap();
                    w.entities[seat].bot = false;
                    w.entities.set_level(seat, 12);
                    w.entities.set_ability_ranks(seat, [3, 3, 2]);
                    w.entities.set_max_energy(seat, 2000.);
                    w.entities.set_energy(seat, 2000.);
                    w.entities.set_max_hp(seat, 5000.);
                    w.entities.set_hp(seat, 4000.);
                    w.entities.set_gold(seat, 20_000);
                }
                w
            }
        };
        let mut trial = Self {
            world,
            name: format!("{hero} {grant:?}"),
            holder_override: None,
        };
        // Shops only sell at the base, so buy before walking out.
        let instance = match grant {
            ShieldGrant::ReflexBlock => Some(trial.buy(BasicItem::ReflexBlock)),
            ShieldGrant::Item(item) | ShieldGrant::Burst(item) => Some(trial.buy(item)),
            _ => None,
        };
        match grant {
            ShieldGrant::HealingFlask
            | ShieldGrant::BlitzHealingFlask
            | ShieldGrant::AralBasicAttack => {
                for (seat, x) in [(SUBJECT, 0.), (ENEMY, 2.), (ALLY, -2.)] {
                    trial
                        .world
                        .entities
                        .set_position(seat, Position { x, y: 0. });
                }
            }
            ShieldGrant::SoloRiseBackdoor
            | ShieldGrant::SoloRiseArmoryBackdoor
            | ShieldGrant::HealingTreant => {}
            _ => {
                for seat in [SUBJECT, ENEMY, ALLY] {
                    let x = 24. + 2. * seat as f32;
                    trial
                        .world
                        .entities
                        .set_position(seat, Position { x, y: 0. });
                }
            }
        }
        trial.use_grant(grant, instance);
        for _ in 0..GRANT_LIMIT_TICKS {
            if trial.holder().is_some() {
                break;
            }
            trial.step();
        }
        assert!(trial.holder().is_some(), "{} grants a shield", trial.name);
        if matches!(grant, ShieldGrant::AralBasicAttack) {
            let subject = trial.world.entities[SUBJECT].id;
            let enemy = trial.world.entities[ENEMY].id;
            let _ = trial.world.command(subject, Command::Stop);
            let _ = trial.world.command(enemy, Command::Stop);
        }
        trial
    }

    fn use_grant(&mut self, grant: ShieldGrant, instance: Option<u32>) {
        let subject = self.world.entities[SUBJECT].id;
        let enemy = self.world.entities[ENEMY].id;
        let ally = self.world.entities[ALLY].id;
        let cast = |slot, target| Command::Cast { slot, target };
        let command = match grant {
            ShieldGrant::OwnCast(slot) => cast(slot, CastTarget::SelfCast),
            ShieldGrant::AllyCast(slot) => cast(slot, CastTarget::Entity(ally)),
            ShieldGrant::PointCast(slot) => {
                cast(slot, CastTarget::Point(self.world.entities.position(ENEMY)))
            }
            ShieldGrant::RecastPoint(slot) => {
                self.world
                    .command(subject, cast(slot, CastTarget::SelfCast))
                    .unwrap();
                self.step();
                let target = CastTarget::Point(self.world.entities.position(ENEMY));
                self.world.command(subject, cast(slot, target)).unwrap();
                return;
            }
            ShieldGrant::ReflexBlock => Command::ActivateReflexBlock {
                instance: instance.unwrap(),
            },
            ShieldGrant::Item(_) => Command::ActivateItem {
                instance: instance.unwrap(),
                target: ItemTarget::SelfCast,
            },
            ShieldGrant::Burst(_) => {
                self.world.entities.set_max_hp(SUBJECT, 250.);
                self.world.entities.set_hp(SUBJECT, 250.);
                self.world.command(enemy, Command::Attack(subject)).unwrap();
                return;
            }
            ShieldGrant::HealingFlask | ShieldGrant::BlitzHealingFlask => {
                // Seat 0 holds its starter Healing Flask at instance 2000.
                Command::ActivateHealingFlask { instance: 2000 }
            }
            ShieldGrant::AralBasicAttack => {
                self.world.command(subject, Command::Attack(enemy)).unwrap();
                return;
            }
            ShieldGrant::SoloRiseBackdoor => {
                let tower = self
                    .world
                    .entities
                    .iter()
                    .position(|e| e.kind == Kind::Tower && e.team == 1)
                    .expect("enemy 5v5 tower");
                self.holder_override = Some(tower);
                return;
            }
            ShieldGrant::SoloRiseArmoryBackdoor => {
                let armory = self
                    .world
                    .entities
                    .iter()
                    .position(|e| e.kind == Kind::Armory && e.team == 1)
                    .expect("enemy 5v5 armory");
                // Clear enemy towers so the Armory can also die cleanly during the lethal check.
                for idx in 0..self.world.entities.len() {
                    if self.world.entities[idx].kind == Kind::Tower
                        && self.world.entities[idx].team == 1
                    {
                        self.world.entities.set_hp(idx, 0.);
                    }
                }
                self.holder_override = Some(armory);
                return;
            }
            ShieldGrant::HealingTreant => {
                self.world.tick = CAMP_SPAWN_TICK - 1;
                self.step();
                let treant = self
                    .world
                    .entities
                    .iter()
                    .position(|e| e.type_id == EntityTemplate::HealingTreant.as_raw())
                    .expect("Healing Treant spawned");
                let treant_id = self.world.entities[treant].id;
                let origin = self.world.entities.position(treant);
                self.world.entities.set_position(
                    SUBJECT,
                    Position {
                        x: origin.x + 1.5,
                        y: origin.y,
                    },
                );
                self.world.entities.set_hp(treant, 1.);
                self.world
                    .command(subject, Command::Attack(treant_id))
                    .unwrap();
                self.holder_override = Some(SUBJECT);
                return;
            }
        };
        // Some heroes must first earn the ability's cost by attacking.
        for _ in 0..EXPIRY_LIMIT_TICKS {
            match self.world.command(subject, command) {
                Ok(()) => return,
                Err("insufficient resource") => {
                    self.world.command(subject, Command::Attack(enemy)).unwrap();
                    self.step();
                }
                Err(error) => panic!("{}: {error}", self.name),
            }
        }
        panic!("{} never earned its cost", self.name);
    }

    fn buy(&mut self, item: BasicItem) -> u32 {
        let subject = self.world.entities[SUBJECT].id;
        self.world.purchase(subject, item).unwrap();
        self.world.entities[SUBJECT]
            .inventory
            .iter()
            .find(|held| held.kind == item)
            .unwrap()
            .instance
    }

    fn check(&self) {
        if let Err(error) = self.world.verify_shield_states_synced() {
            panic!("{}: {error}", self.name);
        }
    }

    fn step(&mut self) {
        self.world.step();
        self.check();
    }

    fn shield(&self, index: usize) -> f32 {
        let state = self.world.entities.shield_state(index);
        state.barrier + state.fortified_health
    }

    fn holder(&self) -> Option<usize> {
        if let Some(index) = self.holder_override {
            return (self.shield(index) > 0.).then_some(index);
        }
        [SUBJECT, ALLY, ENEMY]
            .into_iter()
            .find(|&index| self.shield(index) > 0.)
    }
}

#[test]
fn shield_states_stay_synced_from_grant_to_death() {
    let sources = [
        ("Alpha", ShieldGrant::OwnCast(AbilitySlot::C)),
        ("Hero016", ShieldGrant::OwnCast(AbilitySlot::C)),
        ("Phinn", ShieldGrant::OwnCast(AbilitySlot::B)),
        ("Sanfeng", ShieldGrant::OwnCast(AbilitySlot::A)),
        ("Lorelai", ShieldGrant::AllyCast(AbilitySlot::C)),
        ("Adagio", ShieldGrant::OwnCast(AbilitySlot::C)),
        ("Ardan", ShieldGrant::AllyCast(AbilitySlot::A)),
        ("Yates", ShieldGrant::PointCast(AbilitySlot::C)),
        ("Varya", ShieldGrant::RecastPoint(AbilitySlot::B)),
        ("Ringo", ShieldGrant::ReflexBlock),
        ("Ringo", ShieldGrant::Item(BasicItem::Crucible)),
        ("Ringo", ShieldGrant::Item(BasicItem::Aegis)),
        ("Ringo", ShieldGrant::Burst(BasicItem::SlumberingHusk)),
        ("Ringo", ShieldGrant::HealingFlask),
        ("Ringo", ShieldGrant::BlitzHealingFlask),
        ("Reim", ShieldGrant::AralBasicAttack),
        ("Ringo", ShieldGrant::SoloRiseBackdoor),
        ("Ringo", ShieldGrant::SoloRiseArmoryBackdoor),
        ("Ringo", ShieldGrant::HealingTreant),
    ];
    let failed: Vec<String> = sources
        .into_iter()
        .filter(|&(hero, grant)| {
            std::panic::catch_unwind(|| live_and_die_shielded(hero, grant)).is_err()
        })
        .map(|(hero, grant)| format!("{hero} {grant:?}"))
        .collect();
    assert!(failed.is_empty(), "failed for {failed:?}");
}

fn live_and_die_shielded(hero: &str, grant: ShieldGrant) {
    // Absorb a hit, then let whatever is left run out.
    let mut trial = ShieldTrial::start(hero, grant);
    let holder = trial.holder().unwrap();
    let id = trial.world.entities[holder].id;
    trial.world.apply_true_damage(id, 1.);
    trial.check();
    if matches!(
        grant,
        ShieldGrant::SoloRiseBackdoor | ShieldGrant::SoloRiseArmoryBackdoor
    ) {
        // Contest the enemy structure with an opposing lane minion so backdoor drops cleanly.
        let tower_pos = trial.world.entities.position(holder);
        let _ = trial.world.practice_spawn_wave();
        let minion_idx = trial
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 0)
            .expect("team 0 lane minion");
        trial.world.entities.set_position(minion_idx, tower_pos);
    }
    for _ in 0..EXPIRY_LIMIT_TICKS {
        if trial.shield(holder) == 0. {
            break;
        }
        trial.step();
    }
    assert_eq!(trial.shield(holder), 0., "{} runs out", trial.name);

    // Die while shielded.
    let mut trial = ShieldTrial::start(hero, grant);
    let holder = trial.holder().unwrap();
    let id = trial.world.entities[holder].id;
    trial.world.apply_true_damage(id, 1_000_000.);
    trial.check();
    trial.step();
    if trial.world.entities.hp(holder) <= 0. {
        assert_eq!(trial.shield(holder), 0., "{} dies with it", trial.name);
    }
    for _ in 0..TICK_HZ {
        trial.step();
    }
}

fn aral_accounting_world(hero: &str) -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(77, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    for seat in 0..6 {
        world
            .select_hero(seat, if seat == SUBJECT { hero } else { "Ringo" }, data)
            .unwrap();
    }
    world.use_aral_lane().unwrap();
    for seat in 0..6 {
        world.entities[seat].bot = false;
        world.entities.set_gold(seat, 20_000);
    }
    world
}

#[test]
fn baptiste_fragments_credit_only_actual_healing_even_at_the_cap() {
    use halcyon_sim::{CombatEvent, Event, HealKind, ProgressionEvent, Reap};
    for (talent, crystal, nominal) in [
        (false, false, 38.),
        (false, true, 42.5),
        (true, false, 17.1),
    ] {
        let mut world = aral_accounting_world("Baptiste");
        let id = world.entities[SUBJECT].id;
        if talent {
            world
                .set_named_talent(
                    id,
                    Some(("Talent_Baptiste_TheReaper", std::num::NonZeroU8::MIN)),
                    GameData::builtin(),
                )
                .unwrap();
        }
        if crystal {
            world.purchase(id, BasicItem::CrystalBit).unwrap();
        }
        world
            .entities
            .set_position(SUBJECT, Position { x: 0., y: 4. });
        world
            .entities
            .set_position(ENEMY, Position { x: 1., y: 4. });
        world.entities.set_max_hp(ENEMY, 10000.);
        world.entities.set_hp(ENEMY, 10000.);
        let max = world.entities.max_hp(SUBJECT);
        let mut hp = max - 2.5 * nominal;
        world.entities.set_hp(SUBJECT, hp);
        let victim = world.entities[ENEMY].id;
        world.command(id, Command::Attack(victim)).unwrap();
        let mut hits = 0;
        let mut fragments = 0;
        let mut clipped = false;
        for _ in 0..10 * TICK_HZ {
            let mut credited = 0.;
            let mut fragment = false;
            for event in world.step() {
                match event {
                    Event::Combat(CombatEvent::Damage { source, target, .. })
                        if (source, target) == (id, victim) =>
                    {
                        hits += 1
                    }
                    Event::Combat(CombatEvent::BaptisteReap {
                        actor,
                        change: Reap::Fragment { heal, .. },
                    }) if actor == id => {
                        assert!(!fragment);
                        assert!((heal - nominal).abs() < 0.001);
                        fragment = true;
                        fragments += 1;
                    }
                    Event::Combat(CombatEvent::Heal {
                        target,
                        amount,
                        kind: HealKind::SoulFragment,
                        ..
                    }) if target == id => {
                        credited += amount;
                    }
                    Event::Progression(ProgressionEvent::HealthRegenerated {
                        id: actor,
                        delta,
                    }) if actor == id => hp += delta,
                    _ => {}
                }
            }
            let expected = if fragment {
                nominal.min((max - hp).max(0.))
            } else {
                0.
            };
            assert!(
                (credited - expected).abs() < 0.01,
                "tick {}: {credited} != {expected}",
                world.tick
            );
            clipped |= credited > 0. && credited < nominal - 0.01;
            hp += credited;
            let observed = world.entities.hp(SUBJECT) - world.entities.pending_hp_regen(SUBJECT);
            assert!(
                (observed - hp).abs() < 0.01,
                "tick {}: {observed} != {hp}",
                world.tick
            );
            if hits == 5 {
                break;
            }
        }
        assert_eq!(hits, 5);
        assert_eq!(fragments, if talent { 5 } else { 4 });
        assert!(clipped);
        assert_eq!(world.baptiste_souls(id), 4);
    }
}

#[test]
fn war_treads_wearer_swap_retires_only_the_previous_grant() {
    use halcyon_sim::{CombatEvent, Event, SimBuffKind};
    let mut world = aral_accounting_world("Ringo");
    let recipient = world.entities[SUBJECT].id;
    let wearers = [ALLY, 4].map(|seat| {
        let id = world.entities[seat].id;
        let instance = world
            .purchase(id, BasicItem::WarTreads)
            .unwrap()
            .granted
            .instance;
        (id, instance)
    });
    for (seat, x) in [(SUBJECT, 0.), (ALLY, 1.), (4, -1.)] {
        world.entities.set_position(seat, Position { x, y: 4. });
    }
    world.tick = halcyon_sim::ARAL_PREP_TICKS + halcyon_sim::ARAL_STAGE_SPEED_TICKS;
    for _ in 0..TICK_HZ {
        world.step();
    }
    let start = world.tick;
    let baseline = world.actor_move_speed_snapshot(SUBJECT).effective;
    let mut active = None;
    let mut removals = Vec::new();
    let mut sources = Vec::new();
    for elapsed in 0..=4 * TICK_HZ {
        if elapsed == 0 || elapsed == TICK_HZ {
            let (actor, instance) = wearers[usize::from(elapsed != 0)];
            world
                .command(
                    actor,
                    Command::ActivateItem {
                        instance,
                        target: ItemTarget::SelfCast,
                    },
                )
                .unwrap();
        }
        for event in world.step() {
            match event {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.target == recipient && buff.kind == SimBuffKind::WarTreadsSpeed =>
                {
                    assert!(active.is_none(), "old wearer still active");
                    assert_eq!(buff.remaining_seconds, 3.);
                    active = Some((buff.source, buff.instance, elapsed + 3 * TICK_HZ));
                    sources.push(buff.source);
                }
                Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out,
                }) if target == recipient
                    && active.is_some_and(|(_, handle, _)| handle == instance) =>
                {
                    active = None;
                    removals.push((elapsed, timed_out));
                }
                _ => {}
            }
        }
        let current: Vec<_> = world
            .active_actor_buffs(recipient)
            .into_iter()
            .filter(|b| b.kind == SimBuffKind::WarTreadsSpeed)
            .collect();
        if let Some((source, instance, until)) = active {
            assert_eq!(current.len(), 1);
            assert_eq!((current[0].source, current[0].instance), (source, instance));
            assert_eq!(
                current[0].remaining_seconds,
                (start + until - world.tick) as f32 / TICK_HZ as f32
            );
            assert!(
                world.actor_move_speed_snapshot(SUBJECT).effective > baseline,
                "{elapsed} {baseline} {:?}",
                world.actor_move_speed_snapshot(SUBJECT)
            );
        } else {
            assert!(current.is_empty());
            assert_eq!(world.actor_move_speed_snapshot(SUBJECT).effective, baseline);
        }
    }
    assert_eq!(sources, wearers.map(|(id, _)| id));
    assert_eq!(removals, [(TICK_HZ, false), (4 * TICK_HZ - 1, true)]);
}

#[path = "support/ledger.rs"]
mod ledger;

mod sequences {
    use super::{
        ledger::{Arena, Duel},
        *,
    };
    use halcyon_sim::{
        CombatEvent, Event, HeroAbilityEvent, ImpactEffect, ItemEvent, ProgressionEvent,
    };

    fn prepare(hero: &str) -> World {
        let mut w = aral_accounting_world(hero);
        w.entities.set_ability_ranks(0, [1, 1, 0]);
        w.entities.set_hp(0, 300.);
        w
    }

    fn lane(mut w: World, hero: &str) -> Duel {
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_position(1, Position { x: 2., y: 4. });
        Duel::new(w, Arena::Aral, hero)
    }

    fn damage(d: &mut Duel, amount: f32) {
        let events = d.world.apply_true_damage(d.heroes[0].actor_id, amount);
        d.check(&events);
    }

    #[test]
    fn flask_and_potion_overlap_during_two_spells() {
        let mut w = prepare("Adagio");
        let id = w.entities[0].id;
        let potion = w.purchase(id, BasicItem::HalcyonPotion).unwrap().granted;
        let mut d = lane(w, "Adagio");
        d.cast(AbilitySlot::A, CastTarget::Entity(id));
        let mut casts = vec![];
        let mut pulses = 0;
        for step in 0..7 * TICK_HZ {
            if step == 10 {
                d.world
                    .command(
                        id,
                        Command::ActivateItem {
                            instance: potion.instance,
                            target: ItemTarget::SelfCast,
                        },
                    )
                    .unwrap();
                d.world.activate_healing_flask(id, 2000).unwrap();
            }
            if step == TICK_HZ {
                d.cast(AbilitySlot::B, CastTarget::SelfCast);
            }
            for event in d.step() {
                match event {
                    Event::Combat(CombatEvent::CastReleased { slot, .. }) => casts.push(slot),
                    Event::Item(ItemEvent::FlaskPulse { .. }) => pulses += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(casts, [AbilitySlot::A, AbilitySlot::B]);
        assert!(pulses > 1 && d.paid[0].hp_gained > 200. && d.paid[0].energy_gained > 0.);
        assert_eq!(d.heroes[0].barrier, 0.);
    }

    #[test]
    fn reim_reflex_break_spends_barrier_then_fortification_before_hp() {
        let mut w = prepare("Reim");
        let id = w.entities[0].id;
        let block = w.purchase(id, BasicItem::ReflexBlock).unwrap().granted;
        let mut d = lane(w, "Reim");
        d.world
            .command(id, Command::Attack(d.heroes[1].actor_id))
            .unwrap();
        for _ in 0..TICK_HZ {
            d.step();
            if d.heroes[0].fortified_health > 0. {
                break;
            }
        }
        d.world.command(id, Command::Stop).unwrap();
        d.world
            .command(
                id,
                Command::ActivateReflexBlock {
                    instance: block.instance,
                },
            )
            .unwrap();
        d.step();
        let h = d.heroes[0];
        assert!(h.barrier > 0. && h.fortified_health > 0.);
        damage(&mut d, h.barrier + h.fortified_health * 2. + 10.);
        assert!((d.paid[0].barrier_absorbed - h.barrier).abs() < 0.001);
        assert!((d.paid[0].fortified_absorbed - h.fortified_health).abs() < 0.001);
        assert!((d.heroes[0].hp - h.hp + h.fortified_health + 10.).abs() < 0.001);
    }

    #[test]
    fn lethal_hit_cancels_flask_and_respawn_refills_after_dead_growth() {
        let mut d = lane(prepare("Ringo"), "Ringo");
        let id = d.heroes[0].actor_id;
        d.world.activate_healing_flask(id, 2000).unwrap();
        d.step();
        damage(&mut d, 5000.);
        assert_eq!((d.paid[0].deaths, d.heroes[0].barrier), (1, 0.));
        let xp = d.world.native_xp_required(d.heroes[0].level).unwrap() - d.heroes[0].xp;
        let award = d.world.award_mode_pace(37, xp);
        d.check(&award);
        assert_eq!((d.paid[0].levels_gained, d.paid[0].gold_gained), (1, 37));
        assert_eq!(d.heroes[0].hp, 0.);
        for _ in 0..60 * TICK_HZ {
            assert!(
                !d.step().iter().any(
                    |e| matches!(e,Event::Item(ItemEvent::FlaskPulse{actor,..}) if *actor==id)
                )
            );
            if d.paid[0].respawns > 0 {
                break;
            }
        }
        assert_eq!(d.paid[0].respawns, 1);
        let h = d.heroes[0];
        assert_eq!((h.hp, h.energy), (h.max_hp, h.max_energy));
    }

    #[test]
    fn potion_receipts_and_periodic_income_survive_mid_second_damage() {
        for arena in Arena::ALL {
            let mut w = arena.world();
            let id = w.entities[0].id;
            w.entities.set_gold(0, 20_000);
            let potion = w.purchase(id, BasicItem::HalcyonPotion).unwrap().granted;
            w.entities.set_position(0, Position { x: 0., y: 4. });
            w.entities.set_energy(0, 10.);
            w.entities.set_hp(0, 250.);
            w.tick = 45 * TICK_HZ;
            let mut d = Duel::new(w, arena, "Ringo");
            d.world
                .command(
                    id,
                    Command::ActivateItem {
                        instance: potion.instance,
                        target: ItemTarget::SelfCast,
                    },
                )
                .unwrap();
            for t in 0..6 * TICK_HZ {
                d.step();
                if t == 7 || t == 31 {
                    damage(&mut d, 50.);
                }
            }
            let c = d.paid[0];
            assert!(
                c.hp_gained > 100. && c.energy_gained > 0. && c.gold_gained > 0 && c.xp_gained > 0.,
                "{arena:?} {c:?}"
            );
        }
    }

    #[test]
    fn skaarf_unpaid_burn_fraction_survives_caster_death() {
        let mut d = lane(prepare("Hero010"), "Hero010");
        let id = d.heroes[0].actor_id;
        d.cast(
            AbilitySlot::A,
            CastTarget::Point(d.world.entities.position(1)),
        );
        let mut ticks = vec![];
        let mut refresh = None;
        for t in 0..8 * TICK_HZ {
            if t == 2 * TICK_HZ {
                d.world
                    .command(id, Command::Attack(d.heroes[1].actor_id))
                    .unwrap();
            }
            for e in d.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    effect,
                    ..
                }) = e
                    && source == id
                    && target == d.heroes[1].actor_id
                {
                    if effect == ImpactEffect::SkaarfBurn {
                        ticks.push((d.world.tick, amount));
                    } else if t >= 2 * TICK_HZ && refresh.is_none() {
                        refresh = Some(d.world.tick);
                        damage(&mut d, 5000.);
                    }
                }
            }
        }
        assert_eq!(d.paid[0].deaths, 1);
        let tail = ticks.pop().unwrap();
        assert_eq!(tail.0, refresh.unwrap() + 4 * TICK_HZ);
        let fraction = tail.0 - ticks.last().unwrap().0;
        assert!((1..TICK_HZ / 2).contains(&fraction), "{ticks:?} {tail:?}");
        assert!((tail.1 - ticks[0].1 * fraction as f32 / (TICK_HZ / 2) as f32).abs() < 0.0001);
    }

    #[test]
    fn arc_recursion_expires_after_another_ability_spends_its_refund() {
        let mut d = lane(prepare("Varya"), "Varya");
        let id = d.heroes[0].actor_id;
        d.cast(AbilitySlot::B, CastTarget::SelfCast);
        let mut expires = None;
        let mut spear = false;
        for t in 0..4 * TICK_HZ {
            if t == 4 {
                d.world
                    .command(id, Command::MoveTo(Position { x: 4., y: 4. }))
                    .unwrap();
            }
            if t == TICK_HZ {
                d.cast(
                    AbilitySlot::A,
                    CastTarget::Point(d.world.entities.position(1)),
                );
            }
            if expires == Some(d.world.tick + 1) {
                assert!(d.heroes[0].barrier > 0.);
            }
            for e in d.step() {
                match e {
                    Event::HeroAbility(HeroAbilityEvent::VaryaArcHit { energy, .. }) => {
                        assert!(energy > 0.);
                        expires = Some(d.world.tick + 2 * TICK_HZ);
                    }
                    Event::Combat(CombatEvent::CastReleased {
                        slot: AbilitySlot::A,
                        ..
                    }) => spear = true,
                    _ => {}
                }
            }
        }
        assert!(expires.is_some() && spear);
        assert_eq!(d.heroes[0].barrier, 0.);
    }

    #[test]
    fn baron_basic_attack_advances_only_the_running_jump_timer() {
        let mut d = lane(prepare("Baron"), "Baron");
        let id = d.heroes[0].actor_id;
        d.cast(AbilitySlot::B, CastTarget::Point(Position { x: 1., y: 4. }));
        for _ in 0..2 * TICK_HZ {
            d.step();
        }
        let mut clocks = d.world.actor_cooldowns(id).unwrap();
        assert!(clocks[1] > d.world.tick);
        d.world
            .command(id, Command::Attack(d.heroes[1].actor_id))
            .unwrap();
        let mut cuts = 0;
        for _ in 0..3 * TICK_HZ {
            for event in d.step() {
                if let Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
                    source,
                    slot,
                    seconds,
                }) = event
                {
                    assert_eq!((source, slot, seconds), (id, AbilitySlot::B, 1.5));
                    clocks[1] -= 3 * TICK_HZ / 2;
                    cuts += 1;
                }
            }
            assert_eq!(d.world.actor_cooldowns(id), Some(clocks));
        }
        assert!(cuts > 0);
    }

    #[test]
    fn fold_clockwork_publishes_the_actual_cut_on_spitfire_impact() {
        let mut w = Arena::HalcyonFold.world_with_heroes(&[(0, "Hero010")]);
        let id = w.entities[0].id;
        w.entities.set_gold(0, 20_000);
        w.purchase(id, BasicItem::Clockwork).unwrap();
        w.entities.set_ability_ranks(0, [1, 0, 0]);
        for (i, x) in [(0, 0.), (1, 4.)] {
            w.entities.set_position(i, Position { x, y: 4. });
        }
        let mut d = Duel::new(w, Arena::HalcyonFold, "Hero010");
        d.cast(
            AbilitySlot::A,
            CastTarget::Point(d.world.entities.position(1)),
        );
        let mut cuts = vec![];
        for _ in 0..2 * TICK_HZ {
            let before = d.world.actor_cooldowns(id).unwrap()[0];
            for e in d.step() {
                if let Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
                    source,
                    slot,
                    seconds,
                }) = e
                {
                    let after = d.world.actor_cooldowns(id).unwrap()[0];
                    assert_eq!((source, slot), (id, AbilitySlot::A));
                    assert!(after < before);
                    assert_eq!(seconds, (before - after) as f32 / TICK_HZ as f32);
                    cuts.push(seconds);
                }
            }
        }
        assert_eq!(cuts.len(), 1);
    }

    fn energy_credits(events: &[Event], actor: u32) -> Vec<(f32, f32)> {
        events
            .iter()
            .filter_map(|event| match *event {
                Event::Progression(ProgressionEvent::EnergyRestored { id, amount, energy })
                    if id == actor =>
                {
                    Some((amount, energy))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn passive_energy_at_a_small_cap_reports_only_the_clamped_gain() {
        for arena in [Arena::HalcyonFold, Arena::SovereignsRise] {
            for cap in [0.5, 1., 1.5] {
                let mut w = arena.world();
                w.entities.set_position(0, Position::default());
                w.entities.set_max_energy(0, cap);
                w.entities.set_energy(0, 0.25);
                let mut d = Duel::new(w, arena, "Ringo");
                for tick in 1..=2 * TICK_HZ {
                    let credits = energy_credits(&d.step(), d.heroes[0].actor_id);
                    let pulse = (tick == TICK_HZ).then_some((cap - 0.25, cap));
                    assert_eq!(credits, pulse.as_slice(), "{arena:?} tick {tick}");
                }
                assert_eq!(d.heroes[0].energy, cap);
                assert_eq!(d.world.entities.pending_energy_regen(0), 0.);
            }
        }
    }

    #[test]
    fn passive_energy_matches_the_primary_pool_of_every_playable_hero() {
        let heroes: Vec<_> = halcyon_data::playable_hero_ability_profiles()
            .map(|profile| profile.hero_id)
            .collect();
        for arena in [Arena::HalcyonFold, Arena::SovereignsRise] {
            for group in heroes.chunks(arena.seats()) {
                let roster: Vec<_> = group.iter().copied().enumerate().collect();
                let mut w = arena.world_with_heroes(&roster);
                for &(seat, _) in &roster {
                    w.entities.set_position(seat, Position::default());
                    w.entities.set_energy(seat, 0.);
                }
                let events: Vec<_> = (0..TICK_HZ).flat_map(|_| w.step()).collect();
                for (seat, hero) in roster {
                    let unit = GameData::builtin().full_unit(hero).unwrap();
                    let expected = unit.energy_regen.min(unit.energy);
                    let credits = energy_credits(&events, w.entities[seat].id);
                    // c65272bb #9822..9976 already splits recovery before
                    // the first gold/XP pair. Check all ten running balances.
                    let balance = if arena == Arena::SovereignsRise && hero == "Varya" {
                        let mut total = 0.;
                        let pulses = [(); 10].map(|_| {
                            let gain = f32::from_bits(0x40666667);
                            total += gain;
                            (gain, total)
                        });
                        assert_eq!(expected, 36.);
                        assert_eq!(credits, pulses);
                        total
                    } else {
                        let pulse = (expected > 0.).then_some((expected, expected));
                        assert_eq!(credits, pulse.as_slice(), "{arena:?} {hero}");
                        expected
                    };
                    assert_eq!(w.entities.energy(seat), balance, "{arena:?} {hero}");
                    assert_eq!(w.entities.pending_energy_regen(seat), 0.);
                }
            }
        }
    }

    fn near_cap(arena: Arena, hero: &str, items: &[BasicItem]) -> Duel {
        let mut w = arena.world_with_heroes(&[(0, hero)]);
        let actor = w.entities[0].id;
        for &item in items {
            w.purchase(actor, item).unwrap();
        }
        w.entities.set_position(0, Position::default());
        w.entities.set_hp(0, w.entities.max_hp(0) - 0.125);
        w.entities.set_energy(0, w.entities.max_energy(0) - 0.25);
        Duel::new(w, arena, hero)
    }

    fn capped_pulse(arena: Arena, hero: &str, due: u64) {
        check_capped_pulse(near_cap(arena, hero, &[]), due);
    }

    #[test]
    fn rise_banner_does_not_overcredit_inara_at_full_health() {
        check_capped_pulse(
            near_cap(
                Arena::SovereignsRise,
                "Inara",
                &[BasicItem::StormguardBanner],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_banner_keeps_the_normal_whole_second_caps() {
        check_capped_pulse(
            near_cap(Arena::HalcyonFold, "Inara", &[BasicItem::StormguardBanner]),
            TICK_HZ,
        );
    }

    #[test]
    fn rise_two_crystal_bits_keep_varyas_split_cap() {
        check_capped_pulse(
            near_cap(Arena::SovereignsRise, "Varya", &[BasicItem::CrystalBit; 2]),
            2,
        );
    }

    #[test]
    fn blitz_two_crystal_bits_keep_varyas_whole_second_cap() {
        check_capped_pulse(
            near_cap(Arena::Blitz, "Varya", &[BasicItem::CrystalBit; 2]),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_reim_battery_caps_energy_without_overhealing() {
        check_capped_pulse(
            near_cap(Arena::HalcyonFold, "Reim", &[BasicItem::EnergyBattery]),
            TICK_HZ,
        );
    }

    #[test]
    fn rise_gwen_health_component_does_not_split_energy_regen() {
        check_capped_pulse(
            near_cap(Arena::SovereignsRise, "Gwen", &[BasicItem::Oakheart]),
            TICK_HZ,
        );
    }

    #[test]
    fn blitz_phinn_caps_both_item_expanded_pools_on_one_pulse() {
        check_capped_pulse(
            near_cap(
                Arena::Blitz,
                "Phinn",
                &[BasicItem::Oakheart, BasicItem::EnergyBattery],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_joule_caps_both_pools_after_a_mixed_purchase() {
        check_capped_pulse(
            near_cap(
                Arena::HalcyonFold,
                "Joule",
                &[BasicItem::Oakheart, BasicItem::EnergyBattery],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn rise_ringo_caps_the_new_energy_pool_without_a_second_credit() {
        check_capped_pulse(
            near_cap(Arena::SovereignsRise, "Ringo", &[BasicItem::EnergyBattery]),
            TICK_HZ,
        );
    }

    #[test]
    fn blitz_grace_caps_the_health_upgrade_and_base_energy_together() {
        check_capped_pulse(
            near_cap(Arena::Blitz, "Grace", &[BasicItem::Oakheart]),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_baptiste_caps_both_upgraded_pools_on_one_pulse() {
        check_capped_pulse(
            near_cap(
                Arena::HalcyonFold,
                "Baptiste",
                &[BasicItem::EnergyBattery, BasicItem::Oakheart],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn rise_magnus_clamps_regen_after_stacking_two_batteries() {
        check_capped_pulse(
            near_cap(
                Arena::SovereignsRise,
                "Magnus",
                &[BasicItem::EnergyBattery; 2],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn blitz_karas_stops_at_the_upgraded_health_cap() {
        check_capped_pulse(
            near_cap(Arena::Blitz, "Karas", &[BasicItem::Oakheart; 2]),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_celeste_caps_the_energy_upgrade_and_base_health_together() {
        check_capped_pulse(
            near_cap(Arena::HalcyonFold, "Celeste", &[BasicItem::EnergyBattery]),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_yates_recovers_only_the_missing_health_after_damage() {
        let mut d = near_cap(Arena::HalcyonFold, "Yates", &[]);
        damage(&mut d, 0.25);
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp - 0.375);
        for _ in 0..2 * TICK_HZ {
            d.step();
        }
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert_eq!(d.paid[0].energy_gained, 0.25);
    }

    #[test]
    fn rise_vox_clamps_both_pools_after_battery_and_crystal_bit() {
        check_capped_pulse(
            near_cap(
                Arena::SovereignsRise,
                "Vox",
                &[BasicItem::EnergyBattery, BasicItem::CrystalBit],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn blitz_ylva_clamps_health_and_energy_after_a_mixed_purchase() {
        check_capped_pulse(
            near_cap(
                Arena::Blitz,
                "Ylva",
                &[BasicItem::Oakheart, BasicItem::EnergyBattery],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn fold_silvernail_stops_credits_after_two_health_components() {
        check_capped_pulse(
            near_cap(
                Arena::HalcyonFold,
                "Silvernail",
                &[BasicItem::Oakheart, BasicItem::Oakheart],
            ),
            TICK_HZ,
        );
    }

    #[test]
    fn rise_flicker_stops_credits_after_two_energy_components() {
        check_capped_pulse(
            near_cap(
                Arena::SovereignsRise,
                "Flicker",
                &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
            ),
            TICK_HZ,
        );
    }

    fn check_capped_pulse(mut d: Duel, due: u64) {
        let actor = d.heroes[0].actor_id;
        for tick in 1..=2 * TICK_HZ {
            let events = d.step();
            let hp: Vec<_> = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Progression(ProgressionEvent::HealthRegenerated { id, delta })
                        if id == actor =>
                    {
                        Some(delta)
                    }
                    _ => None,
                })
                .collect();
            let energy = energy_credits(&events, actor);
            assert_eq!(hp, (tick == due).then_some(0.125).as_slice(), "tick {tick}");
            assert_eq!(
                energy,
                (tick == due)
                    .then_some((0.25, d.heroes[0].max_energy))
                    .as_slice(),
                "tick {tick}"
            );
        }
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
    }

    // A partial recovery can exhaust one pool before the other. Debit
    // between pulses, then reconcile the next credit and a full idle cycle.
    fn staggered_caps(arena: Arena, hero: &str, items: &[BasicItem]) {
        let mut d = near_cap(arena, hero, items);
        let actor = d.heroes[0].actor_id;
        for tick in 1..=3 * TICK_HZ {
            if tick == TICK_HZ + 1 {
                damage(&mut d, 0.25);
            }
            let events = d.step();
            let credits = energy_credits(&events, actor);
            assert_eq!(
                credits,
                (tick == TICK_HZ)
                    .then_some((0.25, d.heroes[0].max_energy))
                    .as_slice()
            );
            let health: Vec<_> = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Progression(ProgressionEvent::HealthRegenerated { id, delta })
                        if id == actor =>
                    {
                        Some(delta)
                    }
                    _ => None,
                })
                .collect();
            let expected = if tick == TICK_HZ {
                Some(0.125)
            } else if tick == 2 * TICK_HZ {
                Some(0.25)
            } else {
                None
            };
            assert_eq!(health, expected.as_slice(), "{arena:?} {hero} tick {tick}");
        }
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert_eq!(d.paid[0].energy_gained, 0.25);
    }

    #[test]
    fn rise_warhawk_staggered_mixed_pools() {
        staggered_caps(
            Arena::SovereignsRise,
            "Warhawk",
            &[BasicItem::Oakheart, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn rise_skye_staggered_stacked_energy() {
        staggered_caps(
            Arena::SovereignsRise,
            "Skye",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn rise_baron_staggered_stacked_health() {
        staggered_caps(
            Arena::SovereignsRise,
            "Baron",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn rise_kestrel_staggered_crystal_and_energy() {
        staggered_caps(
            Arena::SovereignsRise,
            "Kestrel",
            &[BasicItem::CrystalBit, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn fold_varya_staggered_stacked_energy() {
        staggered_caps(
            Arena::HalcyonFold,
            "Varya",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn fold_magnus_staggered_health_and_crystal() {
        staggered_caps(
            Arena::HalcyonFold,
            "Magnus",
            &[BasicItem::Oakheart, BasicItem::CrystalBit],
        );
    }

    #[test]
    fn fold_warhawk_staggered_stacked_health() {
        staggered_caps(
            Arena::HalcyonFold,
            "Warhawk",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn fold_skye_staggered_crystal_and_energy() {
        staggered_caps(
            Arena::HalcyonFold,
            "Skye",
            &[BasicItem::CrystalBit, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_varya_staggered_mixed_pools() {
        staggered_caps(
            Arena::Blitz,
            "Varya",
            &[BasicItem::Oakheart, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_celeste_staggered_stacked_energy() {
        staggered_caps(
            Arena::Blitz,
            "Celeste",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_baron_staggered_crystal_and_energy() {
        staggered_caps(
            Arena::Blitz,
            "Baron",
            &[BasicItem::CrystalBit, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_kestrel_staggered_stacked_health() {
        staggered_caps(
            Arena::Blitz,
            "Kestrel",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn blitz_skye_staggered_health_and_crystal() {
        staggered_caps(
            Arena::Blitz,
            "Skye",
            &[BasicItem::Oakheart, BasicItem::CrystalBit],
        );
    }

    #[test]
    fn rise_ylva_keeps_battery_full_after_health_loss() {
        staggered_caps(Arena::SovereignsRise, "Ylva", &[BasicItem::EnergyBattery]);
    }

    #[test]
    fn rise_kinetic_repays_only_damage_to_expanded_health() {
        staggered_caps(Arena::SovereignsRise, "Kinetic", &[BasicItem::Oakheart]);
    }

    #[test]
    fn rise_gwen_settles_mixed_items_before_second_recovery() {
        staggered_caps(
            Arena::SovereignsRise,
            "Gwen",
            &[BasicItem::CrystalBit, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn fold_kestrel_keeps_both_item_bonuses_through_recovery() {
        staggered_caps(
            Arena::HalcyonFold,
            "Kestrel",
            &[BasicItem::Oakheart, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn fold_anka_recovers_health_without_repaying_energy() {
        staggered_caps(Arena::HalcyonFold, "Anka", &[BasicItem::CrystalBit]);
    }

    #[test]
    fn fold_skaarf_does_not_double_credit_stacked_batteries() {
        staggered_caps(
            Arena::HalcyonFold,
            "Hero010",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_karas_caps_stacked_health_after_delayed_damage() {
        staggered_caps(
            Arena::Blitz,
            "Karas",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn blitz_magnus_keeps_the_expanded_energy_pool_full() {
        staggered_caps(Arena::Blitz, "Magnus", &[BasicItem::EnergyBattery]);
    }

    #[test]
    fn blitz_silvernail_heals_only_the_second_deficit() {
        staggered_caps(
            Arena::Blitz,
            "Silvernail",
            &[BasicItem::CrystalBit, BasicItem::Oakheart],
        );
    }

    #[test]
    fn fold_gwen_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::HalcyonFold,
            "Gwen",
            &[BasicItem::EnergyBattery, BasicItem::Oakheart],
        );
    }

    #[test]
    fn fold_samuel_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::HalcyonFold,
            "Samuel",
            &[BasicItem::EnergyBattery, BasicItem::CrystalBit],
        );
    }

    #[test]
    fn fold_flicker_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::HalcyonFold,
            "Flicker",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn fold_lyra_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::HalcyonFold,
            "Lyra",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn rise_celeste_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::SovereignsRise,
            "Celeste",
            &[BasicItem::Oakheart, BasicItem::CrystalBit],
        );
    }

    #[test]
    fn rise_silvernail_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::SovereignsRise,
            "Silvernail",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn rise_petal_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::SovereignsRise,
            "Petal",
            &[BasicItem::EnergyBattery, BasicItem::Oakheart],
        );
    }

    #[test]
    fn rise_adagio_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::SovereignsRise,
            "Adagio",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn blitz_koshka_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::Blitz,
            "Koshka",
            &[BasicItem::EnergyBattery, BasicItem::Oakheart],
        );
    }

    #[test]
    fn blitz_viola_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::Blitz,
            "Viola",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
    }

    #[test]
    fn blitz_catherine_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::Blitz,
            "Catherine",
            &[BasicItem::Oakheart, BasicItem::CrystalBit],
        );
    }

    #[test]
    fn blitz_samuel_recovers_only_the_second_health_debit() {
        staggered_caps(
            Arena::Blitz,
            "Samuel",
            &[BasicItem::Oakheart, BasicItem::Oakheart],
        );
    }

    #[test]
    fn rise_varya_stops_split_credits_after_both_caps() {
        capped_pulse(Arena::SovereignsRise, "Varya", 2);
    }

    #[test]
    fn rise_baron_clamps_both_pools_without_a_residual_credit() {
        capped_pulse(Arena::SovereignsRise, "Baron", TICK_HZ);
    }

    #[test]
    fn fold_varya_clamps_both_pools_only_on_the_whole_second() {
        capped_pulse(Arena::HalcyonFold, "Varya", TICK_HZ);
    }

    #[test]
    fn blitz_varya_clamps_the_bonus_and_base_in_one_payment() {
        capped_pulse(Arena::Blitz, "Varya", TICK_HZ);
    }

    #[test]
    fn aral_varya_publishes_nominal_split_regen_even_at_the_cap() {
        // ff8a37e1 #7384..87, level four with 512, 459, 472, 477.
        // Replay the native operands against less than one pulse of headroom.
        let mut d = near_cap(
            Arena::Aral,
            "Varya",
            &[
                BasicItem::HeavyPrism,
                BasicItem::CrystalBit,
                BasicItem::EnergyBattery,
                BasicItem::SprintBoots,
            ],
        );
        let actor = d.heroes[0].actor_id;
        assert!(energy_credits(&d.step(), actor).is_empty());
        let events = d.step();
        let credits = energy_credits(&events, actor);
        assert_eq!(
            credits,
            [(f32::from_bits(0x40c3b22d), d.heroes[0].max_energy)]
        );
        let hp: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Progression(ProgressionEvent::HealthRegenerated { id, delta })
                    if id == actor =>
                {
                    Some(delta.to_bits())
                }
                _ => None,
            })
            .collect();
        assert_eq!(hp, [0x3ebf7cee]);
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
        for _ in 0..TICK_HZ {
            assert!(energy_credits(&d.step(), actor).is_empty());
        }
    }

    #[test]
    fn one_point_pool_flushes_partial_regen_before_level_up_or_death() {
        for level_up in [false, true] {
            // Revamp accrues per tick. Interrupt it before the first 1 Hz report.
            let mut w = Arena::HalcyonFold.world();
            w.use_blitz_variant(halcyon_sim::map_blitz::BlitzVariant::Revamp)
                .unwrap();
            w.entities.set_level(0, 1);
            w.entities.set_position(0, Position::default());
            w.entities.set_max_energy(0, 1.);
            w.entities.set_energy(0, 0.);
            let actor = w.entities[0].id;
            w.step();
            let gained = w.entities.energy(0);
            assert!(gained > 0. && gained < 1.);
            assert_eq!(w.entities.pending_energy_regen(0), gained);
            let events = if level_up {
                w.award_mode_pace(0, 1000.)
            } else {
                w.apply_true_damage(actor, w.entities.hp(0))
            };
            let credits = energy_credits(&events, actor);
            assert_eq!(credits, [(gained, gained)], "{events:?}");
            assert_eq!(w.entities.pending_energy_regen(0), 0.);
        }
    }

    #[test]
    fn potion_at_a_one_point_energy_cap_reports_exactly_one_credit() {
        let mut w = prepare("Ringo");
        let id = w.entities[0].id;
        let potion = w.purchase(id, BasicItem::HalcyonPotion).unwrap().granted;
        w.entities.set_max_energy(0, 1.);
        w.entities.set_energy(0, 0.25);
        let mut d = lane(w, "Ringo");
        d.world
            .command(
                id,
                Command::ActivateItem {
                    instance: potion.instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
        let mut amounts = vec![];
        for _ in 0..TICK_HZ {
            for e in d.step() {
                if let Event::Progression(ProgressionEvent::EnergyRestored {
                    id: actor,
                    amount,
                    ..
                }) = e
                    && actor == id
                {
                    amounts.push(amount);
                }
            }
        }
        assert_eq!(amounts, [0.75]);
        assert_eq!(d.heroes[0].energy, 1.);
    }
}

mod encounters {
    use super::{
        ledger::{self, Arena, Roster},
        *,
    };
    use halcyon_data::CombatChildTemplate as Child;
    use halcyon_sim::{
        AssistShare, CombatEvent, Event, HeroAbilityEvent, ImpactEffect, ItemEvent, LifecycleEvent,
        ObjectiveEvent, ProgressionEvent, RewardSource, TurretEffect,
    };

    fn step(w: &mut World, roster: &mut Roster) -> Vec<Event> {
        let events = w.step();
        roster.check(w, &events);
        events
    }

    fn cast(w: &mut World, slot: AbilitySlot, target: CastTarget) {
        w.command(w.entities[0].id, Command::Cast { slot, target })
            .unwrap();
    }

    #[test]
    fn solo_crystal_treant_pays_energy_once_per_recovery_pulse() {
        use halcyon_sim::map_5v5::TreantRewardChange;
        let arena = Arena::SovereignsRise;
        let mut w = arena.world();
        w.configure_solo_rise_owner(0);
        w.tick = CAMP_SPAWN_TICK - 1;
        w.step();
        let i = w
            .entities
            .iter()
            .position(|e| e.type_id == EntityTemplate::CrystalTreant.as_raw())
            .unwrap();
        let id = w.entities[i].id;
        let origin = w.entities.position(i);
        w.entities.set_position(
            0,
            Position {
                x: origin.x + 1.8,
                ..origin
            },
        );
        w.entities.set_hp(i, 1.);
        w.entities.set_energy(0, 0.);
        w.entities.set_hp(0, 300.);
        let mut roster = Roster::observe(&w, arena, "Ringo");
        w.command(1, Command::Attack(id)).unwrap();
        let mut death = None;
        let mut pulses = Vec::new();
        for _ in 0..18 * TICK_HZ {
            for e in step(&mut w, &mut roster) {
                match e {
                    Event::Lifecycle(LifecycleEvent::Death {
                        id: victim,
                        killer: 1,
                    }) if victim == id => death = Some(w.tick),
                    Event::Objective(ObjectiveEvent::TreantReward {
                        actor: 1,
                        source,
                        change: TreantRewardChange::Pulse { hp, energy },
                    }) if source == id => {
                        assert!(hp > 0. && energy > 0.);
                        pulses.push(w.tick - death.unwrap());
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            pulses,
            (0..15).map(|n| 18 + n * TICK_HZ).collect::<Vec<_>>()
        );
    }

    #[test]
    fn fortress_fortification_pays_half_the_hit_while_wolves_are_alive() {
        let mut duel = ledger::Duel::new(ledger::field("Fortress"), Arena::Aral, "Fortress");
        duel.cast(AbilitySlot::C, CastTarget::SelfCast);
        let events = duel.world.step();
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Cast {
                    source: 1,
                    slot: AbilitySlot::C,
                    ..
                })
            )),
            "{events:?}"
        );
        // Rank-one Attack of the Pack grants 300 for ten seconds.
        duel.heroes[0].fortified_health = 300.;
        duel.check(&events);
        assert_eq!(
            duel.world
                .entities
                .iter()
                .filter(|e| e.type_id == Child::FortressMinion.as_raw())
                .count(),
            3
        );
        let before = duel.heroes[0].hp;
        let hit = duel.world.apply_true_damage(1, 200.);
        duel.check(&hit);
        assert_eq!(duel.heroes[0].hp, before - 100.);
        assert_eq!(duel.heroes[0].fortified_health, 200.);
        assert_eq!(duel.paid[0].fortified_absorbed, 100.);
    }

    #[test]
    fn ghostwing_barrier_absorbs_before_hp_and_survives_on_unhit_allies() {
        let arena = Arena::SovereignsRise;
        let mut w = arena.world();
        w.tick = halcyon_sim::map_5v5::GHOSTWING_SPAWN_TICK - 1;
        w.step();
        let id = w.ghostwing_status().unwrap().0.unwrap();
        let i = w.entities.gameplay_index(id).unwrap();
        w.entities.set_position(0, w.entities.position(i));
        w.entities.set_hp(i, 1.);
        let mut roster = Roster::observe(&w, arena, "Ringo");
        w.command(1, Command::Attack(id)).unwrap();
        let captured = (0..2 * TICK_HZ).any(|_| {
            step(&mut w, &mut roster).contains(&Event::Objective(
                ObjectiveEvent::GhostwingCaptured { team: 0 },
            ))
        });
        assert!(captured);
        let shield = w.entities.shield_state(1).barrier;
        let hp = w.entities.hp(1);
        assert!(shield >= 300.);
        let events = w.apply_true_damage(2, shield + 30.);
        roster.check(&w, &events);
        assert_eq!(w.entities.hp(1), hp - 30.);
        assert_eq!(w.entities.shield_state(1).barrier, 0.);
        assert_eq!(w.entities.shield_state(2).barrier, shield);
    }

    #[test]
    fn solo_rise_turret_shield_pulses_then_spills_exact_excess_into_hp() {
        let arena = Arena::SovereignsRise;
        let mut w = arena.world();
        w.configure_solo_rise_owner(0);
        let i = w
            .entities
            .iter()
            .position(|e| e.team == 1 && e.type_id == EntityTemplate::OuterTurret5v5.as_raw())
            .unwrap();
        let id = w.entities[i].id;
        let hp = w.entities.hp(i);
        let mut roster = Roster::observe(&w, arena, "Ringo");
        let mut barrier = 0_f32;
        for tick in 1..=8 * TICK_HZ {
            step(&mut w, &mut roster);
            if tick >= 5 * TICK_HZ / 2 && tick.is_multiple_of(TICK_HZ / 2) {
                barrier = (barrier + 150.).min(1500.);
            }
            assert_eq!(w.entities.shield_state(i).barrier, barrier, "tick {tick}");
            assert_eq!(w.entities.hp(i), hp);
        }
        for (damage, left, loss) in [(200., 1300., 0.), (1330., 0., 30.)] {
            let events = w.apply_true_damage(id, damage);
            roster.check(&w, &events);
            assert_eq!(w.entities.shield_state(i).barrier, left);
            assert_eq!(w.entities.hp(i), hp - loss);
        }
    }

    #[test]
    fn aral_turret_ramp_caps_then_resets_without_an_extra_hit() {
        let mut w = Arena::Aral.world();
        w.tick = 30 * TICK_HZ;
        let tower = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + 15;
        let i = w.entities.gameplay_index(tower).unwrap();
        let p = w.entities.position(i);
        w.entities.set_max_hp(0, 5000.);
        w.entities.set_hp(0, 5000.);
        w.entities.set_position(
            0,
            Position {
                x: p.x - 5.,
                y: p.y,
            },
        );
        w.entities.set_order(i, Command::Attack(1));
        let mut roster = Roster::observe(&w, Arena::Aral, "Ringo");
        let mut shots = Vec::new();
        let mut grants = Vec::new();
        for _ in 0..8 * TICK_HZ {
            for e in step(&mut w, &mut roster) {
                match e {
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target: 1,
                        amount,
                        ..
                    }) if source == tower => shots.push(amount),
                    Event::Combat(CombatEvent::AralTurret {
                        tower: id,
                        change: TurretEffect::Amplify { stacks, delta, .. },
                    }) if id == tower => grants.push((stacks, delta)),
                    _ => {}
                }
            }
            if shots.len() == 3 {
                break;
            }
        }
        assert_eq!(grants, [(1, 0.625), (2, 0.625), (2, 0.)]);
        assert_eq!(shots.len(), 3);
        for (amount, mult) in shots.iter().zip([1., 1.625, 2.25]) {
            assert!((amount - shots[0] * mult).abs() < 0.001);
        }
        w.entities.set_position(0, Position::default());
        for elapsed in 1..=4 * TICK_HZ {
            let events = step(&mut w, &mut roster);
            assert!(!events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::Damage { source, target: 1, .. }) if *source == tower
            )));
            let reset = events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::AralTurret { tower: id, change: TurretEffect::Reset { .. } })
                    if *id == tower
            ));
            assert_eq!(reset, elapsed == 4 * TICK_HZ);
        }
    }

    #[test]
    fn trap_detonates_once_revealing_and_damaging_only_enemies() {
        let mut w = Arena::Aral.world();
        w.entities.set_gold(0, 5000);
        let instance = w
            .purchase(1, BasicItem::ScoutTrap)
            .unwrap()
            .granted
            .instance;
        let p = Position { x: 0., y: 5. };
        for i in [0, 1, 2, 3] {
            w.entities.set_position(i, p);
        }
        w.command(1, Command::DeployScoutTrap { instance }).unwrap();
        let trap = *w.vision_devices().next().unwrap();
        assert!(w.sees_scout_device(0, &trap));
        let mut roster = Roster::observe(&w, Arena::Aral, "Ringo");
        let mut reveals = Vec::new();
        let mut hits = Vec::new();
        for _ in 0..4 * TICK_HZ {
            for e in step(&mut w, &mut roster) {
                match e {
                    Event::Item(ItemEvent::ScoutTrapReveal { device, target, .. })
                        if device == trap.id =>
                    {
                        reveals.push(target)
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target,
                        effect: ImpactEffect::ScoutTrap,
                        amount,
                        ..
                    }) => {
                        assert!(amount > 0.);
                        hits.push(target);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(reveals, [2, 4]);
        assert_eq!(hits, reveals);
        assert!(w.vision_devices().all(|v| v.id != trap.id));
    }

    #[test]
    fn opposing_cam_reveals_a_hidden_device_and_only_the_attacker_is_paid() {
        let mut w = Arena::Aral.world();
        let point = Position { x: 0., y: 5. };
        let deploy = Command::DeployVisionTotem {
            point,
            instance: halcyon_sim::AralStarter::VisionTotem.grant().instance,
        };
        for i in [0, 1] {
            w.entities.set_position(i, point);
        }
        w.command(2, deploy).unwrap();
        w.tick = 79 * TICK_HZ;
        let cam = *w.vision_devices().next().unwrap();
        assert!(!w.sees_scout_cam(0, &cam));
        w.command(1, deploy).unwrap();
        assert!(w.sees_scout_cam(0, &cam));
        let mut roster = Roster::observe(&w, Arena::Aral, "Ringo");
        w.command(1, Command::Attack(cam.id)).unwrap();
        let mut rewards = Vec::new();
        for _ in 0..7 * TICK_HZ {
            for e in step(&mut w, &mut roster) {
                if let Event::Progression(ProgressionEvent::GoldAward {
                    id,
                    amount,
                    reward: RewardSource::ScoutCam { device },
                }) = e
                {
                    rewards.push((id, amount, device));
                }
            }
        }
        assert_eq!(rewards, [(1, 5, cam.id)]);
        assert!(!w.has_scout_cam_sight(1, point));
    }

    #[test]
    fn munion_kill_grants_xp_without_a_lane_gold_award() {
        let mut w = ledger::field("Petal");
        let mut roster = Roster::observe(&w, Arena::Aral, "Petal");
        let origin = w.entities.position(0);
        cast(&mut w, AbilitySlot::A, CastTarget::Point(origin));
        for _ in 0..2 * TICK_HZ {
            step(&mut w, &mut roster);
        }
        let id = w
            .entities
            .iter()
            .find(|e| e.type_id == Child::PetalMinion.as_raw())
            .unwrap()
            .id;
        w.command(2, Command::Attack(id)).unwrap();
        for _ in 0..8 * TICK_HZ {
            let events = step(&mut w, &mut roster);
            if events.contains(&Event::Lifecycle(LifecycleEvent::Death { id, killer: 2 })) {
                assert!(events.iter().any(|e| matches!(e,
                    Event::Progression(ProgressionEvent::XpGain { id: 2, amount, .. }) if *amount > 0.
                )), "{events:?}");
                assert!(!events.iter().any(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::GoldAward {
                        reward: RewardSource::LaneLastHit | RewardSource::Bounty,
                        ..
                    })
                )));
                return;
            }
        }
        panic!("munion never died");
    }

    #[test]
    fn sigil_heals_an_ally_and_damages_two_enemies_before_exhaustion() {
        let mut w = ledger::field("Lyra");
        let p = w.entities.position(1);
        w.entities.set_position(2, p);
        w.entities.set_hp(2, 100.);
        let mut roster = Roster::observe(&w, Arena::Aral, "Lyra");
        cast(&mut w, AbilitySlot::A, CastTarget::Point(p));
        let mut hits = std::collections::BTreeSet::new();
        let mut healed = false;
        let mut exhausted = 0;
        for _ in 0..8 * TICK_HZ {
            for e in step(&mut w, &mut roster) {
                match e {
                    Event::HeroAbility(HeroAbilityEvent::LyraSigilDrain {
                        source: 1,
                        exhausted: true,
                        ..
                    }) => exhausted += 1,
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target,
                        effect: ImpactEffect::LyraSigilPulse { .. },
                        ..
                    }) => {
                        hits.insert(target);
                    }
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target: 3,
                        amount,
                        ..
                    }) if amount > 0. => healed = true,
                    _ => {}
                }
            }
        }
        assert_eq!(hits.into_iter().collect::<Vec<_>>(), [2, 4]);
        assert!(healed);
        assert_eq!(exhausted, 1);
        assert!(
            !w.active_combat_children()
                .any(|c| c.template == Child::LyraSigil)
        );
    }

    #[test]
    fn two_contributors_split_one_assist_pool_on_the_finishing_attack() {
        let mut w = ledger::field("Ringo");
        w.tick = 30 * TICK_HZ;
        w.entities.set_hp(1, 170.);
        for i in [2, 4] {
            w.entities.set_position(i, Position { x: 0., y: 5. });
        }
        let mut roster = Roster::observe(&w, Arena::Aral, "Ringo");
        for attacker in [3, 5, 1] {
            w.command(attacker, Command::Attack(2)).unwrap();
            let events = (0..2*TICK_HZ).map(|_| step(&mut w, &mut roster))
                .find(|events| events.iter().any(|e| matches!(e,
                    Event::Combat(CombatEvent::Damage { source, target: 2, .. }) if *source == attacker
                )))
                .expect("each attacker must land a hit");
            w.command(attacker, Command::Stop).unwrap();
            if attacker != 1 {
                assert!(w.entities.hp(1) > 0.);
                continue;
            }
            assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Death {
                id: 2,
                killer: 1
            })));
            let assists: Vec<_> = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Progression(ProgressionEvent::Assist { id, share, gold }) => {
                        Some((id, share, gold))
                    }
                    _ => None,
                })
                .collect();
            // Each helper receives half of the 187.5 first-blood assist pool.
            assert_eq!(
                assists,
                [
                    (3, AssistShare::Half, Some(93.75)),
                    (5, AssistShare::Half, Some(93.75)),
                ]
            );
        }
    }

    #[test]
    fn consecutive_deaths_restore_both_pools_once_per_life_in_every_arena() {
        for arena in Arena::ALL {
            let mut w = arena.world();
            w.tick = 60 * TICK_HZ;
            w.entities.set_energy(0, 1.);
            let mut roster = Roster::observe(&w, arena, "Ringo");
            for _ in 0..2 {
                w.entities.set_position(0, Position { x: 0., y: 5. });
                let events = w.apply_true_damage(1, 100_000.);
                roster.check(&w, &events);
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(
                            e,
                            Event::Lifecycle(LifecycleEvent::Death { id: 1, .. })
                        ))
                        .count(),
                    1,
                    "{arena:?}"
                );
                let deadline = w.entities.respawn_tick(0);
                assert!((w.tick + 1..=w.tick + 60 * TICK_HZ).contains(&deadline));
                let mut respawns = 0;
                while w.tick < deadline {
                    respawns += step(&mut w, &mut roster)
                        .iter()
                        .filter(|e| {
                            matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id: 1, .. }))
                        })
                        .count();
                }
                assert_eq!(respawns, 1, "{arena:?}");
                assert_eq!(w.entities.hp(0), w.entities.max_hp(0));
                assert_eq!(w.entities.energy(0), w.entities.max_energy(0));
            }
        }
    }
}

mod recovery {
    use super::{
        ledger::{self, Arena, Duel, Roster},
        *,
    };
    use halcyon_sim::{
        CombatEvent, EquipmentHeal, Event, HealKind, HeroAbilityEvent, ItemEvent, LifecycleEvent,
        ProgressionEvent,
    };

    fn equipped(hero: &str, item: BasicItem, missing: f32) -> Duel {
        let mut w = aral_accounting_world(hero);
        w.purchase(1, item).unwrap();
        w.entities.set_hp(0, w.entities.max_hp(0) - missing);
        w.entities.set_position(0, Position { x: 0., y: 5. });
        w.entities.set_position(1, Position { x: 2., y: 5. });
        Duel::new(w, Arena::Aral, hero)
    }

    fn first_vamp(d: &mut Duel) -> (f32, Vec<f32>, f32) {
        d.world.command(1, Command::Attack(2)).unwrap();
        for _ in 0..2 * TICK_HZ {
            let events = d.step();
            let mut shown = vec![];
            let mut actual = vec![];
            let mut damage = 0.;
            for e in events {
                match e {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        ..
                    }) => damage += amount,
                    Event::Combat(CombatEvent::Heal {
                        target: 1,
                        kind: HealKind::Lifesteal,
                        ..
                    }) => panic!("separate lifesteal alongside equipment vamp"),
                    Event::Item(ItemEvent::EquipmentHeal {
                        actor: 1,
                        kind: EquipmentHeal::Vampirism,
                        amount,
                    }) => shown.push(amount),
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target: 1,
                        amount,
                        kind: HealKind::Equipment(EquipmentHeal::Vampirism),
                        ..
                    }) => actual.push(amount),
                    _ => {}
                }
            }
            if !shown.is_empty() {
                assert_eq!(shown.len(), 1);
                assert!(damage > 0.);
                return (shown[0], actual, damage);
            }
            assert!(actual.is_empty());
        }
        panic!("no equipment vamp");
    }

    #[test]
    fn full_health_displays_vamp_but_never_credits_the_ledger() {
        let mut d = equipped("Ringo", BasicItem::BarbedNeedle, 0.);
        let (display, credits, _) = first_vamp(&mut d);
        assert!(display > 0.);
        assert!(credits.is_empty());
        assert_eq!(d.paid[0].hp_gained, 0.);
    }

    #[test]
    fn near_full_serpent_mask_credits_only_the_missing_fraction() {
        let mut d = equipped("Ringo", BasicItem::SerpentMask, 0.25);
        let (display, credits, _) = first_vamp(&mut d);
        assert!(display > 0.25);
        assert_eq!(credits, [0.25]);
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
    }

    #[test]
    fn bloodsong_and_barbed_needle_publish_one_combined_equipment_heal() {
        let mut d = equipped("Glaive", BasicItem::BarbedNeedle, 300.);
        d.world.entities.set_ability_ranks(0, [1, 1, 1]);
        d.world.command(2, Command::Attack(1)).unwrap();
        assert!((0..2 * TICK_HZ).any(|_| d.step().iter().any(|e| matches!(
            e,
            Event::HeroAbility(HeroAbilityEvent::BloodsongStack {
                source: 1,
                attack_source: 2,
                stacks: 1,
                ..
            })
        ))));
        d.world.command(2, Command::Stop).unwrap();
        let (display, credits, damage) = first_vamp(&mut d);
        let mut control = equipped("Glaive", BasicItem::BarbedNeedle, 300.);
        let (needle, _, base) = first_vamp(&mut control);
        // ARAL 02 #28434..38: one grant at the sum of the two rates.
        assert!((display / damage - needle / base - 0.012).abs() < 0.000001);
        assert_eq!(credits.len(), 1);
        assert!((credits[0] - display).abs() < 0.0001);
        assert!(display > 0.);
    }

    fn shimmer(host: u32, missing: f32) -> (Vec<u32>, Vec<(u32, f32)>) {
        let mut w = ledger::field("Idris");
        w.set_named_talent(
            1,
            Some((
                "Talent_Idris_ShimmerHeal",
                std::num::NonZeroU8::new(5).unwrap(),
            )),
            GameData::builtin(),
        )
        .unwrap();
        w.entities.set_position(2, Position { x: 1., y: 5. });
        w.entities.set_hp(0, w.entities.max_hp(0) - missing);
        w.entities.set_hp(2, w.entities.max_hp(2) - missing * 2.);
        let mut roster = Roster::observe(&w, Arena::Aral, "Idris");
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(host),
            },
        )
        .unwrap();
        let mut shown = vec![];
        let mut credits = vec![];
        for _ in 0..TICK_HZ {
            let events = w.step();
            roster.check(&w, &events);
            for e in events {
                match e {
                    Event::HeroAbility(HeroAbilityEvent::IdrisHeal {
                        source: 1,
                        target,
                        amount,
                    }) => {
                        assert!(amount > missing);
                        shown.push(target);
                    }
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target,
                        amount,
                        kind: HealKind::ShimmerStrike,
                        ..
                    }) => credits.push((target, amount)),
                    _ => {}
                }
            }
        }
        (shown, credits)
    }

    #[test]
    fn ally_shimmer_clamps_host_and_caster_separately() {
        let (shown, credits) = shimmer(3, 10.);
        assert_eq!(shown, [3, 1]);
        assert_eq!(credits, [(3, 20.), (1, 10.)]);
    }

    #[test]
    fn hostile_shimmer_only_heals_the_caster() {
        let (shown, credits) = shimmer(2, 20.);
        assert_eq!(shown, [1]);
        assert_eq!(credits, [(1, 20.)]);
    }

    #[test]
    fn full_health_shimmer_displays_two_heals_without_hp_income() {
        let (shown, credits) = shimmer(3, 0.);
        assert_eq!(shown, [3, 1]);
        assert!(credits.is_empty());
    }

    #[test]
    fn lifespring_displays_pulses_while_dead_without_shortening_respawn() {
        let mut d = equipped("Ringo", BasicItem::Lifespring, 100.);
        d.world.tick = 60 * TICK_HZ;
        let events = d.world.apply_true_damage(1, 100_000.);
        d.check(&events);
        assert_eq!(d.paid[0].deaths, 1);
        let until = d.world.entities.respawn_tick(0);
        let mut count = 0;
        let mut map_pulses = 0.;
        assert!((d.world.tick + 1..=d.world.tick + 60 * TICK_HZ).contains(&until));
        while d.world.tick + 1 < until {
            for e in d.step() {
                // ARAL 06 #11523..27 includes nominal map regen on dead actors.
                if let Event::Progression(ProgressionEvent::HealthRegenerated { id: 1, delta }) = e
                {
                    map_pulses += delta;
                }
                assert!(!matches!(
                    e,
                    Event::Combat(CombatEvent::Heal { target: 1, .. })
                ));
                if let Event::Item(ItemEvent::LifespringPulse {
                    actor: 1,
                    during_respawn,
                    amount,
                }) = e
                {
                    assert!(during_respawn && amount > 0.);
                    count += 1;
                }
            }
            assert_eq!(d.heroes[0].hp, 0.);
        }
        assert!(count > 0 && map_pulses > 0.);
        assert_eq!(d.paid[0].hp_gained, map_pulses);
        assert!(
            d.step()
                .iter()
                .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id: 1, .. })))
        );
    }

    #[test]
    fn dead_aral_energy_reports_do_not_charge_the_next_life() {
        let mut w = ledger::field("Ringo");
        w.tick = 60 * TICK_HZ;
        w.entities.set_energy(0, 10.);
        let mut d = Duel::new(w, Arena::Aral, "Ringo");
        let events = d.world.apply_true_damage(1, 100_000.);
        d.check(&events);
        let mut pulses = 0;
        for _ in 0..3 * TICK_HZ {
            for e in d.step() {
                if let Event::Progression(ProgressionEvent::EnergyRestored {
                    id: 1, amount, ..
                }) = e
                {
                    assert!(amount > 0.);
                    pulses += 1;
                }
            }
            assert_eq!(d.heroes[0].energy, 10.);
        }
        assert!(pulses > 0);
        assert_eq!(d.paid[0].respawns, 0);
    }

    #[test]
    fn reim_two_hits_share_one_fortification_pool_without_reusing_absorption() {
        let mut d = Duel::new(ledger::field("Reim"), Arena::Aral, "Reim");
        d.world.command(1, Command::Attack(2)).unwrap();
        for _ in 0..2 * TICK_HZ {
            d.step();
            if d.heroes[0].fortified_health > 0. {
                break;
            }
        }
        let fort = d.heroes[0].fortified_health;
        assert!(fort > 0.);
        let hp = d.heroes[0].hp;
        for (hit, left) in [(fort, fort / 2.), (fort + 10., 0.)] {
            let events = d.world.apply_true_damage(1, hit);
            d.check(&events);
            assert_eq!(d.heroes[0].fortified_health, left);
        }
        assert_eq!(d.paid[0].fortified_absorbed, fort);
        assert!((d.heroes[0].hp - (hp - fort - 10.)).abs() < 0.001);
    }

    #[test]
    fn lethal_julias_gift_shows_before_death_without_reviving_ardan() {
        let mut w = ledger::field("Ardan");
        w.tick = 50 * TICK_HZ;
        w.entities.set_hp(0, 1.);
        let mut d = Duel::new(w, Arena::Aral, "Ardan");
        let events = d.world.apply_true_damage(1, 100.);
        d.check(&events);
        let gift=events.iter().position(|e| matches!(e,Event::HeroAbility(HeroAbilityEvent::JuliasGift{source:1,amount,..}) if *amount>0.)).unwrap();
        let death = events
            .iter()
            .position(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id: 1, .. })))
            .unwrap();
        assert!(gift < death);
        assert_eq!((d.heroes[0].hp, d.paid[0].hp_gained), (0., 0.));
    }

    #[test]
    fn flask_energy_and_healing_stop_at_independent_caps() {
        let mut w = ledger::field("Ringo");
        w.entities.set_hp(0, w.entities.max_hp(0) - 0.5);
        w.entities.set_energy(0, w.entities.max_energy(0) - 0.25);
        let mut d = Duel::new(w, Arena::Aral, "Ringo");
        d.world.activate_healing_flask(1, 2000).unwrap();
        let mut shown = 0.;
        let mut pulses = vec![];
        let start = d.heroes[0].energy;
        for _ in 0..6 * TICK_HZ {
            for e in d.step() {
                if let Event::Item(ItemEvent::FlaskPulse {
                    actor: 1,
                    energy,
                    heal,
                    ..
                }) = e
                {
                    shown += heal;
                    if energy > 0. {
                        pulses.push(energy);
                    }
                }
            }
        }
        // ARAL 01 #9921..10922 publishes the operand even at the cap.
        assert_eq!(pulses.len(), 17);
        assert!(pulses.iter().all(|&n| n == pulses[0] && n > 0.25));
        assert_eq!(d.heroes[0].energy - start, 0.25);
        assert_eq!(d.heroes[0].energy, d.heroes[0].max_energy);
        assert!(shown > 0.5);
        assert_eq!(d.paid[0].hp_gained, 0.5);
        assert_eq!(d.heroes[0].barrier, 0.);
    }

    #[test]
    fn absorbed_scout_trap_still_reveals_its_only_victim() {
        let mut w = aral_accounting_world("Ringo");
        let trap = w.purchase(2, BasicItem::ScoutTrap).unwrap().granted;
        for seat in 0..2 {
            w.entities.set_position(seat, Position { x: 0., y: 5. });
        }
        w.command(
            2,
            Command::DeployScoutTrap {
                instance: trap.instance,
            },
        )
        .unwrap();
        let mut d = Duel::new(w, Arena::Aral, "Ringo");
        d.world.activate_healing_flask(1, 2000).unwrap();
        let mut reveals = vec![];
        let mut hits = 0;
        for _ in 0..4 * TICK_HZ {
            for e in d.step() {
                match e {
                    Event::Item(ItemEvent::ScoutTrapReveal { target, .. }) => reveals.push(target),
                    Event::Combat(CombatEvent::Damage {
                        target: 1,
                        effect: halcyon_sim::ImpactEffect::ScoutTrap,
                        presentation: Some(p),
                        ..
                    }) => {
                        assert!(p.absorbed > 0.);
                        assert_eq!(p.unclamped_hp_damage, 0.);
                        hits += 1;
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(reveals, [1]);
        assert_eq!(hits, 1);
        assert_eq!(d.heroes[0].hp, d.heroes[0].max_hp);
    }
}

mod dead_inventory {
    use super::ledger::{Arena, Duel};
    use super::*;
    use halcyon_sim::{Event, ItemEvent, LifecycleEvent};

    fn fallen(hero: &str, equipped: &[BasicItem]) -> Duel {
        fallen_with_balance(hero, equipped, None)
    }

    fn fallen_with_balance(hero: &str, equipped: &[BasicItem], balance: Option<u32>) -> Duel {
        let mut w = aral_accounting_world(hero);
        for &item in equipped {
            w.purchase(1, item).unwrap();
        }
        if let Some(gold) = balance {
            w.entities.set_gold(0, gold);
        }
        w.tick = 60 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_energy(0, 10.);
        let mut d = Duel::new(w, Arena::Aral, hero);
        let lethal = d.world.apply_true_damage(1, 100_000.);
        d.check(&lethal);
        assert_eq!(d.paid[0].deaths, 1);
        assert_eq!(d.heroes[0].hp, 0.);
        d
    }

    fn upgrade(d: &mut Duel, item: BasicItem, component: BasicItem) {
        let deadline = d.world.entities.respawn_tick(0);
        let receipt = d.world.purchase(1, item).unwrap();
        assert_eq!(
            receipt
                .consumed
                .iter()
                .filter(|used| used.kind == component)
                .count(),
            1
        );
        d.check(&[Event::Item(ItemEvent::Purchase(receipt))]);
        assert_eq!(d.world.entities.respawn_tick(0), deadline);
        assert_eq!(d.heroes[0].hp, 0.);
    }

    fn respawn(d: &mut Duel) {
        let deadline = d.world.entities.respawn_tick(0);
        assert!((d.world.tick + 1..=d.world.tick + 60 * TICK_HZ).contains(&deadline));
        while d.world.tick + 1 < deadline {
            d.step();
            assert_eq!(d.heroes[0].hp, 0.);
            assert_eq!(d.paid[0].respawns, 0);
        }
        let events = d.step();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Respawn { id: 1, .. })))
        );
        let h = d.heroes[0];
        assert_eq!((h.hp, h.energy), (h.max_hp, h.max_energy));
        assert_eq!((h.barrier, h.fortified_health), (0., 0.));
        d.step();
        assert_eq!(d.paid[0].respawns, 1);
    }

    #[test]
    fn dead_shard_upgrade_consumes_only_one_copy_for_broken_myth() {
        let mut d = fallen(
            "Celeste",
            &[
                BasicItem::PiercingShard,
                BasicItem::PiercingShard,
                BasicItem::EclipsePrism,
            ],
        );
        let before = d.heroes[0];
        upgrade(&mut d, BasicItem::BrokenMyth, BasicItem::PiercingShard);
        let inventory = &d.world.entities[0].inventory;
        assert_eq!(
            inventory
                .iter()
                .filter(|i| i.kind == BasicItem::PiercingShard)
                .count(),
            1
        );
        assert!(!inventory.iter().any(|i| i.kind == BasicItem::EclipsePrism));
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (before.max_hp, before.max_energy)
        );
        respawn(&mut d);
    }

    #[test]
    fn dead_bonesaw_upgrade_and_sale_leave_no_spear_or_salvo() {
        let mut d = fallen("SAW", &[BasicItem::PiercingSpear, BasicItem::BlazingSalvo]);
        let before = d.heroes[0];
        upgrade(&mut d, BasicItem::Bonesaw, BasicItem::PiercingSpear);
        sell(&mut d, BasicItem::Bonesaw);
        assert!(d.world.entities[0].inventory.iter().all(|i| !matches!(
            i.kind,
            BasicItem::PiercingSpear | BasicItem::BlazingSalvo | BasicItem::Bonesaw
        )));
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (before.max_hp, before.max_energy)
        );
        respawn(&mut d);
    }

    #[test]
    fn dead_eve_upgrade_adds_only_the_energy_above_void_battery() {
        let mut d = fallen("Celeste", &[BasicItem::VoidBattery, BasicItem::HeavyPrism]);
        let energy = d.heroes[0].max_energy;
        upgrade(&mut d, BasicItem::EveOfHarvest, BasicItem::VoidBattery);
        assert_eq!(d.heroes[0].max_energy, energy + 50.);
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_journey_boots_replace_travel_health_before_sale() {
        let mut d = fallen("Warhawk", &[BasicItem::TravelBoots]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::JourneyBoots, BasicItem::TravelBoots);
        assert_eq!(d.heroes[0].max_hp, hp + 50.);
        sell(&mut d, BasicItem::JourneyBoots);
        assert_eq!(d.heroes[0].max_hp, hp - 100.);
        respawn(&mut d);
    }

    #[test]
    fn war_treads_reduce_combined_component_health_on_a_fallen_hero() {
        let mut d = fallen("Lance", &[BasicItem::TravelBoots, BasicItem::Dragonheart]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::WarTreads, BasicItem::Dragonheart);
        assert_eq!(d.heroes[0].max_hp, hp - 50.);
        respawn(&mut d);
    }

    #[test]
    fn dead_seraphic_shell_replaces_reflex_health_without_a_barrier() {
        let mut d = fallen(
            "Adagio",
            &[BasicItem::KineticShield, BasicItem::ReflexBlock],
        );
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::SeraphicShell, BasicItem::ReflexBlock);
        assert_eq!(d.heroes[0].max_hp, hp + 150.);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_oakheart_to_crucible_chain_counts_each_upgrade_once() {
        let mut d = fallen("Catherine", &[BasicItem::Oakheart, BasicItem::Oakheart]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::ReflexBlock, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp);
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp + 200.);
        upgrade(&mut d, BasicItem::Crucible, BasicItem::ReflexBlock);
        assert_eq!(d.heroes[0].max_hp, hp + 250.);
        respawn(&mut d);
    }

    #[test]
    fn selling_one_battery_does_not_remove_the_other_energy_pool() {
        let mut d = fallen(
            "Kinetic",
            &[BasicItem::VoidBattery, BasicItem::EnergyBattery],
        );
        let energy = d.heroes[0].max_energy;
        sell(&mut d, BasicItem::EnergyBattery);
        assert_eq!(d.heroes[0].max_energy, energy - 100.);
        upgrade(&mut d, BasicItem::Clockwork, BasicItem::VoidBattery);
        assert_eq!(d.heroes[0].max_energy, energy + 50.);
        respawn(&mut d);
    }

    #[test]
    fn spent_gold_on_lucky_strike_cannot_rearm_a_dead_ringo() {
        let mut d = fallen("Ringo", &[BasicItem::MinionsFoot]);
        let before = d.heroes[0];
        upgrade(&mut d, BasicItem::LuckyStrike, BasicItem::MinionsFoot);
        assert!(!d.world.minions_foot_active(1));
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (before.max_hp, before.max_energy)
        );
        respawn(&mut d);
        assert!(!d.world.minions_foot_active(1));
    }

    #[test]
    fn crucible_replaces_both_health_components_before_refill() {
        let mut d = fallen(
            "Catherine",
            &[BasicItem::ReflexBlock, BasicItem::Dragonheart],
        );
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Crucible, BasicItem::Dragonheart);
        assert_eq!(d.heroes[0].max_hp, hp + 50.);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn two_battery_upgrades_contribute_only_the_net_energy_per_tier() {
        let mut d = fallen("Celeste", &[BasicItem::EnergyBattery]);
        let max = d.heroes[0].max_energy;
        upgrade(&mut d, BasicItem::VoidBattery, BasicItem::EnergyBattery);
        assert_eq!(d.heroes[0].max_energy, max + 150.);
        upgrade(&mut d, BasicItem::Clockwork, BasicItem::VoidBattery);
        assert_eq!(d.heroes[0].max_energy, max + 300.);
        respawn(&mut d);
    }

    #[test]
    fn pulseweave_replaces_lifespring_without_a_dead_heal() {
        let mut d = fallen("Phinn", &[BasicItem::Dragonheart, BasicItem::Lifespring]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Pulseweave, BasicItem::Lifespring);
        assert_eq!(d.heroes[0].max_hp, hp + 50.);
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }

    #[test]
    fn unavailable_aegis_preserves_both_components_and_respawn_deadline() {
        let mut d = fallen("Gwen", &[BasicItem::Warmail, BasicItem::ReflexBlock]);
        let hp = d.heroes[0].max_hp;
        let inventory = d.world.entities[0].inventory.clone();
        let deadline = d.world.entities.respawn_tick(0);
        assert_eq!(
            d.world.purchase(1, BasicItem::Aegis).unwrap_err(),
            "item unavailable"
        );
        assert_eq!(d.world.entities[0].inventory, inventory);
        assert_eq!(d.world.entities.respawn_tick(0), deadline);
        d.check(&[]);
        assert_eq!(d.heroes[0].max_hp, hp);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn selling_dragonheart_while_dead_reduces_the_next_refill() {
        let mut d = fallen("Lance", &[BasicItem::Dragonheart]);
        let hp = d.heroes[0].max_hp;
        let item = d.world.entities[0]
            .inventory
            .iter()
            .find(|h| h.kind == BasicItem::Dragonheart)
            .unwrap()
            .instance;
        d.world.sell_item(1, item).unwrap();
        d.step();
        assert_eq!(d.heroes[0].max_hp, hp - 350.);
        assert_eq!(d.heroes[0].hp, 0.);
        respawn(&mut d);
    }

    #[test]
    fn capacitor_plate_does_not_scale_the_respawn_heal() {
        let mut d = fallen("Grace", &[BasicItem::Dragonheart, BasicItem::Warmail]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::CapacitorPlate, BasicItem::Dragonheart);
        assert_eq!(d.heroes[0].max_hp, hp + 100.);
        respawn(&mut d);
    }

    #[test]
    fn war_treads_replace_travel_health_before_respawn() {
        let mut d = fallen("Ardan", &[BasicItem::TravelBoots]);
        let max = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::WarTreads, BasicItem::TravelBoots);
        assert!(d.heroes[0].max_hp > max);
        respawn(&mut d);
    }

    #[test]
    fn chargers_consume_both_components_without_double_crediting_energy() {
        let mut d = fallen("Ringo", &[BasicItem::TravelBoots, BasicItem::VoidBattery]);
        let h = d.heroes[0];
        upgrade(&mut d, BasicItem::HalcyonChargers, BasicItem::TravelBoots);
        assert_eq!(d.heroes[0].max_energy, h.max_energy);
        assert!(d.heroes[0].max_hp > h.max_hp);
        respawn(&mut d);
    }

    #[test]
    fn lifespring_upgrade_does_not_revive_a_fallen_captain() {
        let mut d = fallen("Ardan", &[BasicItem::Lifespring]);
        upgrade(&mut d, BasicItem::FountainOfRenewal, BasicItem::Lifespring);
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_amael_vamp_upgrade_grants_no_instant_healing() {
        let mut d = fallen("Amael", &[BasicItem::BookOfEulogies]);
        let max = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::BarbedNeedle, BasicItem::BookOfEulogies);
        assert_eq!(d.heroes[0].max_hp, max);
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }

    #[test]
    fn health_component_bought_one_tick_before_respawn_changes_the_refill_cap() {
        let mut d = fallen("Grace", &[BasicItem::Oakheart]);
        while d.world.tick + 1 < d.world.entities.respawn_tick(0) {
            d.step();
        }
        let max = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, max + 200.);
        respawn(&mut d);
    }

    #[test]
    fn energy_component_sale_while_dead_removes_the_bonus_from_the_next_life() {
        let mut d = fallen("Catherine", &[BasicItem::EnergyBattery]);
        let max = d.heroes[0].max_energy;
        let battery = d.world.entities[0]
            .inventory
            .iter()
            .find(|i| i.kind == BasicItem::EnergyBattery)
            .unwrap()
            .instance;
        d.world.sell_item(1, battery).unwrap();
        let events = d.step();
        assert!(events.iter().any(
            |e| matches!(e, Event::Item(ItemEvent::ItemSold(s)) if s.sold.instance == battery)
        ));
        assert_eq!(d.heroes[0].max_energy, max - 100.);
        respawn(&mut d);
    }

    fn sell(d: &mut Duel, item: BasicItem) {
        let id = d.world.entities[0]
            .inventory
            .iter()
            .find(|i| i.kind == item)
            .unwrap()
            .instance;
        let deadline = d.world.entities.respawn_tick(0);
        d.world.sell_item(1, id).unwrap();
        let events = d.step();
        assert_eq!(
            events
                .iter()
                .filter(
                    |e| matches!(e, Event::Item(ItemEvent::ItemSold(s)) if s.sold.instance == id)
                )
                .count(),
            1
        );
        assert_eq!(d.world.entities.respawn_tick(0), deadline);
        assert_eq!(d.heroes[0].hp, 0.);
    }

    #[test]
    fn dead_chargers_sale_removes_both_pools_in_one_receipt() {
        let mut d = fallen("Gwen", &[BasicItem::HalcyonChargers]);
        let h = d.heroes[0];
        sell(&mut d, BasicItem::HalcyonChargers);
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (h.max_hp - 150., h.max_energy - 250.)
        );
        respawn(&mut d);
    }

    #[test]
    fn dead_crucible_upgrade_then_sale_removes_only_the_original_components() {
        let mut d = fallen("Phinn", &[BasicItem::ReflexBlock, BasicItem::Dragonheart]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Crucible, BasicItem::ReflexBlock);
        sell(&mut d, BasicItem::Crucible);
        assert_eq!(d.heroes[0].max_hp, hp - 500.);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_reflex_block_conversion_preserves_health_without_activating_a_shield() {
        let mut d = fallen("Gwen", &[BasicItem::Oakheart]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::ReflexBlock, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn selling_one_of_two_health_components_keeps_one_copy_through_respawn() {
        let mut d = fallen("Lance", &[BasicItem::Oakheart, BasicItem::Oakheart]);
        let hp = d.heroes[0].max_hp;
        sell(&mut d, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp - 150.);
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp + 50.);
        respawn(&mut d);
    }

    #[test]
    fn clockwork_sale_on_last_dead_tick_precedes_the_energy_refill() {
        let mut d = fallen("Celeste", &[BasicItem::Clockwork]);
        let max = d.heroes[0].max_energy;
        while d.world.tick + 2 < d.world.entities.respawn_tick(0) {
            d.step();
        }
        sell(&mut d, BasicItem::Clockwork);
        assert_eq!(d.heroes[0].max_energy, max - 400.);
        respawn(&mut d);
    }

    #[test]
    fn dead_battery_pair_retains_one_energy_bonus_after_a_sale_and_upgrade() {
        let mut d = fallen(
            "Celeste",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
        let max = d.heroes[0].max_energy;
        sell(&mut d, BasicItem::EnergyBattery);
        assert_eq!(d.heroes[0].max_energy, max - 100.);
        upgrade(&mut d, BasicItem::VoidBattery, BasicItem::EnergyBattery);
        assert_eq!(d.heroes[0].max_energy, max + 50.);
        respawn(&mut d);
    }

    #[test]
    fn dead_fountain_sale_drops_health_without_spending_its_heal() {
        let mut d = fallen("Lyra", &[BasicItem::FountainOfRenewal]);
        let hp = d.heroes[0].max_hp;
        sell(&mut d, BasicItem::FountainOfRenewal);
        assert_eq!(d.heroes[0].max_hp, hp - 400.);
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_eve_sale_leaves_an_independent_void_battery() {
        let mut d = fallen("Varya", &[BasicItem::EveOfHarvest, BasicItem::VoidBattery]);
        let energy = d.heroes[0].max_energy;
        sell(&mut d, BasicItem::EveOfHarvest);
        assert_eq!(d.heroes[0].max_energy, energy - 300.);
        upgrade(&mut d, BasicItem::Clockwork, BasicItem::VoidBattery);
        assert_eq!(d.heroes[0].max_energy, energy - 150.);
        respawn(&mut d);
    }

    #[test]
    fn dead_pulseweave_sale_removes_the_completed_item_and_both_components() {
        let mut d = fallen("Grace", &[BasicItem::Dragonheart, BasicItem::Lifespring]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Pulseweave, BasicItem::Dragonheart);
        sell(&mut d, BasicItem::Pulseweave);
        assert_eq!(d.heroes[0].max_hp, hp - 550.);
        respawn(&mut d);
    }

    #[test]
    fn selling_a_dead_captains_plate_keeps_reflex_block_unspent() {
        let mut d = fallen(
            "Catherine",
            &[BasicItem::CapacitorPlate, BasicItem::ReflexBlock],
        );
        let hp = d.heroes[0].max_hp;
        sell(&mut d, BasicItem::CapacitorPlate);
        assert_eq!(d.heroes[0].max_hp, hp - 450.);
        assert_eq!(d.heroes[0].barrier, 0.);
        upgrade(&mut d, BasicItem::Crucible, BasicItem::ReflexBlock);
        assert_eq!(d.heroes[0].max_hp, hp - 50.);
        respawn(&mut d);
    }

    #[test]
    fn simultaneous_dead_health_and_energy_sales_reduce_both_refills() {
        let mut d = fallen("Gwen", &[BasicItem::Dragonheart, BasicItem::VoidBattery]);
        let before = d.heroes[0];
        let ids: Vec<_> = d.world.entities[0]
            .inventory
            .iter()
            .filter(|i| matches!(i.kind, BasicItem::Dragonheart | BasicItem::VoidBattery))
            .map(|i| i.instance)
            .collect();
        for instance in ids {
            d.world.sell_item(1, instance).unwrap();
        }
        let events = d.step();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Item(ItemEvent::ItemSold(_))))
                .count(),
            2
        );
        let after = d.heroes[0];
        assert_eq!(
            (after.max_hp, after.max_energy),
            (before.max_hp - 350., before.max_energy - 250.)
        );
        assert_eq!(after.hp, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_upgrade_rejected_for_gold_preserves_the_health_component() {
        let mut d = fallen_with_balance("Ringo", &[BasicItem::Oakheart], Some(0));
        let before = d.heroes[0];
        let items = d.world.entities[0].inventory.clone();
        let deadline = d.world.entities.respawn_tick(0);
        assert!(d.world.purchase(1, BasicItem::Dragonheart).is_err());
        assert_eq!(d.world.entities[0].inventory, items);
        assert_eq!(d.world.entities.respawn_tick(0), deadline);
        assert_eq!(d.world.entities.max_hp(0), before.max_hp);
        assert_eq!(d.world.entities.hp(0), 0.);
        d.check(&[]);
        respawn(&mut d);
    }

    // ff8a37e1 #11807..12592. A reboot is a temporary health pool.
    // Recharging and a normal respawn have separate receipts.
    fn reboot() -> (Duel, u32) {
        let mut w = aral_accounting_world("Alpha");
        w.tick = 60 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0., y: 4. });
        let mut d = Duel::new(w, Arena::Aral, "Alpha");
        let hit = d.world.apply_true_damage(1, 100_000.);
        d.check(&hit);
        assert_eq!((d.paid[0].reboots_started, d.paid[0].deaths), (1, 0));
        let Some(halcyon_sim::AlphaRebootTimer::Rebooting {
            instance,
            remaining: 3.5,
        }) = d.world.alpha_reboot_timer(1)
        else {
            panic!("no full reboot timer")
        };
        (d, instance)
    }

    #[test]
    fn reboot_destroyed_on_the_last_tick_never_pays_recovery() {
        let (mut d, instance) = reboot();
        for _ in 1..7 * TICK_HZ / 2 {
            d.step();
        }
        assert!(d.heroes[0].rebooting);
        let hit = d.world.apply_true_damage(1, d.heroes[0].hp);
        d.check(&hit);
        assert_eq!(d.paid[0].deaths, 1);
        assert!(matches!(d.world.alpha_reboot_timer(1),
                Some(halcyon_sim::AlphaRebootTimer::Recharging { instance: id, .. })
                    if id == instance + 1));
        d.step();
        assert_eq!(d.paid[0].reboots_recovered, 0);
        assert_eq!(d.heroes[0].hp, 0.);
    }

    #[test]
    fn one_point_reboot_recovers_without_a_respawn_credit() {
        let (mut d, instance) = reboot();
        let hit = d.world.apply_true_damage(1, d.heroes[0].hp - 1.);
        d.check(&hit);
        for _ in 1..7 * TICK_HZ / 2 {
            d.step();
            assert_eq!(d.heroes[0].hp, 1.);
        }
        d.step();
        assert_eq!((d.paid[0].reboots_recovered, d.paid[0].respawns), (1, 0));
        assert!(!d.heroes[0].rebooting);
        assert!(d.heroes[0].hp > 1.);
        assert!(matches!(d.world.alpha_reboot_timer(1),
                Some(halcyon_sim::AlphaRebootTimer::Recharging { instance: id, .. })
                    if id == instance + 1));
    }

    #[test]
    fn lethal_on_the_recovery_frame_cannot_start_a_second_reboot() {
        let (mut d, _) = reboot();
        for _ in 0..7 * TICK_HZ / 2 {
            d.step();
        }
        assert_eq!(d.paid[0].reboots_recovered, 1);
        let hit = d.world.apply_true_damage(1, 100_000.);
        d.check(&hit);
        assert_eq!((d.paid[0].reboots_started, d.paid[0].deaths), (1, 1));
        assert_eq!(d.heroes[0].hp, 0.);
        assert!(d.world.entities.respawn_tick(0) > d.world.tick);
    }

    #[test]
    fn dead_upgrade_then_sale_removes_both_battery_tiers_before_refill() {
        let mut d = fallen("Skye", &[BasicItem::EnergyBattery]);
        let energy = d.heroes[0].max_energy;
        upgrade(&mut d, BasicItem::VoidBattery, BasicItem::EnergyBattery);
        upgrade(&mut d, BasicItem::Clockwork, BasicItem::VoidBattery);
        sell(&mut d, BasicItem::Clockwork);
        assert_eq!(d.heroes[0].max_energy, energy - 100.);
        respawn(&mut d);
    }

    #[test]
    fn dead_split_upgrades_preserve_both_refill_pools_on_the_same_tick() {
        let mut d = fallen("Baptiste", &[BasicItem::EnergyBattery, BasicItem::Oakheart]);
        let before = d.heroes[0];
        upgrade(&mut d, BasicItem::VoidBattery, BasicItem::EnergyBattery);
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_energy, before.max_energy + 150.);
        assert_eq!(d.heroes[0].max_hp, before.max_hp + 200.);
        respawn(&mut d);
    }

    #[test]
    fn lethal_overkill_on_a_corpse_does_not_restart_the_respawn_clock() {
        let mut d = fallen("Glaive", &[BasicItem::Oakheart]);
        let deadline = d.world.entities.respawn_tick(0);
        d.step();
        let hit = d.world.apply_true_damage(1, 100_000.);
        d.check(&hit);
        assert_eq!(d.paid[0].deaths, 1);
        assert_eq!(d.world.entities.respawn_tick(0), deadline);
        respawn(&mut d);
    }

    #[test]
    fn rejected_clockwork_upgrade_cannot_spend_the_dead_energy_pool() {
        let mut d = fallen_with_balance("Varya", &[BasicItem::VoidBattery], Some(0));
        let inventory = d.world.entities[0].inventory.clone();
        let max = d.heroes[0].max_energy;
        assert!(d.world.purchase(1, BasicItem::Clockwork).is_err());
        assert_eq!(d.world.entities[0].inventory, inventory);
        assert_eq!(d.world.entities.max_energy(0), max);
        d.check(&[]);
        respawn(&mut d);
    }

    #[test]
    fn reselling_an_already_sold_dead_battery_cannot_debit_a_second_copy() {
        let mut d = fallen(
            "Karas",
            &[BasicItem::EnergyBattery, BasicItem::EnergyBattery],
        );
        let energy = d.heroes[0].max_energy;
        let sold = d.world.entities[0]
            .inventory
            .iter()
            .find(|i| i.kind == BasicItem::EnergyBattery)
            .unwrap()
            .instance;
        sell(&mut d, BasicItem::EnergyBattery);
        assert!(d.world.sell_item(1, sold).is_err());
        assert_eq!(d.world.entities.max_energy(0), energy - 100.);
        d.check(&[]);
        respawn(&mut d);
    }

    #[test]
    fn dead_twin_oakhearts_keep_the_second_copy_after_dragonheart_sale() {
        let mut d = fallen("Phinn", &[BasicItem::Oakheart, BasicItem::Oakheart]);
        let hp = d.heroes[0].max_hp;
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        sell(&mut d, BasicItem::Dragonheart);
        assert_eq!(d.heroes[0].max_hp, hp - 150.);
        upgrade(&mut d, BasicItem::ReflexBlock, BasicItem::Oakheart);
        assert_eq!(d.heroes[0].max_hp, hp - 150.);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_double_void_battery_conversion_and_sale_leave_only_clockwork() {
        let mut d = fallen("Celeste", &[BasicItem::VoidBattery, BasicItem::VoidBattery]);
        let energy = d.heroes[0].max_energy;
        upgrade(&mut d, BasicItem::Clockwork, BasicItem::VoidBattery);
        sell(&mut d, BasicItem::VoidBattery);
        assert_eq!(d.heroes[0].max_energy, energy - 100.);
        respawn(&mut d);
    }

    #[test]
    fn dead_chargers_sale_keeps_the_completed_health_upgrade() {
        let mut d = fallen("Gwen", &[BasicItem::HalcyonChargers, BasicItem::Oakheart]);
        let h = d.heroes[0];
        upgrade(&mut d, BasicItem::Dragonheart, BasicItem::Oakheart);
        sell(&mut d, BasicItem::HalcyonChargers);
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (h.max_hp + 50., h.max_energy - 250.)
        );
        respawn(&mut d);
    }

    #[test]
    fn charging_the_last_dead_tick_with_a_void_battery_changes_only_the_refill() {
        let mut d = fallen("Magnus", &[BasicItem::EnergyBattery]);
        let h = d.heroes[0];
        while d.world.tick + 1 < d.world.entities.respawn_tick(0) {
            d.step();
        }
        upgrade(&mut d, BasicItem::VoidBattery, BasicItem::EnergyBattery);
        assert_eq!(d.heroes[0].max_energy, h.max_energy + 150.);
        assert_eq!(d.heroes[0].max_hp, h.max_hp);
        respawn(&mut d);
    }

    #[test]
    fn crucible_built_on_the_last_dead_tick_grants_no_preemptive_barrier() {
        let mut d = fallen("Lyra", &[BasicItem::Dragonheart, BasicItem::ReflexBlock]);
        let hp = d.heroes[0].max_hp;
        while d.world.tick + 1 < d.world.entities.respawn_tick(0) {
            d.step();
        }
        upgrade(&mut d, BasicItem::Crucible, BasicItem::Dragonheart);
        assert_eq!(d.heroes[0].max_hp, hp + 50.);
        assert_eq!(d.heroes[0].barrier, 0.);
        respawn(&mut d);
    }

    #[test]
    fn dead_health_sale_and_battery_conversion_share_the_original_deadline() {
        let mut d = fallen(
            "Varya",
            &[BasicItem::FountainOfRenewal, BasicItem::VoidBattery],
        );
        let h = d.heroes[0];
        sell(&mut d, BasicItem::FountainOfRenewal);
        upgrade(&mut d, BasicItem::EveOfHarvest, BasicItem::VoidBattery);
        assert_eq!(
            (d.heroes[0].max_hp, d.heroes[0].max_energy),
            (h.max_hp - 400., h.max_energy + 50.)
        );
        assert_eq!(d.paid[0].hp_gained, 0.);
        respawn(&mut d);
    }
}

// b98d3255 #24029..24067. The display carries nominal vamp even if
// this hit fills the missing HP. Only the credited part changes vitals.
mod amael_lane_contact {
    use super::*;
    use halcyon_sim::{CombatEvent, EquipmentHeal, Event, HealKind, ItemEvent};

    fn strike(deficit: f32, clear: bool) {
        let mut w = aral_accounting_world("Amael");
        let actor = w.entities[0].id;
        for template in [458, 499, 460, 477, 467, 504, 505, 500] {
            w.purchase(actor, BasicItem::from_template(template).unwrap())
                .unwrap();
        }
        w.practice_add_levels(actor, 7 - w.entities.level(0))
            .unwrap();
        let tank = (0..60 * TICK_HZ)
            .find_map(|_| {
                w.step();
                (0..w.entities.len()).find(|&j| {
                    w.entities[j].type_id == EntityTemplate::TankMinion.as_raw()
                        && w.entities[j].team != w.entities[0].team
                })
            })
            .unwrap();
        let victim = w.entities[tank].id;
        let pos = Position {
            x: f32::from_bits(0xc215_91b8),
            y: f32::from_bits(0x40a4_0d2d),
        };
        w.entities.set_position(0, pos);
        w.entities.set_position(
            tank,
            Position {
                x: pos.x + 1.,
                ..pos
            },
        );
        w.entities.set_hp(0, w.entities.max_hp(0) - deficit);
        w.command(actor, Command::Attack(victim)).unwrap();
        let mut releases = vec![];
        let mut reveals = vec![];
        for _ in 0..TICK_HZ * 2 {
            let hp = w.entities.hp(0);
            let target_hp = w.entities.hp(tank);
            let events = w.step();
            if w.attack_revealed_this_tick(0) {
                reveals.push(w.tick);
            }
            if events.iter().any(|e| {
                matches!(e, Event::Combat(CombatEvent::Attack { source, target, .. })
                    if (*source, *target) == (actor, victim))
            }) {
                releases.push(w.tick);
                if clear {
                    w.clear_attack_reveal(actor);
                }
            }
            let mut damage = vec![];
            let mut vamp = vec![];
            let mut credited = vec![];
            for event in &events {
                match *event {
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target,
                        amount,
                        ..
                    }) if (source, target) == (actor, victim) => damage.push((-amount).to_bits()),
                    Event::Item(ItemEvent::EquipmentHeal {
                        actor: id,
                        kind: EquipmentHeal::Vampirism,
                        amount,
                    }) if id == actor => vamp.push(amount.to_bits()),
                    Event::Combat(CombatEvent::Heal {
                        target,
                        kind: HealKind::Equipment(EquipmentHeal::Vampirism),
                        amount,
                        ..
                    }) if target == actor => credited.push(amount),
                    _ => {}
                }
            }
            if damage.is_empty() {
                assert!(vamp.is_empty() && credited.is_empty());
                continue;
            }
            assert_eq!(damage, [0xc331_0000], "{events:?}");
            assert_eq!(w.entities.hp(tank), target_hp - 177.);
            assert_eq!(vamp, [0x418d_999a], "{events:?}");
            let expected = (hp + 17.7).min(w.entities.max_hp(0));
            assert_eq!(w.entities.hp(0), expected);
            assert_eq!(credited.len(), usize::from(expected > hp));
            assert_eq!(hp + credited.iter().sum::<f32>(), expected);
            assert_eq!(releases.len(), 1);
            assert!(releases[0] < w.tick);
            if clear {
                releases.push(w.tick);
            }
            assert_eq!(reveals, releases);
            return;
        }
        panic!("no tank hit {releases:?}");
    }
    #[test]
    fn tank_impact_preserves_release_sight_and_credits_vamp() {
        strike(80., false);
    }
    #[test]
    fn capped_vamp_does_not_overfill_amael() {
        strike(6., false);
    }
    #[test]
    fn full_health_shows_vamp_without_credited_healing() {
        strike(0., false);
    }
    #[test]
    fn impact_reestablishes_cleared_release_sight() {
        strike(80., true);
    }
}

// The room tests check 041E display operands. Reconcile the underlying
// damage and credited healing independently, including a partially full bar.
mod lane_contacts {
    use super::ledger::{Arena, Duel};
    use super::*;
    use halcyon_sim::{CombatEvent, EquipmentHeal, Event, HealKind, ItemEvent, SimBuffKind};

    // First ARAL hero contacts. Each row carries the exact 041E operands
    // in order, including the attacker's displayed vamp after each loss.
    fn hero_contact(
        hero: &str,
        victim: &str,
        level: u8,
        items: &[u32],
        opponent: Option<(u8, &[u32])>,
        expected: &[u32],
        clear: bool,
    ) {
        let mut world = Arena::Aral.world_with_heroes(&[(0, hero), (1, victim)]);
        if let Some((level, equipment)) = opponent {
            let start = world.entities.level(1);
            world.practice_add_levels(2, level - start).unwrap();
            world.entities.set_gold(1, 20_000);
            for &item in equipment {
                world
                    .purchase(2, BasicItem::from_template(item).unwrap())
                    .unwrap();
            }
        }
        world.entities.set_gold(0, 20_000);
        for &item in items {
            world
                .purchase(1, BasicItem::from_template(item).unwrap())
                .unwrap();
        }
        if level > world.entities.level(0) {
            world
                .practice_add_levels(1, level - world.entities.level(0))
                .unwrap();
        }
        world.entities.set_position(0, Position { x: 0., y: 4. });
        world.entities.set_position(1, Position { x: 1., y: 4. });
        world.entities.set_hp(0, 500.);
        let mut d = Duel::new(world, Arena::Aral, hero);
        d.heroes[1] = ledger::ShadowHero::observe(&d.world, Arena::Aral, 1, victim);
        d.world.command(1, Command::Attack(2)).unwrap();
        let mut reveals = Vec::new();
        let mut release = None;
        for _ in 0..13 {
            let events = d.step();
            let tick = d.world.tick;
            if d.world.attack_revealed_this_tick(0) {
                reveals.push(tick);
            }
            let mut operands = Vec::new();
            for event in events {
                match event {
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    }) => {
                        assert!(release.replace(tick).is_none());
                        if clear {
                            d.world.clear_attack_reveal(1);
                        }
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        presentation: Some(p),
                        ..
                    }) => operands.push((-d.world.impact_damage(p, amount)).to_bits()),
                    Event::Item(ItemEvent::EquipmentHeal {
                        actor: 1,
                        kind: EquipmentHeal::Vampirism,
                        amount,
                    }) => operands.push(amount.to_bits()),
                    _ => {}
                }
            }
            if !operands.is_empty() {
                let launch = release.unwrap();
                assert!(launch < tick);
                assert_eq!(operands, expected);
                let mut expected_sight = vec![launch];
                if clear {
                    expected_sight.push(tick);
                }
                assert_eq!(reveals, expected_sight);
                return;
            }
        }
        panic!("missing {hero} contact");
    }

    macro_rules! attack {
        ($name:ident, $hero:literal, $victim:literal, $level:literal, $items:expr, $expected:expr) => {
            attack!($name, $hero, $victim, $level, $items, $expected, None);
        };
        ($name:ident, $hero:literal, $victim:literal, $level:literal, $items:expr, $expected:expr, $opponent:expr) => {
            mod $name {
                use super::*;
                #[test]
                fn release_sight() {
                    hero_contact(
                        $hero, $victim, $level, &$items, $opponent, &$expected, false,
                    );
                }
                #[test]
                fn lost_sight() {
                    hero_contact($hero, $victim, $level, &$items, $opponent, &$expected, true);
                }
            }
        };
    }

    attack!(
        ylva_amael_5180,
        "Ylva",
        "Amael",
        4,
        [505, 500],
        [0xc2c11a7c, 0x411a7b97]
    );
    attack!(lance_alpha_10306, "Lance", "Alpha", 4, [534], [0xc29869ee]);
    attack!(
        amael_inara_6580,
        "Amael",
        "Inara",
        4,
        [458, 499, 460, 477, 467, 504],
        [0xc2a4234f, 0x40834f73]
    );
    attack!(
        ringo_karas_6261,
        "Ringo",
        "Karas",
        4,
        [490, 459, 459],
        [0xc284b841]
    );
    attack!(
        vox_krul_10260,
        "Vox",
        "Hero009",
        5,
        [490, 499, 459],
        [0xc259ee58, 0x402e5847, 0xc1cfc656, 0x3fa63845]
    );
    attack!(
        ylva_skye_8376,
        "Ylva",
        "Skye",
        4,
        [461, 458, 518, 469],
        [0xc2ad1cdb]
    );

    // Ranked duels in b98d3255, 8454884c, 36d93919 and 2becf48d.
    // Each 041E includes the victim's actual equipment and level.
    attack!(
        inara_glaive_12400,
        "Inara",
        "Glaive",
        5,
        [490, 459, 459],
        [0xc28b3333],
        Some((5, &[505, 500]))
    );
    attack!(
        rona_ardan_3453,
        "Hero016",
        "Ardan",
        4,
        [513, 477, 475],
        [0xc247b7fb],
        Some((4, &[458, 458, 504, 501, 469]))
    );
    attack!(
        karas_rona_6323,
        "Karas",
        "Hero016",
        4,
        [459, 460, 477, 463],
        [0xc294313a],
        Some((4, &[513, 477, 475]))
    );
    attack!(
        ardan_rona_10262,
        "Ardan",
        "Hero016",
        5,
        [458, 458, 504, 501, 469],
        [0xc2a2aaab],
        Some((5, &[513, 477, 475]))
    );
    attack!(
        magnus_krul_10547,
        "Magnus",
        "Hero009",
        5,
        [462, 512, 472],
        [0xc2908889],
        Some((5, &[513, 477, 475]))
    );
    attack!(
        skaarf_caine_9994,
        "Hero010",
        "Caine",
        5,
        [512, 472, 462],
        [0xc295ee19],
        Some((5, &[505, 461, 481, 481, 481, 481]))
    );

    // c65272bb #14107, #19387 and #16999. Sight starts at the play.
    // A late tower impact can re-establish a lost grant but an ordinary
    // impact must not extend the release timer.
    fn rise_attack(template: EntityTemplate, clear: bool) {
        let tower = template == EntityTemplate::OuterTurret5v5;
        let hero = if tower { "Skye" } else { "Tony" };
        rise_contact(template, clear, hero, 1, &[], 36.);
    }

    fn rise_contact(
        template: EntityTemplate,
        clear: bool,
        hero: &str,
        level: u8,
        items: &[u32],
        damage: f32,
    ) {
        let tower = template == EntityTemplate::OuterTurret5v5;
        let arena = Arena::SovereignsRise;
        let mut w = arena.world_with_heroes(&[(0, hero)]);
        w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        w.configure_solo_rise_owner(0);
        let owner = w.entities[0].id;
        if level > 1 {
            w.practice_add_levels(owner, level - w.entities.level(0))
                .unwrap();
        }
        if !items.is_empty() {
            w.entities.set_gold(0, 20_000);
            for &item in items {
                w.purchase(owner, BasicItem::from_template(item).unwrap())
                    .unwrap();
            }
        }
        // Inara and Varya release after Solo's initial assistance pulse.
        // The early Alpha and Skye contacts precede that pulse.
        let stationary_ticks = if matches!(hero, "Inara" | "Varya") {
            25
        } else {
            1
        };
        for _ in 1..stationary_ticks {
            w.step();
        }
        let opponent = 1 - w.entities[0].team;
        let i = (0..120 * TICK_HZ)
            .find_map(|_| {
                w.step();
                (0..w.entities.len()).find(|&i| {
                    w.entities[i].type_id == template.as_raw()
                        && w.entities[i].team != w.entities[0].team
                        && w.entities.hp(i) > 0.
                        && (tower || !w.visible_index(opponent, i))
                })
            })
            .unwrap();
        let actor = w.entities[0].id;
        let victim = w.entities[i].id;
        let origin = w.entities.position(i);
        w.entities.set_position(
            0,
            Position {
                x: origin.x - 1.,
                ..origin
            },
        );
        w.command(actor, Command::Attack(victim)).unwrap();
        if !tower {
            assert!(!w.visible_index(opponent, 0));
        }
        let mut d = Duel::new(w, arena, hero);
        let mut releases = vec![];
        let mut reveals = vec![];
        for _ in 0..2 * TICK_HZ {
            let hp = d.world.entities.hp(i);
            let events = d.step();
            if d.world.attack_revealed_this_tick(0) {
                reveals.push(d.world.tick);
            }
            for event in events {
                match event {
                    Event::Combat(CombatEvent::Attack { source, target, .. })
                        if (source, target) == (actor, victim) =>
                    {
                        releases.push(d.world.tick);
                        if !tower {
                            assert!(!d.world.visible_index(opponent, 0));
                        }
                        if clear {
                            d.world.clear_attack_reveal(actor);
                        }
                    }
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target,
                        amount,
                        ..
                    }) if (source, target) == (actor, victim) => {
                        assert_eq!(releases.len(), 1);
                        assert!(amount > 0.);
                        assert_eq!(d.world.entities.hp(i), hp - amount);
                        if tower {
                            assert_eq!(amount, damage);
                            assert!(d.world.tick > releases[0]);
                        }
                        if clear {
                            releases.push(d.world.tick);
                        }
                        assert_eq!(reveals, releases);
                        return;
                    }
                    _ => {}
                }
            }
        }
        panic!("no {template:?} contact after releases {releases:?}");
    }

    // c65272bb outer turret contacts. Each payment uses the original
    // loadout and impact value, independently of the release sight clock.
    #[test]
    fn inara_level_two_outer_26170() {
        rise_contact(
            EntityTemplate::OuterTurret5v5,
            false,
            "Inara",
            2,
            &[513],
            46.53,
        );
    }
    #[test]
    fn alpha_outer_28416() {
        rise_contact(EntityTemplate::OuterTurret5v5, false, "Alpha", 1, &[], 41.5);
    }
    #[test]
    fn skye_level_two_outer_27394() {
        rise_contact(
            EntityTemplate::OuterTurret5v5,
            false,
            "Skye",
            2,
            &[],
            37.815,
        );
    }
    #[test]
    fn varya_two_items_outer_19254() {
        rise_contact(
            EntityTemplate::OuterTurret5v5,
            false,
            "Varya",
            1,
            &[459, 459],
            58.125,
        );
    }
    #[test]
    fn varya_level_two_outer_29205() {
        rise_contact(
            EntityTemplate::OuterTurret5v5,
            false,
            "Varya",
            2,
            &[459, 459],
            61.125,
        );
    }

    #[test]
    fn bear_contact_keeps_tonys_release_sight() {
        rise_attack(EntityTemplate::BigBear, false);
    }
    #[test]
    fn crystal_treant_contact_keeps_tonys_release_sight() {
        rise_attack(EntityTemplate::CrystalTreant, false);
    }
    #[test]
    fn outer_turret_hit_does_not_renew_skyes_sight() {
        rise_attack(EntityTemplate::OuterTurret5v5, false);
    }
    #[test]
    fn outer_turret_hit_reestablishes_cleared_sight() {
        rise_attack(EntityTemplate::OuterTurret5v5, true);
    }

    fn contact(
        hero: &str,
        template: EntityTemplate,
        items: &[u32],
        missing: f32,
        expected: &[f32],
    ) {
        contacts(hero, template, items, missing, &[expected]);
    }

    fn contacts(
        hero: &str,
        template: EntityTemplate,
        items: &[u32],
        missing: f32,
        sequence: &[&[f32]],
    ) {
        let (arena, level) = match hero {
            "Inara" => (Arena::SovereignsRise, 1),
            "Vox" => (Arena::Aral, 5),
            "Blackfeather" => (Arena::Aral, 6),
            _ => unreachable!(),
        };
        let mut w = arena.world_with_heroes(&[(0, hero)]);
        let source = w.entities[0].id;
        if arena == Arena::SovereignsRise {
            w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
            w.configure_solo_rise_owner(0);
        } else {
            w.practice_add_levels(source, level - w.entities.level(0))
                .unwrap();
            w.entities.set_gold(0, 20_000);
            for &item in items {
                w.purchase(source, BasicItem::from_template(item).unwrap())
                    .unwrap();
            }
        }
        let i = (0..120 * TICK_HZ)
            .find_map(|_| {
                w.step();
                (0..w.entities.len()).find(|&i| {
                    w.entities[i].type_id == template.as_raw()
                        && w.entities[i].team != w.entities[0].team
                })
            })
            .unwrap();
        let victim = w.entities[i].id;
        let origin = if arena == Arena::Aral {
            Position { x: 0., y: 4. }
        } else {
            Position::default()
        };
        w.entities.set_position(0, origin);
        w.entities.set_position(i, Position { x: 1., ..origin });
        w.entities.set_hp(0, w.entities.max_hp(0) - missing);
        w.command(source, Command::Attack(victim)).unwrap();
        let mut d = Duel::new(w, arena, hero);
        let mut reveals = 0;
        let mut paid = 0;
        for _ in 0..TICK_HZ * sequence.len() as u64 {
            let hp = d.world.entities.hp(i);
            let mut credited = d.heroes[0].hp;
            let mut damage = hp;
            let mut display = vec![];
            let mut heals = vec![];
            let events = d.step();
            reveals += usize::from(d.world.attack_revealed_this_tick(0));
            for e in &events {
                match *e {
                    Event::Combat(CombatEvent::Damage {
                        source: id,
                        target,
                        amount,
                        ..
                    }) if (id, target) == (source, victim) => {
                        damage -= amount;
                        display.push(-amount);
                    }
                    Event::Progression(halcyon_sim::ProgressionEvent::HealthRegenerated {
                        id,
                        delta,
                    }) if id == source && paid > 0 => {
                        // A later swing may land on a lane regeneration pulse.
                        credited = (credited + delta).min(d.heroes[0].max_hp);
                    }
                    Event::Item(ItemEvent::EquipmentHeal {
                        actor,
                        kind: EquipmentHeal::Vampirism,
                        amount,
                    }) if actor == source => {
                        display.push(amount);
                        let next = (credited + amount).min(d.heroes[0].max_hp);
                        if next > credited {
                            heals.push(next - credited);
                        }
                        credited = next;
                    }
                    _ => {}
                }
            }
            if display.is_empty() {
                continue;
            }
            assert_eq!(display, sequence[paid]);
            paid += 1;
            assert_eq!(reveals, paid);
            assert_eq!(d.world.entities.hp(i), damage);
            let actual: Vec<_> = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Heal {
                        target,
                        amount,
                        kind: HealKind::Equipment(EquipmentHeal::Vampirism),
                        ..
                    }) if target == source => Some(amount),
                    _ => None,
                })
                .collect();
            assert_eq!(actual, heals);
            assert_eq!(d.world.entities.hp(0), credited);
            if hero == "Blackfeather" {
                let marks: Vec<_> = d
                    .world
                    .active_actor_buffs(victim)
                    .into_iter()
                    .filter(|b| b.kind == SimBuffKind::BlackfeatherHeartthrob)
                    .map(|b| (b.source, b.stacks))
                    .collect();
                assert_eq!(marks, [(source, paid.min(2) as u32)]);
            }
            if paid == sequence.len() {
                return;
            }
        }
        panic!("missing {hero} contact after {paid} payments");
    }

    #[test]
    fn vox_pays_both_vamp_components_in_order() {
        contact(
            "Vox",
            EntityTemplate::TankMinion,
            &[490, 499, 459],
            100.,
            &[-79., 3.95, -34., 1.7],
        );
    }
    #[test]
    fn vox_second_vamp_clamps_after_the_first() {
        contact(
            "Vox",
            EntityTemplate::TankMinion,
            &[490, 499, 459],
            5.,
            &[-79., 3.95, -34., 1.7],
        );
    }
    // The weapon and crystal components pay 3.95 and 1.70 separately.
    // Check both sides of each cap with the same independent damage rows.
    fn vox_vamp(missing: f32) {
        contact(
            "Vox",
            EntityTemplate::TankMinion,
            &[490, 499, 459],
            missing,
            &[-79., 3.95, -34., 1.7],
        );
    }
    #[test]
    fn vox_full_health_displays_both_heals_without_credit() {
        vox_vamp(0.);
    }
    #[test]
    fn vox_weapon_vamp_consumes_fractional_headroom() {
        vox_vamp(0.25);
    }
    #[test]
    fn vox_weapon_vamp_exactly_fills_the_bar() {
        vox_vamp(3.95);
    }
    #[test]
    fn vox_crystal_vamp_receives_only_the_remainder() {
        vox_vamp(4.);
    }
    #[test]
    fn vox_both_vamps_exactly_fill_the_bar() {
        vox_vamp(5.65);
    }

    #[test]
    fn blackfeather_marks_a_tank_without_crystal_damage() {
        contact(
            "Blackfeather",
            EntityTemplate::TankMinion,
            &[459, 459, 477, 462, 512],
            100.,
            &[-117.],
        );
    }
    #[test]
    fn blackfeather_marks_a_lead_without_crystal_damage() {
        contact(
            "Blackfeather",
            EntityTemplate::LeadMinion,
            &[459, 459, 477, 462, 512],
            100.,
            &[-117.],
        );
    }
    #[test]
    fn blackfeather_first_mark_only_credits_weapon_vamp() {
        contact(
            "Blackfeather",
            EntityTemplate::LeadMinion,
            &[505, 500, 460, 463, 458],
            100.,
            &[-182., 18.2],
        );
    }
    #[test]
    fn blackfeather_first_mark_at_full_health_only_displays_vamp() {
        contact(
            "Blackfeather",
            EntityTemplate::LeadMinion,
            &[505, 500, 460, 463, 458],
            0.,
            &[-182., 18.2],
        );
    }
    // 8454884c #17253, #17591..92, #17724..25. Isolate the perk with
    // ordinary attacks and reconcile nominal and credited vamp separately.
    fn repeated_heartthrob(missing: f32) {
        contacts(
            "Blackfeather",
            EntityTemplate::LeadMinion,
            &[505, 500, 460, 463, 458],
            missing,
            &[
                &[-182., 18.2],
                &[
                    f32::from_bits(0xc0e8ba2f),
                    f32::from_bits(0x3f3a2e8c),
                    -182.,
                    18.2,
                ],
                &[
                    f32::from_bits(0xc168ba2f),
                    f32::from_bits(0x3fba2e8c),
                    -182.,
                    18.2,
                ],
            ],
        );
    }

    #[test]
    fn heartthrob_each_prior_stack_credits_vamp_before_weapon() {
        repeated_heartthrob(150.);
    }

    #[test]
    fn heartthrob_full_health_still_displays_both_components() {
        repeated_heartthrob(0.);
    }

    #[test]
    fn heartthrob_one_stack_exhausts_the_last_fraction_of_headroom() {
        repeated_heartthrob(18.5);
    }

    #[test]
    fn heartthrob_weapon_clamps_after_one_stack() {
        repeated_heartthrob(25.);
    }

    #[test]
    fn heartthrob_two_stacks_finish_the_recovery() {
        repeated_heartthrob(38.);
    }

    // 8454884c #17402..04, #17591..99, #17723..28. The game crate
    // verifies the two compact grants. Check their authoritative inputs
    // here, plus the independent displayed and credited equipment heals.
    fn rose_chain(marked: bool, missing: f32, lethal: bool) {
        let mut w = Arena::Aral.world_with_heroes(&[(0, "Blackfeather")]);
        let actor = w.entities[0].id;
        w.practice_add_levels(actor, 6 - w.entities.level(0))
            .unwrap();
        w.entities.set_ability_ranks(0, [3, 2, 1]);
        w.entities.set_gold(0, 20_000);
        for template in [505, 500, 460, 463, 458] {
            w.purchase(actor, BasicItem::from_template(template).unwrap())
                .unwrap();
        }
        let i = (0..120 * TICK_HZ)
            .find_map(|_| {
                w.step();
                w.entities.iter().position(|e| {
                    e.type_id == EntityTemplate::LeadMinion.as_raw() && e.team != w.entities[0].team
                })
            })
            .unwrap();
        let victim = w.entities[i].id;
        let origin = Position { x: 0., y: 4. };
        let rose = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position { x: 6., ..origin }),
        };
        for (stage, cmd) in [Command::Attack(victim), rose, Command::Attack(victim)]
            .into_iter()
            .enumerate()
            .skip(usize::from(!marked))
        {
            w.entities.set_position(0, origin);
            w.entities.set_position(i, Position { x: 1., ..origin });
            w.entities.set_hp(0, w.entities.max_hp(0) - missing);
            if stage == 2 {
                w.entities.set_hp(
                    i,
                    if lethal {
                        f32::from_bits(0x429510d2)
                    } else {
                        300.
                    },
                );
            }
            let mut d = Duel::new(w, Arena::Aral, "Blackfeather");
            d.world.command(actor, cmd).unwrap();
            let (frame, opening) = (0..2 * TICK_HZ)
                .find_map(|_| {
                    let hp = d.world.entities.hp(i);
                    let events = d.world.step();
                    // Rank one BonusDefenseDuringDash, independently
                    // priced from the FortifiedHealth grant.
                    if events.iter().any(|e| {
                        matches!(e, Event::Combat(CombatEvent::BuffApplied { buff, .. })
                            if buff.target == actor && buff.kind == SimBuffKind::FortifiedHealth)
                    }) {
                        assert_eq!(stage, 1);
                        d.heroes[0].fortified_health += 75.;
                    }
                    d.check(&events);
                    let hit = events.iter().any(|e| {
                        matches!(e, Event::Combat(CombatEvent::Damage { source, target, .. })
                            if (*source, *target) == (actor, victim))
                    });
                    hit.then_some((events, hp))
                })
                .expect("Blackfeather contact");
            w = d.world;
            assert_eq!(w.rose_contact_this_tick(actor, victim), stage == 1);
            let mut remaining = opening;
            let mut display = Vec::new();
            for event in frame {
                match event {
                    Event::Item(ItemEvent::EquipmentHeal {
                        actor: id,
                        amount,
                        kind,
                    }) if id == actor => {
                        assert_eq!(
                            kind,
                            if amount == 30. {
                                EquipmentHeal::LastHit
                            } else {
                                EquipmentHeal::Vampirism
                            }
                        );
                        display.push(amount.to_bits());
                    }
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target,
                        amount,
                        presentation: Some(p),
                        ..
                    }) if target == victim => {
                        remaining -= amount;
                        if source == actor {
                            display.push((-w.impact_damage(p, amount)).to_bits());
                        }
                    }
                    _ => {}
                }
            }
            if stage == 2 && lethal {
                assert_eq!(remaining, 0.);
                assert_eq!(
                    display,
                    [0x41f00000, 0xc168ba2f, 0x3fba2e8c, 0xc3360000, 0x40ee8150]
                );
                assert_eq!(w.player_score(actor).unwrap().lane_last_hits, 1);
                return;
            }
            let expected: &[u32] = match stage {
                0 => &[0xc3360000, 0x4191999a],
                1 if marked => &[
                    0xc0e8ba2f, 0x3f3a2e8c, 0xc2e38000, 0x41360000, 0xc2700000, 0x40c00000,
                ],
                1 => &[0xc2e38000, 0x41360000, 0xc2700000, 0x40c00000],
                _ => &[0xc168ba2f, 0x3fba2e8c, 0xc3360000, 0x4191999a],
            };
            assert_eq!(display, expected);
            assert_eq!(w.entities.hp(i), remaining);
            let buffs: Vec<_> = w
                .active_actor_buffs(victim)
                .into_iter()
                .filter(|b| b.kind == SimBuffKind::BlackfeatherHeartthrob)
                .map(|b| (b.source, b.stacks, b.remaining_seconds))
                .collect();
            let stacks = if stage == 0 || !marked { 1 } else { 2 };
            assert_eq!(buffs, [(actor, stacks, 7.)]);
            if !marked || stage == 2 {
                return;
            }
            w.command(actor, Command::Stop).unwrap();
            for _ in 0..TICK_HZ {
                w.step();
            }
        }
    }
    #[test]
    fn rose_unmarked_lead_pays_two_components_and_gets_its_first_mark() {
        rose_chain(false, 100., false);
    }
    #[test]
    fn rose_first_contact_with_full_health_still_publishes_both_vamps() {
        rose_chain(false, 0., false);
    }
    #[test]
    fn rose_first_contact_exhausts_headroom_during_the_second_component() {
        rose_chain(false, 12., false);
    }
    #[test]
    fn rose_marked_contact_caps_the_first_vamp_before_weapon_damage() {
        rose_chain(true, 0.25, false);
    }
    #[test]
    fn rose_survivor_gets_no_book_heal() {
        rose_chain(true, 200., false);
    }
    #[test]
    fn rose_last_hit_displays_book_before_both_vamps() {
        rose_chain(true, 200., true);
    }
    #[test]
    fn rose_last_hit_with_no_headroom_still_displays_three_heals() {
        rose_chain(true, 0., true);
    }
    #[test]
    fn rose_last_hit_with_fractional_headroom_clamps_the_credit() {
        rose_chain(true, 0.5, true);
    }
    #[test]
    fn rose_last_hit_clamps_during_the_last_component() {
        rose_chain(true, 35., true);
    }

    #[test]
    fn rose_unmarked_weapon_vamp_fills_the_bar_exactly() {
        rose_chain(false, 11.375, false);
    }
    #[test]
    fn rose_unmarked_both_heals_fill_the_bar_exactly() {
        rose_chain(false, 17.375, false);
    }
    #[test]
    fn rose_marked_weapon_vamp_clamps_after_crystal_vamp() {
        rose_chain(true, 8., false);
    }
    #[test]
    fn rose_marked_last_component_clamps_after_two_credits() {
        rose_chain(true, 16., false);
    }

    #[test]
    fn assisted_inara_hits_the_ranged_minion_once() {
        contact("Inara", EntityTemplate::MinionRange5v5, &[], 100., &[-85.8]);
    }
}
