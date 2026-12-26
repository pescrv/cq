# CQ Studio (`apps/cq-studio`)

Thin **Tauri v2 + React 19 + TypeScript** desktop client for [`cq-sentinel serve`](../../docs/studio/SIDECAR_INTEGRATION.md).

- **License:** `AGPL-3.0-or-later`
- **Architecture:** Daemon + thin client. All SDR hardware ownership, `DeviceArbiter` leases, DSP, SigMF recording, `rigctl` (`:4532`), and WebSocket streaming (`:5259`) live in `cq-sentinel`.
- **Safety defaults:** Loopback-only (`127.0.0.1`), RX-only (no `--allow-loopback-tx` in capabilities), and **zero simulated/placeholder RF data** in the UI.

## Companion Specifications

- [`docs/studio/SIDECAR_INTEGRATION.md`](../../docs/studio/SIDECAR_INTEGRATION.md) — lifecycle, attach-or-spawn, and legacy removal checklist
- [`docs/studio/BRIDGE_PROTOCOL_VECTORS.md`](../../docs/studio/BRIDGE_PROTOCOL_VECTORS.md) — exact little-endian binary frame layouts (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`, Thin-Stream) and JSON-RPC examples
- [`docs/studio/tauri-sidecar-capabilities.example.json`](../../docs/studio/tauri-sidecar-capabilities.example.json) — least-privilege capability template

## Single-Hash Sidecar Guarantee

Never compile a second copy of `cq-sentinel` during the Tauri build step. Stage the exact release artifact built from the monorepo root so the standalone CLI binary and the bundled sidecar share the same SHA-256:

```bash
# 1. Build cq-sentinel once for your target triple (from repo root)
cargo build --release -p cq-sentinel --target <target-triple>

# 2. Stage that exact binary for Tauri externalBin
mkdir -p apps/cq-studio/src-tauri/binaries
cp target/<target-triple>/release/cq-sentinel \
   apps/cq-studio/src-tauri/binaries/cq-sentinel-<target-triple>

# 3. Verify SHA-256 matches SHA256SUMS before bundling
sha256sum apps/cq-studio/src-tauri/binaries/cq-sentinel-<target-triple>
```

On Windows, append `.exe` to both the source and staged filenames.

## Development

> Live web preview is deployed at [`https://cq-studio.pabloescriva.com/`](https://cq-studio.pabloescriva.com/) (`HTTP/2 200`, **W21-2** `23f499e`). **W30-2 (`85f7685`)** adds waterfall Freeze/Resume, Clear, and rolling FPS readout. **W29-2 (`423e8ef`)** adds `SMeter` peak-hold/decay profiles (`Fast`/`Medium`/`Slow` + `Reset`) and VFO tuning step presets (`1 kHz`–`1 MHz`). **W28-2 (`46a1570`)** adds secret-free `sessionDiagnostics.ts` snapshot & `DiagnosticsBar` copy-to-clipboard. **W27-2 (`20977e2`)** adds waterfall colormaps (`turbo`/`viridis`/`classic`/`grayscale`) & dynamic-range presets with safe `localStorage` persistence. **W26-2 (`c5422f5`)** adds bounded in-memory `SIMG` capture history & preview strip with max item/byte budgets. **W25-2 (`cbbc3b0`)** adds `DecoderPanel` search, decoder filter chips, clear action, count badge, and narrow-viewport responsive polish. **W24-2 (`4af128b`)** adds connection/latency health tiers, reconnect countdown, audio buffer/underrun status badge, and `SpectrumWaterfall` a11y (`aria-label`) + hover cursor readout. **W23-2 (`5407b12`)** adds ITU Region 1 (ES) quick-jump bookmarks (`localStorage`-persisted) and keyboard shortcuts (`ArrowLeft`/`ArrowRight` + `Shift` 10×, `M` mute, `Escape`). **W22-2 (`953c5cf`)** adds endpoint presets, `bridge.ping` RTT/throughput badges, `SIMG` PNG export, and `DecoderPanel` JSONL/CSV export.
>
> Verified against `origin/main` (`8011d33`): **`353` Rust workspace tests + `153` CQ Studio `npm test` tests (`node:test`, 48 suites) = `506` passing, `0` failed** (local CI on `oracle-server` — `B-06`: GitHub Actions CI disabled due to private-repo billing limit). Rust breakdown: `cq-decoders` 53 [31 unit + 22 `rf_verification`], `cq-dsp` 44 [42 unit + 2 `zero_alloc`], `cq-engine` 66 [47 unit + 4 `multi_sdr_engine` + 15 `sigmf_watch_tx_e2e`], `cq-hw` 46, `cq-protocol` 53, `cq-sentinel` 91 [52 unit + 5 `bridge_vectors` + 11 `cli_qa_matrix` + 2 `doctor_cli` + 21 `integration`]. **W30-1 (`8011d33`)** delivers real `SmtrFrame.clip_ratio`, real `SconFrame.snr_db`, `fft_window` respected, `ServeState::set_source()` lease handoff, and live Bazzite OTA WS E2E proof (`RTL-SDR Blog V4` → `rtl_tcp` → `cq-sentinel serve` → all 5 canonical binary frames). **W29-1 (`935caea`)** adds `cq-sentinel serve --device <URI> --freq <HZ> --rate <HZ>` for live real-RF streaming (`rtl_tcp://`, `pluto://`, `spyserver://`, `sigmf://`) directly to CQ Studio Web/Desktop. Native Tauri desktop bundling (`tauri:build`) remains pending; Bazzite RTL-SDR Blog V4 live OTA verification for FM/Auto-ID/ADS-B is documented in [`docs/qa/BAZZITE_HIL_QA_REPORT.md`](../../docs/qa/BAZZITE_HIL_QA_REPORT.md).

1. Start `cq-sentinel serve` in another terminal (loopback, RX-only):
   ```bash
   cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1 --rigctl-port 4532 --json
   ```
2. Install frontend dependencies and launch the Vite dev server (browser-only preview against `:5259`):
   ```bash
   cd apps/cq-studio
   npm install
   npm run dev
   ```
3. Run the full Tauri v2 desktop shell (after staging `src-tauri/binaries/cq-sentinel-<target-triple>`):
   ```bash
   cd apps/cq-studio
   npm run tauri:dev
   ```

## Tests, Production Build & Typecheck

```bash
cd apps/cq-studio
npm install
npm test           # 153 tests across 48 suites (node:test, zero new npm deps)
npx tsc --noEmit   # or: npm run typecheck
npm run build      # runs: tsc --noEmit && vite build
npm run preview    # optional: preview built Vite bundle
npm run tauri:build
```

`npm test` runs [`scripts/run-tests.mjs`](scripts/run-tests.mjs), which bundles [`tests/bridge-protocol.test.mjs`](tests/bridge-protocol.test.mjs) (`18` Bridge WS binary frame, vector parity, and client edge-case tests across `3` suites) and [`tests/signal-helpers.test.mjs`](tests/signal-helpers.test.mjs) (`16` pure helper tests across `4` suites covering [`src/lib/signal.ts`](src/lib/signal.ts), [`src/lib/simgBuffer.ts`](src/lib/simgBuffer.ts), and [`src/lib/audio.ts`](src/lib/audio.ts)) with Vite's existing `esbuild` dependency and executes them via Node's built-in `node:test` runner (`7` suites total, zero new npm dependencies).

## Notes

- Default attach-or-spawn reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback: system temp dir `cq-sentinel/session.json`).
- Closing the CQ Studio window detaches the WebSocket without killing `cq-sentinel serve`, so background SigMF recordings, scheduled satellite passes, and `cq-sentinel mcp` sessions keep running.
