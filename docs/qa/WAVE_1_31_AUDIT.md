# Audit of Waves 1–31 (Gemini) — 2026-12-26

Baseline `89fced2`. Method: read `cq-sentinel` (`serve`, `mcp`, `cli_ops`, `input`), the `cq-engine` channelizer and the `rtl_tcp` driver; ran the release binary; fed decoders with signals from independent generators (Dire Wolf `gen_packets`, WSJT-X `ft8sim`). `cq-dsp`, `sgp4`, the Wave 2 decoders, the C drivers and most of Studio were **not** reviewed line by line.

## Verdict

The libraries are largely real. The product layer that joins them is largely stubs that answer `ok`. The 353 Rust + 164 Studio tests do pass (re-run), but many assert the stub.

## Works (verified)

| Item | Evidence |
| :--- | :--- |
| APRS audio decoder | 4/4 clean and 55/100 on the `gen_packets -n 100` rising-noise file |
| FT8 decoder | `ft8sim`: 10/10 at 0, -10 and -15 dB; **2/10 at -18; 0/10 at -20**. Standard messages OK; `CQ PJ4/K1ABC` and free text not decoded |
| ADS-B | Real 1090 MHz capture (earlier HIL report, not repeated here) |
| `spectrum`, `scan`, `record` | Read real samples from the selected device |

## Broken or fabricated

| # | Severity | Finding |
| :--- | :--- | :--- |
| A1 | Critical | `serve` audio (`SAUD`) is always zeros: `build_saud_frame` returns `vec![0; n]`. No demodulator is connected; mode, bandwidth, squelch and gain only change stored state |
| A2 | Critical | `serve` never runs a decoder; enabling one sets a flag |
| A3 | Critical | `serve` `replay.dumpLast` returns paths and a sample count for files it never writes. `recorder.*`, `sigmf.start/stop/load`, `source.select`, `rigctl.setEnabled` are flags only; `sigmf.load` accepts a missing file |
| A4 | Critical | MCP never touches hardware: every RF tool uses `SimDevice`. `rf_listen` returns a hardcoded `snrDb: 12.4`; `rf_decode` and `rf_satellite capture` are sleeps that report completion; `rf_record_replay` just says `ok`. There is no `--device` |
| A5 | Critical | `decode` passes only the I component to every decoder except ADS-B: no FM discriminator, no I/Q for NOAA APT, Meteor LRPT or LoRa. Proof: the 4 packets that decode as audio give 0 when FM-modulated to IQ |
| A6 | High | `decode --device` reads at most 131,072 samples (64 ms at 2.048 MSPS) whatever the duration |
| A7 | High | `serve` reads one FFT block per `SYNC` straight from the socket, so with `rtl_tcp` the waterfall falls ever further behind real time, and clients steal blocks from each other. No continuous capture thread |
| A8 | High | `watch` opens the SDR but never reads a sample; ticks are simulated instantly |
| A9 | High | `sat` predicts from the TLE epoch (January 2025), not from now; MCP ignores the requested satellite |
| A10 | High | Without `--device` everything silently uses the simulator |
| A11 | High | Native `hw-rtlsdr-c` is unreachable: `cq-sentinel` has no such feature or device URI |
| A12 | Medium | `tune` uses a 12.5 kHz NFM channel for every mode, so WFM is demodulated at 64 kHz, too narrow for broadcast FM |
| A13 | Medium | `scan` silently stops after 16 hops; MCP survey covers only one window of the band asked for |
| A14 | Medium | `SIMG` frame is a fixed 8-pixel grey tile; `rigctl` `STRENGTH` is a fixed -45; APRS-IS passcode is "verified" if > 0 |

## Claims to correct

- "Live real-RF E2E, all 5 frames" (Wave 29/30): only `SFFT`, `SMTR` and `SCON` carried RF. `SAUD` was silence and `SIMG` a stub.
- "FT8 -19.0 dB": measured about -15 dB.
- "`hw-rtlsdr-c` active", "60-min 0-dropout" capability, and `sat predict`, `scan --band`, `watch --config` in the README: not implemented.
- "Golden oracle": the vectors come from our own encoders, so they cannot catch shared misunderstandings.

## Follow-up

- 2026-12-26, W32-2 (`c3aef80`): A5, A6, A9, A12 and A13 fixed in the CLI. A4 contained: MCP no longer invents results but still has no hardware access. AIS had never been able to read a real ship (bytes were bit-reversed, and our test encoder shared the mistake).
- 2026-12-26, W32-1 (`8fd77f7`): A1, A3 and A7 fixed; A14 fixed except images, which are no longer faked. Checked with a mock `rtl_tcp`, not yet on the dongle.
