//! Production health and energy writes must say how the client learns of them.
//!
//! Every write outside `ecs/actors.rs` goes through a `set_*_accounted` helper
//! with a `SilentVitalsReason`, or through a helper that emits its own event.

use std::fs;
use std::path::{Path, PathBuf};

use halcyon_data::GameData;
use halcyon_sim::{
    AbilitySlot, BasicItem, CastTarget, Command, ItemTarget, Position, TICK_HZ, World,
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
const TEST_ATTRIBUTE: &str = "#[cfg(test)]";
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

/// Drop each `#[cfg(test)]` item and collect the out-of-line modules it names.
fn strip_test_items(code: &str) -> (String, Vec<String>) {
    let mut out = code.as_bytes().to_vec();
    let mut modules = Vec::new();
    let mut from = 0;
    while let Some(found) = code[from..].find(TEST_ATTRIBUTE) {
        let start = from + found;
        let body = start + TEST_ATTRIBUTE.len();
        let mut depth = 0_i32;
        let mut end = code.len();
        for (offset, byte) in code[body..].bytes().enumerate() {
            match byte {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth -= 1,
                _ => {}
            }
            if depth == 0 && (byte == b'}' || byte == b';') {
                end = body + offset + 1;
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
    let (code, _) = strip_test_items(&blank_non_code(source));
    code.lines()
        .enumerate()
        .filter(|(_, line)| RAW_VITALS_CALLS.iter().any(|call| line.contains(call)))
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
fn the_scan_reports_raw_writes_and_ignores_accounted_ones() {
    let source = "fn a() {\n    room.entities.set_hp(0, 1.);\n    actors\n        .set_energy(0, 1.);\n    actors.set_hp_accounted(0, 1., reason);\n}\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [2, 4]);
}

#[test]
fn the_scan_ignores_tests_comments_and_strings_but_not_code_after_them() {
    let source = "// a.set_hp(0, 1.)\nconst A: &str = \".set_vitals(\";\n#[cfg(test)]\nmod tests {\n    fn b() { a.set_hp(0, 1.); }\n}\nfn c() { a.set_vitals(0, v); }\n";
    let lines: Vec<usize> = violations(source).iter().map(|found| found.line).collect();
    assert_eq!(lines, [7]);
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
    ReflexBlock,
    Item(BasicItem),
    /// Hold the item and lose enough health for it to react.
    Burst(BasicItem),
}

/// A running match that checks every actor's shield after each step.
struct ShieldTrial {
    world: World,
    name: String,
}

impl ShieldTrial {
    fn start(hero: &str, grant: ShieldGrant) -> Self {
        let data = GameData::builtin();
        let mut world = World::from_data(51, 3, data).unwrap();
        world.assign_teams(&[0, 1, 0]).unwrap();
        world.enable_builtin_hero_kits();
        for (seat, name) in [(SUBJECT, hero), (ENEMY, "Ringo"), (ALLY, "Catherine")] {
            world.select_hero(seat, name, data).unwrap();
            world.entities[seat].bot = false;
            world.entities.set_level(seat, 12);
            world.entities.set_ability_ranks(seat, [3, 3, 2]);
            world.entities.set_max_energy(seat, 2000.);
            world.entities.set_energy(seat, 2000.);
            world.entities.set_max_hp(seat, 5000.);
            world.entities.set_hp(seat, 4000.);
            world.entities.set_gold(seat, 20_000);
        }
        let mut trial = Self {
            world,
            name: format!("{hero} {grant:?}"),
        };
        // Shops only sell at the base, so buy before walking out.
        let instance = match grant {
            ShieldGrant::ReflexBlock => Some(trial.buy(BasicItem::ReflexBlock)),
            ShieldGrant::Item(item) | ShieldGrant::Burst(item) => Some(trial.buy(item)),
            _ => None,
        };
        for seat in [SUBJECT, ENEMY, ALLY] {
            let x = 24. + 2. * seat as f32;
            trial
                .world
                .entities
                .set_position(seat, Position { x, y: 0. });
        }
        trial.use_grant(grant, instance);
        for _ in 0..GRANT_LIMIT_TICKS {
            if trial.holder().is_some() {
                break;
            }
            trial.step();
        }
        assert!(trial.holder().is_some(), "{} grants a shield", trial.name);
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
        ("Adagio", ShieldGrant::OwnCast(AbilitySlot::C)),
        ("Ardan", ShieldGrant::AllyCast(AbilitySlot::A)),
        ("Yates", ShieldGrant::PointCast(AbilitySlot::C)),
        ("Ringo", ShieldGrant::ReflexBlock),
        ("Ringo", ShieldGrant::Item(BasicItem::Crucible)),
        ("Ringo", ShieldGrant::Burst(BasicItem::SlumberingHusk)),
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
    trial.step();
    if trial.world.entities.hp(holder) <= 0. {
        assert_eq!(trial.shield(holder), 0., "{} dies with it", trial.name);
    }
    for _ in 0..TICK_HZ {
        trial.step();
    }
}
