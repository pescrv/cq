# CQ Operations Scripts

## `cq_radio_lock.py`

Advisory file-based lock (Python 3 stdlib only, using `fcntl.flock` on a JSON metadata file) for coordinating SDR hardware access across agents and scripts.

Default lock path: `~/.local/state/cq/radio.lock` (override with `--lock-path`).

### Commands

```bash
# Inspect current lock state (and optional reservation window)
./scripts/cq_radio_lock.py status [--lock-path <path>] [--reservations <json|file>] [--now <ISO8601>] [--json]

# Acquire or refresh the lock (refuses with exit code 2 if inside a reservation, 1 if held by another owner)
./scripts/cq_radio_lock.py acquire --owner <name> --purpose <text> [--ttl <sec>] [--restore-hint <text>] [--reservations <json|file>] [--lock-path <path>] [--now <ISO8601>] [--json]

# Release the lock (idempotent when already free; refuses active lock owned by another user unless --force)
./scripts/cq_radio_lock.py release --owner <name> [--force] [--lock-path <path>] [--now <ISO8601>] [--json]

# Check whether the current (or --now) time falls inside an active reservation window
./scripts/cq_radio_lock.py check --reservations <json|file> [--now <ISO8601>] [--json]
```

Reservations JSON format (either inline JSON or a path to a JSON file):

```json
[
  {
    "start": "2026-12-29T14:17:00Z",
    "end": "2026-12-29T14:34:00Z",
    "label": "Meteor-M2 pass"
  }
]
```

Exit codes: `0` success/free/clear, `1` lock conflict or error, `2` reservation conflict (active window `start <= now < end`).

## `deploy_studio.sh`

Builds `apps/cq-studio` (`npm test && npm run build`) and syncs `dist/` to the target directory with `rsync -a --delete`. Refuses to deploy if `index.html` is missing in the source `dist/` directory.

```bash
# Full build and deploy to default /srv/hub/cq-studio/
./scripts/deploy_studio.sh

# Dry-run preview against a custom target without building
./scripts/deploy_studio.sh --skip-build --dry-run --target /tmp/cq-studio-preview/

# Optional override for source dist directory (used by tests)
./scripts/deploy_studio.sh --skip-build --dry-run --source /path/to/dist/ --target /tmp/preview/
```

## Unit Tests

Run the local stdlib-only unit tests (no Bazzite access required):

```bash
python3 -m unittest discover -s scripts/tests -v
```
