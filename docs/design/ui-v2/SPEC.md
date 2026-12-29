# CQ Studio UI v2 — Design Specification

Receive-only SDR workstation UI across three complexity levels (**Full**, **Simple**, **Field**) backed by `cq-sentinel serve` (`cq-protocol` WebSocket JSON-RPC + binary `SFFT`/`SAUD`/`SMTR`/`SCON`/`SIMG`).

Design principles:
- **Instrument clarity, zero prose**: no helper paragraphs, onboarding copy, coaching tips, AI-hype branding, or gamification.
- **Honest measurements only**: signal strength is shown in **dBFS** (`SMTR.rmsDbfs`, `SFFT` bins) and **SNR dB** (`SMTR.vfoSnrDb`). Uncalibrated S-meter units (`S1..S9+N` computed from raw dBFS) are removed.
- **Receive only**: no TX controls, arming, PTT, or CW transmit UI.
- **Official CQ identity**: uses `/apps/cq-studio/public/cq-mark.svg` (graphite `#0d1014`, ring `#f0f2f5`, amber tuning needle `#e89c30`).

---

## 1. Feature Matrix

Status legend:
- **Exists**: implemented in current `apps/cq-studio`.
- **Backend ready**: implemented in `cq-sentinel serve` / `cq-protocol`; UI needed.
- **Needs backend**: requires new `cq-sentinel` / `cq-engine` / Tauri work.
- **Dropped**: intentionally excluded (with reason).

