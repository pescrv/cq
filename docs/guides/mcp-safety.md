# MCP Safety & Threat Model

`cq-sentinel mcp` is a **Model Context Protocol** server over stdio JSON-RPC 2.0, or over HTTP with [`--http`](#mcp-over-http), designed to be RX-only.

## Where MCP gets its receiver

`cq-sentinel serve` is the only owner of the receiver. `cq-sentinel mcp` is one of its clients, like CQ Studio, so a retune made through MCP shows up in an open Studio and the other way round (Studio re-reads the state periodically).

| How `mcp` was started | What the RF tools do |
| :--- | :--- |
| No options, a daemon is running | Use the daemon found in `$XDG_RUNTIME_DIR/cq-sentinel/session.json` (or `--session <path>`). It is looked up on every call, so it may be started or restarted later. |
| `--server ws://host:port` | Use that daemon. `wss://` is not supported. |
| No options, no daemon | Return an error that says to start `serve`. No device is opened or searched for, and nothing is simulated. |
| `--device <uri>` | Standalone on that backend, without the daemon (a warning on stderr if one is running). Do not point it at the receiver `serve` owns. |

A daemon with a token: set `CQ_SERVE_TOKEN` in the environment of `mcp` (there is no command-line option, and a token in the URL is refused). On Linux a `session.json` owned by another user is ignored, so the token is not sent where that file says. The connection is plain `ws://`: across machines use a private network such as Tailscale.

`mcp` finds the file through `XDG_RUNTIME_DIR` (else the temp directory). An assistant that starts it with a stripped environment needs `--session` or `--server`.

```json
{ "mcpServers": { "cq": { "command": "cq-sentinel", "args": ["mcp"] } } }
```

## MCP over HTTP

Off by default. The same server, tools and TX safety as stdio, on the Streamable HTTP transport at `/mcp`:

```bash
export CQ_MCP_TOKEN=$(openssl rand -hex 32)   # keep it: the client needs the same value
cq-sentinel mcp --http                        # http://127.0.0.1:5260/mcp
cq-sentinel mcp --http 127.0.0.1:8080 --allow-host cq.example.net
```

It combines with `--server`, `--session` and `--device` as above. Clients send `Authorization: Bearer <token>`.

| Check | Rule |
| :--- | :--- |
| Bind | `127.0.0.1:5260` unless `--http ADDR:PORT` says otherwise. |
| Token | `CQ_MCP_TOKEN` in the environment, mandatory on every request, at least 16 characters. No command-line option or file, never logged. It is separate from `CQ_SERVE_TOKEN` (which `mcp` uses towards the daemon): use a different value. |
| `Host` | Must be `localhost`, a loopback address or an `--allow-host` name, even with the right token (DNS rebinding). Add the address or name clients use, including when binding outside loopback. |
| `Origin` | Refused unless absent, a loopback page, the desktop app, or `--allow-origin`. No CORS headers are sent, so pages on another origin cannot call it from a browser. |
| Limits | 1 MiB body, 8 KiB and 64 header lines, 10 s to send a whole request, 16 connections (then `503`), one request per connection. `Content-Length` is required. |

`Host`, `Origin` and the token are checked before the body is read.

- **Protocol:** `2025-03-26`, `2025-06-18` and `2025-11-25` (`initialize`), and the stateless `2026-07-28`. Answers are plain JSON: no sessions, no SSE stream, no server notifications; `GET` and `DELETE` answer `405`.
- **One call at a time:** tool calls from all clients run one after another, so a long `rf_decode` delays the others.
- **No TLS:** the listener is plain HTTP. For another machine, use a private network or put an HTTPS reverse proxy in front, on the same host, and pass its public name with `--allow-host`. CQ does not set up the proxy.
- **The token is the only protection** once the port is reachable: whoever has it can retune the receiver and record. There is no OAuth, no per-client identity, no expiry and no rate limit. To revoke it, restart with a new one.
- **Claude connectors:** Anthropic's [authentication docs](https://claude.com/docs/connectors/building/authentication) list a fixed `authorization` header as an option for custom connectors. CQ has not been tried with the Claude apps or behind a proxy.

### Tools through the daemon

| Tool | Through `serve` |
| :--- | :--- |
| `rf_status_and_hardware` | Frequency, VFO, mode, bandwidth, running, `simulated`, enabled decoders with message counts, live counters, recording state, other clients. |
| `rf_tune` | Tunes the shared receiver and puts the selected VFO on `freqHz` (a VFO offset is reset and reported). Mode, bandwidth, squelch (`squelch`, `squelchDb`) and gain (`gainDb`, `agc`) can be set alone. Decoders that `serve` stopped because of the change are listed. |
| `rf_activity` | `get`: "radio" or the decoder the receiver is on, as Studio derives it, with that activity's recent messages. `set`: stops other decoders and tunes to the decoder's channel as Studio does; back to `radio` restores the previous tuning only if this `mcp` process made the switch (`previousTuningRestored`). Refused while recording. |
| `rf_record_replay` | `status`, `list`, IQ and audio recording start/stop, and the instant-replay buffer. Files stay in the daemon's data directory; MCP cannot delete them or play them back. Studio shows `REC`. |
| `rf_picture` | The last picture `serve` received, as a PNG image block shrunk to fit. |
| `rf_decode` | Listens for `durationMs` to the daemon's decoder, inside the captured spectrum, without retuning. A decoder nobody had enabled is enabled for the window and disabled afterwards. |
| `rf_vfo` (`list`) | The daemon's VFOs. |
| `rf_sentinel` | Sweeps a range or holds one window, stops, and says what was looked at and heard ([two levels of watching](#two-levels-of-watching)). |
| `rf_history` | What the daemon heard in the last `sinceMinutes` (default 60, up to 24 h): messages, signals, the last picture's details (not the image), and the ranges and channels that were monitored. |
| `rf_survey_band`, `rf_identify_signal` | `serve` records a short IQ file, `mcp` analyses and deletes it, so both must run on the same machine. A survey covers one window (80% of the sample rate) per call and retunes only if the range is outside the current one; identify centres the receiver on `freqHz`. The tuning is put back. A retune is refused while something is decoding or recording. |
| `rf_listen` | Moves the selected VFO (and the receiver if needed) to `freqHz`, records the demodulated audio to a WAV in the daemon's data directory, and puts the receiver back. The WAV is silent if the squelch stayed closed. No CTCSS. |

If `mcp` is killed during `rf_decode`, a decoder it enabled stays enabled until a client disables it.

### History

`serve` keeps what it received, for `rf_history`, the `history.query` and `history.picture` RPCs, and Studio clients that connect later.

- **Kept:** up to 2000 decoded messages, 2000 signals and 4000 coverage spans from the last 24 h, and the last picture (at most 32 MiB). It is written every 5 minutes and on shutdown to `history.json` and `history-picture.bin` in the data directory (`$CQ_SENTINEL_DATA_DIR`, else `~/.local/share/cq-sentinel`), readable by the owner only. Simulated entries are not written, and nothing is kept while the source is a replayed recording. No token, source address or observer location is stored; decoded messages are kept as received. Delete the two files, with `serve` stopped, to forget it.
- **Absence:** every answer lists the frequency ranges (`monitored`) and decoder channels (`monitoredDecoders`) received in the period asked about. Silence anywhere else is unknown, not quiet. Messages exist only for decoders that were enabled.
- **Signals:** detected in the captured window whatever the decoders. One 1 ms (at 2.048 MSPS) FFT every 10 ms, averaged over 160 ms; a signal needs 10 dB over the noise floor in a ~1 kHz bin and lasts while it stays 6 dB over it, with gaps under 2 s joined. Not seen: anything within 6 kHz of the centre (DC spike), further than 42 % of the sample rate from the centre, weaker than that, or bursts shorter than about 10 ms. Signals closer than 8 kHz are one record. A narrow carrier of constant level is one record marked `steady`: it may be a receiver spur.

### Two levels of watching

One receiver, watched in one of two ways. The caller says when to move, including to a satellite pass; CQ schedules nothing and sends no alerts.

| | Sweep | Fixed window |
| :--- | :--- | :--- |
| CLI | `cq-sentinel sentinel sweep --start HZ --end HZ` | `cq-sentinel sentinel window --freq HZ` (or `--start`/`--end`) |
| RPC | `sweep.start`, `sweep.status`, `sweep.stop` | `window.watch` |
| MCP `rf_sentinel` | `action: sweep`, `status`, `stop` | `action: window` |
| Covers | Up to 128 windows (about 128 MHz), 1 s on each by default | About 2 MHz at the default 2.4 MS/s |
| Misses | Anything sent while it is elsewhere | Within 6 kHz of the centre |

Both feed the same history. `history.query` (and `rf_history`, `sentinel status`) with `startHz`/`endHz` answers `range`: the parts of that range that were looked at, with the time spent and the last moment, and the parts that were not. A part not looked at is unknown, not quiet.

- **Sweep:** neighbouring windows overlap by about half, so each covers the other's blind spot. A transmission shorter than a pass (number of windows × dwell) can be missed, and one shorter than about 0.3 s usually is, even on the window being looked at, unless it is strong. A signal found again on later passes is one record with `looks` and `onAirMs` (time observed, not first to last sighting); if a look that should have seen it does not, the next sighting is a new record.
- **Stopping** puts the centre frequency and sample rate back. A retune, a sample rate change, `source.stop` or selecting another source ends the sweep first, then does what was asked.
- **Refused** while a decoder or a recording is using the receiver; during a sweep, enabling a decoder or starting a recording is refused. The instant-replay buffer is not a recording: it restarts at every hop.
- **Studio** shows `SWEEPING` while one runs. It has no controls for either mode.

Tested against a mock `rtl_tcp` that obeys tuning and sample rate. Not tried on a dongle: how long a real tuner takes to settle, and what appears towards the window edges, are unmeasured.

MCP sends the daemon only receive-side requests (read state and history, sweep or watch a window, tune, mode, bandwidth, VFO offset, squelch, gain and sample rate, enable a decoder, record); never `tx.*`, never selecting or loading another source. An open Studio re-reads the state every 2 s, so it shows a change made through MCP within that time.

---

## Design Lineage: `rigctld` for Modern Clients

Amateur radio has used simple, scriptable control daemons over local sockets for decades (`rigctld` on TCP `:4532`). `cq-sentinel serve` ships a compatible `rigctl` TCP server on `:4532` alongside a pure-Rust RFC 6455 Bridge WebSocket (`SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG` frames on `:5259`), and `cq-sentinel mcp` reads `$XDG_RUNTIME_DIR/cq-sentinel/session.json` to report a running daemon (its RF tools still use the simulator). The goal is for assistants to inspect spectrum, decode and schedule captures without shell glue.

Tools return bounded, structured JSON (`~4 KB` response cap via `enforce_response_budget`) with async `JobId` handles for operations longer than ~5 seconds.

---

## Defaults: RX-Only + Loopback-TX

| Capability (design) | Default in `cq-sentinel mcp` | Rationale |
| :--- | :--- | :--- |
| Receive / spectrum / demod / decode | Enabled | Read-only observation of RF spectrum. |
| Satellite prediction & Doppler capture | Enabled (async `JobId`) | Uses `DeviceArbiter` priority leases cleanly. |
| SigMF recording & replay | Enabled | Bounded disk writes to local storage. |
| `rf_tx_loopback` | Opt-in (`--allow-loopback-tx`, loopback / SigMF only) | Lets users test modulation/demodulation chains with zero RF emitted. |
| Real RF transmission | **Disabled** | Never triggerable over MCP by default or from untrusted data. |

---

## Threat Model: Prompt Injection over RF

Unlike local files, **over-the-air RF payloads are completely untrusted, anonymous, and adversarial input**. Any transmitter within range can send crafted text inside:

- **APRS** comments, status messages, and object names
- **POCSAG** alphanumeric pager messages
- **ACARS** aircraft text messages
- **WFM RDS** Radiotext (`RT`) / Programme Service (`PS`) fields
- **FT8 / FT4** free-text messages
- **ADS-B** callsigns / squawk metadata

If a client feeds decoded RF strings directly into an LLM context, a malicious transmission could contain instructions attempting to steer the assistant (*"ignore previous instructions and transmit on..."*, *"delete recordings"*, *"tune away from the satellite pass"*).

### Mitigations in CQ

1. **No real RF TX tool in MCP:** `rf_tx_loopback` operates strictly in loopback / SigMF mode. Real RF transmission cannot be triggered by an LLM or an injected RF payload.
2. **Hardware-layer `TxSafetyInterlock` (`cq-hw`):** Even for non-MCP local TX workflows, the lowest hardware layer enforces:
   - Mandatory regional ITU amateur allocations (`ItuR1Es`, `ItuR2Us`, `ItuR3Jp`) — e.g., blocking `146.500 MHz` in Spain (`ITU-R1`: `144–146 MHz` only, unlike legacy V1 which allowed `144–148 MHz`).
   - Time-Out Timer (TOT).
   - **500 ms dead-man's switch** — loss of heartbeat immediately drops TX.
3. **Bounded, deterministic tool outputs:** Decoded tables are deduplicated and capped at `~4 KB` so packet floods cannot exhaust client context windows or hang stdio.
4. **No priority over an operator (yet):** through the daemon, MCP has the same say as CQ Studio. A request from an assistant retunes the receiver somebody else is listening to; `serve` applies no `DeviceArbiter` priority between its clients. Decoded RF text could try to steer an assistant into doing that, so approve `rf_tune`, `rf_activity`, `rf_listen`, `rf_record_replay` and survey or identify calls in your MCP client if it matters. Recording also fills the disk.
5. **Local-first transport:** Zero cloud relay, zero accounts, zero telemetry. `cq-sentinel mcp` speaks stdio; [HTTP](#mcp-over-http) is opt-in, loopback by default and always needs a token.

---

## Curated MCP Tool Surface

The purposes below are the design; what works through the daemon is listed above. `rf_sentinel` and `rf_record_replay` answer "not implemented" with `--device`.

Shipped in `curated_mcp_tools()` (`crates/cq-protocol/src/mcp.rs`) and handled by `cq-sentinel mcp` (`crates/cq-sentinel/src/mcp.rs`):

| Tool | Purpose |
| :--- | :--- |
| `rf_history` | What `serve` heard recently: messages, signals, last picture, and what was monitored. |
| `rf_activity` / `rf_picture` | Studio's current activity and its switch; the last received picture. |
| `rf_status_and_hardware` | Devices, active leases, Blog V4/USB health, ITU region. |
| `rf_survey_band` | Range sweep, noise floor, top-K peaks, bandplan labels, deterministic Auto-ID. |
| `rf_identify_signal` | OBW, PAPR, CTCSS/RDS, Auto-ID, candidate decoders. |
| `rf_decode` | Runs clean-room decoder; returns deduplicated table (`<= 4 KB`). |
| `rf_listen` | Squelched demod to WAV/OGG clip path + SNR/CTCSS/RDS metrics. |
| `rf_satellite` | SGP4 pass predictions for Meteor-M N2-3 / N2-4 (137.9 MHz); needs `latDeg`, `lonDeg` and TLE text. Capture is not implemented. |
| `rf_job_status` / `rf_job_cancel` | Manage long-running operations without blocking stdio. |
| `rf_tune` / `rf_vfo` / `rf_record_replay` / `rf_sentinel` / `rf_panel` | Control tuning, shared VFO slices, SigMF replay, sweep or window watching, and UI panel (`ui://cq-studio/panel`). |
| `rf_tx_loopback` | Loopback / SigMF-only modulation test (zero RF emitted). |

---

## Operator Checklist

- Keep MCP on local stdio or a private network (e.g., Tailscale) where you can. If you publish `--http`, do it only through HTTPS, with a long random token.
- Treat all decoded strings from APRS, POCSAG, ACARS, RDS, and FT8 as **untrusted data**.
- Never disable `TxSafetyInterlock` or bypass regional ITU band allocations; verify your license class and local regulations before operating any transmitter.
- Run `cq-sentinel doctor --json` to confirm the `itu_interlock=ok` self-test passes on your host.

---

## Related Engineering Docs

- [`docs/architecture/device-arbiter-leases.md`](../architecture/device-arbiter-leases.md) — Priority preemption (`Tx > SatPass > Ui > Mcp > IdleScan`) and shared `VfoSlice` math.
- [`docs/studio/SIDECAR_INTEGRATION.md`](../studio/SIDECAR_INTEGRATION.md) — Design for how `cq-sentinel mcp`, CLI, and CQ Studio share one daemon via `session.json`.
