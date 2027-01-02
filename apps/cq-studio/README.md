# CQ Studio (`apps/cq-studio`)

Thin **Tauri v2 + React 19 + TypeScript** desktop client for [`cq-sentinel serve`](../../docs/studio/SIDECAR_INTEGRATION.md).

- **License:** `AGPL-3.0-or-later`
- **Architecture:** Daemon + thin client. SDR hardware access, `DeviceArbiter` leases, DSP, `rigctl` (`:4532`), and WebSocket streaming (`:5259`) live in `cq-sentinel`.
- **Safety defaults:** Loopback-only (`127.0.0.1`), RX-only (the app never passes `--allow-loopback-tx`, and the webview has no shell access). The UI draws only what the daemon sends. Without `--device`, `serve` auto-detects a plugged-in RTL-SDR (`CQ_AUTODETECT=0` disables this) and exits with an error if none is found; pass `--device sim` explicitly for simulated IQ.

## Current status (2027-01-02)

| Feature | State | Notes |
| :--- | :--- | :--- |
| Waterfall, meters, audio | **Works** | Live `SFFT`, `SMTR`, and 48 kHz `SAUD` from `cq-sentinel serve` (4.5 h soak on RTL-SDR Blog V4 via `rtl_tcp`, 0 dropped blocks) |
| Activity tabs & decoders | **ADS-B works on air** | Other decoders verified on generated/recorded signals (see root [`README.md`](../../README.md#current-status)) |
| Image panel (`SIMG`) | **Works on replay** | Meteor-M LRPT strips streamed live from `serve`; tested by replaying a real pass through a fake `rtl_tcp` |
| Recording, replay, source select | **Works on generated signals** | Real WAV/SigMF files finalized on SIGTERM / Ctrl-C |
| UI levels & mobile Settings | **Works** | `Simple`, `Full` (Pro), and `Field` (mobile/tablet touch) with explicit `⚙` Settings trigger, Theme/Light mode, QTH, Language, and Diagnostics |
| Desktop app | **Linux arm64 tried (simulator)** | Unsigned installers from the `CQ Studio` workflow. No dongle, Windows or macOS run yet |

## Activities

The radio does one thing at a time: the selected tab is derived from the decoders enabled in `serve`. Maps use OpenStreetMap tiles ([usage policy](https://operations.osmfoundation.org/policies/tiles/)). The QTH is [configured on `serve`](../../README.md#station-location-qth), which reports it as `station` in `engine.getState` (`null` when not configured); Studio shows it read only and keeps no copy, and the map tiles around it are requested from OpenStreetMap. `satellite.passes` computes for that station; coordinates sent by older clients are accepted and ignored. With a `serve` too old to report `station`, Studio shows no QTH and asks for an update. `serve` fetches the orbital elements of Meteor-M N2-3 and N2-4 from CelesTrak with `curl` and caches them under its data directory (`tle/`).

## Companion Specifications

- [`docs/studio/SIDECAR_INTEGRATION.md`](../../docs/studio/SIDECAR_INTEGRATION.md) — lifecycle, attach-or-spawn, and legacy removal checklist
- [`docs/studio/BRIDGE_PROTOCOL_VECTORS.md`](../../docs/studio/BRIDGE_PROTOCOL_VECTORS.md) — exact little-endian binary frame layouts (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`, Thin-Stream) and JSON-RPC examples

## Desktop app

The app bundles `cq-sentinel` (as `cq-studio-sentinel`) and needs no configuration, except for the station location:

- To set the QTH, write `sentinel.toml` in the app's config directory (paths and keys in [Station location](../../README.md#station-location-qth)). On macOS:
  ```bash
  mkdir -p ~/Library/Application\ Support/dev.cqradio.studio
  printf 'latitude = 40.0\nlongitude = -3.0\n' > ~/Library/Application\ Support/dev.cqradio.studio/sentinel.toml
  ```
- It attaches to a running `cq-sentinel serve` (found through `session.json`), or starts its own without `--device`, so that a plugged-in RTL-SDR is used.
- You can also switch between **Local engine** and **Remote Sentinel** (e.g. a Raspberry Pi running `cq-sentinel serve` over LAN or Tailscale, with URL and optional `CQ_SERVE_TOKEN`) from first launch, the offline screen, the no-radio dialog, or Settings. Your choice is remembered across restarts: when **Remote Sentinel** is selected, CQ Studio connects to the remote server without starting the local sidecar; switching from local to remote stops any sidecar started by the app.
- Without a dongle it says so and offers to try again, to connect to an `rtl_tcp` server, or to connect to a remote `cq-sentinel`. It never falls back to the simulator.
- Closing the app stops the engine it started. One it attached to keeps running.
- `CQ_STUDIO_DEVICE=<uri>` opens that device instead. `CQ_STUDIO_DEVICE=sim` runs the simulator, marked **`SIMULATED`**, to test the app without a radio.
- **Settings → About CQ Studio** shows the installed version and *Check for updates*. Only then does the host list the public GitHub releases (generic `User-Agent`, no other data) and, if a newer SemVer has a `cq-studio-<version>-<target>.<ext>` installer for this computer, link to its notes and download in the system browser. A stable version is not offered prereleases. Nothing is downloaded or installed by the app. Logic and URL checks: [`src-tauri/src/update.rs`](src-tauri/src/update.rs).
- **CSP note (`src-tauri/tauri.conf.json`):** `connect-src` allows `'self' ipc: http://ipc.localhost ws: wss:` (broadened minimally from `ws://127.0.0.1:*` to `ws: wss:` so the desktop webview can open WebSocket connections to remote `cq-sentinel` servers over Tailscale/LAN or TLS proxies). `default-src 'self'`, `img-src`, `style-src`, and `core:default` capabilities remain unchanged; `http:`/`https:` remain disallowed in `connect-src`, and remote `cq-sentinel serve` still enforces `CQ_SERVE_TOKEN` outside loopback.

The installers are **not signed**. macOS: after copying the app, run `xattr -dr com.apple.quarantine "/Applications/CQ Studio.app"`. Windows: SmartScreen asks (*More info → Run anyway*), and an RTL-SDR needs the WinUSB driver ([Zadig](https://zadig.akeo.ie/)). Linux: the `.deb` installs the udev rules and blacklists the DVB driver (replug the dongle); with the AppImage, install [`packaging/linux`](../../packaging/linux)'s rules yourself.

Build it (Linux needs `libwebkit2gtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev patchelf`):

```bash
cd apps/cq-studio
npm ci
node scripts/stage-sidecar.mjs   # builds cq-sentinel for this machine into src-tauri/binaries/
npm run tauri:build
```

## Development

Web preview: [`https://cq-studio.pabloescriva.com/`](https://cq-studio.pabloescriva.com/).

1. Start `cq-sentinel serve` in another terminal (loopback, RX-only). Without `--device`, `serve` auto-detects a plugged-in RTL-SDR (`CQ_AUTODETECT=0` disables this) and stops with an error if none is found — it never silently falls back to simulated IQ. For `rtl_tcp`, pass `--device rtl_tcp://...` (or pass `--device sim` explicitly for synthetic test data, which Studio labels **`SIMULATED`**):
   ```bash
   cq-sentinel serve --host 127.0.0.1 --port 5259 --rigctl-host 127.0.0.1 --rigctl-port 4532 --device rtl_tcp://127.0.0.1:1234 --freq 100000000 --json
   ```
   The hosted web preview connecting to this local `serve` also needs `--allow-origin https://cq-studio.pabloescriva.com`. If `serve` was started with `CQ_SERVE_TOKEN`, type the token in Studio's *Token* field. See [Access control](../../docs/guides/remote-pi-thin-stream.md#access-control).
2. Install frontend dependencies and launch the Vite dev server (browser-only preview against `:5259`):
   ```bash
   cd apps/cq-studio
   npm install
   npm run dev
   ```
3. Run the desktop shell (after `node scripts/stage-sidecar.mjs`):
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

`scripts/rpc-integration.mjs` checks the bridge client's source, VFO, recording, sweep, history and LoRa calls against a real server, which it starts with `--device sim` on a free port and stops afterwards:

```bash
CQ_SENTINEL_BIN=/path/to/cq-sentinel node scripts/rpc-integration.mjs
```

## Custom CSS Themes

CQ Studio exposes `:root` CSS custom properties in [`src/styles.css`](src/styles.css) for surfaces, borders, text, accents, the VFO readout, the signal meter (`--smeter-*`), buttons, and badges. You can switch themes using **Theme** in the **Settings** dialog or via the `?theme=<url>` query parameter.

- **Built-in Yaesu theme:** Select **Yaesu FT-710 / DX** in Settings, or open Studio with `?theme=./themes/yaesu.css`. The stylesheet lives at [`public/themes/yaesu.css`](public/themes/yaesu.css) and doubles as a standalone, copy-pasteable snippet with no external assets.
- **Remote CSS snippet (e.g., raw GitHub Gist):** Host a CSS file overriding `:root` variables (and optional class rules), select **Custom CSS URL…** in Settings, paste the raw `https://` URL (for example `https://gist.githubusercontent.com/<user>/<id>/raw/yaesu.css`), and click **Apply** — or open Studio with `?theme=https://gist.githubusercontent.com/<user>/<id>/raw/yaesu.css`.
- **Allowed URLs:** `https://` URLs, `http://localhost` / `http://127.0.0.1` for local testing, and same-origin relative `.css` paths (`/themes/...` or `./themes/...`). Unsafe schemes (`javascript:`, `data:`, `blob:`, `file:`, remote `http://`, protocol-relative `//`) are rejected.
- **Persistence & reset:** User-applied themes persist in `localStorage` (key `cq-studio.themeUrl.v1`). A valid `?theme=<url>` query parameter overrides the stored theme for that load without overwriting it. Broken stylesheet URLs are removed cleanly and report an inline error while preserving the default UI. Click **Reset** (or select **Default**) to return to the built-in theme.

## Notes

- Default attach-or-spawn reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (fallback: system temp dir `cq-sentinel/session.json`).
- Closing the CQ Studio window detaches the WebSocket without killing `cq-sentinel serve`. Background recording and scheduled passes are not implemented in `serve` yet.
