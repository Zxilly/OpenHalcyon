import contextlib
import io
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

if __package__:
    from . import audit_protocol_tables as audit
else:
    import audit_protocol_tables as audit

SOURCES = {
    audit.BUFF_ENUM: """
#[repr(u16)]
pub enum BuffDefinition {
    /// A comment with = 9999, inside it.
    Leaky = 1,
    Lasting = 2,
    Forced = 3,
    KitMark = 4,
    Persistent = 5,
    Mapped = 6,
    Untracked = 7,
    Codec = 8,
}
""",
    audit.PACKETS: """
pub(super) const fn requires_cancel_on_timeout(def: BuffDefinition) -> bool {
    is_kit_mark(def) || matches!(def, BuffDefinition::Forced)
}
pub(super) const fn is_kit_mark(def: BuffDefinition) -> bool {
    matches!(def, BuffDefinition::KitMark)
}
fn bits(seconds: f32) -> u16 { BuffPrefix::timed_self(0, 0, BuffDefinition::Codec, seconds).duration_bits }
""",
    audit.HERO_WIRE_MOD: """
fn definition(kind: SimBuffKind) -> BuffDefinition {
    match kind { SimBuffKind::Marked => BuffDefinition::Mapped }
}
fn grant(out: &mut Batch) {
    // apply_buff(1, 2, 3, BuffDefinition::Untracked, 9.0) is only a comment.
    out.extend(packets::apply_buff(id(1, 2), 2, 3, BuffDefinition::Leaky, 1.5));
    out.extend(packets::apply_buff(1, 2, 3, BuffDefinition::Forced, 2.0));
    out.extend(packets::apply_buff(1, 2, 3, BuffDefinition::Persistent, -1.0));
}
fn end(dead: bool) {
    let cleared_by_death = dead
        && matches!(active.definition, BuffDefinition::Forced | BuffDefinition::KitMark);
}
#[cfg(test)]
mod tests { fn t() { apply_buff(1, 2, 3, BuffDefinition::Untracked, 1.0); } }
""",
    audit.PROFILES: """
static PROFILES: [HeroAbilityProfile; 1] = [HeroAbilityProfile::new(
    EntityTemplate::Hero,
    "Hero",
    [None, None, None],
    SlotWireSpec::new("Ability__Hero__A", [9.0, 8.0, 7.0, 6.0, 5.0]).muzzle("Body"),
    SlotWireSpec::with_cd_var("Ability__Hero__B", "RELOAD", [4.0; 5]),
    SlotWireSpec::new("Ability__Hero__C", cd3(90.0, 80.0, 70.0)),
)];
""",
    audit.KITS / "hero.rs": """
kit!(
    slot(T::Hero, S::A, CastTargeting::GroundPoint)
        .with_cost(ValueSpec::var("Energy Cost", [30.0; 5]))
        .with_startup(ValueSpec::constant(0.4)),
    slot(T::Hero, S::B, CastTargeting::GroundPoint).with_exec(hero_b_cast),
    slot(T::Hero, S::C, CastTargeting::GroundPoint).with_exec(hero_c_cast),
    sub("Ability__Hero__Gone", CastTargeting::GroundPoint),
);
fn hero_b_cast() { if target.kind == Kind::Tower { scale(); } }
fn hero_c_cast() {}
""",
}


def buff(raw, name, f24=1, f2c=0, f2d=0):
    return {"id": raw, "name": name, "off": 0, "f24": f24, "f2c": f2c, "f2d": f2d}


BUFFS = [
    buff(1, "Buff_Hero_Leaky", f24=0),
    buff(2, "Buff_Talent_Lasting", f24=0),
    buff(3, "Buff_Forced"),
    buff(4, "Buff_KitMark", f2c=1),
    buff(5, "Buff_Persistent", f24=0),
    buff(6, "Buff_Mapped", f24=0),
    buff(7, "Buff_Untracked", f24=0),
    buff(8, "Buff_Codec", f24=0),
]


def variable(name, ranks, label=None):
    return {"name": name, "base": ranks[0], "ranks": ranks, "stat_label_id": label, "stat_label": label and str(label)}


def ability(slot, rank, *variables):
    return {"ability_id": f"Ability__Hero__{slot}", "max_rank_guess": rank, "variables": list(variables)}


