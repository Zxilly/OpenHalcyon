"""One complete, non-fail-fast comparison of the four reference recordings."""

import argparse
from collections import Counter
import csv
import json
import re
from pathlib import Path
import sys

import compare_solo_replay
import hero_event_report
import verify_aral_stun
import verify_cast_energy
import verify_combat_counters
import verify_hero_campaign
import verify_hero_levels
import verify_hero_shots
import verify_hero_xp
import verify_passive_income
import verify_wire_contract
from protocol_parity import compare, read_profile
from record_protocol_suite import DIFFICULTIES, ROOT, generate

# SHA-256 over ordered S->C opcode, original frame width and observed gameplay
# body. The pre-scene section contributes only opcode and width.
REFERENCES = {
    "c65272bb": "c421318ceb55bff80694c474c8fa947fdff18d8ca9675a99b0e7b1b66ef1634d",
    "ff8a37e1": "231a03fac0cfad7341df2e2a37ce3e04901fe1f8c4f28ece8340153231cfd6b6",
    "8033dd36": "4a710e1477a4d8a1b59c43e5ec4581dd2606adbf250a21c16f92f0ef662a33d3",
    "b98d3255": "16133fa4bffb12c5dd2683aa866cc658e1896caf8dd9284e6e6e82ca4a9d6276",
}
FAMILIES = ("prelude", "shapes", "fields", "heroes", "transitions", "bytes")
FEATURE_HEADER = ("pair", "area", "status", "feature", "reference_count", "local_count")


def rooms(root, expected):
    # The recorder also writes one manifest per seat below each match.
    found = sorted(p.parent for p in root.glob("*/replay_manifest.json"))
    if len(found) != expected:
        raise ValueError(f"expected {expected} local matches, found {len(found)}")
    return found


def table(path, header, rows):
    with path.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
        writer.writerow(header)
        writer.writerows(rows)


def differences(path):
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, delimiter="\t")
        if next(reader, [])[:4] != ["pair", "area", "status", "feature"]:
            raise ValueError("invalid differences header")
        return {tuple(row[:4]) for row in reader}


def review(rows):
    """Group repeated observations without equating a shared effect with a confirmed fix."""
    groups = {}
    for label, family, status, feature, a, b in rows:
        scene = "Rise" if label in DIFFICULTIES else "ARAL"
        key = scene, family, feature
        ref, local, gaps = groups.setdefault(key, (set(), set(), {}))
        if a:
            ref.add(label)
        if b:
            local.add(label)
        if status != "both":
            gaps.setdefault(status, []).append(label)
    for (scene, family, feature), (ref, local, gaps) in sorted(groups.items()):
        for status, labels in sorted(gaps.items()):
            if family == "bytes":
                evidence = "offset candidate"
            elif ref and local:
                evidence = "observed on both sides in this queue"
            else:
                evidence = "one-sided across queue samples"
            yield scene, family, status, feature, evidence, ", ".join(sorted(labels))


def contexts(rows):
    """Group comparable features by recording and action or field."""
    buckets = {}
    for pair, area, _, feature, a, b in rows:
        parts = feature.split(" / ")
        if area == "shapes":
            split = 1
        elif area == "fields":
            split = 2
            if parts[1].startswith(("definition/", "resource/", "viewer/")):
                # A shared duration on one buff must not mask a completely
                # different encoding on another definition.
                parts[2:] = parts[2].split("/", 1)
                split = 3
        elif area == "heroes" and parts[1] in {
            "attribute",
            "resource",
            "visibility",
            "motion",
            "play",
            "buff_in",
            "buff_out",
            "projectile",
            "projectile_in",
            "impact_in",
            "impact_out",
        }:
            # Compare the same template and index, definition or action family.
            split = 3
        else:
            continue
        context = " / ".join(parts[:split])
        value = " / ".join(parts[split:])
        if not value:
            continue
        ref, local = buckets.setdefault((pair, area, context), (Counter(), Counter()))
        if a:
            ref[value] += a
        if b:
            local[value] += b
    return buckets


def contrasts(rows):
    """Find shared contexts whose two sets of encodings never intersect."""
    buckets = contexts(rows)

    def examples(counts):
        return " | ".join(f"{v} ({n})" for v, n in counts.most_common())

    results = []
    for key, (ref, local) in buckets.items():
        if ref and local and ref.keys().isdisjoint(local):
            results.append(
                (
                    *key,
                    sum(ref.values()),
                    sum(local.values()),
                    examples(ref),
                    examples(local),
                )
            )
    return sorted(results, key=lambda row: (-min(row[3], row[4]), row[:3]))


