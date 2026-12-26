# CQ Studio (`apps/cq-studio`)

Thin **Tauri v2 + React 19 + TypeScript** desktop client for [`cq-sentinel serve`](../../docs/studio/SIDECAR_INTEGRATION.md).

- **License:** `AGPL-3.0-or-later`
- **Architecture:** Daemon + thin client. SDR hardware access, `DeviceArbiter` leases, DSP, `rigctl` (`:4532`), and WebSocket streaming (`:5259`) live in `cq-sentinel`.
- **Safety defaults:** Loopback-only (`127.0.0.1`), RX-only (no `--allow-loopback-tx` in capabilities). The UI draws only what the daemon sends; if the daemon runs without `--device`, that is **simulator data**.

## Current status (`89fced2`)

| Feature | State | Evidence ([audit](../../docs/qa/WAVE_1_31_AUDIT.md)) |
| :--- | :--- | :--- |
| Waterfall, meters | **Partial** | RF with `--device`; falls behind real time on `rtl_tcp` (A7) |
| Audio | **Not yet** | `serve` sends zeros (A1) |
| Decoder panel | **Not yet** | `serve` runs no decoder (A2) |
| Image panel | **Not yet** | `SIMG` is a fixed grey tile (A14) |
| Recording, replay, source selection | **Not yet** | Flags only (A3) |
| Desktop bundle | **Not yet** | Native Tauri bundling pending. The sidecar is spawned without `--device`, so it uses the simulator |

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

Web preview: [`https://cq-studio.pabloescriva.com/`](https://cq-studio.pabloescriva.com/).

1. Start `cq-sentinel serve` in another terminal (loopback, RX-only). `--device` is required — `serve` never silently falls back to simulated IQ. For an RTL-SDR, run `rtl_tcp` and pass it (or pass `--device sim` explicitly for synthetic test data, which Studio labels **`SIMULATED`**):
   ```bash
   cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1 --rigctl-port 4532 --device rtl_tcp://127.0.0.1:1234 --freq 100000000 --json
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
npm test           # node:test, zero new npm deps
npx tsc --noEmit   # or: npm run typecheck
npm run build      # runs: tsc --noEmit && vite build
npm run preview    # optional: preview built Vite bundle
npm run tauri:build
```

`npm test` runs [`scripts/run-tests.mjs`](scripts/run-tests.mjs), which bundles the tests in [`tests/`](tests/) with Vite's `esbuild` and runs them with Node's `node:test`.

## Notes

- Default attach-or-spawn reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback: system temp dir `cq-sentinel/session.json`).
- Closing the CQ Studio window detaches the WebSocket without killing `cq-sentinel serve`. Background recording and scheduled passes are not implemented in `serve` yet.