| Category | Feature | Full | Simple | Field | Status | Notes / Backend RPC or Drop Reason |
| :--- | :--- | :---: | :---: | :---: | :--- | :--- |
| **Connection & Shell** | WebSocket URL + token + auto-reconnect | Yes | Yes | Yes | Exists | `CqBridgeClient`, session persistence |
| | First-launch modal (Server, Lang, QTH, Level) | Yes | Yes | Yes | Exists | Extend to include initial complexity level |
| | Source start / stop + dead-source recovery badge | Yes | Yes | Yes | Exists | `source.start`, `source.stop`, `source.recovered` |
| | Source selector & device refresh | Yes | — | — | Backend ready | `source.select`, `source.getSchema`, `source.refreshDevices` |
| | Low-bandwidth Thin-Stream toggle | Yes | Yes | Auto-on | Exists | `frontend.configure` (1024 bins / 15 fps); default ON in Field |
| | Live link telemetry (RTT, KB/s, data loss badge) | Yes | Loss only | Compact | Exists | Status bar in Full; compact `KB/s · ms` in Field |
| | Complexity level switcher (`Full`/`Simple`/`Field`) | Yes | Yes | Yes | Needs UI | Top bar pill; persisted in `localStorage` |
| | Dark / Light theme toggle + custom CSS themes | Yes | Settings | Dark only | Exists | Add native Light tokens alongside Dark + Yaesu/custom URL |
| | Internationalization (`en` / `es`) | Yes | Yes | Yes | Exists | `lib/i18n.ts` |
| | Command Palette (`Ctrl/Cmd+K`) | Yes | — | — | Needs UI | Client-side search: freq entry, bookmarks, bands, decoders, views |
| | Diagnostics JSON / text copy | Yes | Settings | — | Exists | `DiagnosticsBar` in System / Settings |
| | Fullscreen toggle (`F11`) | Yes | — | Yes | Needs UI | Useful on ROG Ally / desktop |
| **Tuning & VFO** | Tactile digit-scrubbable VFO frequency display | Yes | — | — | Needs UI | Scroll/drag per digit, double-click direct entry |
| | Direct frequency entry + step (`−`/`+`) + step select | Yes | Yes | Yes | Exists | `tuner.setFrequency`; large thumb controls in Field |
| | Signal seek (`Shift+←`/`→`, `⏮`/`⏭`) | Yes | Yes | Yes | Exists | Client `lib/seek.ts` |
| | Demodulator modes (`NFM WFM AM SAM USB LSB CW`) | Yes | Yes | 6 core | Exists | `radio.setMode` (Field hides `SAM`) |
| | Filter bandwidth slider (mode-clamped) | Yes | — | — | Backend ready | `radio.setBandwidth` / `vfo.setBandwidth` |
| | Squelch toggle + dBFS threshold slider | Yes | Yes | Yes | Exists | `radio.setSquelch` |
| | FM De-emphasis (`Off` / `50` / `75 µs`) | Yes | — | — | Backend ready | `radio.setDeemphasis` |
| | Audio stream toggle, mute (`M`), volume | Yes | Yes | Yes | Exists | `audio.configure`, `useAudioPlayer` |
| | Audio output device picker (`setSinkId`) | Yes | — | — | Needs UI | Browser `HTMLMediaElement` / `AudioContext.setSinkId` |
| | Multi-VFO slices (add/select/remove/offset) | Yes | — | — | Backend ready | `vfo.create`, `vfo.remove`, `vfo.select`, `vfo.setOffset` (audio on selected VFO) |
| | RF Gain slider + AGC toggle | Yes | Yes | Yes | Exists / Backend ready | `source.setParams` (`gain`, `agc` already in `hardwareSchema`) |
| | Sample rate selector (`1.024`/`2.048`/`2.4` MSPS) | Yes | — | — | Backend ready | `source.setParams` (`sampleRate`) |
| | LO / upconverter display offset | Yes | — | — | Needs UI | Client-side frequency offset math before `tuner.setFrequency` |
| | Noise blanker / FM-NR / Audio HPF / Wiener DNR | Yes (gated) | — | — | Needs backend | `radio.setDsp` returns "not implemented"; `cq-dsp::dnr` not wired to `serve` |
| | Frontend decimation / DC block / Invert IQ | Yes (gated) | — | — | Needs backend | `frontend.configure` returns "not implemented" for these 3 fields |
| | IF Notch filter | — | — | — | Needs backend | Not in `cq-engine` live audio chain |
| **Metering & Spectrum** | dBFS Signal Meter + Peak Hold + Squelch tick + CLIP | Yes | Yes | Yes | Exists (fix) | Remove `dbToSUnit()`; display `dBFS` + `SNR dB` + `CLIP` only |
| | Spectrum + Waterfall canvas (click-to-tune, dBFS axis, Hz/bin) | Yes | Yes | Compact | Exists | Add VFO drag inside span & multi-VFO tags in Full |
| | Colormap selector + Auto dB + Freeze | Yes | Yes | Auto/Freeze | Exists | Add `Inferno` colormap preset to `waterfallPresets.ts` |
| | Manual Floor / Ceiling dBFS sliders | Yes | — | — | Backend ready | `fft.setRange` |
| | FFT Size (64–4096), Window, Frame Rate | Yes | — | — | Backend ready | `frontend.configure` (`fftSize`, `fftWindow`, `fftRate`) |
| | Peak Hold trace, Phosphor persistence, Δf/Δt Caliper | Yes | — | — | Needs UI | Pure client canvas overlays on `SFFT` frames |
| | Client-side Spectrum Zoom / Pan | Yes | — | — | Needs UI | Slices rendered `SFFT` bins (server zoomed FFT = future backend) |
| | Bandplan strip & regional overlays (ITU R1/R2/R3) | Yes | — | — | Needs UI | Load from repo `bandplans/*.toml` (bundle JSON at build time) |
| | SigMF annotation overlays on waterfall | Yes | — | — | Backend ready | `engineState.sigmfAnnotations` already returned by `serve` |
| **Memory, Scan & Watch** | Bookmarks & regional quick presets (add/edit/delete) | Yes | Yes | Presets | Exists | Add rename in Full |
| | Wideband Sweep (`sweep.start` / `stop` / `status`) | Yes | Badge | Badge | Backend ready | Full exposes start/end/dwell controls; Simple/Field show `SWEEPING` + Stop |
| | Fixed Window Watch (`window.watch`) | Yes | — | — | Backend ready | Locks ~2 MHz window for signal detector into history |
| | History & Coverage browser (`history.query`) | Yes | — | — | Backend ready | Messages, detected signals, pictures, monitored coverage gaps |
| | Weak-signal drift integrator (`cq-sentinel weak`) | — | — | — | Needs backend | CLI only today; no `serve` RPC yet |
| **Decoders & Map** | 12 live decoders (`ADS-B`, `AIS`, `APRS`, `Meteor LRPT`, `ACARS`, `POCSAG`, `VOR`, `LoRa`, `DMR`, `FT8`, `FT4`, `CW`) | Yes (≤4) | Yes (1) | Yes (1) | Exists / Backend ready | `serve` supports up to 4 concurrent in-span decoders (`MAX_ACTIVE_DECODERS=4`) |
| | LoRa modulation (`SF7–12`, `BW`, `Sync Word`) | Yes | SF/BW | SF/BW | Exists / Backend ready | `syncWord` already supported in `decoders.setEnabled` |
| | Constellation scatter plot (`SCON`) | Yes | — | — | Backend ready | `SCON` binary frame already decoded by `CqBridgeClient` |
| | Unified tactical Leaflet map (ADS-B, AIS, APRS, Sats, QTH) | Yes | Per-tab | Yes | Exists (extend) | Combine layers in Full/Field Map view; add range rings & layer toggles |
| | Polar radar toggle (ADS-B/AIS) | Yes | — | — | Needs UI | Client-side SVG/canvas view from same `Track[]` state |
| | Meteor-M2 passes (`satellite.passes`) + Progressive `SIMG` + PNG export | Yes | Yes | Yes | Exists | Live tiles + pass table + history strip |
| | CSV / JSONL event export | Yes | Yes | — | Exists | `lib/exportFormat.ts` |
| | Expanded satellite catalog + auto-Doppler tracking | — | — | — | Needs backend | `satellites.rs` tracks Meteor N2-3/N2-4 only; no Doppler RPC |
| **Recording & Replay** | WAV audio recording (`recorder.start` / `stop`) | Yes | — | — | Backend ready | Server-side WAV in `CQ_SENTINEL_DATA_DIR` |
| | SigMF IQ recording (`sigmf.start` / `stop`) | Yes | — | Yes | Backend ready | 1-tap `REC IQ` available in Field for field captures |
| | Instant Replay ring buffer (`replay.configure` / `replay.dumpLast`) | Yes | — | — | Backend ready | Pre-trigger 15–60 s IQ dump |
| | Server recordings browser & playback (`recordings.list`, `sigmf.load`) | Yes | — | — | Backend ready | List & load server `.sigmf-meta` directly into `serve` |
| | `rigctl` TCP server status (`:4532`) | Yes (RO) | Settings | — | Exists | Runtime toggle needs backend (`rigctl.setEnabled` refuses change) |
| **Input Modes** | Keyboard shortcuts (`←/→` step, `Shift+←/→` seek, `M` mute, etc.) | Yes | Yes | Yes | Exists (extend) | Keep `Shift+←/→` = seek across all levels |
| | Touch-first layout (≥48 px targets, swipe/pinch) | — | Basic | Yes | Needs UI | Field designed specifically for phone & handheld touch |
| | Gamepad controller (ROG Ally / Xbox XInput) + HUD | Yes | — | Yes | Needs UI + Tauri | Browser Gamepad API works now; Linux WebKit2GTK needs Tauri `/dev/input/js*` cmd |
| **Dropped** | Transmit controls (`tx.*`, PTT, CW keyer, arming) | — | — | — | **Dropped** | Receive-only product rule |
| | Uncalibrated S-meter (`S1..S9+N` from raw dBFS) | — | — | — | **Dropped** | Invented measurement without RF calibration |
| | AI RF Copilot / RF Coach / Diagnostics tips prose | — | — | — | **Dropped** | No AI-hype branding or explanatory prose |
| | Gamification (XP, ranks, quests, Learn/Academy mode) | — | — | — | **Dropped** | Explicit non-goal in `ROADMAP.md` & owner rules |
| | Synthetic browser Sandbox engine | — | — | — | **Dropped** | All RF comes from `cq-sentinel serve` (including explicit `SIMULATED` if `serve --device sim`) |
| | Direct browser WebUSB RTL-SDR engine | — | — | — | **Dropped** | Single-owner architecture (`serve` owns hardware); tracked separately if ever revisited |
| | NOAA APT in live satellite switcher | — | — | — | **Dropped** | NOAA POES satellites retired in 2025 (decoder kept only for SigMF replay) |
| | APRS iGate uplink (`aprs.igate.configure`) | — | — | — | **Dropped** | Not implemented in `serve`; out of RX workstation scope |

