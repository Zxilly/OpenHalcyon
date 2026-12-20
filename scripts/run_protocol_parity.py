"""One complete, non-fail-fast comparison of the four reference recordings."""

import argparse
from collections import Counter, defaultdict
import csv
import json
import re
from pathlib import Path
import sys
import tempfile

import compare_solo_replay
import hero_event_report
import protocol_codecs
import verify_aral_seats
import verify_aral_tower_rewards
import verify_aral_stun
import verify_cast_energy
import verify_combat_counters
import verify_hero_campaign
import verify_hero_levels
import verify_hero_shots
import verify_hero_xp
import verify_match_outcome
import verify_passive_income
import verify_wire_contract
import windows_cast_costs
from protocol_parity import compare, previews as preview_records, read_profile, replay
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


def evidence_changes(previous, current, *, baseline_contrasts=None):
    """Track every original contrast even if its trigger vanishes or it stays disjoint."""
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
        if baseline_contrasts is not None and ref and state(ref, before) == "disjoint":
            end = state(ref, after) if ref == ref_now else "rescan baseline"
            shared = sorted(ref.keys() & after.keys()) if ref == ref_now else []
            baseline_contrasts.append((*key, end, " | ".join(shared)))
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


def reference_selectors(path):
    """Only matched receiving streams can establish that a cast was seen."""
    result = {}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t")
        for row in reader:
            if not row["reference"]:
                continue
            key = row["template"], row["selector"], row["play"]
            if key in result:
                raise ValueError(f"duplicate selector {key}")
            result[key] = row
    return result


def selector_progress(previous, current):
    """Preserve each missing pair, including partial coverage and later losses."""
    for key in sorted(previous.keys() | current.keys()):
        old, new = previous.get(key), current.get(key)
        row = old or new
        if not old or not new or old["reference"] != new["reference"]:
            state = "rescan baseline"
        elif new["unseen_in_pair"]:
            state = "partial" if new["paired"] else "not observed"
        elif new["paired"]:
            state = "observed"
        else:
            state = "no pair"
        yield (
            row["hero"],
            *key,
            row["ability"],
            row["reference"],
            old["unseen_in_pair"] if old else "",
            new["paired"] if new else "",
            new["unseen_in_pair"] if new else "",
            state,
        )