def baseline_features(path):
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.reader(stream, delimiter="\t")
        if tuple(next(reader, [])) != FEATURE_HEADER:
            raise ValueError("invalid features header")
        for pair, area, status, feature, ref, local in reader:
            yield pair, area, status, feature, int(ref), int(local)


def evidence_changes(previous, current):
    """A missing trigger can hide a contrast. Track support for each original form."""
    old, new = contexts(previous), contexts(current)

    def state(ref, local):
        if not local:
            return "not observed"
        if ref.keys().isdisjoint(local):
            return "disjoint"
        return "overlap"

    for key in sorted(old.keys() | new.keys()):
        ref, before = old.get(key, ({}, {}))
        ref_now, after = new.get(key, ({}, {}))
        if ref != ref_now:
            # A decoder change can expose new original fields even when the
            # reference digests are identical. Do not count these as progress.
            yield *key, "reference changed", "rescan baseline", "", ""
            continue
        if not ref:
            continue
        gained = (ref.keys() & after.keys()) - before.keys()
        lost = (ref.keys() & before.keys()) - after.keys()
        start, end = state(ref, before), state(ref, after)
        if start != end or gained or lost:
            yield *key, start, end, " | ".join(sorted(gained)), " | ".join(sorted(lost))


def catalog(output, coverage):
    # Use the canonical opcode declaration. Never infer a missing
    # implementation from the absence of a direction or mode in this suite.
    source = (ROOT / "crates/protocol/src/opcode.rs").read_text(encoding="utf-8")
    body = source.split("opcodes! {", 1)[1].split("\n}", 1)[0]
    names = {
        raw.upper(): name
        for name, raw in re.findall(
            r"(?m)^\s*(\w+)\s*=\s*0x([a-fA-F0-9]{4})\s*=>", body
        )
    }
    if not names or len(names) != body.count("=>"):
        raise ValueError("could not enumerate all Rust opcodes")
    ref, local = Counter(), Counter()
    for label, _, op, _, count, _ in coverage:
        counts = ref if label in REFERENCES else local
        counts[op] += count
    table(
        output / "opcodes.tsv",
        ("opcode", "name", "reference", "local"),
        (
            (op, names.get(op, "uncatalogued"), ref[op], local[op])
            for op in sorted(names.keys() | ref.keys() | local.keys())
        ),
    )
    with (ROOT / "docs/ce-rpc.tsv").open(encoding="utf-8") as src:
        methods = list(csv.DictReader(src, delimiter="\t"))
    traffic = sum("archive-traffic" in m["evidence"].split(",") for m in methods)
    table(
        output / "rpc.tsv",
        ("method", "evidence", "parser_family", "implementation"),
        (
            (m["method"], m["evidence"], m["parser_family"], m["implementation"])
            for m in methods
        ),
    )
    return [
        f"[Opcode inventory](opcodes.tsv) lists {len(names)} registered codes. "
        f"{len(names.keys() & ref.keys())} occur in the supplied server streams, including pre-game traffic. "
        "Client requests and unplayed modes may have no observations.",
        "",
        f"[Platform RPC inventory](rpc.tsv) has archived traffic tags for {traffic}/{len(methods)} names. "
        "These tags come from the checked-in evidence table. This run does not exercise those RPCs.",
    ]


