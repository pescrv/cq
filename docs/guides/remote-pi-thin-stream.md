# Remote Raspberry Pi & Thin-Stream Topologies

This guide documents the two supported **CQ V2** deployment topologies and the exact `cq-sentinel` commands used to run them.

> **Updated for `v0.1.0-alpha.1` (replacing the old `89fced2` note):** `serve` now streams live audio, runs decoders (ADS-B, ACARS, DMR, NFM, etc. — see the root [verification table](../../README.md#verification-status)), and supports native `rtlsdr://` USB in addition to `rtl_tcp://`. **Without `--device`**, `serve` auto-detects a plugged-in RTL-SDR (`CQ_AUTODETECT=0` disables this); if none is found, `serve` **exits with an error** and never silently falls back to the simulator. Pass `--device sim` explicitly for synthetic IQ. Some older caveats below are preserved as historical context pending a full rewrite; see [Hardware Matrix](hardware-matrix.md) and [RF Verification](../RF_VERIFICATION.md) for current status.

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

- **Auto-spawn (desktop bundle pending):** When a desktop bundle ships, CQ Studio will spawn its `cq-sentinel` sidecar on `127.0.0.1:5259` when no session is active. Without `--device`, `serve` auto-detects a plugged-in RTL-SDR (`CQ_AUTODETECT=0` disables this) and exits with an error if none is found. For synthetic test data, pass `--device sim` explicitly.
- **`session.json` discovery:** The daemon writes `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with the active WebSocket endpoint, `rigctl` port, and `thin_stream` flag. CQ Studio reads this file to attach to the running daemon. `cq-sentinel mcp` reads it too and runs its RF tools through that daemon ([details](mcp-safety.md)).
- **Survives window close:** Closing the CQ Studio window leaves the `cq-sentinel` daemon alive. Recording, watch rules and satellite passes are not implemented in `serve` yet. Reopening CQ Studio reattaches via `session.json`.

---

## Topology 2: Split Headless Station (Raspberry Pi / Bazzite)

Place a low-power host (**Raspberry Pi 4/5** or **Bazzite** mini-PC) right next to the antenna and run `cq-sentinel serve --thin-stream --device ...`. Connect from **CQ Studio** (Desktop or Web) over LAN or **Tailscale**.

```text
[SDR USB] ──▶ [Pi 4/5 or Bazzite: cq-sentinel serve --thin-stream]
                      │
                      │  Thin-Stream (~80–300 KB/s vs ~38 Mbps raw IQ)
                      │  over LAN or Tailscale
                      ▼
        [CQ Studio Desktop / Web]  +  [Optional: rigctl :4532]
```

### Bandwidth Savings

Raw 8-bit IQ at `2.4 MSPS` consumes roughly **38 Mbps** (~4.8 MB/s) continuously. With `--thin-stream`, `cq-sentinel` wraps binary frames in `ThinStreamPacket` envelopes and enforces a per-second byte budget, with a design target of **80–300 KB/s**. Real link usage has not been measured.

### Desktop and Web

Both receive the same frames from the daemon: `SFFT` (spectrum), `SMTR` (meter), `SCON` (constellation), `SAUD` (audio of the selected VFO) and, while a Meteor picture is received, `SIMG` (its strips).

---

## Exact CLI Commands

### Start the daemon with Thin-Stream (headless host)

Bind to the host's Tailscale IP (preferred) or LAN IP rather than exposing it publicly. Outside loopback `serve` does not start without a token (see [Access control](#access-control)):

```bash
rtl_tcp -a 127.0.0.1 -p 1234 &
export CQ_SERVE_TOKEN="$(openssl rand -hex 32)"   # keep a copy for Studio
cq-sentinel serve \
  --device rtl_tcp://127.0.0.1:1234 \
  --freq 100000000 \
  --host <tailscale-ip> \
  --port 5259 \
  --no-rigctl \
  --thin-stream
```

Useful flags:

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--device <URI>` | auto-detect RTL-SDR (error if none) | `rtlsdr://[index]`, `rtl_tcp://host:port`, `sigmf://path`, `sim` (synthetic). Scaffolding only: `pluto://`, `spyserver://`. |
| `--freq` / `--sample-rate` | — | Initial tuning |
| `--host` | `127.0.0.1` | WebSocket Bridge bind address |
| `--port` | `5259` | WebSocket Bridge port |
| `--rigctl-host` | `127.0.0.1` | Hamlib `rigctl` TCP bind address |
| `--rigctl-port` | `4532` | Hamlib `rigctl` TCP port |
| `--no-rigctl` | off | Disable the `rigctl` TCP server |
| `--allow-origin <origin>` | loopback pages and the desktop app | Also accept browser pages from this origin (repeatable) |
| `--allow-host <name>` | loopback names | Without a token, also accept this `Host` name (repeatable) |
| `--allow-unauthenticated-rigctl` | off | Permit a non-loopback `--rigctl-host` |
| `--thin-stream` | off | Wrap binary frames in `ThinStreamPacket` envelopes |
| `--session <path>` | `$XDG_RUNTIME_DIR/cq-sentinel/session.json` | Override `session.json` discovery path |
| `--json` | off | Emit a JSON ready record on stdout after binding sockets |

### Attach `rigctl` clients (`:4532`)

Third-party tools (Gpredict, WSJT-X, Hamlib clients) can connect directly to the daemon's `rigctl` TCP listener:

```bash
rigctl -m 2 -r 127.0.0.1:4532 f
```

`rigctl` has no authentication, so it stays on loopback. To reach it from another machine, start `serve` with `--rigctl-host <tailscale-ip> --allow-unauthenticated-rigctl` (everyone on that network can then tune the receiver) and replace `127.0.0.1` with `<tailscale-ip>`.

### Run the MCP server (stdio auto-attach)

`cq-sentinel mcp` runs in RX-only safety mode over stdio JSON-RPC 2.0 and is a client of the running daemon (set `CQ_SERVE_TOKEN` if it has a token; on another machine add `--server ws://<pi>:5259`). Without a daemon or `--device`, its RF tools return an error. See [`mcp-safety.md`](mcp-safety.md). For a client that speaks MCP over HTTP instead, see [MCP over HTTP](mcp-safety.md#mcp-over-http).

```bash
cq-sentinel mcp
```

To point at a non-default discovery file:

```bash
cq-sentinel mcp --session /path/to/session.json
```

---

## Access control

| Who connects | What it needs |
| :--- | :--- |
| Native client (no `Origin`) on the same machine | Nothing |
| Studio desktop app, or a page served from `localhost` / `127.0.0.1` | Nothing |
| A page from any other origin, e.g. the hosted Studio | `--allow-origin https://studio.example` |
| Anything, when `serve` listens outside loopback | The token |

- **Token:** read from the `CQ_SERVE_TOKEN` environment variable only (at least 16 characters of `A-Z a-z 0-9 - . _ ~`). There is no command-line option and it is never logged. If it is set, loopback clients need it too. For a service, put it in a file readable only by its user and load it with `EnvironmentFile=`.
- **In Studio:** type it in the *Token* field next to the server address. It is kept for the browser tab only, never in the address.
- **Other clients:** send `Authorization: Bearer <token>`, or offer the WebSocket subprotocols `cq` and `cq.token.<token>`.
- **Refusals:** `403` for a foreign `Origin` or `Host`, `401` for a missing or wrong token, each with one line in the `serve` log.
- `ws://` is not encrypted: use it over Tailscale (which is) or behind a TLS proxy.

### Behind a reverse proxy

With `serve` on loopback behind a proxy (for example Caddy → `tailscale serve` → `127.0.0.1`), requests arrive naming the proxied host, which is refused unless listed:

```bash
cq-sentinel serve --host 127.0.0.1 --allow-host shack.example.ts.net --device rtl_tcp://127.0.0.1:1234
```

Without a token the proxy is the only gate: it must authenticate users and check `Origin`. If it forwards `Origin`, add `--allow-origin` as well. This `Host` check is what stops a DNS name rebound to `127.0.0.1` from passing as local.

---

## Security Note

**Never expose `:5259` (WebSocket Bridge) or `:4532` (`rigctl` TCP) unauthenticated to the public internet.** Keep both listeners bound to loopback (`127.0.0.1`) for All-in-One Desktop, or to a **Tailscale** / private LAN interface for a Split Headless Station.

---

## Current Caveats

- **Meteor-M2 LRPT is Experimental:** Live LRPT decoding still requires validation across **≥ 5 real satellite passes** against SatDump under `B-03` before being marked stable.
- **No audio codec:** there is no Opus encoding or decoding yet.
- **Native USB:** `rtlsdr://` is in the default build and has been tested on an RTL-SDR Blog V4 (including physical USB unplug/replug recovery on Linux); `rtl_tcp://` is also tested (4.5 h soak and Pi 3B → NAS overnight run).
- **TX safety:** `cq-sentinel serve` enforces RX-only safety mode and rejects RF TX requests.

---

## Related Docs

- [`quickstart-blog-v4.md`](quickstart-blog-v4.md) — Linux/RPi udev rules, DVB blacklist, and `cq-sentinel doctor --json`.
- [`mcp-safety.md`](mcp-safety.md) — RX-only MCP safety boundaries and loopback TX rules.
- [`hardware-matrix.md`](hardware-matrix.md) — Supported SDR backends and current verification status.
