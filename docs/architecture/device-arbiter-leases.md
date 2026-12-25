# DeviceArbiter & Hardware Lease Model

> Engineering note for `cq-engine` ([`lib.rs`](../../crates/cq-engine/src/lib.rs), [`watch.rs`](../../crates/cq-engine/src/watch.rs)) and `cq-protocol` ([`lib.rs`](../../crates/cq-protocol/src/lib.rs)), fulfilling [`docs/OSS_STRATEGY.md`](../OSS_STRATEGY.md) §9.

## 1. The Single-LO Physical Constraint

A single-tuner SDR (e.g., RTL-SDR Blog V4) has **one local oscillator (LO)** and a finite alias-free instantaneous bandwidth (~2 MHz usable at `2.4 MSPS`). It cannot simultaneously tune 1090 MHz ADS-B and 137.9 MHz satellite LRPT.

`DeviceArbiter` makes this physical constraint explicit in software rather than silently fighting over hardware handles across CLI, UI, MCP, and autonomous background jobs.

## 2. Two-Level Ownership: `HardwareLease` + `VfoSlice`

```text
Physical Device (1 LO)
 └── HardwareLease (exclusive: owner, priority, center_freq_hz, sample_rate_hz)
      ├── VfoSlice #1 (shared, zero-retune inside ±0.42 * Fs)
      ├── VfoSlice #2 (shared, zero-retune inside ±0.42 * Fs)
      └── VfoSlice #N ...
```

### Level 1: Exclusive `HardwareLease` Priorities

Defined in [`crates/cq-protocol/src/lib.rs`](../../crates/cq-protocol/src/lib.rs):

| Priority | Variant | Value | Typical Holder |
| :--- | :--- | :---: | :--- |
| Highest | `LeasePriority::Tx` | `4` | `TxPipeline` (supervised RF transmit) |
| | `LeasePriority::SatPass` | `3` | `WatchMachine` during an active satellite pass (`AOS <= now < LOS`) |
| | `LeasePriority::Ui` | `2` | Interactive CQ Studio tuning |
| | `LeasePriority::Mcp` | `1` | MCP tool requests (`rf_tune`, `rf_decode`, etc.) |
| Lowest | `LeasePriority::IdleScan` | `0` | Autonomous background `watch` baseline |

Preemption rule in `DeviceArbiter::acquire_lease`:

- If the device is unregistered: returns `ArbiterError::UnknownDevice`.
- If an active lease exists with `priority <= current.priority`: **strictly denied** with `ArbiterError::LeaseDenied { device_id, held_by, held_priority }`. Same-priority callers cannot steal an active lease.
- If `priority > current.priority`: the existing lease and **all attached `VfoSlice`s** are removed, the new lease is installed, and the method returns `Ok((new_lease, Some(preempted_lease)))`.
- Releasing uses `release_lease(device_id, lease_id)` and checks `lease_id` equality so a stale holder can never accidentally release a newer owner's lease.

### Level 2: Free Shared `VfoSlice` Math

Multiple consumers can attach to an active `HardwareLease` with **zero LO retune** whenever the entire requested channel bandwidth lies inside the usable passband (`USABLE_PASSBAND_RATIO = 0.42`):

```text
|freq_hz - center_freq_hz| + bandwidth_hz / 2 <= 0.42 * sample_rate_hz
```

Leaving an 8% guard margin on each edge (`0.50 - 0.42 = 0.08`) avoids anti-alias filter roll-off near Nyquist (`±0.5 * Fs`).

Concrete example (covered by `shared_vfo_slice_allows_in_passband_and_rejects_outside` in [`crates/cq-engine/src/lib.rs`](../../crates/cq-engine/src/lib.rs)):

- Active lease: `center_freq_hz = 145_700_000`, `sample_rate_hz = 2_048_000`.
- Usable half-passband: `0.42 * 2_048_000 = 860_160 Hz` (`144.83984 – 146.56016 MHz`).
- `r7-ed5yaq` (`145_775_000 Hz`, `bw = 12_500 Hz`): `75_000 + 6_250 = 81_250 <= 860_160` -> **accepted**.
- `aprs` (`144_850_000 Hz`, `bw = 12_500 Hz`): `850_000 + 6_250 = 856_250 <= 860_160` -> **accepted**.
- `adsb` (`1_090_000_000 Hz`, `bw = 2_000_000 Hz`): `944_300_000 + 1_000_000 > 860_160` -> **rejected** with `ArbiterError::OutsideUsablePassband`.

## 3. Multi-Dongle Roles

Each registered `DeviceInfo` carries a `DeviceRole` (defined in [`crates/cq-protocol/src/lib.rs`](../../crates/cq-protocol/src/lib.rs)):

| Role | Intent |
| :--- | :--- |
| `DeviceRole::Sentinel` | Dedicated to autonomous `watch` and scheduled satellite passes. |
| `DeviceRole::Interactive` | Reserved for interactive CQ Studio tuning. |
| `DeviceRole::Shared` | Available to any consumer via `DeviceArbiter` priority rules. |

Multi-dongle deployments eliminate contention between interactive browsing and autonomous capture without changing the arbiter contract.

## 4. 30-Second `SatPass` Pre-Warning & Preemption Lifecycle

Implemented in [`crates/cq-engine/src/watch.rs`](../../crates/cq-engine/src/watch.rs):

- Default lead time: `DEFAULT_SAT_PRE_WARN_SECS = 30.0` (configurable via `WatchConfig::sat_pre_warn_secs`).
- Warning hook: callers can register `UiWarnHook` (invoked with `(&PassWindow, seconds_until_aos)`).

State transitions on each `WatchMachine::tick(arbiter, now_unix_s)`:

1. **Idle baseline:** holds an `IdleScan` (`0`) lease on `idle_center_freq_hz`.
2. **Pre-warning window (`0 < aos_unix_s - now_unix_s <= sat_pre_warn_secs`):**
   - Transitions state to `WatchState::SatPreWarn { lease_id, pass, seconds_until_aos }`.
   - Deduplicates by `(pass.norad_id, pass.aos_unix_s.round() as u64)` in `warned_passes`.
   - On first entry, fires `ui_warn_hook` (if attached) and emits `WatchEventKind::SatPreWarn` to the structured JSONL event log.
3. **Pass start (`aos_unix_s <= now_unix_s < los_unix_s`):**
   - Calls `arbiter.acquire_lease(..., LeasePriority::SatPass, freq_hz, sat_sample_rate_hz)`, cleanly preempting any `IdleScan`, `Mcp`, or `Ui` lease.
   - Transitions to `WatchState::SatPassActive { lease_id, pass, preempted_owner }` and emits `WatchEventKind::SatPassPreempted`.
4. **Pass end (`now_unix_s >= los_unix_s`):**
   - Releases the `SatPass` lease by `lease_id`, re-acquires `IdleScan` on `idle_center_freq_hz` (best-effort if a higher-priority holder such as `Tx` is active), and emits `WatchEventKind::SatPassCompleted`.
5. **Shutdown (`stop`):**
   - Releases any held lease by `lease_id` and transitions to `WatchState::Idle`.
