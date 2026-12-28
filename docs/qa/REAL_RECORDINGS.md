# Decoders against off-air recordings (2026-12-28)

`cq-sentinel decode --input` on the files in [`fixtures/ATTRIBUTION.md`](../../fixtures/ATTRIBUTION.md).
ADS-B, AIS, DMR and LoRa were also replayed through `serve --loop`; ADS-B, AIS and DMR
produced frames there, and LoRa once `decoders.setEnabled` takes `spreadingFactor` and
`bandwidthHz` (W42). Reference decoders: dump1090 (output published with
the capture), multimon-ng (run here), and the gnuais, jt9 and acarsdec results published by
the WaveShark project (not re-run here).

| Decoder | Recording | CQ | Reference | Verdict |
| :--- | :--- | :--- | :--- | :--- |
| ADS-B | `adsb-dublin`, 10 s I/Q | 4661 frames, 58 addresses; 658 of 672 distinct DF17 | dump1090: 4091 frames | **Works**; 6 frames name 2 addresses the reference never proves (probably false) |
| ADS-B | `adsb-indoor`, 4 s I/Q | 61 frames; 10 of 10 DF17; 19 of 40 distinct frames | dump1090: 89 frames, 40 distinct | **Works**, weak on short replies; 4 frames of address `408053` are probably false |
| AIS | `ais-nijmegen`, 44 s I/Q | 61 messages, 19 vessels; every position is within 7 km of Nijmegen (W43; before: 8) | gnuais: 12 frames; WaveShark: 24, 9 vessels | **Works** |
| FT8 | `ft8-audio` | 19 messages, all in jt9's list | jt9: 22 | **Works** (audio) |
| ACARS | `acars-audio`, 4 channels | 7 messages, registrations and labels match; flight identifier on the 6 downlinks, none on the uplink | acarsdec: 7 | **Works** (audio) |
| APRS / AX.25 | `packet-natrij-audio` | 1 packet with position | multimon-ng: same | **Works** (audio) |
| APRS / AX.25 | `packet-stardado-audio` | the one information frame | multimon-ng: same, plus two control frames | **Works** (audio) |
| POCSAG 2400 | `pocsag-2400-audio` | exact message | multimon-ng: same | **Works** (audio) |
| POCSAG 1200 | `pocsag-1200-audio` | the whole message at address 273040 | multimon-ng: same, plus a tone-only page (671968) that CQ does not report | **Works** (audio) |
| POCSAG 512 | `pocsag-512-audio` | `512 B SIDE ZZZZZZ` at 273040 | multimon-ng: same | **Works** (audio) |
| DMR | `dmr-hotspot`, I/Q | 3 LC headers, 10 voice superframes, terminator; colour code 1, talkgroup 9, ID 1234567 | capture: talkgroup 9, ID 1234567 | **Works** (no voice audio). The transmission is FM-inverted and about 3.2 times the nominal deviation; CQ measures both on each sync word |
| LoRa | `lora-meshtastic-a/b/c`, I/Q | with `--sf 11 --bw 250000 --sync-word 0x2B`: all three, CRC valid. Nothing at the default SF7/125 kHz | Meshtastic, SF11, 250 kHz | **Works** when told the settings (W42); they are not detected. (c) needs `--freq 869525000` |
| none | `fm-broadcast`, `nfm-pmr446` | | | Spectrum and audio only; audio not checked by ear |

Audio-only rows check the bit-level decoder, not CQ's I/Q front end. `serve` cannot replay
them: it takes I/Q only, and none was synthesised from audio.

Recordings are replayed by `serve` at real time. On the 2-core build host, under load from
another build (load average about 11), the dense Dublin capture lost about 40% of decoder
blocks in `serve`.

A DMR voice sync is the exact complement of the data sync, so polarity is only known once a
header, terminator or control block passes its checksum. A receiver that joins an inverted
transmission after its header reports the voice bursts as data until the terminator.
