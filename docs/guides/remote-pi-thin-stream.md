# Remote Raspberry Pi & Thin-Stream Topologies

This guide documents the two supported **CQ V2** deployment topologies and the exact `cq-sentinel` commands used to run them.

> **Current state (`89fced2`):** remote viewing gives a waterfall and meters only. `serve` sends **silent audio**, runs **no decoders**, and sends a placeholder image tile. With `rtl_tcp` the waterfall falls behind real time, and several clients steal samples from each other. **Without `--device`, `serve` uses the simulator.** See the [audit](../qa/WAVE_1_31_AUDIT.md).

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

- **Auto-spawn (desktop bundle pending):** CQ Studio spawns its `cq-sentinel` sidecar on `127.0.0.1:5259` when no session is active. It passes no `--device`, so that sidecar uses the simulator. For real RF, start `serve --device ...` yourself first.
- **`session.json` discovery:** The daemon writes `$XDG_RUNTIME_DIR/cq-sentinel/session.json` with the active WebSocket endpoint, `rigctl` port, and `thin_stream` flag. CQ Studio reads this file to attach to the running daemon. `cq-sentinel mcp` reads it too, but its RF tools still use the simulator.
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

Bind to the host's Tailscale IP (preferred) or LAN IP rather than exposing it publicly:

```bash
rtl_tcp -a 127.0.0.1 -p 1234 &
cq-sentinel serve \
  --device rtl_tcp://127.0.0.1:1234 \
  --freq 100000000 \
  --host <tailscale-ip> \
  --port 5259 \
  --rigctl-host <tailscale-ip> \
  --rigctl-port 4532 \
  --thin-stream
```

Useful flags:

| Flag | Default | Description |
| :--- | :--- | :--- |
| `--device <URI>` | simulator | `rtl_tcp://host:port`, `pluto://`, `spyserver://`, `sigmf://path` |
| `--freq` / `--sample-rate` | — | Initial tuning |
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

`cq-sentinel mcp` runs in RX-only safety mode over stdio JSON-RPC 2.0 and reads `session.json` to find a running daemon. Its RF tools use the simulator regardless:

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
- **No audio codec:** there is no Opus encoding or decoding yet.
- **No native USB:** `hw-rtlsdr-c` is not reachable; use `rtl_tcp`.
- **TX safety:** `cq-sentinel serve` enforces RX-only safety mode and rejects RF TX requests.

---

## Related Docs

- [`quickstart-blog-v4.md`](quickstart-blog-v4.md) — Linux/RPi udev rules, DVB blacklist, and `cq-sentinel doctor --json`.
- [`mcp-safety.md`](mcp-safety.md) — RX-only MCP safety boundaries and loopback TX rules.
- [`hardware-matrix.md`](hardware-matrix.md) — Supported SDR backends and current verification status.