class Scan:
    def __init__(self, output):
        self.output = output
        self.checks = {}
        self.profiles = {}
        self.rows = []
        self.pairs = []
        self.cast_energy = []

    def check(self, name, function, *args, **kwargs):
        # Each validator and each recording are independent. A broken capture
        # must not prevent scanning the other matches.
        try:
            result = function(*args, **kwargs)
        except Exception as exc:
            self.checks[name] = f"{type(exc).__name__}: {exc}"
            return None
        self.checks[name] = "ok"
        return result

    def pair(self, label, left, right):
        rows = [
            (label, family, status, " / ".join(key), a, b)
            for family, status, key, a, b in compare(left, right)
        ]
        self.rows.extend(rows)
        self.pairs.append(label)

    def wire(self, label, path):
        result = verify_wire_contract.verify_replay(path, include_partial=True)
        for name, check in result["checks"].items():
            self.checks[f"wire/{label}/{name}"] = (
                "ok" if check["pass"] else check["value"]
            )

    def checkpoints(self, label, ref, local):
        candidate = compare_solo_replay.read_stream(local)
        text = compare_solo_replay.report(ref, candidate)
        (self.output / f"{label}.md").write_text(text, encoding="utf-8")
        if not ref.heroes.valid() or not candidate.heroes.valid():
            raise ValueError("checkpoint disagreement")

    def rules(self, label, path, preview=False, *, live_aral=False):
        aral = preview or live_aral

        def casts():
            result = verify_cast_energy.audit_path(path, preview=preview)
            self.cast_energy.extend(
                (
                    label,
                    row.actor,
                    row.template,
                    row.slot,
                    row.play,
                    row.casts,
                    row.paired,
                    row.observed,
                    row.novel,
                    row.unverified,
                    row.reason,
                    row.first,
                )
                for row in result.coverage
            )
            if result.issues:
                raise ValueError(f"{dict(result.issues)} at {result.first_error}")

        if aral:
            self.check(f"verify_cast_energy/{label}", casts)

        def validate(module):
            stream = (
                hero_event_report.aral_events(
                    path, preserve_gaps=module is verify_hero_shots
                )
                if preview
                else hero_event_report.vgr_events(path, include_partial=True)
            )
            if live_aral and module is not verify_hero_shots:
                # match_aral has checked the scene already. The shot audit
                # uses all VGR records to preserve release evidence indices.
                stream = (
                    (op, body)
                    for op, body in stream
                    if op != hero_event_report.SCENE_SETTINGS
                    and op in hero_event_report.ARAL_FRAME_BYTES
                )
            if module is verify_hero_shots:
                result = (
                    module.audit_live_aral(path)
                    if live_aral
                    else module.audit(stream, aral=aral)
                )
                if result.issues:
                    raise ValueError(f"{dict(result.issues)} at {result.first_error}")
            else:
                result = module.check(stream, aral=aral)
                if module is verify_combat_counters and result.issues:
                    raise ValueError(f"{dict(result.issues)} at {result.examples}")

        for module in (
            verify_combat_counters,
            verify_passive_income,
            verify_hero_levels,
            verify_hero_xp,
            verify_hero_shots,
        ):
            self.check(f"{module.__name__}/{label}", validate, module)

    def pinned(self, path, preview):
        profile = read_profile(path, preview=preview)
        name = next((k for k, v in REFERENCES.items() if v == profile.digest), None)
        if not name or preview != (name != "c65272bb"):
            raise ValueError("reference digest or format changed")
        if name in self.profiles:
            raise ValueError(f"duplicate reference {name}")
        self.profiles[name] = profile
        return name

    def aral(self, paths, *, live=False, evidence=None):
        audit = (
            verify_aral_stun.verify_live(paths, evidence=evidence)
            if live
            else verify_aral_stun.verify(paths)
        )
        if live:
            table(
                self.output / "stun-items.tsv",
                ("template", "cancellations_without_reference"),
                sorted(audit.unconfirmed_items.items()),
            )
            (self.output / "aral-stun.txt").write_text(
                "\n".join(map(str, audit.issues)) + "\n", encoding="utf-8"
            )
        if audit.issues or not audit.blocks:
            raise ValueError(
                f"{len(audit.blocks)} stun groups, {len(audit.issues)} issues"
            )
        return audit

    def match_aral(self, path):
        candidate = read_profile(path / "live.vgr", short=True)
        names = [
            name
            for name in REFERENCES
            if name in self.profiles
            and self.profiles[name].scene == "ARAL"
            and self.profiles[name].slots == candidate.slots
        ]
        if len(names) != 1:
            raise ValueError("missing reference or different ARAL seats")
        name = names[0]
        label = "aral-" + name
        if label in self.profiles:
            raise ValueError("duplicate ARAL lineup")
        self.profiles[label] = candidate
        self.pair(label, self.profiles[name], candidate)
        self.rules(label, path / "live.vgr", live_aral=True)

    def campaign(self, root, inventory, solo, previews):
        campaign, details = verify_hero_campaign.verify(root, "1.100.0")
        if campaign["seed"] != 20261124:
            raise ValueError("unexpected campaign seed")
        stats = details["natural_ability_coverage"]
        (self.output / "ai.json").write_text(
            json.dumps(stats, indent=2), encoding="utf-8"
        )
        ref = hero_event_report.reference_observations(solo, previews)
        text = hero_event_report.report(
            campaign, verify_hero_campaign.load(inventory), ref
        )
        (self.output / "heroes.md").write_text(text, encoding="utf-8")

        def shots():
            launches = Counter()
            for match in campaign["matches"]:
                events = hero_event_report.vgr_events(
                    root / match["outcome"]["room"], include_partial=True
                )
                audit = verify_hero_shots.audit(events)
                launches.update(audit.pairs)
                if audit.issues:
                    self.checks[f"shots/{match['outcome']['seed_offset']}"] = str(
                        dict(audit.issues)
                    )
            if not launches:
                raise ValueError("no comparable local basic attacks")

        self.check("shots/blitz", shots)

    def run(self, suite, solo, previews):
        self.check("reference/solo", self.pinned, solo, False)
        self.check("wire/solo", self.wire, "solo", solo)
        self.rules("solo", solo)
        for index, path in enumerate(previews):
            name = self.check(f"reference/aral-{index}", self.pinned, path, True)
            self.rules(name or f"preview-{index}", path, preview=True)
        evidence = self.check("aral/stun", self.aral, previews)
        if not REFERENCES.keys() <= self.profiles.keys():
            evidence = None
        ref = self.check("checkpoints/solo", compare_solo_replay.read_stream, solo)
        for label in DIFFICULTIES:
            files = self.check(f"inputs/{label}", rooms, suite / label, 1)
            if not files:
                continue
            path = files[0]
            candidate = self.check(f"scan/{label}", read_profile, path)
            if candidate:
                self.profiles[label] = candidate
                if "c65272bb" in self.profiles:
                    self.check(
                        f"pair/{label}",
                        self.pair,
                        label,
                        self.profiles["c65272bb"],
                        candidate,
                    )
            self.check(f"wire/{label}", self.wire, label, path)
            if ref:
                self.check(f"checkpoints/{label}", self.checkpoints, label, ref, path)
            self.rules(label, path)
        files = self.check("inputs/aral", rooms, suite / "aral", 3)
        for index, path in enumerate(files or ()):
            self.check(f"pair/aral-{index}", self.match_aral, path)
        if files:
            self.check("aral/live-stun", self.aral, files, live=True, evidence=evidence)
        root = suite / "blitz"
        self.check(
            "campaign", self.campaign, root, suite / "inventory.json", solo, previews
        )
        files = self.check("inputs/blitz", rooms, root, 10)
        for index, path in enumerate(files or ()):
            self.check(f"wire/blitz-{index}", self.wire, f"blitz-{index}", path)

    def finish(self, baseline=None):
        from protocol_parity_fields import COVERED, PREVIEW_COVERED

        self.rows.sort()
        header = FEATURE_HEADER
        deltas = [row for row in self.rows if row[2] != "both"]
        table(self.output / "features.tsv", header, self.rows)
        table(self.output / "differences.tsv", header, deltas)
        table(
            self.output / "cast-energy.tsv",
            (
                "recording",
                "actor",
                "template",
                "slot",
                "play",
                "casts",
                "paired",
                "reference_cost",
                "unseen_cost",
                "no_reference_cast",
                "evidence",
                "first_failure",
            ),
            sorted(self.cast_energy),
        )
        grouped = list(review(self.rows))
        distinct = contrasts(self.rows)
        table(
            self.output / "contrasts.tsv",
            (
                "pair",
                "area",
                "context",
                "reference_count",
                "local_count",
                "reference_forms",
                "local_forms",
            ),
            distinct,
        )
        table(
            self.output / "review.tsv",
            ("queue", "area", "status", "feature", "evidence", "pairs"),
            grouped,
        )
        coverage = []
        for label, p in self.profiles.items():
            decoded = PREVIEW_COVERED if p.scene == "ARAL" else COVERED
            for phase, sizes in (("prelude", p.prelude), ("game", p.shapes)):
                for (op, width), count in sorted(sizes.items()):
                    coverage.append(
                        (
                            label,
                            phase,
                            op,
                            width,
                            count,
                            "shape only"
                            if phase == "prelude"
                            else decoded.get(int(op, 16), "no named fields"),
                        )
                    )
        table(
            self.output / "coverage.tsv",
            ("recording", "phase", "opcode", "width", "count", "fields"),
            coverage,
        )
        inventory = self.check("catalog", catalog, self.output, coverage) or []
        manifest = {
            k: dict(
                scene=p.scene,
                viewer=p.viewer,
                seats=p.roster,
                records=p.records,
                digest=p.digest,
                truncated=p.truncated,
                prelude=sum(p.prelude.values()),
            )
            for k, p in self.profiles.items()
        }
        if len(self.pairs) != 5:
            self.checks["pairs"] = (
                f"expected five comparisons, obtained {len(self.pairs)}"
            )
        new = 0
        if baseline:

            def changes():
                old = json.loads(
                    (baseline / "recordings.json").read_text(encoding="utf-8")
                )
                if (
                    set(old) != set(manifest)
                    or any(old[k]["digest"] != v for k, v in REFERENCES.items())
                    or len(self.pairs) != 5
                ):
                    raise ValueError("baseline inputs do not match this suite")
                previous = differences(baseline / "differences.tsv")
                current = {r[:4] for r in deltas}
                table(
                    self.output / "evidence-changes.tsv",
                    ("pair", "area", "context", "before", "after", "gained", "lost"),
                    evidence_changes(
                        baseline_features(baseline / "features.tsv"), self.rows
                    ),
                )
                table(self.output / "new.tsv", header[:4], sorted(current - previous))
                table(
                    self.output / "not-seen.tsv", header[:4], sorted(previous - current)
                )
                return len(current - previous)

            new = self.check("baseline", changes) or 0
        for filename, data in (("recordings", manifest), ("checks", self.checks)):
            (self.output / f"{filename}.json").write_text(
                json.dumps(data, indent=2, sort_keys=True), encoding="utf-8"
            )
        failed = [k for k, v in self.checks.items() if v != "ok"]
        lines = [
            "# Protocol comparison",
            "",
            f"{len(self.pairs)}/5 paired recordings. {len(failed)} validation failures. "
            f"{len(deltas)} observed differences across pairs.",
            "",
            "| Recording | Area | Shared | Reference only | Local only | Byte offsets to review |",
            "|---|---|---:|---:|---:|---:|",
        ]
        counts = Counter(row[:3] for row in self.rows)
        for label in sorted(self.pairs):
            for area in FAMILIES:
                shared, missing, extra = (
                    counts[label, area, s]
                    for s in ("both", "reference only", "local only")
                )
                offsets = (
                    sum(
                        n for (p, a, _), n in counts.items() if p == label and a == area
                    )
                    if area == "bytes"
                    else 0
                )
                lines.append(
                    f"| {label} | {area} | {shared} | {missing} | {extra} | {offsets} |"
                )
        lines += [
            "",
            "## Review",
            "",
            *inventory,
            "",
            f"[Contrasting encodings](contrasts.tsv) lists {len(distinct)} contexts seen on both sides with no "
            "observed form in common. Each row has counts and values for that pair. Check the largest repeated "
            "patterns before investigating one-off actions.",
            "",
            f"[Grouped findings](review.tsv) combines repeated observations into {len(grouped)} rows by queue. "
            "It flags features that are absent from one match but present elsewhere in the same queue.",
            "",
            "Start with failed rules in [checks.json](checks.json). Inspect [differences.tsv](differences.tsv) "
            "for one-sided observations and candidate byte offsets. [All features](features.tsv) includes raw occurrence counts.",
            "Different play, items, visibility, duration and checkpoint frequency can change these counts and adjacent events. "
            "A shared feature only establishes that it occurred on both sides.",
            "",
            "See [coverage](coverage.tsv) for every frame width and the named fields examined. "
            "Before the first scene only opcode, length and the receiving actor are used. ARAL comparisons stop at the 46-byte body prefix. "
            "Body offsets start at zero after the opcode and require three samples on both sides.",
            "",
            "[Hero inventory](heroes.md) and [AI execution](ai.json) describe separate local Blitz coverage. "
            "No matching original Blitz game was supplied.",
            "",
            "[ARAL cast energy](cast-energy.tsv) distinguishes observed charges from unplayed casts and unverified variants. "
            "[Item cancellations](stun-items.tsv) lists local templates without an observed original activation and held cancellation.",
            "",
            *[f"- Failed `{key}` — {self.checks[key]}" for key in failed],
        ]
        if baseline and self.checks.get("baseline") == "ok":
            lines.append(
                f"\n{new} differences newly observed since the baseline. See [new.tsv](new.tsv) and [not-seen.tsv](not-seen.tsv). "
                "[Changes in evidence](evidence-changes.tsv) separates newly shared original forms from unobserved triggers and lost matches."
            )
        (self.output / "summary.md").write_text(
            "\n".join(lines) + "\n", encoding="utf-8"
        )
        print(lines[2], self.output, flush=True)
        return 1 if failed else 2 if new else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--solo-reference", required=True, type=Path)
    parser.add_argument("--aral-reference", required=True, nargs=3, type=Path)
    parser.add_argument("--suite", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument(
        "--generate",
        action="store_true",
        help="record a new local suite before scanning",
    )
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    if args.generate and args.suite.exists():
        parser.error("--generate needs a new suite directory")
    args.output.mkdir(parents=True, exist_ok=False)
    scan = Scan(args.output)
    if args.generate:
        failures = scan.check("record", generate, args.suite)
        if failures:
            scan.checks["record"] = ", ".join(failures)
    scan.run(args.suite, args.solo_reference, args.aral_reference)
    return scan.finish(args.baseline)


if __name__ == "__main__":
    sys.exit(main())
