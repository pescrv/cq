#!/usr/bin/env bash
set -euo pipefail

# Reproducible golden RF verification harness skeleton for CQ.
# Aligned with docs/RF_VERIFICATION.md:
#   --tier 1  : CI-safe (cq-dsp fmt, clippy, unit tests, zero-alloc gate)
#   --tier 2  : HIL self-hosted RTL-SDR Blog V4 soak test skeleton
#   --compare : Run reference-tool comparison harnesses (jt9, direwolf, readsb)
#   --dry-run : Forward --dry-run to comparison harnesses when using --compare

TIER="1"
COMPARE="false"
DRY_RUN="false"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --tier)
      TIER="${2:-}"
      shift 2
      ;;
    --compare)
      COMPARE="true"
      shift
      ;;
    --dry-run)
      DRY_RUN="true"
      shift
      ;;
    -h|--help)
      echo "Usage: $0 [--tier 1|2] [--compare [--dry-run]]"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

export PATH="${HOME}/.cargo/bin:${PATH}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT_DIR}"

run_compare() {
  local extra_args=()
  if [[ "${DRY_RUN}" == "true" ]]; then
    extra_args+=(--dry-run)
  fi
  echo "=== CQ Benchmarks: Reference Comparison Harnesses ===" >&2
  "${ROOT_DIR}/benchmarks/compare_wsjtx.sh" --mode ft8 "${extra_args[@]}"
  "${ROOT_DIR}/benchmarks/compare_wsjtx.sh" --mode ft4 "${extra_args[@]}"
  "${ROOT_DIR}/benchmarks/compare_direwolf.sh" "${extra_args[@]}"
  "${ROOT_DIR}/benchmarks/compare_readsb.sh" "${extra_args[@]}"
}

run_tier1() {
  echo "=== CQ Benchmarks: Tier 1 (cq-dsp + zero-alloc gate) ==="
  cargo fmt --all -- --check
  cargo clippy -p cq-dsp --all-targets -- -D warnings
  cargo test -p cq-dsp --test zero_alloc
  cargo test -p cq-dsp --lib
  echo "=== Tier 1 PASSED (0 hot-path heap allocations) ==="
}

run_tier2() {
  echo "=== CQ Benchmarks: Tier 2 (HIL RTL-SDR Blog V4 skeleton) ==="
  if command -v lsusb >/dev/null 2>&1 && lsusb | grep -qiE "0bda:2838|0bda:2832|RTL2838|Blog"; then
    echo "Detected RTL-SDR USB hardware."
  else
    echo "No physical RTL-SDR detected; skipping live HIL soak."
    echo "Planned Tier 2 commands (for self-hosted Raspberry Pi / Bazzite runner):"
    echo "  1. Verify SHA-256 checksums from benchmarks/golden_manifest.json"
    echo "  2. Run 60 min soak @ 2.048 and 2.4 MSPS (assert 0 dropped blocks, bounded RSS)"
    echo "  3. Run R828D HF direct/upconverter sanity and gain curve sweep"
    echo "  4. Compare decoder ports against WSJT-X (jt9), Dire Wolf, readsb, and SatDump"
    exit 0
  fi

  echo "HIL soak runner pending Phase 1 cq-hw integration (see docs/RF_VERIFICATION.md)."
}

if [[ "${COMPARE}" == "true" ]]; then
  run_compare
  exit 0
fi

case "${TIER}" in
  1) run_tier1 ;;
  2) run_tier2 ;;
  *)
    echo "Invalid tier '${TIER}' (expected 1 or 2)" >&2
    exit 2
    ;;
esac
