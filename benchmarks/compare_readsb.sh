#!/usr/bin/env bash
set -euo pipefail

# Reproducible ADS-B 1090ES (Mode S DF17) comparison harness vs readsb / dump1090.
# Protocol: benchmarks/COMPARE_REFERENCES.md §2.3
# Schema:   benchmarks/results_schema.json
#
# Never fabricates benchmark numbers. Dry-run and skipped runs always emit
# measured: false and explicit status ("dry_run" | "skipped").

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"

INPUT_PATH="${SCRIPT_DIR}/fixtures/adsb_1090_sample.cu8"
CQ_INPUT_PATH=""
IFILE_TYPE="cu8"
SAMPLE_RATE="2048000"
OUTPUT_PATH=""
DRY_RUN="false"

usage() {
  cat >&2 <<'EOF'
Usage: compare_readsb.sh [options]

Options:
  --input <path>        1090 MHz IQ capture for readsb/dump1090
                        (default: benchmarks/fixtures/adsb_1090_sample.cu8)
  --cq-input <path>     Input path passed to cq-sentinel (default: sibling
                        .sigmf-meta if present, else --input)
  --ifile-type <fmt>    readsb input format: cu8 | sc16 | sc16q11 (default: cu8)
  --sample-rate <hz>    Capture sample rate in Hz (default: 2048000)
  --output <path>       Write JSON result to <path> instead of stdout
  --dry-run             Validate inputs/tools and emit JSON plan without running decoders
  -h, --help            Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --input)
      INPUT_PATH="${2:-}"
      shift 2
      ;;
    --cq-input)
      CQ_INPUT_PATH="${2:-}"
      shift 2
      ;;
    --ifile-type)
      IFILE_TYPE="${2:-}"
      shift 2
      ;;
    --sample-rate)
      SAMPLE_RATE="${2:-}"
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

case "${IFILE_TYPE}" in
  cu8|sc16|sc16q11) ;;
  *)
    echo "Invalid --ifile-type '${IFILE_TYPE}' (expected cu8, sc16, or sc16q11)" >&2
    exit 2
    ;;
esac

if ! [[ "${SAMPLE_RATE}" =~ ^[0-9]+$ ]] || [[ "${SAMPLE_RATE}" -le 0 ]]; then
  echo "Invalid --sample-rate '${SAMPLE_RATE}' (expected positive integer)" >&2
  exit 2
fi

if [[ -z "${CQ_INPUT_PATH}" ]]; then
  SIBLING_SIGMF="${INPUT_PATH%.*}.sigmf-meta"
  if [[ -f "${SIBLING_SIGMF}" ]]; then
    CQ_INPUT_PATH="${SIBLING_SIGMF}"
  else
    CQ_INPUT_PATH="${INPUT_PATH}"
  fi
fi

REF_TOOL="readsb"
REF_BIN="$(command -v readsb || true)"
if [[ -z "${REF_BIN}" ]]; then
  for cand in dump1090-fa dump1090; do
    if command -v "${cand}" >/dev/null 2>&1; then
      REF_TOOL="${cand}"
      REF_BIN="$(command -v "${cand}")"
      break
    fi
  done
fi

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

REF_OUT="${TMP_DIR}/readsb.out"
CQ_OUT="${TMP_DIR}/cq.out"

if [[ "${REF_TOOL}" == "readsb" ]]; then
  REF_ARGS=(--ifile "${INPUT_PATH}" --ifile-type "${IFILE_TYPE}" --fix --stats --quiet)
else
  REF_ARGS=(--ifile "${INPUT_PATH}" --iformat "UC8" --fix --stats --quiet)
fi
REF_CMD="${REF_TOOL} ${REF_ARGS[*]}"
CQ_CMD="cq-sentinel decode --decoder adsb --input ${CQ_INPUT_PATH} --json"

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
  echo "DRY-RUN: ADS-B 1090ES vs ${REF_TOOL} — no decoders executed." >&2
  echo "DRY-RUN: reference=${REF_BIN:-missing} fixture=$([[ -f "${INPUT_PATH}" ]] && echo present || echo missing) cq-sentinel=${CQ_BIN:-missing} (cli_ready=${CQ_CLI_READY})" >&2
else
  REASONS=()
  if [[ -z "${REF_BIN}" ]]; then
    REASONS+=("neither readsb nor dump1090 found in PATH")
  fi
  if [[ ! -f "${INPUT_PATH}" ]]; then
    REASONS+=("input fixture not found: ${INPUT_PATH}")
  fi
  if [[ -z "${CQ_BIN}" ]]; then
    REASONS+=("cq-sentinel binary not found")
  elif [[ "${CQ_CLI_READY}" != "true" ]]; then
    REASONS+=("cq-sentinel decode does not yet accept --decoder/--input")
  fi

  if [[ -n "${REF_BIN}" && -f "${INPUT_PATH}" ]]; then
    T0="$(now_ms)"
    set +e
    "${REF_BIN}" "${REF_ARGS[@]}" >"${REF_OUT}" 2>&1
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
    "${CQ_BIN}" decode --decoder adsb --input "${CQ_INPUT_PATH}" --json >"${CQ_OUT}" 2>&1
    CQ_EXIT="$?"
    set -e
    T1="$(now_ms)"
    CQ_ELAPSED_MS="$(python3 -c "print(round(${T1} - ${T0}, 3))")"

    if [[ "${REF_EXIT}" == "0" && "${CQ_EXIT}" == "0" ]]; then
      STATUS="measured"
      MEASURED="true"
    else
      STATUS="error"
      SKIP_REASON="decoder exit failure (${REF_TOOL}=${REF_EXIT}, cq-sentinel=${CQ_EXIT})"
      echo "ERROR: ${SKIP_REASON}" >&2
    fi
  fi