---

## 2. Decoder Exclusivity & Tuner Ownership Model

Hardware reality: a single SDR has one LO frequency (`centerFreq`) and one instantaneous capture window (`centerFreq ± 0.42·Fs`, e.g. ±0.86 MHz at 2.048 MSPS). `cq-sentinel serve` can run up to **4 decoders simultaneously** inside that window, and refuses sweeps while decoders/recordings are active.

To eliminate the current ambiguity between "viewing a screen" and "retuning the radio":

1. **Tuner Ownership Pill (always visible when radio is not free)**:
   - Appears next to the frequency readout whenever one or more decoders or a sweep own the receiver.
   - Displays exact state: `● ADS-B · 1090.000 MHz` (amber dot + active owner) and a direct release action: **`Stop → 99.900 MHz`** (returns LO, VFO offset, sample rate, gain, and audio to saved Radio state).
   - While owned by an exclusive decoder (Simple/Field) or sweep (all levels), frequency step/seek controls display a lock indicator (`🔒`) and clicking a manual frequency or bookmark prompts/performs an immediate release or stays disabled until unlocked (in Simple/Field, clicking `Radio` or `Stop → 99.900` releases cleanly; in Full, tuning inside the current span moves the VFO without killing in-span decoders, while retuning the LO shows which decoders will stop).
