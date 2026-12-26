# User-Only Blockers (Action Exclusively by `@pescrv` / `EA4JGC`)

The CQ Autopilot handles all coding, review, merges, linting, testing, thread settling, worktree pruning, and wave advancement autonomously. Only the items below require human action.

## Active Now

### `B-01` — Gemini quota telemetry — **Closed 2026-12-26**
CQ no longer uses Gemini; no `agy login` needed.

### `B-02` — Register domain (`cqradio.app` only) — **Closed 2026-12-26**
- **Status**: **`cqradio.app` registered on 2026-12-25 ✅** and deployed to Cloudflare Pages. Decision (2026-12-26): use **`cqradio.app` exclusively** for site, docs, APT repo, and updater endpoints; **`cqradio.dev` will not be registered**.
- **Follow-up**: Migrate remaining `cqradio.dev` references across `Cargo.toml`, `README.md`, `GOVERNANCE.md`, `TRADEMARK.md`, `packaging/`, `website/`, and `.github/workflows/release.yml` to `cqradio.app`.

## Future Gated Milestones (NOT Blocking Current Coding)

- **`B-03` — Physical RTL-SDR Blog V4 HIL Soak Runner**: Connect physical Blog V4 to Bazzite / Raspberry Pi runner to execute the 60-min `0 dropped blocks` gate (`v0.1`) and capture real M2-3 / M2-4 LRPT passes.
- **`B-04` — Code Signing Certificates (before public launch)**:
  - **macOS (Apple Developer Program)**: **Deferred (2026-12-26)** — no Apple Developer account for now; ship unsigned / ad-hoc macOS builds (users clear quarantine via `xattr -dr com.apple.quarantine` or Homebrew cask `--no-quarantine`).
  - **Windows**: Submit **SignPath Foundation** OSS application for free Windows HSM signing once the repo goes public.
- **`B-05` — Explicit Go-Public Approval**: Only the user decides when to flip `pescrv/cq` from private to public and post launch announcements.
- **`B-06` — GitHub Actions Billing / Spending Limit (private repo)**: Hosted runners on `pescrv/cq` failed in 2s with *"recent account payments have failed or your spending limit needs to be increased"*. Both `ci.yml` and `vouch-check.yml` have been **disabled** via `gh workflow disable` to stop email spam; all checks (`cargo fmt`, `clippy -D warnings`, `cargo test --workspace`) run locally on `oracle-server` before every push to `main`. Re-enable once billing is resolved or when the repo goes public (free Actions minutes).
