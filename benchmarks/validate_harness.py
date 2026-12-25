#!/usr/bin/env python3
"""Static validator for the CQ benchmarks/ comparison harness.

Checks:
1. golden_manifest.json syntax and required fields.
2. results_schema.json syntax and JSON Schema structure.
3. Shell scripts (*.sh): executable bit and `bash -n` syntax check.
4. `--help` exits 0 for every script.
5. `--dry-run` JSON payloads from compare_*.sh satisfy required schema keys
   and dry_run invariants without executing external RF binaries.
"""

from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any

BENCHMARKS_DIR = Path(__file__).resolve().parent

SHELL_SCRIPTS = [
    "compare_direwolf.sh",
    "compare_readsb.sh",
    "compare_wsjtx.sh",
    "run_benchmarks.sh",
]

COMPARE_DRY_RUN_COMMANDS: list[tuple[str, list[str]]] = [
    ("aprs", ["compare_direwolf.sh", "--dry-run"]),
    ("adsb", ["compare_readsb.sh", "--dry-run"]),
    ("ft8", ["compare_wsjtx.sh", "--mode", "ft8", "--dry-run"]),
    ("ft4", ["compare_wsjtx.sh", "--mode", "ft4", "--dry-run"]),
]


def extract_json_object(output: str) -> dict[str, Any]:
    start = output.find("{")
    if start == -1:
        raise ValueError("No JSON object found in script output")
    return json.loads(output[start:])


def validate_golden_manifest(path: Path) -> list[str]:
    errors: list[str] = []
    if not path.is_file():
        return [f"Missing file: {path}"]
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        return [f"{path.name}: invalid JSON: {exc}"]

    for key in ("schema_version", "description", "reference_baseline", "tier1_gates", "tier2_hil_fixtures"):
        if key not in data:
            errors.append(f"{path.name}: missing top-level key '{key}'")

    fixtures = data.get("tier2_hil_fixtures", [])
    if not isinstance(fixtures, list) or not fixtures:
        errors.append(f"{path.name}: tier2_hil_fixtures must be a non-empty list")
    else:
        for idx, entry in enumerate(fixtures):
            for req in ("id", "protocol", "reference_tool", "status", "sha256", "gate"):
                if req not in entry:
                    errors.append(f"{path.name}: tier2_hil_fixtures[{idx}] missing '{req}'")
    return errors


def validate_results_schema(path: Path) -> list[str]:
    errors: list[str] = []
    if not path.is_file():
        return [f"Missing file: {path}"]
    try:
        schema = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        return [f"{path.name}: invalid JSON: {exc}"]

    for key in ("$schema", "$id", "type", "required", "properties", "allOf", "$defs"):
        if key not in schema:
            errors.append(f"{path.name}: missing schema key '{key}'")

    if schema.get("type") != "object":
        errors.append(f"{path.name}: root type must be 'object'")

    required = set(schema.get("required", []))
    props = set(schema.get("properties", {}).keys())
    missing_props = required - props
    if missing_props:
        errors.append(f"{path.name}: required keys missing from properties: {sorted(missing_props)}")
    return errors


def validate_shell_scripts() -> list[str]:
    errors: list[str] = []
    for name in SHELL_SCRIPTS:
        script = BENCHMARKS_DIR / name
        if not script.is_file():
            errors.append(f"Missing script: {script}")
            continue

        mode = script.stat().st_mode
        if not (mode & stat.S_IXUSR):
            errors.append(f"{name}: missing user executable bit (+x)")

        syntax = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True)
        if syntax.returncode != 0:
            errors.append(f"{name}: bash -n failed: {syntax.stderr.strip()}")

        help_run = subprocess.run([str(script), "--help"], capture_output=True, text=True)
        if help_run.returncode != 0:
            errors.append(f"{name}: --help exited {help_run.returncode}: {help_run.stderr.strip()}")
    return errors


def validate_dry_runs(schema: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    required_keys = schema.get("required", [])
    allowed_keys = set(schema.get("properties", {}).keys())

    for expected_protocol, cmd in COMPARE_DRY_RUN_COMMANDS:
        script = BENCHMARKS_DIR / cmd[0]
        res = subprocess.run([str(script), *cmd[1:]], capture_output=True, text=True)
        if res.returncode != 0:
            errors.append(f"{' '.join(cmd)}: exited {res.returncode}: {res.stderr.strip()}")
            continue

        try:
            payload = extract_json_object(res.stdout)
        except Exception as exc:
            errors.append(f"{' '.join(cmd)}: failed to parse JSON output: {exc}")
            continue

        for key in required_keys:
            if key not in payload:
                errors.append(f"{' '.join(cmd)}: missing required key '{key}'")

        extra = set(payload.keys()) - allowed_keys
        if extra:
            errors.append(f"{' '.join(cmd)}: unexpected keys not in schema: {sorted(extra)}")

        if payload.get("protocol") != expected_protocol:
            errors.append(f"{' '.join(cmd)}: expected protocol '{expected_protocol}', got '{payload.get('protocol')}'")
        if payload.get("status") != "dry_run":
            errors.append(f"{' '.join(cmd)}: expected status 'dry_run', got '{payload.get('status')}'")
        if payload.get("measured") is not False:
            errors.append(f"{' '.join(cmd)}: dry_run must have measured=false")
        if payload.get("dry_run") is not True:
            errors.append(f"{' '.join(cmd)}: dry_run must have dry_run=true")
        if payload.get("metrics") is not None:
            errors.append(f"{' '.join(cmd)}: dry_run must have metrics=null")
        if payload.get("gate", {}).get("passed") is not None:
            errors.append(f"{' '.join(cmd)}: dry_run must have gate.passed=null")
    return errors


def main() -> int:
    errors: list[str] = []
    manifest_path = BENCHMARKS_DIR / "golden_manifest.json"
    schema_path = BENCHMARKS_DIR / "results_schema.json"

    errors.extend(validate_golden_manifest(manifest_path))
    errors.extend(validate_results_schema(schema_path))
    errors.extend(validate_shell_scripts())

    if schema_path.is_file():
        try:
            schema = json.loads(schema_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            schema = {}
        if schema:
            errors.extend(validate_dry_runs(schema))

    if errors:
        print("BENCHMARK HARNESS VALIDATION FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print("OK: golden_manifest.json valid")
    print("OK: results_schema.json valid")
    print(f"OK: {len(SHELL_SCRIPTS)} shell scripts executable, bash -n clean, --help exits 0")
    print(f"OK: {len(COMPARE_DRY_RUN_COMMANDS)} --dry-run payloads match required schema keys and invariants")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
