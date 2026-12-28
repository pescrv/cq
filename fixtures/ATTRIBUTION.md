# Off-air recordings

Recordings used to demo CQ Studio and to check decoders. None is committed:
`python3 scripts/fetch_fixtures.py` downloads them into `/mnt/data/cq/fixtures` (or
`--dir` / `CQ_FIXTURES`), one directory each, and refuses a file whose SHA-256 differs
from [`recordings.json`](recordings.json), which also holds each URL. Audio-only sources
need `ffmpeg`. Licences were read at the source on 2026-12-28.

Changes made by the script: decompression; signed to unsigned 8-bit I/Q (exact) for
`nfm-pmr446`; SigMF metadata written by CQ, with the centre frequency and rate from the
publisher's file name; audio converted to mono WAV, one file per ACARS channel.

| ID | What | Author | Licence | Source |
| :--- | :--- | :--- | :--- | :--- |
| `adsb-indoor`, `adsb-dublin` | I/Q, ADS-B | [WaveShark](https://github.com/v0l/waveshark) | CC BY 4.0 | [licence][ws] |
| `ais-nijmegen` | I/Q, AIS | WaveShark | CC BY 4.0 | [licence][ws] |
| `dmr-hotspot` | I/Q, DMR | WaveShark | CC BY 4.0 | [licence][ws] |
| `lora-meshtastic-a`, `-b`, `-c` | I/Q, LoRa | WaveShark | CC BY 4.0 | [licence][ws] |
| `fm-broadcast`, `nfm-pmr446` | I/Q, no CQ decoder | WaveShark | CC BY 4.0 | [licence][ws] |
| `acars-audio` | audio | Thierry Leconte, [acarsdec](https://github.com/TLeconte/acarsdec/tree/339f63eb91a890cfe5b199ad70814cfe86702d1e) `test.wav` | LGPL-2.0-only (repository) | [licence](https://github.com/TLeconte/acarsdec/blob/339f63eb91a890cfe5b199ad70814cfe86702d1e/LICENSE) |
| `ft8-audio` | audio | [WSJT-X](https://github.com/WSJTX/wsjtx/tree/00b0e4c1c92ff409bcce633a241409441a010340/samples/FT8) developers | GPL-3.0 (repository) | [licence](https://github.com/WSJTX/wsjtx/blob/00b0e4c1c92ff409bcce633a241409441a010340/COPYING) |
| `pocsag-512-audio`, `-1200-`, `-2400-` | audio | Wikimedia Commons user CubeTunnel | Public domain ("PD-ineligible") | [512](https://commons.wikimedia.org/wiki/File:POCSAG_sample_-_512_bps.flac), [1200](https://commons.wikimedia.org/wiki/File:POCSAG_sample_-_1200_bps.flac), [2400](https://commons.wikimedia.org/wiki/File:POCSAG_sample_-_2400_bps.flac) |
| `packet-stardado-audio` | audio | Denis Apel (Stardado) | [CC BY-SA 2.0 DE](https://creativecommons.org/licenses/by-sa/2.0/de/) | [file](https://commons.wikimedia.org/wiki/File:Packet-radio-simple-stardado.ogg) |
| `packet-natrij-audio` | audio | Natrij (author "assumed" by Commons) | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) | [file](https://commons.wikimedia.org/wiki/File:AFSK_1200_baud.ogg) |

[ws]: https://github.com/v0l/waveshark/blob/28089d7a14baffbdf275f37d3df299adcf2b3fe0/testdata/LICENSE.md

The WaveShark captures name real aircraft, vessels and radio nodes. The CC BY credit is
"IQ recording by the WaveShark project, https://github.com/v0l/waveshark, CC BY 4.0".

## Not used

- WaveShark's re-hosted SDRangel and Signal Identification Wiki files (they include the
  only APT, VOR and AX.25 I/Q found): no licence stated.
- [Voyager 1 at the Allen Telescope Array](https://zenodo.org/records/4521217) (CC BY 4.0):
  the first 20 s of antenna 1a X show no carrier above noise, even in 1 Hz bins. It needs
  long integration with drift correction (roadmap, weak signals).
- No licensed recording was found for CW, VOR, NOAA APT, FT4 or Meteor LRPT.
