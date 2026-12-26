# Remote Raspberry Pi & Thin-Stream Topologies

This guide documents the two supported **CQ V2** deployment topologies and the exact `cq-sentinel` commands used to run them.

> **Release status (Wave 12 — `origin/main` `b901b4f`, `220` workspace tests):** All DSP, WebSocket Bridge framing (`SFFT`, `SAUD`, `SMTR`, `SCON`, `SIMG`), `ThinStreamPacket` envelopes, `rigctl` (`:4532`), and `session.json` auto-attach discovery are implemented in `cq-sentinel`. Physical RTL-SDR Blog V4 HIL soak remains pending under `B-03`.

---

## Topology 1: All-in-One Desktop

Run **CQ Studio** (Tauri v2) on a single workstation with the SDR connected directly over USB.

```text
[SDR USB] ──▶ [cq-sentinel sidecar] ──127.0.0.1:5259 (WS)──▶ [CQ Studio Desktop]
                      │
                      ├── 127.0.0.1:4532 (rigctl TCP)
                      └── $XDG_RUNTIME_DIR/cq-sentinel/session.json
```

How it works:

- **Auto-spawn:** CQ Studio launches its bundled `cq-sentinel` sidecar on `127.0.0.1:5259` automatically when no existing session is active.
- **`session.json` discovery:** The daemon writes `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with the active WebSocket endpoint, `rigctl` port, and `thin_stream` flag. Both CQ Studio and `cq-sentinel mcp` read this file to attach to the running daemon instead of opening a second hardware handle.
- **Survives window close:** Closing the CQ Studio window leaves the `cq-sentinel` daemon alive so active recordings, watch rules, or satellite passes continue uninterrupted. Reopening CQ Studio reattaches via `session.json`.

---

## Topology 2: Split Headless Station (Raspberry Pi / Bazzite)

Place a low-power host (**Raspberry Pi 4/5** or **Bazzite** mini-PC) right next to the antenna and run `cq-sentinel serve --thin-stream`. Connect from **CQ Studio** (Desktop or Web) over LAN or **Tailscale**.

```text
[SDR USB] ──▶ [Pi 4/5 or Bazzite: cq-sentinel serve --thin-stream]
                      │
                      │  Thin-Stream (~80–300 KB/s vs ~38 Mbps raw IQ)
                      │  over LAN or Tailscale
                      ▼
        [CQ Studio Desktop / Web]  +  [Optional: rigctl :4532]
```

### Bandwidth Savings

Raw 8-bit IQ at `2.4 MSPS` consumes roughly **38 Mbps** (~4.8 MB/s) continuously. With `--thin-stream`, `cq-sentinel` wraps binary frames in `ThinStreamPacket` envelopes and enforces a per-second byte budget, cutting sustained link usage to roughly **80–300 KB/s** — comfortable over Wi-Fi, Tailscale, or cellular backhaul.

### Why Desktop and Web Render Identically

All DSP, demodulation, waterfall FFTs, and image decoding run on the `cq-sentinel` daemon next to the antenna — not inside the browser or Tauri webview. Because the daemon emits the exact same binary frames to every connected client, **CQ Studio Desktop and Web are 100% identical** for:

- **`SIMG`** — Progressive **Meteor-M2 LRPT** and **NOAA APT** image strips
- **`SFFT`** — Spectrum and waterfall bins
- **`SAUD`** — Demodulated audio frames
- **`SMTR`** — Signal meter / RSSI / SNR telemetry
- **`SCON`** — Constellation / phase plot samples

---

## Exact CLI Commands

### Start the daemon with Thin-Stream (headless host)

Bind to the host's Tailscale IP (preferred) or LAN IP rather than exposing it publicly:

```bash
cq-sentinel serve \
  --host <tailscale-ip> \
  --port 5259 \
  --rigctl-host <tailscale-ip> \
  --rigctl-port 4532 \
  --thin-stream
```

Useful flags:

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--host` | `127.0.0.1` | WebSocket Bridge bind address |
| `--port` | `5259` | WebSocket Bridge port |
| `--rigctl-host` | `127.0.0.1` | Hamlib `rigctl` TCP bind address |
| `--rigctl-port` | `4532` | Hamlib `rigctl` TCP port |
| `--no-rigctl` | off | Disable the `rigctl` TCP server |
| `--thin-stream` | off | Wrap binary frames in `ThinStreamPacket` envelopes |
| `--session <path>` | `$XDG_RUNTIME_DIR/cq-sentinel/session.json` | Override `session.json` discovery path |
| `--json` | off | Emit a JSON ready record on stdout after binding sockets |

### Attach `rigctl` clients (`:4532`)

Third-party tools (Gpredict, WSJT-X, Hamlib clients) can connect directly to the daemon's `rigctl` TCP listener:

```bash
rigctl -m 2 -r 127.0.0.1:4532 f
```

Replace `127.0.0.1` with `<tailscale-ip>` when connecting from another machine.

### Run the MCP server (stdio auto-attach)

`cq-sentinel mcp` runs in RX-only safety mode over stdio JSON-RPC 2.0 and automatically attaches to a running daemon via `session.json`:

```bash
cq-sentinel mcp
```

To point at a non-default discovery file:

```bash
cq-sentinel mcp --session /path/to/session.json
```

---

## Security Note

**Never expose `:5259` (WebSocket Bridge) or `:4532` (`rigctl` TCP) unauthenticated to the public internet.** Keep both listeners bound to loopback (`127.0.0.1`) for All-in-One Desktop, or to a **Tailscale** / private LAN interface for a Split Headless Station.

---

## Current Caveats

- **Meteor-M2 LRPT is Experimental:** Live LRPT decoding still requires validation across **≥ 5 real satellite passes** against SatDump under `B-03` before being marked stable.
- **Browser Opus decoding:** Future WAN Thin-Stream audio will use browser-side Opus decoding; verify client codec support if targeting low-bitrate remote audio over the web.
- **Physical Blog V4 HIL soak pending (`B-03`):** Hardware-in-the-loop verification with a physical RTL-SDR Blog V4 (`hw-rtlsdr-c`) is still pending.
- **TX safety:** `cq-sentinel serve` enforces RX-only safety mode and rejects RF TX requests.

---

## Related Docs

- [`quickstart-blog-v4.md`](quickstart-blog-v4.md) — Linux/RPi udev rules, DVB blacklist, and `cq-sentinel doctor --json`.
- [`mcp-safety.md`](mcp-safety.md) — RX-only MCP safety boundaries and loopback TX rules.
- [`hardware-matrix.md`](hardware-matrix.md) — Supported SDR backends and current verification status.
