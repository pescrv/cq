# Meteor-M2 LRPT reference signal

A recorded pass, decoded by someone else's software. No CQ code was involved in making it.

- `n2-4_72k_192ksps.cs8`: 0.92 s of Meteor-M N2-4 (72k mode) near the peak of the pass of
  2026-11-21, 19:51:00 UTC. Recorded by Rodean Azari with an RTL-SDR and published in
  [ccsds-meteor-lrpt-receiver](https://github.com/RodeanAzari/ccsds-meteor-lrpt-receiver), commit
  `7893738e`, as `data/samples/2026-11-21T195100Z_meteor-m2-4_2.4s.cu8` (MIT licence, below).
  Changes: the signal was moved from +150 kHz to 0 Hz, low-pass filtered to ±85 kHz, resampled from
  1.024 MS/s to 192 kS/s and requantized to signed 8-bit I/Q. Doppler and tuning error (-2.7 kHz)
  are untouched.
- `n2-4_72k_satdump.cadu`: the frames SatDump 1.2.2 decoded from that part of the recording, from
  `data/samples/2026-11-21T195100Z_satdump.cadu` in the same repository. Derandomized; parity
  included.
- `n2-4_lines.cadu`: 26 consecutive frames of Meteor-M N2-4 (72k mode), enough for two complete
  lines of the picture, from the pass of 2026-12-26, 13:50 UTC. Received by the CQ project on
  137.9 MHz and decoded by SatDump; the format is that of the file above.
- `n2-4_lines_satdump.grey`: those two lines as SatDump drew them, cut from its `MSU-MR-1.png`,
  `-2.png` and `-4.png`: for each of the three channels, 16 rows of 1568 pixels, one byte each.

## What is verified

| | Evidence |
|---|---|
| 72k mode, strong signal | This recording. The full 2.4 s give the same 20 frames as SatDump |
| 72k mode, weak signal, carrier and clock errors | Synthetic only: CQ's own modulator here, [lrpt-encoder](https://github.com/ktauchathuranga/lrpt-encoder) by hand |
| 80k mode (interleaved) | Synthetic only. The same signal format was accepted by [meteor_decode](https://github.com/dbdexter-dev/meteor_decode) by hand |
| Picture | The two lines above in the tests: every pixel within 1 of SatDump |
| Pictures of a complete pass | By hand, from the frames SatDump decoded: 9855 of 9855 image packets drawn, every pixel received by both within 1 |
| 120 s of a pass, from IQ to picture | By hand: 99.93%, 99.95% and 99.97% of the pixels of channels 1, 2 and 4 received by both are within 2 of SatDump; the others are in five packets that SatDump cut short when it lost a frame |
| A complete pass from IQ, rise to set | **Not verified** |

## Licence of the recording

MIT License, Copyright (c) 2026 Rodean Azari

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction,
including without limitation the rights to use, copy, modify, merge, publish, distribute,
sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT
NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT
OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
