import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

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
        ability("B", 5, variable("RELOAD", [4.0] * 5), variable("Turret Mitigation", [0.5] * 5),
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

    def test_grants_the_official_server_leaves_uncancelled_are_info(self):
        with patch.object(audit, "OFFICIAL_UNCANCELLED", {1}):
            found = self.find("f24_zero_missing_cancel")["BuffDefinition::Leaky (1)"]
        self.assertEqual((found["severity"], found["metadata"]["bucket"]), ("info", "official_uncancelled"))

    def test_buff_f24_one_in_cancel_list_flags_warn(self):
        found = self.find("f24_one_redundant_cancel")
        self.assertEqual({f["severity"] for f in found.values()}, {"warn"})
        self.assertEqual(set(found), {"BuffDefinition::Forced (3)", "BuffDefinition::KitMark (4)"})
        self.assertIn("finite duration", found["BuffDefinition::Forced (3)"]["actual"])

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

    def test_structure_damage_rule_check(self):
        found = self.find("structure_damage_rule_missing")
        self.assertEqual({k: f["severity"] for k, f in found.items()},
                         {"Ability__Hero__B": "info", "Ability__Hero__C": "warn"})
        kit = self.root / audit.KITS / "hero.rs"
        kit.write_text(kit.read_text(encoding="utf-8") + 'fn cut() { v.var("Turret Mitigation", [0.5; 5]); }',
                       encoding="utf-8")
        self.assertNotIn("Ability__Hero__B", self.find("structure_damage_rule_missing"))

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