2. **Browsing vs Receiving**:
   - **Full**: Opening `Decoders` or selecting any decoder in the rail **never auto-retunes**. Each decoder row shows an explicit compatibility tag against the current LO/span:
     - `ON` (emerald): currently decoding.
     - `IN SPAN` (cyan): fits inside current `centerFreq ± 0.42·Fs`; clicking **`Start`** enables it *concurrently* (up to 4) without retuning or stopping audio.
     - `RETUNE` (amber): outside current span; primary button explicitly reads **`Tune 1090.000 & Start`** (or **`Switch APRS → ADS-B`** if another out-of-span decoder is running).
     - `OOR` (muted): outside hardware frequency bounds (`decoder.unavailable`).
   - **Simple**: Keeps the fast 1-click activity model (`Radio`, `Planes`, `Ships`, `APRS`, `Satellite`, `More ▾`), with three fixes:
     - The tab currently owning the hardware shows a live **`●`** dot.
     - Opening `Satellite` (or any stopped-source tab with cached history) enters `VIEWING` mode without retuning, showing `Radio: 99.900 MHz` + primary **`Tune 137.900 & Decode`** button.
     - When a decoder owns the tuner, the header explicitly displays `LOCKED: ADS-B · Audio paused` + `← Return 99.900 MHz`.
   - **Field**: Shows hardware truth (`1090.000 MHz · ADS-B ●`) in the persistent top strip. Decoder tiles display their target frequency (`1090.0`, `162.0`, `144.8`, `137.9`). Tapping an inactive tile immediately tunes & starts it (stopping the previous decoder); tapping the active tile or `Radio` returns to the saved radio frequency.

---

## 3. Complexity Levels

### 3.1 Level 1 — Full (Desktop Workstation, 1440×900+)
- **Layout**:
  - `TopBar` (44 px): CQ mark, Level segmented control (`Full | Simple | Field`), Start/Stop + live state LED (`LIVE` / `STOPPED` / `REC IQ` / `SWEEP` / `SIMULATED`), digit-scrubbable VFO readout (`00.144.800.000 MHz` + lock indicator), compact dBFS meter bar (`-62.4 dBFS · SNR 18 dB`), workspace tabs (`Radio`, `Decoders`, `Map`, `History`), audio mute + volume slider, `⌘K` button, Dark/Light toggle, Settings (`⚙`).
  - `Main` (flex 1, zero page scroll):
    - **Radio**: Bandplan strip (28 px) + Spectrum toolbar (30 px) + Resizable Spectrum/Waterfall canvas (1fr) + Right Inspector Dock (300 px, tabs: `Radio`, `Memory`, `System`).
    - **Decoders**: Left decoder list rail (220 px) + Center detail pane (header with ownership controls + LoRa/export bar + Map/Table or Sat Passes/SIMG or Constellation/Messages) + Collapsible bottom live Spectrum strip (128 px).
    - **Map**: Full-bleed Leaflet map with layer filter bar (`ADS-B`, `AIS`, `APRS`, `Meteor`, `QTH`, `Rings`) + Right panel (300 px: Satellite Passes + Selected Target telemetry).
    - **History**: Filter bar (`Messages`, `Signals`, `Pictures`, `Coverage`, `Recordings`) + Timeline/table showing heard events, monitored frequency/time coverage (never implying unmonitored bands were silent), and server recording playback list.
  - `StatusBar` (26 px): QTH locator, Peak / Floor dBFS, SNR dB, CLIP LED, bin width (`Hz/bin`), `Fs`, link `KB/s` + `RTT ms`, drop counter, `rigctl` badge, Gamepad HUD pill (when connected).

### 3.2 Level 2 — Simple (Clean Desktop, 1440×900)
- **Layout**:
  - `TopBar` (46 px): CQ mark, Level switcher (`Full | Simple | Field`), Activity tabs (`Radio`, `Planes`, `Ships`, `APRS`, `Satellite`, `More ▾` with `●` live-owner dot), connection LED, Start/Stop, Settings (`⚙`).
  - `OwnershipStrip` (32 px, shown only when a decoder or sweep owns the receiver): owner + frequency + `Audio paused` + `← Return to 99.900 MHz`.
  - `Main`:
    - **Radio**: 2-column grid (`minmax(0, 1fr) 320px`). Left: Spectrum + Waterfall (Freeze, Auto dB, Colormap, Range, cursor dBFS, Hz/bin) stacked above Bookmarks strip and compact `Decode here` chips (`DMR`, `POCSAG`, `LoRa`, `ACARS`). Right: dBFS Meter + VFO frequency/step/seek + Mode row + Audio/Volume + Squelch + RF Gain/AGC.
    - **Activity view**: Status strip (Freq, Listening/Viewing, LoRa SF/BW, count, signal dot, explicit `Tune & Decode` / `← Return`), Mini Spectrum, Map + Table (or Passes + Progressive Image).
  - Settings modal holds Server URL/token, Low-bandwidth toggle, QTH, Language, Theme, Diagnostics, Shortcuts.

