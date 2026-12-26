# Audio fixtures

8-bit mono WAV, used by `tests/decode_iq.rs`. The tests modulate them onto an IQ carrier
themselves, so no CQ encoder is involved in what the decoders have to read.

| File | Source |
|---|---|
| `aprs_gen_packets.wav` | Dire Wolf 1.7 `gen_packets -r 22050 -8 -o aprs_gen_packets.wav` (its four built-in packets) |
| `ft8_ft8sim.wav` | WSJT-X 2.7.0-rc3 `ft8sim`, "CQ EA4URE IN80" at 1500 Hz, SNR -10 dB; first 13.5 s, requantized to 8 bits |
| `ft4_ft4sim.wav` | WSJT-X 2.7.0-rc3 `ft4sim_mult`, "CQ EA4URE IN80" at 2500 Hz, SNR -10 dB; first 6 s, requantized to 8 bits |
| `pocsag.wav` | Standalone numpy encoder written from the POCSAG specification (512, 1200 and 2400 baud). multimon-ng 1.3.0 decodes the same three messages from this file |
