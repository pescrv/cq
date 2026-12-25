#!/usr/bin/env bash
set -euo pipefail

# Reproducible FT8/FT4 comparison harness vs WSJT-X (`jt9`).
# Protocol: benchmarks/COMPARE_REFERENCES.md §2.1
# Schema:   benchmarks/results_schema.json
#
# Never fabricates benchmark numbers. Dry-run and skipped runs always emit
# measured: false and explicit status ("dry_run" | "skipped").

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

MODE="ft8"
INPUT_PATH=""
OUTPUT_PATH=""
SNR_POINTS="-15.0,-18.0,-19.0,-21.0"
DRY_RUN="false"

usage() {
  cat >&2 <<'EOF'
Usage: compare_wsjtx.sh [options]

Options:
  --mode ft8|ft4       Protocol mode to compare (default: ft8)
  --input <path>       12 kHz mono 16-bit PCM WAV fixture
                       (default: benchmarks/fixtures/ft8_slot.wav or ft4_slot.wav)
  --snr-points <csv>   Target SNR points in dB / 2500 Hz BW
                       (default: -15.0,-18.0,-19.0,-21.0)
  --output <path>      Write JSON result to <path> instead of stdout
  --dry-run            Validate inputs/tools and emit JSON plan without running decoders
  -h, --help           Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --mode)
      MODE="${2:-}"
      shift 2
      ;;
    --input)
      INPUT_PATH="${2:-}"
      shift 2
      ;;
    --snr-points)
      SNR_POINTS="${2:-}"
      shift 2
      ;;
    --output)
      OUTPUT_PATH="${2:-}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN="true"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      usage
      exit 2
      ;;
  esac
done

case "${MODE}" in
  ft8)
    JT9_FLAG="-8"
    SLOT_DURATION_S="15.0"
    DEFAULT_INPUT="${SCRIPT_DIR}/fixtures/ft8_slot.wav"
    ;;
  ft4)
    JT9_FLAG="-5"
    SLOT_DURATION_S="7.5"
    DEFAULT_INPUT="${SCRIPT_DIR}/fixtures/ft4_slot.wav"
    ;;
  *)
    echo "Invalid --mode '${MODE}' (expected ft8 or ft4)" >&2
    exit 2
    ;;
esac

if [[ -z "${INPUT_PATH}" ]]; then
  INPUT_PATH="${DEFAULT_INPUT}"
fi

REF_BIN="$(command -v jt9 || true)"
CQ_BIN=""
if command -v cq-sentinel >/dev/null 2>&1; then
  CQ_BIN="$(command -v cq-sentinel)"
elif [[ -x "${ROOT_DIR}/target/release/cq-sentinel" ]]; then
  CQ_BIN="${ROOT_DIR}/target/release/cq-sentinel"
elif [[ -x "${ROOT_DIR}/target/debug/cq-sentinel" ]]; then
  CQ_BIN="${ROOT_DIR}/target/debug/cq-sentinel"
fi

CQ_CLI_READY="false"
if [[ -n "${CQ_BIN}" ]]; then
  CQ_DECODE_HELP="$("${CQ_BIN}" decode --help 2>&1 || true)"
  if grep -q -- '--decoder' <<<"${CQ_DECODE_HELP}" && grep -q -- '--input' <<<"${CQ_DECODE_HELP}"; then
    CQ_CLI_READY="true"
  fi
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

REF_OUT="${TMP_DIR}/jt9.out"
CQ_OUT="${TMP_DIR}/cq.out"

REF_CMD="jt9 ${JT9_FLAG} -d 3 ${INPUT_PATH}"
CQ_CMD="cq-sentinel decode --decoder ${MODE} --input ${INPUT_PATH} --json"

STATUS=""
MEASURED="false"
SKIP_REASON=""
REF_EXIT=""
REF_ELAPSED_MS=""
CQ_EXIT=""
CQ_ELAPSED_MS=""

