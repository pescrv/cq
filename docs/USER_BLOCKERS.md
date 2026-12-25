# User-Only Blockers (Action Exclusively by `@pescrv` / `EA4JGC`)

The CQ Autopilot handles all coding, review, merges, linting, testing, thread settling, worktree pruning, and wave advancement autonomously. Only the items below require human action.

## Active Now

### `B-01` — Enable exact live Gemini quota telemetry (recommended, 1 minute)
- **Why**: T3 Code does not expose account quota via MCP. The official `agy usage --json` CLI reports *"Please sign in to view account usage"* on `oracle-server`.
- **Action**: Run `agy login` once on `oracle-server`.
- **Impact**: Unlocks exact automated stop at `<= 7%` remaining Gemini quota (and auto-resume above `15%`). Until then, the Autopilot runs safely in conservative mode (≤2 Tech + 1 Non-Tech workers, immediate pause on any rate-limit error).

### `B-02` — Register domain (`cqradio.dev`; `cqradio.app` already registered ✅)
- **Status**: **`cqradio.app` registered on 2026-12-25 ✅**. `cqradio.dev` still pending (optional primary OSS/docs/APT/updater domain).
- **Action**: Point `cqradio.app` DNS to Cloudflare and deploy the hidden landing page (see dedicated `[Web · Brand] Landing cqradio.app` thread). Register **`cqradio.dev`** when ready for docs/APT/updater endpoints.

## Future Gated Milestones (NOT Blocking Current Coding)

- **`B-03` — Physical RTL-SDR Blog V4 HIL Soak Runner**: Connect physical Blog V4 to Bazzite / Raspberry Pi runner to execute the 60-min `0 dropped blocks` gate (`v0.1`) and capture real M2-3 / M2-4 LRPT passes.
- **`B-04` — Code Signing Certificates (before public launch)**:
  - Enroll **Apple Developer Program (`$99/yr`)** for macOS `Developer ID Application` + `notarytool`.
  - Submit **SignPath Foundation** OSS application for free Windows HSM signing once the repo goes public.
- **`B-05` — Explicit Go-Public Approval**: Only the user decides when to flip `pescrv/cq` from private to public and post launch announcements.
- **`B-06` — GitHub Actions Billing / Spending Limit (private repo)**: Hosted runners on `pescrv/cq` failed in 2s with *"recent account payments have failed or your spending limit needs to be increased"*. Both `ci.yml` and `vouch-check.yml` have been **disabled** via `gh workflow disable` to stop email spam; all checks (`cargo fmt`, `clippy -D warnings`, `cargo test --workspace`) run locally on `oracle-server` before every push to `main`. Re-enable once billing is resolved or when the repo goes public (free Actions minutes).
