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

> This directory contains the Tauri v2 + React 19 UI scaffold and live components (`SpectrumWaterfall`, `SMeter`, `DecoderPanel`, `ProgressiveImagePanel`, `VfoControls`, and `useAudioPlayer`), with `package-lock.json` committed after clean `npx tsc --noEmit` and Vite build verification (`npm run build`), plus `34/34` tests (`npm test`: `7` suites — `18` Bridge WS protocol + `16` pure signal/waterfall/SIMG/audio helper tests, zero new npm deps) against verified `origin/main` (`cb8375a`: `279` Rust workspace tests passing, `0` failed). Wave 19 hardened `cq-decoders` Wave 2 decoders (**W19-1**, `bf42c29` → `cb8375a`: `dmr`, `lora`, `meteor_lrpt`, `vor` non-finite, zero/sub-Nyquist sample-rate loop/blowup, and integer-overflow hardening; `45` → `48` tests, all `22` `rf_verification` golden oracle tests preserved) and `cq-sentinel` (**W19-2**, `d57056c` → `ca918b6`: `serve.rs`, `doctor.rs`, `input.rs` RPC bounds, 256 KiB WS text limit, Thin-Stream empty-raw fix, client drop guards, IPv6 bracketing/zone IDs, dry-run `doctor --fix` messaging, WAV OOM caps, and strict URI/port validation; `59` → `66` tests). Wave 18 (**W18-2**, `69b3086` → `c251784`) added non-finite/zero-rate `SFFT`/`SAUD` guards, stale WS callback & double-disconnect protection, `send()` failure cleanup, truncated `tileToRgba` rejection, and `DecoderPanel`/`SMeter`/`SpectrumWaterfall`/audio parameter sanitization (`31` → `34` tests). It is not yet wired into the root Cargo workspace and does not commit `node_modules/` or `dist/`. Native Tauri desktop bundling (`tauri:build`) and hardware-in-the-loop testing remain pending (`B-03`).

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
npm test           # 34 tests (7 suites): 18 Bridge WS + 16 signal/waterfall/SIMG/audio helpers (node:test, zero new npm deps)
npx tsc --noEmit   # or: npm run typecheck
npm run build      # runs: tsc --noEmit && vite build
npm run preview    # optional: preview built Vite bundle
npm run tauri:build
```

`npm test` runs [`scripts/run-tests.mjs`](scripts/run-tests.mjs), which bundles [`tests/bridge-protocol.test.mjs`](tests/bridge-protocol.test.mjs) (`18` Bridge WS binary frame, vector parity, and client edge-case tests across `3` suites) and [`tests/signal-helpers.test.mjs`](tests/signal-helpers.test.mjs) (`16` pure helper tests across `4` suites covering [`src/lib/signal.ts`](src/lib/signal.ts), [`src/lib/simgBuffer.ts`](src/lib/simgBuffer.ts), and [`src/lib/audio.ts`](src/lib/audio.ts)) with Vite's existing `esbuild` dependency and executes them via Node's built-in `node:test` runner (`7` suites total, zero new npm dependencies).

## Notes

- Default attach-or-spawn reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback: system temp dir `cq-sentinel/session.json`).
- Closing the CQ Studio window detaches the WebSocket without killing `cq-sentinel serve`, so background SigMF recordings, scheduled satellite passes, and `cq-sentinel mcp` sessions keep running.