### 3.3 Level 3 — Field (Phone 390×844 & ROG Ally 1280×720)
- **Defaults**: Thin-Stream (`1024 bins / 15 fps`) enabled automatically when entering Field (user can override in connection popover); Dark theme fixed for outdoor/night contrast; all interactive targets ≥ 48×48 px.
- **Phone Portrait (`< 900 px`, target 390×844)**:
  - `TopBar` (48 px): CQ mark, Pi status dot + `KB/s · ms`, active owner chip (`RADIO` or `ADS-B ●`), Start/Stop icon button, Level pill (`Field ▾`).
  - `Main` (scrollable single column):
    - **Tune**: Hero frequency (`145.800 MHz`, tap to type) + Mode pill, dBFS Signal Bar + `SNR dB`, compact Spectrum+Waterfall (160 px, tap to tune), large `⏮` / `−` / `[Step]` / `+` / `⏭` row (56 px tall), 6-mode grid (`NFM WFM AM USB LSB CW`), quick row (`Audio`, `Squelch`, `AGC/Gain`, `REC IQ`), 2-column quick presets.
    - **Decode**: Ownership bar (`● ADS-B 1090.000` + `Stop → Radio`), 2-column decoder grid (name + MHz + live badge), compact live list (Aircraft / Ships / APRS / Messages / Meteor pass + image).
    - **Map**: Full-height map with floating layer pills (`ADS-B`, `AIS`, `APRS`, `SAT`), `QTH` recenter button, and bottom selected-target drawer card.
  - `BottomNav` (56 px + safe-area): 3 large tabs — `Tune`, `Decode`, `Map`.
- **ROG Ally Landscape (`≥ 900 px` & short height `≤ 800 px`, target 1280×720)**:
  - `TopBar` (44 px): Same compact Pi telemetry + owner chip + Level switcher + Gamepad mode indicator (`RADIO` / `UI FOCUS`).
  - `LeftNavRail` (72 px): Vertical 3-tab icons (`Tune`, `Decode`, `Map`) + `REC IQ` + `Settings`.
  - `Main` (zero-scroll 2-column split):
    - **Tune**: Left (1fr): Hero frequency + dBFS bar + Spectrum/Waterfall. Right (420 px): Big Seek/Step cluster + Mode grid + Audio/Squelch/Gain sliders + 2×4 Quick Presets.
    - **Decode**: Left (360 px): Decoder tile grid with active lock banner. Right (1fr): Live target/message table + compact mini-map or Meteor image.
    - **Map**: Left (1fr): Full-bleed tactical map. Right (340 px): Target/pass list + selected target telemetry.
  - `GamepadBar` (28 px, visible when controller active or toggled via `R3`): compact button legend (`LB/RB` View, `LS/D-Pad` Tune, `LT/RT` Seek, `A` Start/Stop, `B` Mute/Back, `X` Mode, `Y` Decode, `L3` Focus, `R3` Map).

### 3.4 Switching Levels & Persistence
- **Level Switcher**: Always 1 click away in the top bar (segmented control `Full | Simple | Field` on desktop ≥900 px; compact dropdown `Field ▾` on phone <900 px). Switching levels never disconnects the WebSocket, never stops the radio or running decoders, and preserves waterfall/decoder history in memory.
- **Initial Auto-Selection** (only when no stored preference exists):
  - Viewport `< 768 px` OR coarse pointer + height `≤ 800 px` (phone / ROG Ally) → `field`
  - Otherwise → `simple` (with `Full` one click away in TopBar & First-Launch modal).
- **URL Override**: `?ui=full|simple|field` temporarily overrides stored preference (does not overwrite `localStorage`).
- **Persisted State**:
  - `localStorage`:
    - `cq-studio.uiLevel.v1` (`"full" | "simple" | "field"`)
    - `cq-studio.themeMode.v1` (`"dark" | "light"`) + existing `cq-studio.themeUrl.v1`
    - `cq-studio.lang.v1` (`"en" | "es"`)
    - `cq-studio.session.v1` (last WS URL), `cq-studio.firstLaunch.v1`
    - `cq-studio.qth.v1` (`{ lat, lon, locator }`)
    - `cq-studio.radio.v1:<wsUrl>` (saved radio settings for "Return to Radio")
    - `cq-studio.bookmarks.v1`, `cq-studio.waterfallPrefs.v1` (colormap, range, phosphor, peakHold)
    - `cq-studio.fullLayout.v1` (active dock tab, spectrum/waterfall split ratio, decoder spectrum strip collapsed, map layers)
  - `sessionStorage`: `cq-studio.token.v1:<wsUrl>` (access token, tab-scoped, never persisted to disk).

---

## 4. Touch Map (Phone & Handheld)