HEROES = [{
    "hero_id": "Hero",
    "name_en": "Hero",
    "extra_variables": [],
    "abilities": [
        ability("A", 5, variable("COOLDOWN", [9.0, 8.0, 7.0, 6.0, 4.0], 44), variable("Energy Cost", [30.0] * 5, 54),
                variable("Startup Delay", [0.2] * 5)),
        ability("B", 5, variable("RELOAD", [4.0] * 5), variable("Turret Damage", [0.5] * 5),
                variable("Startup Slow Amount", [0.35] * 5)),
        ability("C", 3, variable("Cooldown", [90.0, 80.0, 70.0], 44), variable("CAST_DELAY", [0.7] * 3),
                variable("STRUCTURE_DAMAGE_REDUCTION", [0.5] * 3)),
    ],
}]


class AuditProtocolTablesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        for path, source in SOURCES.items():
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(source, encoding="utf-8")
        self.buffs = self.root / "buffs.json"
        self.abilities = self.root / "abilities.json"
        self.buffs.write_text(json.dumps(BUFFS), encoding="utf-8")
        self.abilities.write_text(json.dumps(HEROES), encoding="utf-8")

    def find(self, rule):
        report = audit.build_report(self.root, self.buffs, self.abilities)
        return {f["entity"]: f for f in report["findings"] if f["rule"] == rule}

    def test_buff_f24_zero_active_grant_flags_error(self):
        found = self.find("f24_zero_missing_cancel")["BuffDefinition::Leaky (1)"]
        self.assertEqual(found["severity"], "error")
        self.assertEqual((found["file"], found["line"]), (audit.HERO_WIRE_MOD.as_posix(), 7))

    def test_buff_f24_zero_passive_classified_as_info(self):
        found = self.find("f24_zero_missing_cancel")
        buckets = {entity: (f["severity"], f["metadata"]["bucket"]) for entity, f in found.items()}
        self.assertEqual(buckets, {
            "BuffDefinition::Leaky (1)": ("error", "finite_grant"),
            "BuffDefinition::Lasting (2)": ("info", "passive_permanent"),
            "BuffDefinition::Persistent (5)": ("info", "infinite_grant"),
            "BuffDefinition::Mapped (6)": ("warn", "unresolved_duration"),
            # Comments, test modules and codec helpers are not grants.
            "BuffDefinition::Untracked (7)": ("info", "not_granted"),
            "BuffDefinition::Codec (8)": ("info", "not_granted"),
        })

    def test_game_grants_outside_hero_wire_exclude_test_only_modules(self):
        sources = {
            "abilities/legacy/reboot.rs": "BuffPrefix::timed_self(actor, id, BuffDefinition::Untracked, seconds)",
            "replication/extra.rs": "use BuffDefinition as Def; packets::apply_buff(a, b, c, Def::Untracked, 1.)",
            "modes/opening.rs": """BuffPrefix { definition: BuffDefinition::Untracked.as_raw(),
                                 duration_bits: BuffApplication::INFINITE_DURATION_BITS, ..base }""",
            "transport/recording.rs": "#[cfg(test)] mod wire_instances;",
            "transport/recording/wire_instances.rs": "BuffPrefix::timed_self(a, b, BuffDefinition::Untracked, 2.)",
            "modes/scene.rs": "#[test] fn fixture() { apply_buff(a, b, c, BuffDefinition::Untracked, 3.); }",
        }
        for name, body in sources.items():
            path = self.root / audit.GAME_SOURCE / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body, encoding="utf-8")
        sites = audit.parse_grants(audit.Tree(self.root)).direct["Untracked"]
        self.assertEqual({(Path(s.file).name, s.finite) for s in sites},
                         {("reboot.rs", True), ("extra.rs", True), ("opening.rs", False)})

    def test_checked_in_grants_match_their_advertised_lifetimes(self):
        tree = audit.Tree(Path(audit.__file__).resolve().parent.parent)
        grants = audit.parse_grants(tree)
        for variant in ("AmaelACharged", "YlvaACharged", "LanceGuardOverdrive", "AlphaPerkReboot"):
            with self.subTest(variant=variant):
                self.assertTrue(grants.direct[variant])
                self.assertFalse(any(site.finite for site in grants.direct[variant]))
        for variant, path in (("RebootCooldown", "abilities/legacy/reboot.rs"),
                              ("GwenPerkTimer", "replication/npc_projectile.rs"),
                              ("BaptistePerkEmpowered", "replication/baptiste.rs")):
            with self.subTest(variant=variant):
                self.assertTrue(any(site.finite and site.file.endswith(path) for site in grants.direct[variant]))

    def test_native_ability_table_matches_shipped_data(self):
        root = Path(audit.__file__).resolve().parent.parent
        heroes = audit.load_rows(root / audit.ABILITIES_FALLBACK, {"hero_id", "abilities"})
        findings, stats = audit.audit_ability_table(audit.Tree(root), heroes)
        self.assertEqual(findings, [])
        self.assertEqual(stats, {"native_abilities_matched": 277, "native_abilities_total": 277})

    @patch.object(audit, "NATIVE_ABILITY_COUNT", 3)
    def test_ability_generator_preserves_helpers_and_reports_drift(self):
        path = self.root / audit.ABILITY_TABLE
        path.write_text("fn helper() {}\npub const NATIVE_ABILITIES: [NativeAbilityMeta; 0] = [\n];\n",
                        encoding="utf-8")
        args = ("--write-ability-table", "--abilities-json", self.abilities)
        self.assertEqual(self.run_cli(*args)[0], 0)
        source = path.read_text(encoding="utf-8")
        self.assertTrue(source.startswith("fn helper() {}"))
        self.assertIn("Some([90.0, 80.0, 70.0, 70.0, 70.0])", source)
        self.assertNotIn("0.35", source)
        self.assertEqual(self.run_cli(*args)[0], 0)
        self.assertEqual(path.read_text(encoding="utf-8"), source)
        path.write_text(source.replace("90.0", "91.0"), encoding="utf-8")
        drift = self.find("native_ability_table_drift")
        self.assertEqual(drift["Ability__Hero__C"]["severity"], "error")
        path.write_text(source.replace("; 3]", "; 4]"), encoding="utf-8")
        self.assertEqual(self.find("native_ability_table_length")["NATIVE_ABILITIES"]["severity"], "error")

    def test_ability_row_uses_primary_cooldown_and_discards_free_energy(self):
        row = audit.ability_row(ability("C", 3, variable("Cooldown2", [0.2], 44),
                                        variable("Cooldown", [30.0, 25.0, 20.0], 48),
                                        variable("ENERGY_COST", [0.0], 54)))
        self.assertIn("cooldowns: Some([30.0, 25.0, 20.0, 20.0, 20.0])", row)
        self.assertIn("energy_costs: None", row)

    def test_buff_rules_against_native_tables(self):
        root = Path(audit.__file__).resolve().parent.parent
        buffs = Path(os.environ.get("HALCYON_KINDRED_BUFFS_JSON") or root / audit.BUFFS_FALLBACK)
        if not buffs.is_file() and not os.environ.get("HALCYON_KINDRED_BUFFS_JSON"):
            self.skipTest("set HALCYON_KINDRED_BUFFS_JSON to check the native buff table")
        report = audit.build_report(root, buffs, root / audit.ABILITIES_FALLBACK)
        self.assertEqual(report["summary"]["counts_by_severity"]["error"], 0)
        warnings = [f for f in report["findings"] if f["severity"] == "warn"]
        self.assertNotIn("structure_damage_rule_missing", {f["rule"] for f in warnings})
        self.assertNotIn("f24_one_redundant_cancel", {f["rule"] for f in warnings})
        cleared = report["summary"]["cleared_by_death"]
        # The packed table replaced the former 38-variant allowlist.
        definitions = {raw for _, raw, _ in audit.parse_buff_enum(audit.Tree(root))}
        native = audit.load_rows(buffs, {"id", "f2c"})
        self.assertEqual({r["id"] for r in cleared},
                         {r["id"] for r in native if r["id"] in definitions and not r["f2c"]})
        self.assertEqual({row["f2c"] for row in cleared}, {0})

    @patch.object(audit, "NATIVE_BUFF_COUNT", 3)
    def test_buff_flags_audit_and_generator_support_optional_f2e_column(self):
        flags_path = self.root / audit.BUFF_FLAGS
        flags_path.parent.mkdir(parents=True, exist_ok=True)
        flags_path.write_text(
            "pub const NATIVE_BUFF_FLAGS: [u8; 3] = [\n    0x00, 0x00, 0x00,\n];\n",
            encoding="utf-8",
        )
        rows_with_f2e = [
            {**buff(0, "Buff_A", f24=1, f2c=0, f2d=0), "f2e": 1},
            {**buff(1, "Buff_B", f24=0, f2c=1, f2d=1), "f2e": 0},
            {**buff(2, "Buff_C", f24=1, f2c=1, f2d=1), "f2e": 1},
        ]
        self.buffs.write_text(json.dumps(rows_with_f2e), encoding="utf-8")
        self.assertEqual(self.run_cli("--write-buff-flags", "--buffs-table", self.buffs)[0], 0)
        self.assertEqual(audit.parse_buff_flags(audit.Tree(self.root)), [0x09, 0x06, 0x0F])
        findings, stats = audit.audit_buff_flags(audit.Tree(self.root), {r["id"]: r for r in rows_with_f2e})
        self.assertEqual(findings, [])
        self.assertEqual(stats["native_buff_flags_mask"], 0x0F)

        # Flipping f2e in the 4-column table must report native_buff_flags_drift.
        drifted = [{**r, "f2e": 0} if r["id"] == 0 else r for r in rows_with_f2e]
        findings, _ = audit.audit_buff_flags(audit.Tree(self.root), {r["id"]: r for r in drifted})
        self.assertEqual([f.rule for f in findings], ["native_buff_flags_drift"])

        # Legacy 3-column JSON without f2e audits bits 0..2 cleanly and preserves f2e on regenerate.
        legacy_rows = [{k: v for k, v in r.items() if k != "f2e"} for r in rows_with_f2e]
        self.buffs.write_text(json.dumps(legacy_rows), encoding="utf-8")
        findings, stats = audit.audit_buff_flags(audit.Tree(self.root), {r["id"]: r for r in legacy_rows})
        self.assertEqual(findings, [])
        self.assertEqual(stats["native_buff_flags_mask"], 0x07)
        self.assertEqual(self.run_cli("--write-buff-flags", "--buffs-table", self.buffs)[0], 0)
        self.assertEqual(audit.parse_buff_flags(audit.Tree(self.root)), [0x09, 0x06, 0x0F])

        # Partial f2e coverage across rows is rejected.
        partial = [rows_with_f2e[0], legacy_rows[1], rows_with_f2e[2]]
        with self.assertRaises(audit.AuditInputError):
            audit.audit_buff_flags(audit.Tree(self.root), {r["id"]: r for r in partial})

    def test_prefix_overrides_mark_deadline_and_only_transformed_direct_calls(self):
        packets = self.root / audit.PACKETS
        packets.write_text(SOURCES[audit.PACKETS] + """
fn buff_prefix(definition: BuffDefinition, seconds: f32) -> BuffPrefix {
    let seconds = if matches!(definition, BuffDefinition::Forced | BuffDefinition::Mapped) {
        -1.0
    } else { seconds };
    raw_prefix(target, source, instance, definition.as_raw(), seconds)
}
""", encoding="utf-8")
        engine = self.root / audit.ENGINE_MOD
        engine.parent.mkdir(parents=True, exist_ok=True)
        engine.write_text("match kind { marks::ACTIVE => SimBuffKind::Marked }", encoding="utf-8")
        (self.root / audit.KITS / "mark.rs").write_text(
            "ctx.add_mark(actor, marks::ACTIVE, 1, 1, 3.0);", encoding="utf-8")
        forced = self.find("f24_one_redundant_cancel")["BuffDefinition::Forced (3)"]
        self.assertEqual(forced["severity"], "info")
        mapped = self.find("f24_zero_missing_cancel")["BuffDefinition::Mapped (6)"]["metadata"]
        self.assertEqual(mapped["bucket"], "infinite_grant")
        self.assertTrue(any("mark.rs:1 (-1.0)" in site for site in mapped["infinite_grants"]))
        with packets.open("a", encoding="utf-8") as source:
            source.write("BuffPrefix::timed_self(actor, id, BuffDefinition::Forced, 2.);")
        self.assertEqual(self.find("f24_one_redundant_cancel")["BuffDefinition::Forced (3)"]["severity"], "warn")

    def test_grants_the_official_server_leaves_uncancelled_are_info(self):
        for raw in (334, 406, 684, 808):
            with self.subTest(raw=raw):
                (self.root / audit.BUFF_ENUM).write_text(
                    f"enum BuffDefinition {{ Leaky = {raw} }}", encoding="utf-8")
                self.buffs.write_text(json.dumps([buff(raw, "Buff_Leaky", f24=0)]), encoding="utf-8")
                found = self.find("f24_zero_missing_cancel")[f"BuffDefinition::Leaky ({raw})"]
                self.assertEqual((found["severity"], found["metadata"]["bucket"]), ("info", "official_uncancelled"))

    def test_explicit_timeout_only_covers_the_matching_grant_in_the_same_module(self):
        enum = self.root / audit.BUFF_ENUM
        enum.write_text(SOURCES[audit.BUFF_ENUM].replace("Untracked", "BaptistePerkEmpowered"), encoding="utf-8")
        path = self.root / audit.GAME_SOURCE / "replication/baptiste.rs"
        path.parent.mkdir(parents=True)
        module = """
use BuffDefinition as Def;
fn grant(instance: u32, def: Def, seconds: f32) { BuffPrefix::timed_self(actor, handle(instance), def, seconds); }
fn empower() {
    grant(instance, Def::BaptistePerkEmpowered, 4.);
    grant(other, Def::Codec, 2.);
}
fn append() {
    if let Reap::Expired { instance } = change {
        BuffMutation { instance: handle(instance), change: BuffChange::Timeout, ..base };
    }
}
"""
        path.write_text(module, encoding="utf-8")
        found = self.find("f24_zero_missing_cancel")
        entity = "BuffDefinition::BaptistePerkEmpowered (7)"
        timed = found[entity]
        self.assertEqual((timed["severity"], timed["metadata"]["bucket"]), ("info", "explicit_timeout"))
        self.assertEqual(found["BuffDefinition::Codec (8)"]["severity"], "error")

        path.write_text(module.replace("instance: handle(instance)", "instance: handle(other)"), encoding="utf-8")
        self.assertEqual(self.find("f24_zero_missing_cancel")[entity]["severity"], "error")

        # The same definition can also be granted independently of Reap.
        path.write_text(module + "fn other() { grant(other, Def::BaptistePerkEmpowered, 3.); }", encoding="utf-8")
        uncovered = self.find("f24_zero_missing_cancel")[entity]
        self.assertEqual((uncovered["severity"], uncovered["line"]), ("error", len(module.splitlines()) + 1))

    def test_checked_in_timeouts_exclude_unrelated_reveals(self):
        managed = audit.explicit_timeout_buffs(audit.Tree(Path(audit.__file__).resolve().parent.parent))
        self.assertIn("BaptistePerkEmpowered", managed)
        self.assertIn("Withdraw", managed)
        self.assertNotIn("Revealed", managed)

    def test_buff_f24_one_in_cancel_list_flags_warn(self):
        found = self.find("f24_one_redundant_cancel")
        self.assertEqual({f["severity"] for f in found.values()}, {"warn"})
        self.assertEqual(set(found), {"BuffDefinition::Forced (3)", "BuffDefinition::KitMark (4)"})
        self.assertIn("finite duration", found["BuffDefinition::Forced (3)"]["actual"])

    def test_kit_mark_outside_timeout_function_does_not_force_cancel(self):
        source = SOURCES[audit.PACKETS].replace("is_kit_mark(def) || ", "/* is_kit_mark(def) */ ")
        source += "fn deliver(def: BuffDefinition) { if is_kit_mark(def) { queue(); } }"
        (self.root / audit.PACKETS).write_text(source, encoding="utf-8")
        self.assertEqual(set(self.find("f24_one_redundant_cancel")), {"BuffDefinition::Forced (3)"})
        summary = audit.build_report(self.root, self.buffs, self.abilities)["summary"]
        self.assertEqual(summary["is_kit_mark"], 1)
        self.assertEqual(summary["force_cancel_union"], 1)

    def test_cleared_by_death_helper_reads_only_its_own_variants(self):
        (self.root / audit.HERO_WIRE_MOD).write_text("""
const fn cleared_by_death(def: BuffDefinition) -> bool {
    matches!(def, BuffDefinition::Forced | BuffDefinition::KitMark)
}
fn end() { let cleared_by_death = dead && cleared_by_death(BuffDefinition::Mapped); }
""", encoding="utf-8")
        report = audit.build_report(self.root, self.buffs, self.abilities)
        self.assertEqual([(row["variant"], row["f2c"]) for row in report["summary"]["cleared_by_death"]],
                         [("Forced", 0), ("KitMark", 1)])
        self.assertEqual(self.find("cleared_by_death_flag_mismatch")["BuffDefinition::KitMark (4)"]["line"], 3)

    def test_cleared_by_death_with_f2c_one_flags_warn(self):
        found = self.find("cleared_by_death_flag_mismatch")
        self.assertEqual(found["BuffDefinition::KitMark (4)"]["severity"], "warn")
        self.assertNotIn("BuffDefinition::Forced (3)", found)
        self.assertEqual(found["BuffDefinition::Leaky (1)"]["severity"], "info")

    def test_buff_ids_must_be_unique_and_known(self):
        enum = self.root / audit.BUFF_ENUM
        enum.write_text("pub enum BuffDefinition { One = 1, Again = 1, Far = 0x2000 }", encoding="utf-8")
        self.assertEqual(set(self.find("duplicate_raw_id")), {"BuffDefinition::Again (1)"})
        self.assertEqual(set(self.find("out_of_range_id")), {"BuffDefinition::Far (8192)"})

    def test_ability_cooldown_and_startup_mismatch_detected(self):
        cooldowns = self.find("cooldown_curve_mismatch")
        self.assertEqual(set(cooldowns), {"Ability__Hero__A"})
        self.assertEqual(cooldowns["Ability__Hero__A"]["severity"], "error")
        startups = self.find("startup_windup_mismatch")
        self.assertEqual(set(startups), {"Ability__Hero__A", "Ability__Hero__C"})
        self.assertIn("0.4s", startups["Ability__Hero__A"]["actual"])
        self.assertIn("no .with_startup", startups["Ability__Hero__C"]["actual"])
        self.assertEqual(set(self.find("unknown_ability_id")), {"Ability__Hero__Gone"})
        self.assertEqual(self.find("energy_cost_mismatch"), {})

    def test_animation_and_empowered_attack_are_separate_from_cast_windup(self):
        for ability_id, phase in [("Ability__Alpha__A", "Startup Animation Delay"),
                                  ("Ability__Lance__C", "Empowered Attack Startup Duration")]:
            with self.subTest(ability=ability_id):
                findings = audit.audit_startup(ability_id, None, [variable(phase, [0.3])],
                                               1, phase, [], ("kit.rs", 1))
                self.assertEqual(findings[0].severity, "info")
                self.assertIn("after", findings[0].actual)

    def test_cost_bound_to_a_matching_non_energy_curve_is_still_wrong(self):
        path = audit.KITS / "hero.rs"
        (self.root / path).write_text(SOURCES[path].replace('"Energy Cost", [30.0; 5]',
                                                           '"COOLDOWN", [9., 8., 7., 6., 4.]'), encoding="utf-8")
        found = self.find("energy_cost_mismatch")["Ability__Hero__A"]
        self.assertIn("Energy Cost", found["expected"])
        self.assertIn("COOLDOWN", found["actual"])

    def test_structure_damage_rule_check(self):
        found = self.find("structure_damage_rule_missing")
        self.assertEqual({k: f["severity"] for k, f in found.items()},
                         {"Ability__Hero__B": "info", "Ability__Hero__C": "warn"})
        kit = self.root / audit.KITS / "hero.rs"
        kit.write_text(kit.read_text(encoding="utf-8") + 'fn cut() { v.var("Turret Damage", [0.5; 5]); }',
                       encoding="utf-8")
        self.assertIn("Ability__Hero__B", self.find("structure_damage_rule_missing"))
        source = kit.read_text(encoding="utf-8").replace("scale();", "cut();")
        kit.write_text(source, encoding="utf-8")
        self.assertNotIn("Ability__Hero__B", self.find("structure_damage_rule_missing"))

    def test_incoming_mitigation_is_not_outgoing_structure_damage(self):
        source = self.abilities.read_text(encoding="utf-8").replace("Turret Damage", "Turret Mitigation")
        self.abilities.write_text(source, encoding="utf-8")
        self.assertEqual(set(self.find("structure_damage_rule_missing")), {"Ability__Hero__C"})

    def test_beam_structure_multiplier_is_scoped_to_its_slot(self):
        kit = self.root / audit.KITS / "hero.rs"
        beam = "Effect::beam().with_beam_opts(true, false, false, ValueSpec::zero(), 0.5)"
        with kit.open("a", encoding="utf-8") as source:
            source.write(f"static HERO_C_EFFS: &[Effect] = &[{beam}];")
        found = self.find("structure_damage_rule_missing")["Ability__Hero__C"]
        self.assertEqual(found["severity"], "info")

    def test_piercing_talent_requires_shared_tower_damage_handler(self):
        kit = self.root / audit.KITS / "hero.rs"
        source = kit.read_text(encoding="utf-8").replace(
            "hero_c_cast() {}", "hero_c_cast() { if talent == TalentSpecial::KestrelUltPierces { pierce(); } }")
        kit.write_text(source, encoding="utf-8")
        effect = audit.HEROES / "engine/effects.rs"
        path = self.root / effect
        path.parent.mkdir(parents=True)
        body = """
fn advance_effect() {
    let pierce = special == TalentSpecial::KestrelUltPierces;
    if kind == Kind::Tower { damage *= ctx.talent_mod("TURRET_DAMAGE"); }
}
"""
        path.write_text(body.replace("TURRET_DAMAGE", "MINION_DAMAGE"), encoding="utf-8")
        self.assertEqual(self.find("structure_damage_rule_missing")["Ability__Hero__C"]["severity"], "warn")
        path.write_text(body, encoding="utf-8")
        found = self.find("structure_damage_rule_missing")["Ability__Hero__C"]
        self.assertEqual((found["severity"], found["file"]), ("info", effect.as_posix()))

    def test_structure_lookup_must_belong_to_this_hero_and_slot(self):
        kit = self.root / audit.KITS / "hero.rs"
        shared = 'fn reduce() { v.var("STRUCTURE_DAMAGE_REDUCTION", [0.5; 3]); }'
        source = SOURCES[audit.KITS / "hero.rs"] + shared + "fn rival_c_cast() { reduce(); }"
        source = source.replace("scale();", "reduce();").replace("hero_c_cast() {}", "hero_c_cast() { DamageKind::Crystal; }")
        kit.write_text(source, encoding="utf-8")
        self.assertEqual(self.find("structure_damage_rule_missing")["Ability__Hero__C"]["severity"], "warn")
        kit.write_text(source.replace("DamageKind::Crystal;", "reduce();"), encoding="utf-8")
        self.assertNotIn("Ability__Hero__C", self.find("structure_damage_rule_missing"))

    def test_cli_uses_abilities_under_repo_root_without_override(self):
        fallback = self.root / "crates/data/assets/extra/abilities.json"
        fallback.parent.mkdir(parents=True, exist_ok=True)
        fallback.write_bytes(self.abilities.read_bytes())
        with patch.dict("os.environ", {"HALCYON_ABILITIES_JSON": ""}):
            self.assertEqual(self.run_cli("--buffs-table", self.buffs), (0, ""))

    def run_cli(self, *extra):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = audit.main(["--repo-root", str(self.root), *map(str, extra)])
        return code, err.getvalue()

    def test_cli_json_and_markdown_output_and_exit_codes(self):
        inputs = ("--buffs-table", self.buffs, "--abilities-json", self.abilities)
        json_out, md_out = self.root / "report.json", self.root / "report.md"
        self.assertEqual(self.run_cli(*inputs, "--json-out", json_out, "--md-out", md_out)[0], 0)
        report = json.loads(json_out.read_text(encoding="utf-8"))
        self.assertEqual(report["schema_version"], audit.SCHEMA_VERSION)
        self.assertEqual(report["summary"]["buff_definitions_checked"], len(BUFFS))
        self.assertEqual(report["summary"]["abilities_checked"], 3)
        self.assertEqual(sum(report["summary"]["counts_by_severity"].values()), len(report["findings"]))
        self.assertIn("## f24_zero_missing_cancel", md_out.read_text(encoding="utf-8"))
        # The specification's spelling of each flag is an alias.
        alias = ("--kindred-buffs", self.buffs, "--abilities-json", self.abilities, "--out-json", json_out)
        self.assertEqual(self.run_cli(*alias, "--fail-on-severity", "error")[0], 1)
        code, error = self.run_cli("--buffs-table", self.root / "absent.json", "--abilities-json", self.abilities)
        self.assertEqual(code, 2)
        self.assertIn("not found", error)


if __name__ == "__main__":
    unittest.main()
