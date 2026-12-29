#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
STUDIO_DIR="${REPO_ROOT}/apps/cq-studio"
DIST_DIR="${STUDIO_DIR}/dist"
TARGET_DIR="/srv/hub/cq-studio"
SKIP_BUILD=0
DRY_RUN=0

usage() {
  cat <<'EOF'
Usage: deploy_studio.sh [options]

Builds apps/cq-studio (npm test && npm run build) and syncs dist/ to the
target directory using rsync -a --delete.

Options:
  --target <dir>   Destination directory (default: /srv/hub/cq-studio/)
  --source <dir>   Source dist directory (default: apps/cq-studio/dist/)
  --skip-build     Skip running npm test && npm run build
  --dry-run        Preview rsync changes without modifying the target directory
  -h, --help       Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      if [[ $# -lt 2 ]]; then
        echo "Error: --target requires a directory argument." >&2
        exit 1
      fi
      TARGET_DIR="$2"
      shift 2
      ;;
    --source)
      if [[ $# -lt 2 ]]; then
        echo "Error: --source requires a directory argument." >&2
        exit 1
      fi
      DIST_DIR="$2"
      shift 2
      ;;
    --skip-build)
      SKIP_BUILD=1
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Error: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
  echo "Building CQ Studio in ${STUDIO_DIR}..."
  (
    cd "${STUDIO_DIR}"
    npm test && npm run build
  )
fi

if [[ ! -f "${DIST_DIR}/index.html" ]]; then
  echo "Error: missing ${DIST_DIR}/index.html; refusing to deploy." >&2
  exit 1
fi

RSYNC_ARGS=(-a --delete)
if [[ "${DRY_RUN}" -eq 1 ]]; then
  RSYNC_ARGS+=(--dry-run --itemize-changes)
  echo "Dry-run: syncing ${DIST_DIR}/ -> ${TARGET_DIR}/"
else
  mkdir -p "${TARGET_DIR}"
  echo "Syncing ${DIST_DIR}/ -> ${TARGET_DIR}/"
fi

rsync "${RSYNC_ARGS[@]}" "${DIST_DIR%/}/" "${TARGET_DIR%/}/"
echo "Done."