| Target / Surface | Gesture | Action |
| :--- | :--- | :--- |
| Spectrum / Waterfall | Tap | Tune VFO (or LO in Simple/Field) to tapped frequency |
| Spectrum / Waterfall | Horizontal drag (Full/Field) | Pan frequency / VFO offset |
| Spectrum / Waterfall | Pinch (Full) | Zoom span in / out |
| Frequency Readout | Tap | Open numeric keypad entry (`inputMode="decimal"`) |
| Step `−` / `+` buttons | Tap / Press-and-hold | Single step / accelerating continuous step |
| `⏮` / `⏭` buttons | Tap | Seek previous / next signal (tap again cancels) |
| Decoder tile (Field) | Tap | Tune & start decoder (or stop & return if already active) |
| Map | Drag / Pinch / Tap marker | Pan / Zoom / Select aircraft, vessel, APRS, or satellite |
| Satellite `SIMG` image | Tap | Toggle fit-to-width vs 1:1 pixel scroll |

Minimum touch hit area: **48×48 px** in Field, **36×36 px** for primary toolbar buttons in Simple/Full.

---

## 5. Gamepad Map (ROG Ally / Xbox XInput)

Adapted from SDRStudio `gamepadController.ts` (deadzone `0.20`, cubic stick tuning curve, hold-to-repeat 280 ms / 130 ms). Uses browser Gamepad API where available; Tauri Linux builds add native `/dev/input/js*` bridge. **L3** toggles between **Radio Mode** (direct instrument control) and **UI Focus Mode** (spatial focus ring `[data-gamepad-focused="true"]`).

| Input | Radio Mode | UI Focus Mode / Modals |
| :--- | :--- | :--- |
| **L-Stick X** | Fine → fast continuous frequency tune | Move spatial focus Left / Right |
| **L-Stick Y** | Audio volume up / down | Move spatial focus Up / Down |
| **R-Stick Y** | Filter bandwidth (Full) / Gain (Field) | Scroll active list / panel |
| **D-Pad ◄ / ►** | Step frequency `−` / `+` | Move focus or adjust focused slider |
| **D-Pad ▲ / ▼** | Cycle tuning step size | Move spatial focus Up / Down |
| **LT / RT** | Seek previous / next signal | Seek previous / next signal |
| **LB / RB** | Switch workspace tab (`Tune`/`Decode`/`Map` or `Radio`/`Decoders`/`Map`/`History`) | Switch workspace tab |
| **A** | Start / Stop receiver | Activate / toggle focused control |
| **B** | Mute / Unmute audio (if decoder owns tuner in Decode tab: Stop → Radio) | Close modal / exit UI Focus Mode |
| **X** | Cycle demod mode (`NFM`/`WFM`/`AM`/`USB`/`LSB`/`CW`) | Cycle demod mode |
| **Y** | Toggle quick bookmark (Tune) / Toggle active decoder (Decode) | Toggle quick bookmark |
| **View (⧉)** | Command Palette (Full) / Switch Level (Field) | Close overlay |
| **Menu (☰)** | Open Settings / Server drawer | Close drawer |
| **L3** | Enter UI Focus Mode | Return to Radio Mode |
| **R3** | Toggle Gamepad Map overlay | Toggle Gamepad Map overlay |

---

## 6. Keyboard Shortcuts

All single-key shortcuts are ignored when focus is inside `<input>`, `<textarea>`, `<select>`, or `contentEditable`, or when modals are open. **`Shift+←` / `Shift+→` = Seek is preserved identically across all levels.**

| Shortcut | Action | Levels |
| :--- | :--- | :--- |
| `←` / `→` | Step frequency `−` / `+` by selected step | All |
| `Shift+←` / `Shift+→` | **Seek** previous / next signal (press again to cancel) | All |
| `↑` / `↓` (VFO focused) | Step frequency `+` / `−` (`Shift` = 10× step) | All |
| `M` | Mute / Unmute audio | All |
| `Space` | Start / Stop receiver | Full, Simple |
| `F` | Focus direct frequency entry | Full, Simple |
| `Ctrl/Cmd+K` | Toggle Command Palette | Full |
| `1`–`7` | Select demod mode (`NFM WFM AM SAM USB LSB CW`) | Full |
| `B` | Save / toggle bookmark at current frequency | Full |
| `Z` | Freeze / Resume waterfall | Full, Simple |
| `A` | Auto dB range on waterfall | Full, Simple |
| `R` | Toggle SigMF IQ recording | Full |
| `G` | Switch to `Radio` / `Decoders` / `Map` / `History` (`Alt+1..4`) | Full |
| `F11` | Toggle Fullscreen | Full, Field |
| `Esc` | Dismiss error / close modal / cancel seek / blur focus | All |

---

## 7. Design Tokens