now_ms() {
  python3 -c 'import time; print(round(time.monotonic() * 1000.0, 3))'
}

if [[ "${DRY_RUN}" == "true" ]]; then
  STATUS="dry_run"
  echo "DRY-RUN: ${MODE^^} vs WSJT-X (jt9) — no decoders executed." >&2
  echo "DRY-RUN: reference=${REF_BIN:-missing} fixture=$([[ -f "${INPUT_PATH}" ]] && echo present || echo missing) cq-sentinel=${CQ_BIN:-missing} (cli_ready=${CQ_CLI_READY})" >&2
else
  REASONS=()
  if [[ -z "${REF_BIN}" ]]; then
    REASONS+=("jt9 (WSJT-X) not found in PATH")
  fi
  if [[ ! -f "${INPUT_PATH}" ]]; then
    REASONS+=("input fixture not found: ${INPUT_PATH}")
  fi
  if [[ -z "${CQ_BIN}" ]]; then
    REASONS+=("cq-sentinel binary not found")
  elif [[ "${CQ_CLI_READY}" != "true" ]]; then
    REASONS+=("cq-sentinel decode does not yet accept --decoder/--input")
  fi

  # Run reference tool whenever both jt9 and fixture exist, even if CQ CLI is pending.
  if [[ -n "${REF_BIN}" && -f "${INPUT_PATH}" ]]; then
    T0="$(now_ms)"
    set +e
    "${REF_BIN}" "${JT9_FLAG}" -d 3 "${INPUT_PATH}" >"${REF_OUT}" 2>&1
    REF_EXIT="$?"
    set -e
    T1="$(now_ms)"
    REF_ELAPSED_MS="$(python3 -c "print(round(${T1} - ${T0}, 3))")"
  fi

  if [[ ${#REASONS[@]} -gt 0 ]]; then
    STATUS="skipped"
    SKIP_REASON="${REASONS[0]}"
    for r in "${REASONS[@]:1}"; do
      SKIP_REASON="${SKIP_REASON}; ${r}"
    done
    echo "SKIP: ${SKIP_REASON}" >&2
  else
    T0="$(now_ms)"
    set +e
    "${CQ_BIN}" decode --decoder "${MODE}" --input "${INPUT_PATH}" --json >"${CQ_OUT}" 2>&1
    CQ_EXIT="$?"
    set -e
    T1="$(now_ms)"
    CQ_ELAPSED_MS="$(python3 -c "print(round(${T1} - ${T0}, 3))")"

    if [[ "${REF_EXIT}" == "0" && "${CQ_EXIT}" == "0" ]]; then
      STATUS="measured"
      MEASURED="true"
    else
      STATUS="error"
      SKIP_REASON="decoder exit failure (jt9=${REF_EXIT}, cq-sentinel=${CQ_EXIT})"
      echo "ERROR: ${SKIP_REASON}" >&2
    fi
  fi
fi

python3 - "${ROOT_DIR}" "${SCRIPT_DIR}/golden_manifest.json" "${MODE}" "${STATUS}" "${MEASURED}" "${DRY_RUN}" "${SKIP_REASON}" \
  "${INPUT_PATH}" "${SLOT_DURATION_S}" "${SNR_POINTS}" \
  "${REF_BIN}" "${REF_CMD}" "${REF_EXIT}" "${REF_ELAPSED_MS}" "${REF_OUT}" \
  "${CQ_BIN}" "${CQ_CLI_READY}" "${CQ_CMD}" "${CQ_EXIT}" "${CQ_ELAPSED_MS}" "${CQ_OUT}" \
  "${OUTPUT_PATH}" <<'PY'
import datetime
import hashlib
import json
import os
import platform
import re
import subprocess
import sys

(
    root_dir, manifest_path, mode, status, measured_s, dry_run_s, skip_reason,
    input_path, slot_duration_s, snr_points_s,
    ref_bin, ref_cmd, ref_exit_s, ref_elapsed_s, ref_out_path,
    cq_bin, cq_cli_ready_s, cq_cmd, cq_exit_s, cq_elapsed_s, cq_out_path,
    output_path,
) = sys.argv[1:]

measured = measured_s == "true"
dry_run = dry_run_s == "true"
cq_cli_ready = cq_cli_ready_s == "true"

def run_short(args):
    try:
        res = subprocess.run(args, cwd=root_dir, capture_output=True, text=True, timeout=5)
        out = (res.stdout or res.stderr).strip().splitlines()
        return out[0] if out else None
    except Exception:
        return None

def get_git_info():
    commit = run_short(["git", "rev-parse", "HEAD"])
    dirty_out = run_short(["git", "status", "--porcelain"])
    return commit, bool(dirty_out)

def get_env_info():
    cpu_model = None
    mem_mb = None
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8", errors="replace") as f:
            for line in f:
                if line.lower().startswith("model name"):
                    cpu_model = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    try:
        with open("/proc/meminfo", "r", encoding="utf-8", errors="replace") as f:
            for line in f:
                if line.startswith("MemTotal:"):
                    kb = int(line.split()[1])
                    mem_mb = max(1, kb // 1024)
                    break
    except OSError:
        pass
    return {
        "os": platform.platform(),
        "kernel": platform.release(),
        "arch": platform.machine(),
        "cpu_model": cpu_model,
        "cpu_cores": os.cpu_count(),
        "memory_mb": mem_mb,
    }

def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

manifest_id = "ft8_awgn_watterson_suite"
manifest_sha = None
try:
    with open(manifest_path, "r", encoding="utf-8") as f:
        manifest = json.load(f)
    for item in manifest.get("tier2_hil_fixtures", []):
        if item.get("id") == manifest_id:
            manifest_sha = item.get("sha256")
            break
except Exception:
    pass

exists = os.path.isfile(input_path)
file_sha = sha256_file(input_path) if exists else None
size_bytes = os.path.getsize(input_path) if exists else None
sha_verified = bool(
    file_sha and manifest_sha and re.fullmatch(r"[0-9a-f]{64}", manifest_sha) and file_sha == manifest_sha
)

ref_version = run_short([ref_bin, "-v"]) if ref_bin else None
cq_version = run_short([cq_bin, "--version"]) if cq_bin else None

def parse_jt9(path):
    # WSJT-X jt9 decode line: e.g. "000000 -18  0.2 1500 ~  CQ K1ABC FN42"
    if not os.path.isfile(path):
        return None, None
    snrs = []
    count = 0
    pat = re.compile(r"^\s*\d{6}\s+(-?\d+)\s+[+-]?\d+(?:\.\d+)?\s+\d+\s+[~+]\s+\S")
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            m = pat.match(line)
            if m:
                count += 1
                snrs.append(float(m.group(1)))
    return count, (min(snrs) if snrs else None)

def parse_cq_json(path):
    if not os.path.isfile(path):
        return None, None
    raw = open(path, "r", encoding="utf-8", errors="replace").read().strip()
    if not raw:
        return None, None
    try:
        data = json.loads(raw)
        if isinstance(data, dict):
            count = data.get("decoded_count")
            if count is None and isinstance(data.get("decodes"), list):
                count = len(data["decodes"])
            min_snr = data.get("min_snr_db")
            return count, min_snr
        if isinstance(data, list):
            snrs = [x["snr_db"] for x in data if isinstance(x, dict) and isinstance(x.get("snr_db"), (int, float))]
            return len(data), (min(snrs) if snrs else None)
    except json.JSONDecodeError:
        pass
    # Fallback: NDJSON lines
    count = 0
    snrs = []
    for line in raw.splitlines():
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            return None, None
        count += 1
        if isinstance(obj, dict) and isinstance(obj.get("snr_db"), (int, float)):
            snrs.append(float(obj["snr_db"]))
    return count, (min(snrs) if snrs else None)

snr_points = []
for tok in snr_points_s.split(","):
    tok = tok.strip()
    if tok:
        snr_points.append(float(tok))

metrics = None
gate_passed = None
if not dry_run:
    ref_count, ref_min_snr = (None, None)
    if ref_exit_s == "0":
        ref_count, ref_min_snr = parse_jt9(ref_out_path)
    cq_count, cq_min_snr = (None, None)
    if measured and cq_exit_s == "0":
        cq_count, cq_min_snr = parse_cq_json(cq_out_path)

    if measured or ref_count is not None:
        delta_count = (cq_count - ref_count) if (measured and cq_count is not None and ref_count is not None) else None
        snr_delta = (cq_min_snr - ref_min_snr) if (measured and cq_min_snr is not None and ref_min_snr is not None) else None
        metrics = {
            "decoded_count": cq_count if measured else None,
            "reference_decoded_count": ref_count,
            "delta_count": delta_count,
            "false_positive_count": None,
            "min_snr_db": cq_min_snr if measured else None,
            "reference_min_snr_db": ref_min_snr,
            "snr_delta_db": snr_delta,
            "snr_sweep": [
                {
                    "snr_db": s,
                    "cq_decoded": None,
                    "reference_decoded": None,
                    "cq_false_positives": None,
                    "reference_false_positives": None,
                }
                for s in snr_points
            ],
            "notes": (
                "Target SNR sweep points listed; single-slot fixture run only unless per-SNR WAV files are supplied."
                if measured
                else "Partial/skipped run — no CQ-vs-jt9 comparison measured."
            ),
        }
        if measured and delta_count is not None:
            gate_passed = delta_count >= 0 and (snr_delta is None or snr_delta <= 0.0)

git_commit, git_dirty = get_git_info()
payload = {
    "schema_version": 1,
    "protocol": mode,
    "status": status,
    "measured": measured,
    "dry_run": dry_run,
    "skip_reason": skip_reason or None,
    "timestamp_utc": datetime.datetime.now(datetime.timezone.utc).isoformat().replace("+00:00", "Z"),
    "git_commit": git_commit,
    "git_dirty": git_dirty,
    "environment": get_env_info(),
    "fixture": {
        "manifest_id": manifest_id,
        "path": input_path,
        "exists": exists,
        "size_bytes": size_bytes,
        "sha256": file_sha,
        "manifest_sha256": manifest_sha,
        "sha256_verified": sha_verified,
        "sample_rate_hz": 12000,
        "format": "wav_s16le_mono",
        "duration_s": float(slot_duration_s),
    },
    "reference": {
        "tool": "wsjtx_jt9",
        "binary_path": ref_bin or None,
        "version": ref_version,
        "available": bool(ref_bin),
        "command": ref_cmd,
        "exit_code": int(ref_exit_s) if ref_exit_s != "" else None,
        "elapsed_ms": float(ref_elapsed_s) if ref_elapsed_s != "" else None,
    },
    "cq": {
        "tool": "cq-sentinel",
        "binary_path": cq_bin or None,
        "version": cq_version,
        "available": bool(cq_bin),
        "cli_ready": cq_cli_ready,
        "command": cq_cmd,
        "exit_code": int(cq_exit_s) if cq_exit_s != "" else None,
        "elapsed_ms": float(cq_elapsed_s) if cq_elapsed_s != "" else None,
    },
    "metrics": metrics,
    "gate": {
        "description": "0.0 dB sensitivity regression vs golden oracle; publish exact delta vs jt9 at each SNR point",
        "passed": gate_passed,
    },
    "planned_commands": [ref_cmd, cq_cmd],
}

rendered = json.dumps(payload, indent=2) + "\n"
if output_path:
    os.makedirs(os.path.dirname(os.path.abspath(output_path)), exist_ok=True)
    with open(output_path, "w", encoding="utf-8") as f:
        f.write(rendered)
else:
    sys.stdout.write(rendered)
PY
