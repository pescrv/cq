# LoRa reference vectors

Neither file was made with CQ's encoder.

- `gr_lora_sdr_symbols.txt`: chirp values printed by the transmit blocks of
  [gr-lora_sdr](https://github.com/tapparelj/gr-lora_sdr) (EPFL), commit `862746dd`:
  `whitening → header → add_crc → hamming_enc → interleaver → gray_demap`. SF7–SF12, CR 4/5–4/8,
  with and without CRC, 125 kHz.
- `rn2483_sf7_cr48_1msps.cs8`: first packet of `usrp-868.1-sf7-cr4-bw125-crc-0.sigmf-data` by
  Pieter Robyns (CC0), <https://research.edm.uhasselt.be/probyns/lora/>. A Microchip RN2483
  (SX1276) recorded with a USRP on 2017-09-07: 1 MS/s, centre 868.0 MHz, signal at 868.1 MHz,
  payload `deadbeef`. Cut out and requantized from `cf32` to 8-bit I/Q; otherwise untouched.