### 7.1 Colors (Dark Default + Light Mode)

| Token | Dark (Default) | Light | Role |
| :--- | :--- | :--- | :--- |
| `--bg-chassis` | `#0d1014` | `#f2f1ed` | App background, matches CQ mark plate |
| `--bg-panel` | `#14181f` | `#ffffff` | Panels, topbar, inspector dock |
| `--bg-well` | `#0a0d11` | `#e7e5de` | Recessed VFO readout, inputs, meter tracks |
| `--bg-hover` | `#1c222c` | `#eeece6` | Interactive hover surface |
| `--border` | `#252c38` | `#d8d5cc` | Standard 1 px panel border |
| `--border-strong` | `#364050` | `#beb9ad` | Focused / active borders |
| `--ink-primary` | `#f0f2f5` | `#14171c` | Primary text, VFO digits |
| `--ink-secondary` | `#a4aebd` | `#4c5360` | Labels, secondary data |
| `--ink-muted` | `#6e7888` | `#6f7683` | Units, metadata, disabled |
| `--accent` | `#e89c30` | `#c77810` | CQ official amber needle: active lock, primary focus |
| `--accent-soft` | `rgba(232,156,48,0.14)` | `rgba(199,120,16,0.12)` | Active chips, selected rows |
| `--accent-ink` | `#f5b85c` | `#8f5104` | High-contrast amber text |
| `--rf-cyan` | `#38bdf8` | `#0284c7` | Spectrum trace, VFO 1 passband, ADS-B markers |
| `--rf-teal` | `#2dd4bf` | `#0d9488` | Secondary VFO / AIS markers |
| `--ok` | `#4ade80` | `#15803d` | Connected, LIVE, decoder ON |
| `--warn` | `#fbbf24` | `#b45309` | Simulated, Recording, Sweep, Reconnecting |
| `--danger` | `#f87171` | `#b91c1c` | Error, CLIP, Data loss, REC IQ active |
| `--sat-purple` | `#a855f7` | `#7e22ce` | Satellite orbit & markers |
| `--scope-bg` | `#080a0d` | `#0c0f14` | Spectrum & waterfall canvas (always dark) |

### 7.2 Typography, Spacing & Radii

- **Sans**: `ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif`
- **Mono (tabular)**: `ui-monospace, "SF Mono", Menlo, Consolas, monospace` with `font-variant-numeric: tabular-nums` on **all** frequencies, dBFS, SNR, altitudes, speeds, timers, and byte rates.
- **Type Scale**: `10px` (micro caps / status), `11px` (controls / table headers), `12px` (body / table cells), `14px` (Full VFO digits), `20px` (Simple VFO readout), `28–36px` (Field hero frequency).
- **Spacing**: `4px` base grid (`4 / 6 / 8 / 12 / 16px`). Panel padding `8–12px` (Full/Simple), `12px` (Field).
- **Radii**: `--radius-sm: 3px` (buttons, inputs, badges), `--radius-md: 6px` (panels, cards), `--radius-lg: 10px` (Field touch cards), `999px` (status pills).

---

## 8. Implementation Plan

Tasks start at `U2` (this design spec & mockups = `U1`). Shared foundations come first; independent tasks in the same wave can run in parallel.

