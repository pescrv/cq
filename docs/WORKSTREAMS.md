> **Historical (Waves 1–2, Gemini).** Superseded on 2026-12-26: CQ runs on Claude Code only. Current rules: [`ORCHESTRATOR.md`](ORCHESTRATOR.md); current plan: [`ORCHESTRATOR_STATE.md`](ORCHESTRATOR_STATE.md).

# Workstreams & Parallel Sprint Plan (24h Google AI Pro Budget)

To maximize 24-hour progress within a shared Google AI Pro quota (80% starting pool, 5-hour refresh windows) and keep the root disk healthy on `oracle-server` (heavy build/cache storage lives on the 147 GiB secondary volume `/mnt/data`):

- **Shared Storage on `/mnt/data`**:
  - `/home/ubuntu/.cargo/config.toml` points all worktrees to **`/mnt/data/cq/cargo-target`** (with compatibility symlink `/home/ubuntu/.cache/cq-cargo-target -> /mnt/data/cq/cargo-target`) and `jobs = 2`.
  - RF fixtures: `/mnt/data/cq/fixtures`; release/benchmark artifacts: `/mnt/data/cq/artifacts`; CQ worktree target directory: `/mnt/data/cq/worktrees`.
  - Toolchain/package caches live on `/mnt/data/rust/{rustup,cargo-registry}` and `/mnt/data/caches/npm` (symlinked from `~/.rustup`, `~/.cargo/registry`, and `~/.npm`).
- **Model Discipline**: All worker threads use **`Gemini Helium`** (`low` for non-tech markdown/TOML, `medium` for protocol/engine/web/DevOps, `high` only for `cq-dsp`, `cq-hw`, and `cq-decoders`). Never spawn `Gemini Neon` or `Claude Opus` for routine worker threads.
- **Wave Control**: Run Wave 1 (5 parallel threads with **strictly disjoint file ownership**) first. Wave 2 threads are created **idle (0 tokens)** until Wave 1 merges cleanly into `main`.

---

## Wave 1 — Active Parallel Threads

| ID | Type | Branch | Exclusive Ownership | Model / Effort |
| :--- | :--- | :--- | :--- | :--- |
| **W1-1** | Tech | `feat/dsp-lockfree-oracle` | `crates/cq-dsp/`, `benchmarks/` | `Gemini Helium` (`high`) |
| **W1-2** | Tech | `feat/hw-rtlsdr-sigmf` | `crates/cq-hw/` | `Gemini Helium` (`high`) |
| **W1-3** | Tech | `feat/protocol-ws-mcp` | `crates/cq-protocol/` | `Gemini Helium` (`medium`) |
| **W1-4** | Non-Tech | `feat/web-brand-docs` | `website/`, `assets/`, `docs/guides/` | `Gemini Helium` (`medium`) |
| **W1-5** | Non-Tech | `feat/bandplans-launch-kit` | `bandplans/`, `docs/launch/` | `Gemini Helium` (`low`) |

### Merge Order for Wave 1 → `main`
1. `feat/protocol-ws-mcp` (`cq-protocol`)
2. `feat/dsp-lockfree-oracle` (`cq-dsp`)
3. `feat/hw-rtlsdr-sigmf` (`cq-hw`)
4. `feat/web-brand-docs` (`website/`, `assets/`, `docs/guides/`)
5. `feat/bandplans-launch-kit` (`bandplans/`, `docs/launch/`)

Verify after merging Wave 1:
```bash
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

---

## Wave 2 — Queued Idle Threads (0 Tokens Until W1 Merges)

Before starting each Wave 2 thread, rebase or create its branch from updated `origin/main`, then paste its kickoff prompt below.

### W2-1 — `[Tech · W2 · En espera] Engine Multi-VFO, SGP4/Doppler y Watch (cq-engine)`
*Model*: `Gemini Helium` (`medium`) · *Ownership*: `crates/cq-engine/`
> Kickoff prompt:
> "Wave 1 is merged into `main`. Read `docs/ARCHITECTURE.md` and `crates/cq-engine/`. Create branch `feat/engine-multivfo-watch` from `origin/main`. Implement inside `crates/cq-engine/`: multi-VFO channelizer fan-out over shared `VfoSlice`, SGP4 pass prediction + TLE disk cache + continuous sub-Hz Doppler schedule, SigMF v1.0.0 pre-trigger Instant Replay ring buffer (15–60 s), `watch` autonomous state machine with `SatPass` preemption and 30 s UI warning hook, WAV/OGG-Opus recorder interface (no `ffmpeg`), and `TxPipeline` heartbeat wired to `cq_hw::TxSafetyInterlock`. Keep all changes strictly inside `crates/cq-engine/`. Verify with `PATH=\"$HOME/.cargo/bin:$PATH\" cargo test -p cq-engine` and `cargo clippy -p cq-engine --all-targets -- -D warnings`, commit with `git commit -s`, and push."

