# RFC 0001: Native Rust Meteor-M2 LRPT Pipeline

- **Status:** Proposed (Phase 4 / `v0.4`)
- **Author:** `@pescrv` (`EA4JGC`)
- **Crates Affected:** `cq-dsp`, `cq-decoders`, `cq-engine` (wiring only)
- **Protocol Impact:** None (reuses existing `SCON` and `SIMG` frames in `cq-protocol`)
- **Tracking Blocker:** [`B-03`](../USER_BLOCKERS.md) — Physical RTL-SDR Blog V4 HIL Soak Runner & real M2-3/M2-4 captures

> Per [`GOVERNANCE.md`](../../GOVERNANCE.md), an RFC is required before implementing any new digital decoder in `cq-decoders`.

---

## 1. Summary & Motivation

Meteor-M N2-3 and N2-4 transmit **LRPT (Low Rate Picture Transmission)** imagery on ~137.1 / 137.9 MHz using **OQPSK** at **72 kbps** (nominal) or **80 kbps** (wide/legacy modes). Currently, users must chain external C++ tools (`satdump`) alongside their SDR stack.

This RFC specifies a **clean-room, zero-external-dependency Rust Meteor-M2 LRPT decoder** built from public CCSDS/MSU-MR specifications that:

1. Demodulates and decodes live IQ or SigMF v1.0.0 recordings end-to-end inside `cq-sentinel`.
2. Emits **progressive `SIMG` frames** to **CQ Studio** in real time during a pass, alongside `SCON` constellation diagnostics.
3. Writes geometrically corrected RGB/channel **PNG** imagery directly via the Rust `png` crate (zero `satdump`, zero `python`/PIL, zero `ffmpeg`).

---

## 2. End-to-End Signal Pipeline

```mermaid
flowchart LR
    IQ["Complex IQ (Doppler-corrected via cq-engine SGP4)"] --> OQPSK["OQPSK 72k / 80k RRC Matched Filter"]
    OQPSK --> SYNC["Costas Carrier Loop + Gardner Symbol Timing"]
    SYNC -->|"Soft symbols + SCON"| VIT["Viterbi Decoder (K=7, r=1/2, CCSDS G1/G2)"]
    VIT --> RS["Frame Sync (ASM) + De-randomizer + RS(255,223)"]
    RS --> CADU["CCSDS CADU / VCDU / M_PDU Demux"]
    CADU --> JPEG["MSU-MR APID JPEG/MCU Entropy Decode"]
    JPEG --> GEO["Bow-Tie / Geometric Projection Correction"]
    GEO --> OUT["PNG Artifact + Live SIMG Tiles"]
```

### Stage Details

1. **Baseband Front-End (`OQPSK 72k / 80k`):**
   - Expects Doppler-corrected complex baseband IQ from `cq-engine`'s SGP4 schedule (sub-Hz continuous NCO correction).
   - Half-band ×2 decimation cascade down to a clean integer/fractional oversampling factor (`sps ≥ 4`) using the Farrow resampler, followed by Root-Raised-Cosine (RRC, α = 0.6) matched filtering.
   - Configurable symbol rate supporting **72 kbaud** (M2-3/M2-4 standard) and **80 kbaud**.
2. **Carrier & Timing Recovery (`Costas` / `Gardner`):**
   - **Gardner timing error detector** for non-data-aided symbol clock recovery (resilient to OQPSK half-symbol Q-branch offset).
   - **4th-order / OQPSK Costas loop** for carrier phase & residual frequency tracking with lock-detector hysteresis.
   - Downsampled soft symbols periodically tap into `SconFrame` (`SCON`) for live constellation monitoring.
3. **Channel Coding (`Viterbi K=7` → `RS(255,223)`):**
   - Soft-decision **Viterbi decoder** (`K = 7`, rate `1/2`, CCSDS polynomials `G1 = 0o171`, `G2 = 0o133`, with automatic phase-ambiguity / branch-inversion resolution across all 4 QPSK/OQPSK rotations + I/Q swap).
   - 32-bit CCSDS Attached Sync Marker (`0x1ACFFC1D`) correlation and **PN de-randomization** (`x⁸ + x⁷ + x⁵ + x³ + 1`).
   - Interleaved **Reed-Solomon `RS(255, 223)`** (`I = 4` interleave depth, dual-basis representation) error correction.
4. **Framing (`CCSDS CADU`):**
   - Fixed **1024-byte CADU** (4-byte ASM + 1020-byte RS-protected VCDU).
   - Tracks lock state, corrected bit errors, uncorrectable RS blocks, and cumulative valid CADU count (used by the parity gate in §5).
   - Demultiplexes **VCDU → M_PDU → MSU-MR APID packets** (APIDs 64–69 imagery channels + APID 70 telemetry/timestamps).
5. **Imagery (`MSU-MR JPEG/MCU` → Geometric Correction):**
   - Clean-room **Huffman + dequantization + inverse DCT** decoder for MSU-MR 8×8 MCU segments.
   - Handles dropped/corrupted segments gracefully by filling blank scan lines while preserving row alignment via packet sequence counters and APID 70 timestamps.
   - Applies across-track **tangent / bow-tie geometric correction** (rectifying Earth curvature distortion at low swath angles).
   - Composites false-color RGB (default 1-2-5 / 1-2-3 depending on pass solar illumination) and individual grayscale channels.