| ID | Task | Depends On | Scope & Acceptance Criteria |
| :--- | :--- | :---: | :--- |
| **U2** | **Design Tokens, Dark/Light Theme & Honest dBFS Meter** | — | Replace `styles.css` root palette with Section 7 tokens (Dark default + Light mode toggle + preserve Yaesu/custom CSS loader). Remove `dbToSUnit()` from `SMeter.tsx` so meter displays `dBFS`, peak hold, squelch tick, `SNR dB`, and `CLIP` only. **AC**: zero `S1..S9` strings in UI; Dark/Light switch persists in `localStorage`; existing unit tests updated and green. |
| **U3** | **Bridge Client RPC Coverage & Multi-VFO / Recording / Sweep APIs** | — | Extend `src/bridge/client.ts` with typed methods for backend-ready RPCs: `selectSource`, `refreshDevices`, `vfoCreate/Remove/Select/SetBandwidth`, `setDeemphasis`, `recorderStart/Stop`, `sigmfStart/Stop/Load`, `recordingsList`, `replayConfigure/DumpLast`, `sweepStart/Status`, `windowWatch`, `historyQuery`, `SCON` callback, plus `LoRa.syncWord`. **AC**: unit tests covering encode/decode & error handling for every new method against `cq-protocol`. |
| **U4** | **Complexity Level State, Persistence & Ownership Model** | U2 | Add `uiLevel` (`full`/`simple`/`field`) store with viewport auto-default, `?ui=` query override, `localStorage` persistence, and topbar level switcher. Refactor `lib/activity.ts` so Tuner Ownership (`owner`, `locked`, `inSpan(decoder, state)`, `browsing`) is explicit and shared across all 3 levels without dropping WS or waterfall state on level switch. **AC**: switching levels keeps WS/audio/decoders live; `inSpan` accurately separates concurrent in-span start from retune-required switch. |
| **U5** | **Simple Level UI Polish** | U2, U4 | Apply UI v2 layout to Simple mode: ownership lock strip (`LOCKED BY ...` + `Return to Radio`), `●` live-owner dot on tabs, `Viewing` vs `Tune & Decode` state on Satellite/history tabs, AGC toggle alongside RF Gain, `Inferno` colormap preset. **AC**: Playwright visual check at 1440×900 in Radio, ADS-B, Satellite, Offline states; zero helper prose; `Shift+←/→` seek preserved. |
| **U6** | **Full Level — Tactile VFO, Upgraded Spectrum/Waterfall & Bandplans** | U2, U3, U4 | Build digit-scrubbable TopBar VFO readout, bundle `bandplans/*.toml` as static JSON for band strip/overlays, add Spectrum Peak Hold, Phosphor persistence, Δf/Δt Caliper, client zoom/pan, draggable VFO passband + multi-VFO tags, and SigMF annotation bands. **AC**: drag/wheel per digit tunes accurately; caliper computes exact Δf/Δt; zero allocations per frame regression. |
| **U7** | **Full Level — 3-Tab Inspector Dock & Recording/Sweep Controls** | U3, U4, U6 | Build 300 px right dock (`Radio` with BW slider, De-emphasis, AGC, Sample Rate, Multi-VFO list; `Memory` with renameable bookmarks, `sweep.start`/`stop`, `window.watch`; `System` with Source switch, FFT Size/Window/Rate, Floor/Ceiling sliders, WAV/SigMF record, Replay 15–60 s dump, Recordings list & load, `rigctl` status) + 26 px StatusBar. **AC**: every control invokes real `serve` RPC and reflects server errors cleanly; unimplemented DSP toggles are omitted or clearly unavailable (never fake). |
| **U8** | **Full Level — Decoders Workspace, Unified Map, History & `⌘K` Palette** | U3, U4, U6 | Build `Decoders` view (left rail with `ON`/`IN SPAN`/`RETUNE`/`OOR` badges, ≤4 concurrent in-span decoders, LoRa syncWord, `SCON` constellation canvas, collapsible bottom spectrum strip), unified `Map` tab (all geo layers + range rings + SGP4 pass panel), `History` tab (`history.query` messages/signals/pictures/coverage + recordings), and `Ctrl/Cmd+K` Command Palette + full keyboard shortcuts. **AC**: concurrent in-span decoding works without retuning; `History` displays monitored coverage gaps honestly. |
| **U9** | **Field Level — Phone (390×844) & ROG Ally (1280×720) Touch UI** | U2, U3, U4 | Build `FieldShell` with auto Thin-Stream default, ≥48 px touch targets, 3-tab bottom nav (portrait) / 72 px left rail + 2-column split (landscape), Hero VFO + dBFS meter + compact tap-to-tune waterfall, 1-tap `REC IQ`, explicit decoder ownership grid, and full-bleed Field Map. **AC**: Playwright tests at 390×844 and 1280×720 with zero horizontal overflow, zero clipping, all controls ≥48 px. |
| **U10** | **Gamepad Controller Engine & HUD (Browser + Tauri Linux)** | U4, U9 | Port `gamepadController.ts` + `GamepadHud` to CQ Studio (Radio Mode + L3 UI Focus Mode + R3 map overlay + bottom hint bar in Field/Full) following Section 5 map. Add optional Tauri Rust `/dev/input/js*` reader command in `src-tauri` for Linux WebKit2GTK. **AC**: unit tests for deadzone, stick curve, repeat timing, spatial focus; works in Field and Full without interfering with keyboard. |
| **U11** | **Backend Follow-ups (Optional / Parallel Track)** | — | Wire `cq-dsp::dnr` (Wiener DNR) and `radio.setDsp` (`nb`, `fmnr`, `highPass`) in `cq-sentinel serve`; add `frontend.configure` DC block / IQ invert; add expanded satellite TLE + Doppler tracking RPC; expose `weak` over RPC. **AC**: existing `serve` RPCs return `ok: true` and unlock gated Full controls. |

Parallel execution graph:
- **Wave 1**: `U2` ‖ `U3` ‖ `U11`
- **Wave 2**: `U4` (after `U2`)
- **Wave 3**: `U5` ‖ `U6` ‖ `U9` (all parallel after `U4` + `U3`)
- **Wave 4**: `U7` ‖ `U8` (after `U6`) ‖ `U10` (after `U9`)