### W2-2 — `[Tech · W2 · En espera] MCP Nativo, Bridge WS y Sidecar CQ Studio (cq-sentinel)`
*Model*: `Gemini Helium` (`medium`) · *Ownership*: `crates/cq-sentinel/`
> Kickoff prompt:
> "Wave 1 (and W2-1 if ready) is merged into `main`. Read `docs/ARCHITECTURE.md` and `crates/cq-protocol/`. Create branch `feat/sentinel-mcp-serve` from `origin/main`. Implement inside `crates/cq-sentinel/`: wire real `cq-hw` diagnostics into `doctor --json` + `doctor --fix`, implement `spectrum`, `tune`, `scan`, `record`, `sat`, `watch`, `mcp` (native stdio JSON-RPC server implementing the 12 curated RX-only tools with async `JobId`, ~4 KB response cap, and `$XDG_RUNTIME_DIR/cq-sentinel/session.json` auto-attach), and `serve` (SDRStudio Bridge WS compatibility + Thin-Stream + `rigctl` TCP :4532). Run `PATH=\"$HOME/.cargo/bin:$PATH\" cargo test -p cq-sentinel` and `clippy`, commit with `git commit -s`, and push."

### W2-3 — `[Tech · W2 · En espera] Suite de Decodificadores Clean-Room 0 dB Gate (cq-decoders)`
*Model*: `Gemini Helium` (`high`) · *Ownership*: `crates/cq-decoders/`
> Kickoff prompt:
> "Wave 1 is merged into `main`. Read `docs/RF_VERIFICATION.md` and `/home/ubuntu/.t3/scratch/2026-12-11-podemos-hacer-un-fork-de-6dd836c5/SDRStudio/tests/rf_verification/rf_decoder_verify.cpp`. Create branch `feat/decoders-wave1` from `origin/main`. Implement clean-room Rust decoders in `crates/cq-decoders/` starting with highest-impact streaming protocols (ADS-B 1090ES CRC-24, APRS/AX.25 1200 AFSK, CW Skimmer, POCSAG, AIS, ACARS) followed by UTC-windowed FT8/FT4 (`-19.0 dB` + Watterson fading gate) and NOAA APT -> PNG. Add deterministic regression tests matching the golden oracle with **0.0 dB regression**. Run `PATH=\"$HOME/.cargo/bin:$PATH\" cargo test -p cq-decoders` and `clippy`, commit with `git commit -s`, and push."

### W2-4 — `[DevOps · W2 · En espera] Releases, Firmas SignPath/Apple y Runner HIL Blog V4`
*Model*: `Gemini Helium` (`medium`) · *Ownership*: `.github/workflows/`, `packaging/`, `docs/devops/`
> Kickoff prompt:
> "Wave 1 is merged into `main`. Read `docs/OSS_STRATEGY.md` and `packaging/linux/nfpm.yaml`. Create branch `feat/devops-release-hil` from `origin/main`. Implement: `.github/workflows/release.yml` (cross-platform matrix for `linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`, `win-x64`, `nfpm` `.deb`/`.rpm`, `SHA256SUMS`, `actions/attest-build-provenance`, SignPath/Apple signing stubs via env secrets, APT repo publishing script for `cqradio.dev`), `.github/workflows/hil-nightly.yml` (strictly `schedule`/`workflow_dispatch` on self-hosted runner — never `pull_request` — running Blog V4 soak tests), Homebrew formula/cask & Scoop/Winget manifests templates, and `docs/devops/HIL_RUNNER_SETUP.md` for Raspberry Pi / Bazzite. Validate YAML syntax, commit with `git commit -s`, and push."