6. **Outputs (`PNG` + Live `SIMG`):**
   - Streams completed MCU strips as **`SimgFrame` (`SIMG`)** (`channels = 3` for RGB, `channels = 1` for single-channel, `flags = FLAG_FINAL_TILE` on AOS→LOS completion).
   - Persists final geometrically corrected PNGs and pass metadata JSON alongside the optional SigMF recording.

---

## 3. Clean Crate Module Split (`cq-dsp` vs `cq-decoders`)

To preserve strict zero-allocation hot-path discipline and clean reuse across other PSK/CCSDS satellites:

| Crate | Module(s) | Responsibility | Allocation / Real-Time Rules |
| :--- | :--- | :--- | :--- |
| **`cq-dsp`** | `sync::costas`, `sync::gardner`, `modem::oqpsk`, `filter::rrc` | Generic OQPSK/QPSK RRC matched filter, Gardner timing recovery, Costas carrier loop, lock detector, soft-symbol slicer | Zero heap allocations in the per-sample loop; SIMD-friendly via `pulp` |
| **`cq-decoders`** | `meteor_lrpt::mod`, `meteor_lrpt::viterbi`, `meteor_lrpt::reed_solomon`, `meteor_lrpt::cadu`, `meteor_lrpt::msu_mr`, `meteor_lrpt::geometry` | Protocol-specific CCSDS framing, K=7 Viterbi, RS(255,223), MSU-MR JPEG/MCU decode, bow-tie correction, `SIMG`/PNG emission, `DecoderSpec` registration | Runs on worker thread off the sample loop; bounded memory; deterministic output on SigMF fixtures |

`cq-engine` coordinates only the `SatPass` (priority `3`) `HardwareLease`, SGP4 Doppler schedule, and forwarding `SIMG` / `SCON` frames to WebSocket subscribers.

---

## 4. `SIMG` Live Streaming Contract

Reuses the existing 32-byte little-endian `SimgFrame` header in `crates/cq-protocol/src/frames.rs`:

- `width`: Corrected swath width (e.g., `1568` px raw, or projected width after geometric rectification).
- `row_index`: 0-based scanline offset in the pass image.
- `row_count`: Number of rows in the strip (typically `8` or `16` MCU rows per emission to balance latency vs framing overhead).
- `channels`: `3` (RGB composite) or `1` (single channel).
- `flags`: `0` during active pass; `SimgFrame::FLAG_FINAL_TILE` (`0x0001`) on final pass tile.
- `seq`: Monotonic tile sequence number.
- `timestamp_ms`: UTC epoch ms derived from pass start / APID 70 telemetry.

Fits comfortably inside the 80–300 KB/s Thin-Stream envelope because LRPT produces imagery at ~72–80 kbps raw (~8–10 KB/s uncompressed strips or less).

---

## 5. Verification & Parity Gate (`B-03`)

This RFC will **not** be marked complete or promoted out of experimental status until the following gates pass:

1. **Tier 1 CI (Synthetic / Unit Tests):**
   - Bit-exact round-trip tests for Viterbi K=7 (including all 4 phase rotations + I/Q inversion), PN de-randomizer, `RS(255,223)` error correction up to `t = 16` symbols/interleave, and MSU-MR MCU Huffman/IDCT.
   - Zero-regression deterministic test on a compact committed synthetic LRPT SigMF vector.
2. **Real-World Parity Gate vs SatDump (`B-03`):**
   - Collect **≥ 5 real over-the-air passes** spanning **Meteor-M2 3 and Meteor-M2 4** (recorded as SigMF v1.0.0 IQ on physical RTL-SDR Blog V4 via the `B-03` HIL runner).
   - Run identical SigMF files through both `cq-sentinel decode meteor-lrpt` and reference **SatDump**.
   - **Hard acceptance gate:** **`>= 95%` valid RS-verified CCSDS CADU count parity** vs SatDump across the ≥ 5 passes, with zero visual row-alignment defects after geometric correction.
   - Publish reproducible comparison metrics in `benchmarks/` (per `docs/OSS_STRATEGY.md`).

---

## 6. Licensing, Non-Goals & Dependencies

- **Clean-room licensing:** Implemented from public CCSDS 131.0-B / 132.0-B and MSU-MR specifications. Zero GPL code copied from `SatDump` or `meteor_demod`. Fits `cq-dsp` and `cq-decoders` under `AGPL-3.0-or-later`.
- **Zero new external deps:** Uses only existing workspace crates (`rustfft`, `pulp`, `png`).
- **Non-goals for RFC 0001:**
  - L-band HRPT (1.7 GHz), GOES, Inmarsat, and Orbcomm remain out of scope (CQ Studio may optionally coordinate an external SatDump install cleanly via `DeviceArbiter`).
  - Automatic orbital map overlays (coastlines/borders) are deferred to a follow-up UI/RFC.
