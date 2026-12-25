#!/usr/bin/env python3
"""Run strict Pillar #5 VGR snapshot verification across a suite of recorded matches.

Discovers recorded ``(vgr, oracle.jsonl)`` pairs across Blitz campaign directories,
ARAL reference directories, Sovereign's Rise 5v5 directories, or standalone VGR
files, invokes ``scripts/frida_client_oracle.py --compare-snapshots --compare-vgr
--strict`` for each match, prints a per-match scoreboard table, and exits 0 iff
every match passes with 0 violations, 0 unmatched snapshots, and 0 missing actors.

Exit status: 0 all matches passed, 1 one or more matches failed, 2 suite setup error.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from enum import Enum
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

SCRIPT_DIR = Path(__file__).resolve().parent
ORACLE_SCRIPT = SCRIPT_DIR / "frida_client_oracle.py"

IGNORED_SUBDIR_PREFIXES = ("seat-",)
IGNORED_SUBDIR_NAMES = frozenset({"outcome-seats"})
IGNORED_JSONL_NAMES = frozenset({"health-witness.jsonl"})
CHUNK_VGR_RE = re.compile(r"^\d{8}\.vgr(?:\.partial)?$")
IGNORED_VGR_NAMES = frozenset({"header.vgr", "header.vgr.partial"})

TOLERANCE_FLAGS = (
    "time",
    "hp",
    "max-hp",
    "energy",
    "max-energy",
    "barrier",
    "fortified",
    "pos",
    "level",
    "buff-defs",
)


class MatchStatus(str, Enum):
    PASS = "PASS"
    FAIL = "FAIL"
    MISSING_ORACLE = "MISSING_ORACLE"
    ERROR = "ERROR"


@dataclass(frozen=True)
class DiscoveredMatch:
    match_id: str
    vgr_path: Path
    oracle_path: Optional[Path]
    mode: str = "-"
    heroes: Tuple[str, ...] = ()
    source_root: Optional[Path] = None


@dataclass(frozen=True)
class PeakViolation:
    actor_id: str
    template_id: object
    field: str
    violations: int
    max_drift: object
    tick: Optional[int]
    time_s: Optional[float]
    server: object
    client: object


@dataclass(frozen=True)
class MatchResult:
    match_id: str
    mode: str
    heroes: Tuple[str, ...]
    vgr_path: str
    oracle_path: Optional[str]
    status: MatchStatus
    exit_code: Optional[int] = None
    server_snapshots: int = 0
    aligned_snapshots: int = 0
    unmatched_snapshots: int = 0
    compared_actors: int = 0
    missing_actors: int = 0
    violations: int = 0
    violations_by_field: Dict[str, int] = field(default_factory=dict)
    peak_violations: Tuple[PeakViolation, ...] = ()
    error: Optional[str] = None
    report_path: Optional[str] = None

    @property
    def passed(self) -> bool:
        return self.status is MatchStatus.PASS


@dataclass(frozen=True)
class SuiteSummary:
    passed: bool
    total_matches: int
    passed_matches: int
    failed_matches: int
    total_snapshots: int
    total_aligned_snapshots: int
    total_unmatched_snapshots: int
    total_compared_actors: int
    total_missing_actors: int
    total_violations: int
    violations_by_field: Dict[str, int]
    results: Tuple[MatchResult, ...]

    def as_dict(self) -> dict:
        data = asdict(self)
        data["results"] = [
            {**asdict(result), "status": result.status.value}
            for result in self.results
        ]
        return data


def _read_json(path: Path) -> Optional[dict]:
    try:
        data = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, json.JSONDecodeError):
        return None
    return data if isinstance(data, dict) else None


def _manifest_metadata(room_dir: Path) -> Tuple[str, Tuple[str, ...]]:
    manifest = _read_json(room_dir / "replay_manifest.json")
    if manifest is None:
        return "-", ()
    mode = str(manifest.get("queue") or "-")
    participants = manifest.get("participants")
    heroes: List[str] = []
    if isinstance(participants, list):
        for participant in participants:
            if isinstance(participant, dict) and participant.get("hero"):
                heroes.append(str(participant["hero"]))
    return mode, tuple(heroes)


def _campaign_order(directory: Path) -> Dict[str, int]:
    campaign = _read_json(directory / "campaign.json")
    if campaign is None:
        return {}
    matches = campaign.get("matches")
    if not isinstance(matches, list):
        return {}
    order: Dict[str, int] = {}
    for index, entry in enumerate(matches):
        if not isinstance(entry, dict):
            continue
        outcome = entry.get("outcome")
        if isinstance(outcome, dict) and outcome.get("room"):
            order[str(outcome["room"])] = index
    return order


def _index_oracle_files(roots: Sequence[Path]) -> Dict[str, Path]:
    """Index candidate oracle JSONL files by stem (room UUID or match name)."""
    index: Dict[str, Path] = {}
    for root in roots:
        if not root.exists():
            continue
        if root.is_file():
            if root.suffix == ".jsonl" and root.name not in IGNORED_JSONL_NAMES:
                index.setdefault(root.stem, root)
            continue
        for current, dirs, files in os.walk(root):
            dirs[:] = sorted(
                d for d in dirs
                if d not in IGNORED_SUBDIR_NAMES
                and not d.startswith(IGNORED_SUBDIR_PREFIXES)
            )
            current_path = Path(current)
            for name in sorted(files):
                if not name.endswith(".jsonl") or name in IGNORED_JSONL_NAMES:
                    continue
                path = current_path / name
                if name in ("oracle.jsonl", "oracle_state.jsonl"):
                    index.setdefault(current_path.name, path)
                else:
                    index.setdefault(path.stem, path)
    return index


def _resolve_oracle_for_match(
    match_id: str,
    vgr_path: Path,
    oracle_dirs: Sequence[Path],
    fallback_index: Dict[str, Path],
) -> Optional[Path]:
    candidates: List[Path] = []
    if vgr_path.is_dir():
        candidates.extend([
            vgr_path / f"{match_id}.jsonl",
            vgr_path / "oracle.jsonl",
            vgr_path / "oracle_state.jsonl",
        ])
    for oracle_dir in oracle_dirs:
        if oracle_dir.is_file() and oracle_dir.stem == match_id:
            candidates.append(oracle_dir)
        elif oracle_dir.is_dir():
            candidates.extend([
                oracle_dir / f"{match_id}.jsonl",
                oracle_dir / match_id / f"{match_id}.jsonl",
                oracle_dir / match_id / "oracle.jsonl",
            ])
    parent = vgr_path.parent
    candidates.extend([
        parent / f"{match_id}.jsonl",
        parent / "oracle" / f"{match_id}.jsonl",
    ])
    for candidate in candidates:
        if candidate.is_file() and candidate.name not in IGNORED_JSONL_NAMES:
            return candidate
    return fallback_index.get(match_id)


def _is_chunk_file(name: str) -> bool:
    return bool(CHUNK_VGR_RE.match(name))


def _standalone_vgr_files(directory: Path) -> List[Path]:
    files: List[Path] = []
    for entry in sorted(directory.iterdir()):
        if not entry.is_file():
            continue
        if entry.name in IGNORED_VGR_NAMES:
            continue
        if entry.suffix != ".vgr":
            continue
        if _is_chunk_file(entry.name):
            continue
        files.append(entry)
    return files


def _has_raw_chunks(directory: Path) -> bool:
    return any(
        entry.is_file() and _is_chunk_file(entry.name)
        for entry in directory.iterdir()
    )


def discover_match_pairs(
    targets: Sequence[Path],
    oracle_dirs: Sequence[Path] = (),
    *,
    prefer_live_vgr: bool = False,
) -> List[DiscoveredMatch]:
    """Discover recorded VGR matches under ``targets`` and pair them with oracle JSONLs."""
    for target in targets:
        if not target.exists():
            raise FileNotFoundError(f"target path does not exist: {target}")
    for oracle_dir in oracle_dirs:
        if not oracle_dir.exists():
            raise FileNotFoundError(f"oracle path does not exist: {oracle_dir}")

    fallback_index = _index_oracle_files([*oracle_dirs, *targets])
    discovered: List[DiscoveredMatch] = []
    seen_vgrs: set[Path] = set()

    def register(
        match_id: str,
        vgr_path: Path,
        source_root: Path,
        *,
        mode: str = "-",
        heroes: Tuple[str, ...] = (),
    ) -> None:
        resolved = vgr_path.resolve()
        if resolved in seen_vgrs:
            return
        seen_vgrs.add(resolved)
        effective_vgr = vgr_path
        if prefer_live_vgr and vgr_path.is_dir() and (vgr_path / "live.vgr").is_file():
            effective_vgr = vgr_path / "live.vgr"
        oracle_path = _resolve_oracle_for_match(match_id, vgr_path, oracle_dirs, fallback_index)
        discovered.append(DiscoveredMatch(
            match_id=match_id,
            vgr_path=effective_vgr,
            oracle_path=oracle_path,
            mode=mode,
            heroes=heroes,
            source_root=source_root,
        ))

    for target in targets:
        if target.is_file():
            register(target.stem, target, target.parent)
            continue

        target_matches: List[Tuple[Tuple[int, str], DiscoveredMatch]] = []
        start_len = len(discovered)

        for current, dirs, files in os.walk(target):
            current_path = Path(current)
            if "replay_manifest.json" in files:
                mode, heroes = _manifest_metadata(current_path)
                register(current_path.name, current_path, target, mode=mode, heroes=heroes)
                dirs[:] = []
                continue

            if _has_raw_chunks(current_path):
                register(current_path.name, current_path, target)
                dirs[:] = []
                continue

            for vgr_file in _standalone_vgr_files(current_path):
                match_id = (
                    current_path.name
                    if vgr_file.name == "live.vgr"
                    else vgr_file.stem
                )
                register(match_id, vgr_file, target)

            dirs[:] = sorted(
                d for d in dirs
                if d not in IGNORED_SUBDIR_NAMES
                and not d.startswith(IGNORED_SUBDIR_PREFIXES)
            )

        order = _campaign_order(target)
        if order:
            slice_items = discovered[start_len:]
            for item in slice_items:
                rank = (order.get(item.match_id, len(order)), item.match_id)
                target_matches.append((rank, item))
            target_matches.sort(key=lambda pair: pair[0])
            discovered[start_len:] = [item for _, item in target_matches]

    return discovered


def _extract_peak_violations(report: dict, limit: int = 8) -> Tuple[PeakViolation, ...]:
    peaks: List[PeakViolation] = []
    actors = report.get("actors")
    if not isinstance(actors, dict):
        return ()
    for actor_id, actor in actors.items():
        if not isinstance(actor, dict):
            continue
        fields = actor.get("fields")
        if not isinstance(fields, dict):
            continue
        for field_name, stats in fields.items():
            if not isinstance(stats, dict):
                continue
            count = int(stats.get("violations") or 0)
            if count <= 0:
                continue
            peak = stats.get("peak") if isinstance(stats.get("peak"), dict) else {}
            peaks.append(PeakViolation(
                actor_id=str(actor_id),
                template_id=actor.get("template_id"),
                field=str(field_name),
                violations=count,
                max_drift=stats.get("max_drift"),
                tick=peak.get("tick"),
                time_s=peak.get("time_s"),
                server=peak.get("server"),
                client=peak.get("client"),
            ))
    peaks.sort(key=lambda p: (-p.violations, p.actor_id, p.field))
    return tuple(peaks[:limit])


def build_oracle_command(
    match: DiscoveredMatch,
    report_path: Path,
    *,
    python_executable: str = sys.executable,
    oracle_script: Path = ORACLE_SCRIPT,
    extra_oracle_args: Sequence[str] = (),
) -> List[str]:
    if match.oracle_path is None:
        raise ValueError(f"{match.match_id}: missing oracle JSONL")
    return [
        python_executable,
        str(oracle_script),
        "--compare-snapshots",
        "--server-state-jsonl",
        str(match.oracle_path),
        "--compare-vgr",
        str(match.vgr_path),
        "--strict",
        "--report-json",
        str(report_path),
        *extra_oracle_args,
    ]


def verify_match(
    match: DiscoveredMatch,
    *,
    report_dir: Optional[Path] = None,
    python_executable: str = sys.executable,
    oracle_script: Path = ORACLE_SCRIPT,
    extra_oracle_args: Sequence[str] = (),
) -> MatchResult:
    """Run ``frida_client_oracle.py --compare-snapshots --compare-vgr --strict`` for one match."""
    if match.oracle_path is None:
        return MatchResult(
            match_id=match.match_id,
            mode=match.mode,
            heroes=match.heroes,
            vgr_path=str(match.vgr_path),
            oracle_path=None,
            status=MatchStatus.MISSING_ORACLE,
            error="missing oracle JSONL file",
        )

    temp_ctx = None
    if report_dir is not None:
        report_dir.mkdir(parents=True, exist_ok=True)
        report_path = report_dir / f"{match.match_id}.report.json"
        persisted_report: Optional[str] = str(report_path)
    else:
        temp_ctx = tempfile.TemporaryDirectory(prefix="pillar5_report_")
        report_path = Path(temp_ctx.name) / f"{match.match_id}.report.json"
        persisted_report = None

    try:
        command = build_oracle_command(
            match,
            report_path,
            python_executable=python_executable,
            oracle_script=oracle_script,
            extra_oracle_args=extra_oracle_args,
        )
        completed = subprocess.run(
            command,
            capture_output=True,
            text=True,
            check=False,
        )
        report = _read_json(report_path) if report_path.is_file() else None
        if report is None:
            detail = (completed.stderr or completed.stdout or "").strip()
            return MatchResult(
                match_id=match.match_id,
                mode=match.mode,
                heroes=match.heroes,
                vgr_path=str(match.vgr_path),
                oracle_path=str(match.oracle_path),
                status=MatchStatus.ERROR,
                exit_code=completed.returncode,
                error=detail or f"oracle exited {completed.returncode} without JSON report",
                report_path=persisted_report,
            )

        server_snapshots = int(report.get("server_snapshots", 0))
        aligned_snapshots = int(report.get("aligned_snapshots", 0))
        unmatched_snapshots = int(report.get("unmatched_snapshots", 0))
        compared_actors = int(report.get("compared_actors", 0))
        missing_actors = int(report.get("missing_actors", 0))
        violations = int(report.get("violations", 0))
        violations_by_field = {
            str(k): int(v)
            for k, v in (report.get("violations_by_field") or {}).items()
            if int(v) > 0
        }
        strict_passed = (
            completed.returncode == 0
            and bool(report.get("passed"))
            and server_snapshots > 0
            and aligned_snapshots == server_snapshots
            and unmatched_snapshots == 0
            and compared_actors > 0
            and missing_actors == 0
            and violations == 0
        )
        error: Optional[str] = None
        if not strict_passed:
            reasons: List[str] = []
            if completed.returncode != 0:
                reasons.append(f"exit={completed.returncode}")
            if violations:
                reasons.append(f"{violations} violations")
            if unmatched_snapshots:
                reasons.append(f"{unmatched_snapshots} unmatched snapshots")
            if missing_actors:
                reasons.append(f"{missing_actors} missing actors")
            if server_snapshots == 0:
                reasons.append("0 server snapshots")
            if compared_actors == 0:
                reasons.append("0 compared actors")
            error = ", ".join(reasons) or "oracle reported passed=false"

        return MatchResult(
            match_id=match.match_id,
            mode=match.mode,
            heroes=match.heroes,
            vgr_path=str(match.vgr_path),
            oracle_path=str(match.oracle_path),
            status=MatchStatus.PASS if strict_passed else MatchStatus.FAIL,
            exit_code=completed.returncode,
            server_snapshots=server_snapshots,
            aligned_snapshots=aligned_snapshots,
            unmatched_snapshots=unmatched_snapshots,
            compared_actors=compared_actors,
            missing_actors=missing_actors,
            violations=violations,
            violations_by_field=violations_by_field,
            peak_violations=_extract_peak_violations(report),
            error=error,
            report_path=persisted_report,
        )
    finally:
        if temp_ctx is not None:
            temp_ctx.cleanup()


def run_suite(
    matches: Sequence[DiscoveredMatch],
    *,
    jobs: int = 1,
    report_dir: Optional[Path] = None,
    python_executable: str = sys.executable,
    oracle_script: Path = ORACLE_SCRIPT,
    extra_oracle_args: Sequence[str] = (),
) -> SuiteSummary:
    if not matches:
        raise ValueError("no recorded matches discovered")
    workers = max(1, min(jobs, len(matches)))

    def _run_one(match: DiscoveredMatch) -> MatchResult:
        return verify_match(
            match,
            report_dir=report_dir,
            python_executable=python_executable,
            oracle_script=oracle_script,
            extra_oracle_args=extra_oracle_args,
        )

    if workers == 1:
        results = tuple(_run_one(match) for match in matches)
    else:
        with ThreadPoolExecutor(max_workers=workers) as pool:
            results = tuple(pool.map(_run_one, matches))

    total_fields: Dict[str, int] = {}
    for result in results:
        for name, count in result.violations_by_field.items():
            total_fields[name] = total_fields.get(name, 0) + count

    passed_matches = sum(1 for result in results if result.passed)
    failed_matches = len(results) - passed_matches
    total_unmatched = sum(result.unmatched_snapshots for result in results)
    total_missing_actors = sum(result.missing_actors for result in results)
    total_violations = sum(result.violations for result in results)
    suite_passed = (
        failed_matches == 0
        and total_unmatched == 0
        and total_missing_actors == 0
        and total_violations == 0
    )
    return SuiteSummary(
        passed=suite_passed,
        total_matches=len(results),
        passed_matches=passed_matches,
        failed_matches=failed_matches,
        total_snapshots=sum(result.server_snapshots for result in results),
        total_aligned_snapshots=sum(result.aligned_snapshots for result in results),
        total_unmatched_snapshots=total_unmatched,
        total_compared_actors=sum(result.compared_actors for result in results),
        total_missing_actors=total_missing_actors,
        total_violations=total_violations,
        violations_by_field=dict(sorted(total_fields.items())),
        results=results,
    )


def _short_id(match_id: str) -> str:
    if len(match_id) == 36 and match_id.count("-") == 4:
        return match_id[:8]
    return match_id


def _format_fields(fields: Dict[str, int]) -> str:
    if not fields:
        return "-"
    return " ".join(f"{name}={count}" for name, count in sorted(fields.items()))


def format_scoreboard(summary: SuiteSummary) -> str:
    headers = (
        "#",
        "Match",
        "Mode",
        "Snapshots",
        "Unmatched",
        "Actors",
        "Missing",
        "Violations",
        "Fields",
        "Status",
    )
    rows: List[Tuple[str, ...]] = []
    for index, result in enumerate(summary.results, 1):
        rows.append((
            str(index),
            _short_id(result.match_id),
            result.mode,
            f"{result.aligned_snapshots}/{result.server_snapshots}",
            str(result.unmatched_snapshots),
            str(result.compared_actors),
            str(result.missing_actors),
            str(result.violations),
            _format_fields(result.violations_by_field),
            result.status.value,
        ))
    totals = (
        "",
        f"TOTAL ({summary.passed_matches}/{summary.total_matches})",
        "",
        f"{summary.total_aligned_snapshots}/{summary.total_snapshots}",
        str(summary.total_unmatched_snapshots),
        str(summary.total_compared_actors),
        str(summary.total_missing_actors),
        str(summary.total_violations),
        _format_fields(summary.violations_by_field),
        "PASS" if summary.passed else "FAIL",
    )
    all_rows = [headers, *rows, totals]
    widths = [max(len(row[col]) for row in all_rows) for col in range(len(headers))]
    right_align = {0, 3, 4, 5, 6, 7}

    def render(row: Tuple[str, ...]) -> str:
        cells = [
            cell.rjust(widths[col]) if col in right_align else cell.ljust(widths[col])
            for col, cell in enumerate(row)
        ]
        return " | ".join(cells)

    separator = "-+-".join("-" * width for width in widths)
    lines = [
        render(headers),
        separator,
        *(render(row) for row in rows),
        separator,
        render(totals),
    ]

    failing = [result for result in summary.results if not result.passed]
    if failing:
        lines.append("")
        lines.append("Failures:")
        for result in failing:
            roster = f" [{', '.join(result.heroes)}]" if result.heroes else ""
            lines.append(
                f"  - {result.match_id} ({result.mode}){roster}: "
                f"{result.status.value} ({result.error or 'failed'})"
            )
            for peak in result.peak_violations:
                where = (
                    f"tick={peak.tick} t={peak.time_s:.3f}s"
                    if peak.tick is not None and peak.time_s is not None
                    else (f"t={peak.time_s:.3f}s" if peak.time_s is not None else "n/a")
                )
                lines.append(
                    f"      actor {peak.actor_id} (tpl={peak.template_id}) "
                    f"{peak.field}: {peak.violations} violations, "
                    f"max_drift={peak.max_drift} at {where} "
                    f"(server={peak.server}, client={peak.client})"
                )

    verdict = "PASS" if summary.passed else "FAIL"
    lines.append("")
    lines.append(
        f"PILLAR #5 SUITE {verdict}: {summary.passed_matches}/{summary.total_matches} matches passed, "
        f"{summary.total_violations} violations, {summary.total_unmatched_snapshots} unmatched snapshots, "
        f"{summary.total_missing_actors} missing actors"
    )
    return "\n".join(lines)


def _positive_int(text: str) -> int:
    value = int(text)
    if value < 1:
        raise argparse.ArgumentTypeError("expected a positive integer")
    return value


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument(
        "targets",
        nargs="+",
        type=Path,
        help="recorded match directory(ies) (Blitz campaign, ARAL reference, 5v5 Rise, or VGR file)",
    )
    parser.add_argument(
        "--oracle-dir",
        action="append",
        default=[],
        type=Path,
        dest="oracle_dirs",
        help="directory containing <room>.jsonl oracle snapshots (repeatable)",
    )
    parser.add_argument(
        "--prefer-live-vgr",
        action="store_true",
        help="prefer <room>/live.vgr over replay_manifest.json chunks when present",
    )
    parser.add_argument(
        "--expected-matches",
        type=_positive_int,
        help="fail with exit 2 unless exactly this many matches are discovered",
    )
    parser.add_argument(
        "--jobs",
        type=_positive_int,
        default=min(4, os.cpu_count() or 1),
        help="parallel oracle worker processes (default: %(default)s)",
    )
    parser.add_argument(
        "--report-dir",
        type=Path,
        help="persist per-match oracle JSON reports in this directory",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        help="write full suite summary JSON to this path",
    )
    for flag in TOLERANCE_FLAGS:
        parser.add_argument(
            f"--{flag}-tolerance",
            dest=f"{flag.replace('-', '_')}_tolerance",
            help=f"forward --{flag}-tolerance to frida_client_oracle.py",
        )
    return parser


def _forwarded_oracle_args(args: argparse.Namespace) -> List[str]:
    forwarded: List[str] = []
    for flag in TOLERANCE_FLAGS:
        value = getattr(args, f"{flag.replace('-', '_')}_tolerance", None)
        if value is not None:
            forwarded.extend([f"--{flag}-tolerance", str(value)])
    return forwarded


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        matches = discover_match_pairs(
            args.targets,
            args.oracle_dirs,
            prefer_live_vgr=args.prefer_live_vgr,
        )
        if not matches:
            raise ValueError("no recorded VGR matches discovered")
        if args.expected_matches is not None and len(matches) != args.expected_matches:
            raise ValueError(
                f"expected {args.expected_matches} matches, discovered {len(matches)}"
            )
        summary = run_suite(
            matches,
            jobs=args.jobs,
            report_dir=args.report_dir,
            extra_oracle_args=_forwarded_oracle_args(args),
        )
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    print(format_scoreboard(summary))
    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(
            json.dumps(summary.as_dict(), indent=2, allow_nan=False) + "\n",
            encoding="utf-8",
        )
    return 0 if summary.passed else 1


if __name__ == "__main__":
    sys.exit(main())