fi

python3 - "${ROOT_DIR}" "${SCRIPT_DIR}/golden_manifest.json" "${STATUS}" "${MEASURED}" "${DRY_RUN}" "${SKIP_REASON}" \
  "${INPUT_PATH}" "${IFILE_TYPE}" "${SAMPLE_RATE}" \
  "${REF_TOOL}" "${REF_BIN}" "${REF_CMD}" "${REF_EXIT}" "${REF_ELAPSED_MS}" "${REF_OUT}" \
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
    root_dir, manifest_path, status, measured_s, dry_run_s, skip_reason,
    input_path, ifile_type, sample_rate_s,
    ref_tool, ref_bin, ref_cmd, ref_exit_s, ref_elapsed_s, ref_out_path,
    cq_bin, cq_cli_ready_s, cq_cmd, cq_exit_s, cq_elapsed_s, cq_out_path,
    output_path,
) = sys.argv[1:]

measured = measured_s == "true"
dry_run = dry_run_s == "true"
cq_cli_ready = cq_cli_ready_s == "true"
sample_rate = int(sample_rate_s)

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

manifest_id = "adsb_1090_sample_cf32"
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
bytes_per_sample = 2 if ifile_type == "cu8" else 4
duration_s = round(size_bytes / (sample_rate * bytes_per_sample), 3) if (size_bytes and sample_rate) else None
sha_verified = bool(
    file_sha and manifest_sha and re.fullmatch(r"[0-9a-f]{64}", manifest_sha) and file_sha == manifest_sha
)

ref_version = run_short([ref_bin, "--version"]) if ref_bin else None
cq_version = run_short([cq_bin, "--version"]) if cq_bin else None

def parse_readsb_stats(path):
    if not os.path.isfile(path):
        return {}
    text = open(path, "r", encoding="utf-8", errors="replace").read()
    out = {}
    # readsb/dump1090 stats lines vary slightly by build; only record values that actually match.
    m_good = re.search(r"(\d+)\s+with\s+good\s+CRC", text)
    m_fixed = re.search(r"(\d+)\s+with\s+1\s+bit\s+error", text)
    m_tracks = re.search(r"(\d+)\s+unique\s+aircraft", text)
    m_cpr = re.search(r"(\d+)\s+global\s+positions", text)
    if m_good:
        out["ref_good_crc"] = int(m_good.group(1))
    if m_fixed:
        out["ref_single_bit_fixed"] = int(m_fixed.group(1))
    if m_tracks:
        out["ref_unique_icao"] = int(m_tracks.group(1))
    if m_cpr:
        out["ref_cpr"] = int(m_cpr.group(1))
    return out

def parse_cq_json(path):
    if not os.path.isfile(path):
        return {}
    raw = open(path, "r", encoding="utf-8", errors="replace").read().strip()
    if not raw:
        return {}
    try:
        data = json.loads(raw)
        if isinstance(data, dict):
            return {
                "decoded_count": data.get("decoded_count"),
                "valid_crc_frames_per_min": data.get("valid_crc_frames_per_min"),
                "single_bit_fixed_frames": data.get("single_bit_fixed_frames"),
                "unique_icao": data.get("unique_icao"),
                "cpr_positions_resolved": data.get("cpr_positions_resolved"),
                "df11_df4_df5_count": data.get("df11_df4_df5_count"),
            }
    except json.JSONDecodeError:
        pass
    return {}

metrics = None
gate_passed = None
if not dry_run:
    ref_stats = parse_readsb_stats(ref_out_path) if ref_exit_s == "0" else {}
    cq_stats = parse_cq_json(cq_out_path) if (measured and cq_exit_s == "0") else {}
    ref_good = ref_stats.get("ref_good_crc")
    ref_rate = round(ref_good * 60.0 / duration_s, 3) if (ref_good is not None and duration_s and duration_s > 0) else None

    if measured or ref_stats:
        cq_count = cq_stats.get("decoded_count") if measured else None
        cq_rate = cq_stats.get("valid_crc_frames_per_min") if measured else None
        if measured and cq_rate is None and cq_count is not None and duration_s and duration_s > 0:
            cq_rate = round(cq_count * 60.0 / duration_s, 3)
        delta_count = (cq_count - ref_good) if (measured and cq_count is not None and ref_good is not None) else None
        metrics = {
            "decoded_count": cq_count,
            "reference_decoded_count": ref_good,
            "delta_count": delta_count,
            "unique_icao": cq_stats.get("unique_icao") if measured else None,
            "reference_unique_icao": ref_stats.get("ref_unique_icao"),
            "valid_crc_frames_per_min": cq_rate,
            "reference_valid_crc_frames_per_min": ref_rate,
            "single_bit_fixed_frames": cq_stats.get("single_bit_fixed_frames") if measured else None,
            "reference_single_bit_fixed_frames": ref_stats.get("ref_single_bit_fixed"),
            "cpr_positions_resolved": cq_stats.get("cpr_positions_resolved") if measured else None,
            "df11_df4_df5_count": cq_stats.get("df11_df4_df5_count") if measured else None,
            "notes": None if measured else f"Partial/skipped run — no CQ-vs-{ref_tool} comparison measured.",
        }
        if measured and cq_rate is not None and ref_rate is not None:
            gate_passed = cq_rate >= ref_rate

git_commit, git_dirty = get_git_info()
payload = {
    "schema_version": 1,
    "protocol": "adsb",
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
        "sample_rate_hz": sample_rate,
        "format": ifile_type,
        "duration_s": duration_s,
    },
    "reference": {
        "tool": ref_tool,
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
        "description": "valid_crc_frames_per_min >= reference on identical IQ input (single-bit syndrome recoveries reported separately)",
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