def selector_coverage(inventory, campaign, profiles):
    """Keep every play tied to its template, selector, target type and receiving stream."""
    support = defaultdict(Counter)
    for label, profile in profiles.items():
        for key, count in profile.heroes.items():
            if len(key) < 4 or key[1] != "play" or key[2] not in ("point", "target"):
                continue
            index = int(key[3].removeprefix("selector="))
            support[int(key[0]), index][label, key[2].title()] += count
    for match in campaign["matches"]:
        for hero in match["outcome"]["heroes"]:
            for row in hero["special"]["replay"]:
                event = row["event"]
                if isinstance(event, dict):
                    for kind, index in event.items():
                        if kind in ("Target", "Point"):
                            support[hero["template"], index]["blitz", kind] += row[
                                "count"
                            ]
    for item in inventory:
        profile = item["profile"]
        if not profile["is_playable"]:
            continue
        template = profile["template"]
        actions = {a["ability_id"]: a["slot"] for a in item["actions"]}
        for entry in item["selectors"]:
            if entry["kind"] == "Auxiliary":
                continue
            ((category, slot),) = entry["kind"].items()
            trigger, condition = hero_event_report.selector_trigger(
                entry["ability_id"], category, actions
            )
            index = entry["index"]
            counts = support[template, index]
            for kind in sorted({kind for _, kind in counts} or {""}):
                original = sorted(k for k in REFERENCES if counts[k, kind])
                paired = {
                    local
                    for name in original
                    for local in (
                        DIFFICULTIES if name == "c65272bb" else (f"aral-{name}",)
                    )
                }

                def samples(labels):
                    return ", ".join(
                        f"{k}={counts[k, kind]}"
                        for k in sorted(labels)
                        if counts[k, kind]
                    )

                yield (
                    profile["hero_id"],
                    template,
                    slot,
                    index,
                    kind,
                    entry["ability_id"],
                    trigger.value,
                    condition,
                    samples(original),
                    samples(paired),
                    ", ".join(
                        k
                        for k in sorted(paired)
                        if k in profiles and not counts[k, kind]
                    ),
                    samples(profiles.keys() - REFERENCES.keys() - paired),
                    counts["blitz", kind],
                )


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
        self.cast_results = {}
        self.cast_references = set()
        self.outcomes = []
        self.lane_stuns = []
        self.binaries = {}
        self.codec_rows = []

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

        def outcome():
            if live_aral:
                result = verify_aral_seats.verify(path, single_view=replay)
            else:
                records = (
                    verify_aral_tower_rewards.checked(preview_records(path))
                    if preview else replay(path)
                )
                result = verify_match_outcome.verify(records, preview)
            self.outcomes.append((label, *result))

        self.check(f"outcome/{label}", outcome)

        def casts():
            result = verify_cast_energy.audit_path(path, preview=preview)
            self.cast_results[label] = result
            if preview and label in self.profiles:
                self.cast_references.add(label)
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
                    row.free,
                    row.reason,
                    row.first,
                )
                for row in result.coverage
            )
            if result.issues:
                raise ValueError(f"{dict(result.issues)} at {result.first_error}")

        def lane_stuns():
            groups = Counter(
                verify_aral_stun.lane_groups(preview_records(path))
                if preview else verify_aral_stun.live_lane_groups(path)
            )
            for (source, target, size), count in sorted(groups.items()):
                self.lane_stuns.append((label, source, target, count, count * size))

        if aral:
            self.check(f"verify_cast_energy/{label}", casts)
            self.check(f"lane-stuns/{label}", lane_stuns)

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

    def audit_codec(self, label, batch):
        if not self.binaries:
            return

        def check():
            rows = batch.inspect(self.binaries["codec_matrix"], label)
            self.codec_rows.extend(rows)
            failures = [r for r in rows if r.failed]
            if failures:
                first = min(failures, key=lambda row: row.first_record)
                raise ValueError(
                    f"{sum(row.failed for row in failures)} codec failures, "
                    f"first {first.opcode} at record {first.first_record} ({first.stage})"
                )
            if label in REFERENCES and any(r.decoded_only or r.opaque for r in rows):
                raise ValueError("missing typed rebuild for a pinned gameplay layout")

        self.check(f"codec/{label}", check)

    def pinned(self, path, preview, *, layout_only=False):
        batch = protocol_codecs.Batch()
        profile = read_profile(
            path, preview=preview, codec=batch, layout_only=layout_only
        )
        name = next((k for k, v in REFERENCES.items() if v == profile.digest), None)
        if not name or preview != (name != "c65272bb"):
            raise ValueError("reference digest or format changed")
        if name in self.profiles:
            raise ValueError(f"duplicate reference {name}")
        self.profiles[name] = profile
        self.audit_codec(name, batch)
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
        batch = protocol_codecs.Batch()
        candidate = read_profile(path / "live.vgr", short=True, codec=batch)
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
        self.audit_codec(label, batch)
        self.pair(label, self.profiles[name], candidate)
        self.rules(label, path / "live.vgr", live_aral=True)

    def campaign(self, root, inventory, solo, previews):
        campaign, details = verify_hero_campaign.verify(
            root, "1.100.0", executable=self.binaries.get("campaign_replay_check")
        )
        if campaign["seed"] != 20261124:
            raise ValueError("unexpected campaign seed")
        stats = details["natural_ability_coverage"]
        (self.output / "ai.json").write_text(
            json.dumps(stats, indent=2), encoding="utf-8"
        )
        ref = hero_event_report.reference_observations(solo, previews)
        entries = verify_hero_campaign.load(inventory)
        text = hero_event_report.report(campaign, entries, ref)
        (self.output / "heroes.md").write_text(text, encoding="utf-8")
        self.check(
            "selectors/coverage",
            table,
            self.output / "selectors.tsv",
            (
                "hero",
                "template",
                "slot",
                "selector",
                "play",
                "ability",
                "trigger",
                "condition",
                "reference",
                "paired",
                "unseen_in_pair",
                "other_local",
                "blitz",
            ),
            sorted(selector_coverage(entries, campaign, self.profiles)),
        )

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

    def run(self, suite, solo, previews, *, reference_only=False):
        with tempfile.TemporaryDirectory(dir=self.output) as directory:
            self.binaries = (
                self.check(
                    "codec/build",
                    protocol_codecs.build,
                    Path(directory),
                    reference_only=reference_only,
                )
                or {}
            )
            if reference_only:
                for index, path in enumerate([solo, *previews]):
                    self.check(
                        f"reference/{index}",
                        self.pinned,
                        path,
                        index != 0,
                        layout_only=True,
                    )
            else:
                self.compare_suite(suite, solo, previews)
        table(
            self.output / "codecs.tsv", protocol_codecs.HEADER, sorted(self.codec_rows)
        )

    def compare_suite(self, suite, solo, previews):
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
            batch = protocol_codecs.Batch()
            candidate = self.check(f"scan/{label}", read_profile, path, codec=batch)
            if candidate:
                self.profiles[label] = candidate
                self.audit_codec(label, batch)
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

    def finish_codecs(self):
        (self.output / "checks.json").write_text(
            json.dumps(self.checks, indent=2, sort_keys=True), encoding="utf-8"
        )
        total = sum(row.records for row in self.codec_rows)
        short = sum(row.short_previews for row in self.codec_rows)
        rebuilt = sum(row.rebuilt for row in self.codec_rows)
        failed = [v for v in self.checks.values() if v != "ok"]
        print(
            f"{len(self.profiles)}/4 references, {total} gameplay records, "
            f"{short} truncated, {rebuilt} typed rebuilds, {len(failed)} failed checks."
        )
        return int(bool(failed) or set(self.profiles) != REFERENCES.keys())

    def finish(self, baseline=None):
        from protocol_parity_fields import COVERED, PREVIEW_COVERED

        self.rows.sort()
        header = FEATURE_HEADER
        deltas = [row for row in self.rows if row[2] != "both"]
        table(self.output / "features.tsv", header, self.rows)
        table(self.output / "differences.tsv", header, deltas)
        table(
            self.output / "outcomes.tsv",
            verify_match_outcome.COLUMNS,
            sorted(self.outcomes),
        )
        table(
            self.output / "lane-stuns.tsv",
            ("recording", "source", "target", "groups", "cancels"),
            sorted(self.lane_stuns),
        )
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
                "free_casts",
                "evidence",
                "first_failure",
            ),
            sorted(self.cast_energy),
        )
        panels = self.check("windows-panels", windows_cast_costs.read_panels)
        if panels:
            for label, audit in self.cast_results.items():
                self.check(
                    f"windows-fees/{label}",
                    windows_cast_costs.validate,
                    panels,
                    audit,
                    require_rank=True,
                )
            table(
                self.output / "cast-fees.tsv",
                windows_cast_costs.FEE_COLUMNS,
                windows_cast_costs.fee_rows(
                    self.cast_results, self.cast_references, panels
                ),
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
                tracked = []
                table(
                    self.output / "evidence-changes.tsv",
                    ("pair", "area", "context", "before", "after", "gained", "lost"),
                    evidence_changes(
                        baseline_features(baseline / "features.tsv"),
                        self.rows,
                        baseline_contrasts=tracked,
                    ),
                )
                table(
                    self.output / "baseline-contrasts.tsv",
                    ("pair", "area", "context", "after", "shared"),
                    tracked,
                )
                if (baseline / "selectors.tsv").exists():
                    table(
                        self.output / "baseline-casts.tsv",
                        (
                            "hero",
                            "template",
                            "selector",
                            "play",
                            "ability",
                            "reference",
                            "missing_before",
                            "paired_now",
                            "missing_now",
                            "after",
                        ),
                        selector_progress(
                            reference_selectors(baseline / "selectors.tsv"),
                            reference_selectors(self.output / "selectors.tsv"),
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
            "[Rust codec coverage](codecs.tsv) separates typed reconstruction of complete gameplay records "
            "from decode-only, opaque and truncated inputs. Rebuilt byte totals exclude retained suffixes.",
            "",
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
            "[Selector coverage](selectors.tsv) keeps matching casts, missing triggers and observations "
            "from other queues separate for each hero, slot and target type.",
            "",
            "[ARAL cast energy](cast-energy.tsv) distinguishes observed charges from unplayed casts and unverified variants. "
            "[Individual fees](cast-fees.tsv) compare prior grants with the same rank and talent in the original streams and the 102405 Windows panel separately. "
            "[Lane stuns](lane-stuns.tsv) counts position and cancellation sequences by caster and minion template. "
            "[Outcomes](outcomes.tsv) links crystal deaths and final results to structure damage. "
            "[Item cancellations](stun-items.tsv) lists local templates without an observed original activation and held cancellation.",
            "",
            *[f"- Failed `{key}` — {self.checks[key]}" for key in failed],
        ]
        if baseline and self.checks.get("baseline") == "ok":
            lines.append(
                f"\n{new} differences newly observed since the baseline. See [new.tsv](new.tsv) and [not-seen.tsv](not-seen.tsv). "
                "[Changes in evidence](evidence-changes.tsv) separates newly shared original forms from unobserved triggers and lost matches."
            )
            lines.append(
                "[Baseline contrasts](baseline-contrasts.tsv) retains every previously disjoint context, "
                "including unchanged and no longer observed contexts."
            )
            if (baseline / "selectors.tsv").exists():
                lines.append(
                    "[Baseline casts](baseline-casts.tsv) compares missing receivers for each original cast. "
                    "Filter missing_before to follow the original gaps."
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
    parser.add_argument("--suite", type=Path)
    parser.add_argument(
        "--codec-only",
        action="store_true",
        help="check the four pinned original gameplay streams without running a simulation",
    )
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument(
        "--generate",
        action="store_true",
        help="record a new local suite before scanning",
    )
    parser.add_argument("--baseline", type=Path)
    args = parser.parse_args()
    if args.codec_only:
        if args.generate or args.suite or args.baseline:
            parser.error("--codec-only accepts references and output only")
    elif not args.suite:
        parser.error("--suite is required for a full comparison")
    if args.generate and args.suite.exists():
        parser.error("--generate needs a new suite directory")
    args.output.mkdir(parents=True, exist_ok=False)
    scan = Scan(args.output)
    if args.generate:
        failures = scan.check("record", generate, args.suite)
        if failures:
            scan.checks["record"] = ", ".join(failures)
    scan.run(
        args.suite,
        args.solo_reference,
        args.aral_reference,
        reference_only=args.codec_only,
    )
    if args.codec_only:
        return scan.finish_codecs()
    return scan.finish(args.baseline)


if __name__ == "__main__":
    sys.exit(main())
