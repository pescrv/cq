import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  CqBridgeClient,
  decodeBridgeBinaryFrame,
  decodeSaud,
  decodeScon,
  decodeSfft,
  decodeSimg,
  decodeSmtr,
  decodeThinStreamPacket,
} from "../src/bridge/client.ts";

/** Parse whitespace-separated hex bytes into a Uint8Array. */
function hexToBytes(hex) {
  const clean = hex.replace(/\s+/g, "");
  assert.equal(clean.length % 2, 0, "hex string must have even length");
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i += 1) {
    out[i] = Number.parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

/** Wrap a payload in a non-zero-offset subarray to verify byteOffset handling. */
function withLeadingPadding(bytes, pad = 7) {
  const backing = new Uint8Array(bytes.byteLength + pad + 5);
  backing.fill(0xaa);
  backing.set(bytes, pad);
  return backing.subarray(pad, pad + bytes.byteLength);
}

/** Build a 16-byte Thin-Stream BinaryFrameHeader envelope around `payload`. */
function wrapThinStream(tag, sequence, payload, version = 1, flags = 0) {
  const out = new Uint8Array(16 + payload.byteLength);
  for (let i = 0; i < 4; i += 1) {
    out[i] = tag.charCodeAt(i);
  }
  const view = new DataView(out.buffer);
  view.setUint16(4, version, true);
  view.setUint16(6, flags, true);
  view.setUint32(8, sequence, true);
  view.setUint32(12, payload.byteLength, true);
  out.set(payload, 16);
  return out;
}

/** Encode a valid SIMG tile matching `crates/cq-protocol/src/frames.rs`. */
function encodeSimg({ width, rowIndex, rowCount, channels, flags, seq, timestampMs, pixels }) {
  const out = new Uint8Array(32 + pixels.byteLength);
  out.set([0x53, 0x49, 0x4d, 0x47], 0); // "SIMG"
  const view = new DataView(out.buffer);
  view.setUint32(4, width, true);
  view.setUint32(8, rowIndex, true);
  view.setUint32(12, rowCount, true);
  view.setUint16(16, channels, true);
  view.setUint16(18, flags, true);
  view.setUint32(20, seq, true);
  view.setBigUint64(24, BigInt(timestampMs), true);
  out.set(pixels, 32);
  return out;
}

/**
 * Canonical hex vectors copied verbatim from `docs/studio/BRIDGE_PROTOCOL_VECTORS.md`.
 */
const VECTORS = {
  // Section 2.1: SFFT (48 B)
  SFFT: hexToBytes(
    "53 46 46 54 04 00 00 00 00 00 00 c0 4e 58 a1 41" +
      "00 00 00 00 00 40 3f 41 00 00 f0 c2 00 00 20 c1" +
      "00 00 bf c2 00 80 a0 c2 00 00 28 c2 00 00 b4 c2",
  ),
  // Section 2.2: SAUD (28 B)
  SAUD: hexToBytes(
    "53 41 55 44 80 bb 00 00 02 00 03 00 63 00 00 00" +
      "18 fc e8 03 00 00 f4 01 0c fe ff 7f",
  ),
  // Section 2.3: SMTR (20 B)
  SMTR: hexToBytes(
    "53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a" + "00 00 c2 41",
  ),
  // Section 2.4: SCON (32 B)
  SCON: hexToBytes(
    "53 43 4f 4e 02 00 00 00 00 00 68 41 03 00 00 00" +
      "f4 fd 34 3f f4 fd 34 3f f4 fd 34 bf f4 fd 34 3f",
  ),
  // Section 2.5: SIMG (56 B)
  SIMG: hexToBytes(
    "53 49 4d 47 04 00 00 00 0c 00 00 00 02 00 00 00" +
      "03 00 01 00 37 00 00 00 80 d7 ff fe 93 01 00 00" +
      "00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f" +
      "10 11 12 13 14 15 16 17",
  ),
  // Section 3.1: Generic Thin-Stream envelope (20 B)
  THIN_GENERIC: hexToBytes(
    "53 46 46 54 01 00 00 00 0c 00 00 00 04 00 00 00" + "01 02 03 04",
  ),
  // Section 3.1: Wrapped SMTR frame (36 B, seq=7, payload_len=20)
  THIN_SMTR: hexToBytes(
    "53 4d 54 52 01 00 00 00 07 00 00 00 14 00 00 00" +
      "53 4d 54 52 00 00 40 3f 00 00 94 c1 6f 12 83 3a" +
      "00 00 c2 41",
  ),
};

describe("canonical binary frame vectors", () => {
  it("decodes SFFT vector with exact field parity", () => {
    assert.equal(VECTORS.SFFT.byteLength, 48);
    const frame = decodeSfft(VECTORS.SFFT);
    assert.equal(frame.magic, "SFFT");
    assert.equal(frame.binCount, 4);
    assert.equal(frame.centerFreqHz, 145_500_000.0);
    assert.equal(frame.sampleRateHz, 2_048_000.0);
    assert.equal(frame.minDb, -120.0);
    assert.equal(frame.maxDb, -10.0);
    assert.ok(frame.bins instanceof Float32Array);
    assert.deepEqual(Array.from(frame.bins), [-95.5, -80.25, -42.0, -90.0]);

    assert.deepEqual(decodeBridgeBinaryFrame(VECTORS.SFFT.buffer.slice(0)), frame);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(VECTORS.SFFT)), frame);
  });

  it("decodes canonical SFFT u8 vector (raw and Thin-Stream wrapped) and rejects malformed u8", () => {
    const sfftU8 = hexToBytes(
      "53 46 46 54 04 00 00 80 00 00 00 c0 4e 58 a1 41" +
        "00 00 00 00 00 40 3f 41 00 00 dc c2 00 00 20 c1" +
        "00 80 ff ff",
    );
    assert.equal(sfftU8.byteLength, 36);
    const decoded = decodeSfft(sfftU8);
    assert.equal(decoded.magic, "SFFT");
    assert.equal(decoded.encoding, "u8");
    assert.equal(decoded.binCount, 4);
    assert.equal(decoded.centerFreqHz, 145_500_000.0);
    assert.equal(decoded.sampleRateHz, 2_048_000.0);
    assert.equal(decoded.minDb, -110.0);
    assert.equal(decoded.maxDb, -10.0);
    assert.ok(Math.abs(decoded.bins[0] - -110.0) < 1e-4);
    assert.ok(Math.abs(decoded.bins[1] - (-110.0 + (128 * 100.0) / 255.0)) < 1e-4);
    assert.ok(Math.abs(decoded.bins[2] - -10.0) < 1e-4);
    assert.ok(Math.abs(decoded.bins[3] - -10.0) < 1e-4);

    const wrapped = wrapThinStream("SFFT", 42, sfftU8);
    const unwrapped = decodeBridgeBinaryFrame(wrapped);
    assert.deepEqual(unwrapped, decoded);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(sfftU8)), decoded);

    // Reject truncated u8 payload.
    assert.throws(() => decodeSfft(sfftU8.subarray(0, sfftU8.byteLength - 1)), /truncated/);

    // Reject binCount == 0 with u8 flag.
    const zeroBins = sfftU8.slice(0, 32);
    new DataView(zeroBins.buffer).setUint32(4, 0x8000_0000, true);
    assert.throws(() => decodeSfft(zeroBins), /binCount/);

    // Reject maxDb <= minDb.
    const badRange = sfftU8.slice();
    const badView = new DataView(badRange.buffer);
    badView.setFloat32(24, -10.0, true);
    badView.setFloat32(28, -20.0, true);
    assert.throws(() => decodeSfft(badRange), /maxDb > minDb/);
  });

  it("decodes SAUD vector with exact field parity", () => {
    assert.equal(VECTORS.SAUD.byteLength, 28);
    const frame = decodeSaud(VECTORS.SAUD);
    assert.equal(frame.magic, "SAUD");
    assert.equal(frame.sampleRateHz, 48_000);
    assert.equal(frame.channels, 2);
    assert.equal(frame.frames, 3);
    assert.equal(frame.seq, 99);
    assert.ok(frame.pcm instanceof Int16Array);
    assert.deepEqual(Array.from(frame.pcm), [-1000, 1000, 0, 500, -500, 32767]);

    assert.deepEqual(decodeBridgeBinaryFrame(VECTORS.SAUD.buffer.slice(0)), frame);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(VECTORS.SAUD)), frame);
  });

  it("decodes SMTR vector with exact field parity", () => {
    assert.equal(VECTORS.SMTR.byteLength, 20);
    const frame = decodeSmtr(VECTORS.SMTR);
    assert.deepEqual(frame, {
      magic: "SMTR",
      peakMag: 0.75,
      rmsDbfs: -18.5,
      clipRatio: Math.fround(0.001),
      vfoSnrDb: 24.25,
    });

    assert.deepEqual(decodeBridgeBinaryFrame(VECTORS.SMTR.buffer.slice(0)), frame);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(VECTORS.SMTR)), frame);
  });

  it("decodes SCON vector with exact field parity", () => {
    assert.equal(VECTORS.SCON.byteLength, 32);
    const frame = decodeScon(VECTORS.SCON);
    assert.equal(frame.magic, "SCON");
    assert.equal(frame.count, 2);
    assert.equal(frame.snrDb, 14.5);
    assert.equal(frame.flags, 3);
    assert.deepEqual(frame.points, [
      { i: Math.fround(0.707), q: Math.fround(0.707) },
      { i: Math.fround(-0.707), q: Math.fround(0.707) },
    ]);

    assert.deepEqual(decodeBridgeBinaryFrame(VECTORS.SCON.buffer.slice(0)), frame);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(VECTORS.SCON)), frame);
  });

  it("decodes SIMG vector with exact field parity", () => {
    assert.equal(VECTORS.SIMG.byteLength, 56);
    const frame = decodeSimg(VECTORS.SIMG);
    assert.equal(frame.magic, "SIMG");
    assert.equal(frame.width, 4);
    assert.equal(frame.rowIndex, 12);
    assert.equal(frame.rowCount, 2);
    assert.equal(frame.channels, 3);
    assert.equal(frame.flags, 0x0001);
    assert.equal(frame.isFinalTile, true);
    assert.equal(frame.seq, 55);
    assert.equal(frame.timestampMs, 1_735_150_000_000);
    assert.deepEqual(
      Array.from(frame.pixels),
      Array.from({ length: 24 }, (_, idx) => idx),
    );

    assert.deepEqual(decodeBridgeBinaryFrame(VECTORS.SIMG.buffer.slice(0)), frame);
    assert.deepEqual(decodeBridgeBinaryFrame(withLeadingPadding(VECTORS.SIMG)), frame);
  });

  it("decodes generic Thin-Stream envelope vector", () => {
    assert.equal(VECTORS.THIN_GENERIC.byteLength, 20);
    const pkt = decodeThinStreamPacket(VECTORS.THIN_GENERIC);
    assert.equal(pkt.tag, "SFFT");
    assert.equal(pkt.version, 1);
    assert.equal(pkt.flags, 0);
    assert.equal(pkt.sequence, 12);
    assert.equal(pkt.payloadLen, 4);
    assert.deepEqual(Array.from(pkt.payload), [0x01, 0x02, 0x03, 0x04]);
    assert.deepEqual(decodeThinStreamPacket(withLeadingPadding(VECTORS.THIN_GENERIC)), pkt);
  });

  it("unwraps canonical Thin-Stream SMTR vector and all wrapped frame types", () => {
    assert.equal(VECTORS.THIN_SMTR.byteLength, 36);
    const pkt = decodeThinStreamPacket(VECTORS.THIN_SMTR);
    assert.equal(pkt.tag, "SMTR");
    assert.equal(pkt.version, 1);
    assert.equal(pkt.flags, 0);
    assert.equal(pkt.sequence, 7);
    assert.equal(pkt.payloadLen, 20);
    assert.deepEqual(pkt.payload, VECTORS.SMTR);

    assert.deepEqual(
      decodeBridgeBinaryFrame(VECTORS.THIN_SMTR),
      decodeSmtr(VECTORS.SMTR),
    );

    for (const [tag, raw] of [
      ["SFFT", VECTORS.SFFT],
      ["SAUD", VECTORS.SAUD],
      ["SMTR", VECTORS.SMTR],
      ["SCON", VECTORS.SCON],
      ["SIMG", VECTORS.SIMG],
    ]) {
      const wrapped = wrapThinStream(tag, 42, raw);
      assert.deepEqual(
        decodeBridgeBinaryFrame(wrapped),
        decodeBridgeBinaryFrame(raw),
        `wrapped ${tag} must decode identically to raw ${tag}`,
      );
      assert.deepEqual(
        decodeBridgeBinaryFrame(withLeadingPadding(wrapped)),
        decodeBridgeBinaryFrame(raw),
        `padded wrapped ${tag} must decode identically to raw ${tag}`,
      );
    }
  });
});

describe("binary frame validation and edge cases", () => {
  it("accepts trailing bytes on SFFT/SAUD/SCON/SMTR but rejects them on SIMG and Thin-Stream", () => {
    const withTrailing = (bytes) => {
      const out = new Uint8Array(bytes.byteLength + 4);
      out.set(bytes, 0);
      out.set([0xde, 0xad, 0xbe, 0xef], bytes.byteLength);
      return out;
    };

    assert.deepEqual(decodeSfft(withTrailing(VECTORS.SFFT)), decodeSfft(VECTORS.SFFT));
    assert.deepEqual(decodeSaud(withTrailing(VECTORS.SAUD)), decodeSaud(VECTORS.SAUD));
    assert.deepEqual(decodeSmtr(withTrailing(VECTORS.SMTR)), decodeSmtr(VECTORS.SMTR));
    assert.deepEqual(decodeScon(withTrailing(VECTORS.SCON)), decodeScon(VECTORS.SCON));

    assert.throws(
      () => decodeSimg(withTrailing(VECTORS.SIMG)),
      /SIMG pixel length mismatch: expected 24 B, got 28 B/,
    );
    assert.throws(
      () => decodeThinStreamPacket(withTrailing(VECTORS.THIN_GENERIC)),
      /Thin-Stream payload length mismatch: expected 4 B, got 8 B/,
    );
  });

  it("rejects short buffers and unknown frame magics", () => {
    assert.throws(() => decodeBridgeBinaryFrame(new Uint8Array(0)), /Binary frame too short: 0 B/);
    assert.throws(() => decodeBridgeBinaryFrame(new Uint8Array(2)), /Binary frame too short: 2 B/);
    assert.throws(
      () => decodeBridgeBinaryFrame(new TextEncoder().encode("XXXX1234")),
      /Unknown binary frame magic/,
    );
    assert.throws(() => decodeThinStreamPacket(new Uint8Array(15)), /Thin-Stream packet too short: 15 B/);
    assert.throws(
      () => decodeThinStreamPacket(new TextEncoder().encode("XXXX000000000000")),
      /Invalid Thin-Stream frame magic/,
    );
    assert.throws(
      () => decodeThinStreamPacket(wrapThinStream("SFFT", 1, VECTORS.SFFT, 2)),
      /Unsupported Thin-Stream header version: 2/,
    );
    assert.throws(
      () => decodeThinStreamPacket(wrapThinStream("SFFT", 1, new Uint8Array(4)).subarray(0, 18)),
      /Thin-Stream payload length mismatch: expected 4 B, got 2 B/,
    );
  });

  it("rejects truncated headers, mismatched magic, and truncated payloads", () => {
    assert.throws(() => decodeSfft(VECTORS.SFFT.subarray(0, 31)), /SFFT header truncated/);
    assert.throws(() => decodeSaud(VECTORS.SAUD.subarray(0, 15)), /SAUD header truncated/);
    assert.throws(() => decodeSmtr(VECTORS.SMTR.subarray(0, 19)), /SMTR frame truncated/);
    assert.throws(() => decodeSmtr(new Uint8Array(10)), /SMTR frame truncated: 10 B/);
    assert.throws(() => decodeScon(VECTORS.SCON.subarray(0, 15)), /SCON header truncated/);
    assert.throws(() => decodeSimg(VECTORS.SIMG.subarray(0, 31)), /SIMG header truncated/);

    assert.throws(() => decodeSfft(VECTORS.SCON.slice()), /Expected SFFT magic/);
    assert.throws(() => decodeSaud(new Uint8Array(16)), /Expected SAUD magic/);
    assert.throws(() => decodeSmtr(new Uint8Array(20)), /Expected SMTR magic/);
    assert.throws(() => decodeScon(new Uint8Array(16)), /Expected SCON magic/);
    assert.throws(() => decodeSimg(new Uint8Array(32)), /Expected SIMG magic/);

    // Matches Rust frames::tests::rejects_malformed_and_truncated_frames
    const shortSfft = new Uint8Array(32);
    shortSfft.set([0x53, 0x46, 0x46, 0x54], 0);
    new DataView(shortSfft.buffer).setUint32(4, 10, true);
    assert.throws(() => decodeSfft(shortSfft), /SFFT payload truncated: need 72 B, got 32 B/);

    const shortSaud = new Uint8Array(16 + 2);
    shortSaud.set([0x53, 0x41, 0x55, 0x44], 0);
    const saudView = new DataView(shortSaud.buffer);
    saudView.setUint16(8, 2, true);
    saudView.setUint16(10, 2, true);
    assert.throws(() => decodeSaud(shortSaud), /SAUD payload truncated: need 24 B, got 18 B/);

    const shortScon = new Uint8Array(16 + 4);
    shortScon.set([0x53, 0x43, 0x4f, 0x4e], 0);
    new DataView(shortScon.buffer).setUint32(4, 2, true);
    assert.throws(() => decodeScon(shortScon), /SCON payload truncated: need 32 B, got 20 B/);

    const badSimg = new Uint8Array(32 + 3);
    badSimg.set([0x53, 0x49, 0x4d, 0x47], 0);
    const simgView = new DataView(badSimg.buffer);
    simgView.setUint32(4, 4, true);
    simgView.setUint32(12, 1, true);
    simgView.setUint16(16, 1, true);
    assert.throws(() => decodeSimg(badSimg), /SIMG pixel length mismatch: expected 4 B, got 3 B/);
  });

  it("rejects zero-length / empty payloads across all variable-length frames", () => {
    const emptySfft = new Uint8Array(32);
    emptySfft.set([0x53, 0x46, 0x46, 0x54], 0);
    assert.throws(() => decodeSfft(emptySfft), /SFFT binCount must be > 0/);

    const emptySaud = new Uint8Array(16);
    emptySaud.set([0x53, 0x41, 0x55, 0x44], 0);
    assert.throws(() => decodeSaud(emptySaud), /SAUD frames \* channels must be > 0/);

    const emptyScon = new Uint8Array(16);
    emptyScon.set([0x53, 0x43, 0x4f, 0x4e], 0);
    assert.throws(() => decodeScon(emptyScon), /SCON count must be > 0/);

    const emptySimg = new Uint8Array(32);
    emptySimg.set([0x53, 0x49, 0x4d, 0x47], 0);
    assert.throws(() => decodeSimg(emptySimg), /SIMG dimensions must produce > 0 pixels/);
  });

  it("rejects non-finite SFFT header metadata and zero sampleRateHz on SFFT/SAUD", () => {
    const mutateSfft = (fn) => {
      const copy = VECTORS.SFFT.slice();
      const view = new DataView(copy.buffer, copy.byteOffset, copy.byteLength);
      fn(view);
      return copy;
    };

    assert.throws(
      () => decodeSfft(mutateSfft((v) => v.setFloat64(8, Number.NaN, true))),
      /SFFT frequency metadata must be finite with sampleRateHz > 0/,
    );
    assert.throws(
      () => decodeSfft(mutateSfft((v) => v.setFloat64(16, 0, true))),
      /SFFT frequency metadata must be finite with sampleRateHz > 0/,
    );
    assert.throws(
      () => decodeSfft(mutateSfft((v) => v.setFloat64(16, -1000, true))),
      /SFFT frequency metadata must be finite with sampleRateHz > 0/,
    );
    assert.throws(
      () => decodeSfft(mutateSfft((v) => v.setFloat32(24, Number.NEGATIVE_INFINITY, true))),
      /SFFT dB range metadata must be finite/,
    );
    assert.throws(
      () => decodeSfft(mutateSfft((v) => v.setFloat32(28, Number.NaN, true))),
      /SFFT dB range metadata must be finite/,
    );

    const badSaud = VECTORS.SAUD.slice();
    new DataView(badSaud.buffer, badSaud.byteOffset, badSaud.byteLength).setUint32(4, 0, true);
    assert.throws(() => decodeSaud(badSaud), /SAUD sampleRateHz must be > 0/);
  });

  it("reassembles progressive SIMG chunks (1ch APT, 3ch LRPT out-of-order, 4ch RGBA, dedup by seq)", () => {
    // Reassembly mirror matching `ProgressiveImagePanel.tsx` RGBA packing semantics.
    function createAssembler() {
      let width = 0;
      let height = 0;
      let rgba = new Uint8Array(0);
      let lastSeq = null;
      let isFinal = false;
      let tilesApplied = 0;

      return {
        push(tile) {
          if (lastSeq === tile.seq) return false;
          lastSeq = tile.seq;

          const neededH = Math.max(height, tile.rowIndex + tile.rowCount);
          if (width !== tile.width || height < neededH) {
            const next = new Uint8Array(tile.width * neededH * 4);
            const copyRows = Math.min(height, neededH);
            const copyW = Math.min(width, tile.width);
            for (let y = 0; y < copyRows; y += 1) {
              next.set(
                rgba.subarray(y * width * 4, y * width * 4 + copyW * 4),
                y * tile.width * 4,
              );
            }
            width = tile.width;
            height = neededH;
            rgba = next;
          }

          for (let r = 0; r < tile.rowCount; r += 1) {
            for (let x = 0; x < tile.width; x += 1) {
              const pxIdx = r * tile.width + x;
              const dst = ((tile.rowIndex + r) * width + x) * 4;
              if (tile.channels === 1) {
                const g = tile.pixels[pxIdx];
                rgba[dst] = g;
                rgba[dst + 1] = g;
                rgba[dst + 2] = g;
                rgba[dst + 3] = 255;
              } else if (tile.channels === 3) {
                const s = pxIdx * 3;
                rgba[dst] = tile.pixels[s];
                rgba[dst + 1] = tile.pixels[s + 1];
                rgba[dst + 2] = tile.pixels[s + 2];
                rgba[dst + 3] = 255;
              } else {
                const s = pxIdx * tile.channels;
                rgba[dst] = tile.pixels[s];
                rgba[dst + 1] = tile.pixels[s + 1];
                rgba[dst + 2] = tile.pixels[s + 2];
                rgba[dst + 3] = tile.channels >= 4 ? tile.pixels[s + 3] : 255;
              }
            }
          }

          isFinal = tile.isFinalTile;
          tilesApplied += 1;
          return true;
        },
        snapshot: () => ({ width, height, rgba, isFinal, tilesApplied }),
      };
    }

    // 1. Progressive 1-channel grayscale NOAA APT strip (2 tiles of 2 rows each)
    const apt = createAssembler();
    const aptTile0 = decodeBridgeBinaryFrame(
      encodeSimg({
        width: 2,
        rowIndex: 0,
        rowCount: 2,
        channels: 1,
        flags: 0,
        seq: 1,
        timestampMs: 1_735_150_000_100,
        pixels: new Uint8Array([10, 20, 30, 40]),
      }),
    );
    const aptTile1 = decodeBridgeBinaryFrame(
      wrapThinStream(
        "SIMG",
        2,
        encodeSimg({
          width: 2,
          rowIndex: 2,
          rowCount: 1,
          channels: 1,
          flags: 0x0001,
          seq: 2,
          timestampMs: 1_735_150_000_200,
          pixels: new Uint8Array([50, 60]),
        }),
      ),
    );
    assert.equal(aptTile0.isFinalTile, false);
    assert.equal(aptTile1.isFinalTile, true);
    assert.equal(apt.push(aptTile0), true);
    assert.equal(apt.push(aptTile0), false); // duplicate seq ignored
    assert.equal(apt.push(aptTile1), true);
    assert.deepEqual(apt.snapshot(), {
      width: 2,
      height: 3,
      isFinal: true,
      tilesApplied: 2,
      rgba: new Uint8Array([
        10, 10, 10, 255, 20, 20, 20, 255,
        30, 30, 30, 255, 40, 40, 40, 255,
        50, 50, 50, 255, 60, 60, 60, 255,
      ]),
    });

    // 2. Out-of-order 3-channel RGB Meteor-M2 LRPT tiles (bottom arrives first)
    const lrpt = createAssembler();
    const bottom = decodeSimg(
      encodeSimg({
        width: 2,
        rowIndex: 1,
        rowCount: 1,
        channels: 3,
        flags: 0,
        seq: 10,
        timestampMs: 1_735_150_001_000,
        pixels: new Uint8Array([1, 2, 3, 4, 5, 6]),
      }),
    );
    const top = decodeSimg(
      encodeSimg({
        width: 2,
        rowIndex: 0,
        rowCount: 1,
        channels: 3,
        flags: 0x0001,
        seq: 11,
        timestampMs: 1_735_150_001_050,
        pixels: new Uint8Array([7, 8, 9, 10, 11, 12]),
      }),
    );
    lrpt.push(bottom);
    lrpt.push(top);
    assert.deepEqual(lrpt.snapshot(), {
      width: 2,
      height: 2,
      isFinal: true,
      tilesApplied: 2,
      rgba: new Uint8Array([
        7, 8, 9, 255, 10, 11, 12, 255,
        1, 2, 3, 255, 4, 5, 6, 255,
      ]),
    });

    // 3. 4-channel RGBA tile preserves explicit alpha
    const rgbaTile = decodeSimg(
      encodeSimg({
        width: 1,
        rowIndex: 0,
        rowCount: 1,
        channels: 4,
        flags: 0x0001,
        seq: 20,
        timestampMs: 1_735_150_002_000,
        pixels: new Uint8Array([200, 100, 50, 128]),
      }),
    );
    const rgbaAsm = createAssembler();
    rgbaAsm.push(rgbaTile);
    assert.deepEqual(Array.from(rgbaAsm.snapshot().rgba), [200, 100, 50, 128]);
  });
});

class MockWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  static instances = [];

  constructor(url) {
    this.url = url;
    this.binaryType = "blob";
    this.readyState = MockWebSocket.CONNECTING;
    this.sent = [];
    this.onopen = null;
    this.onmessage = null;
    this.onerror = null;
    this.onclose = null;
    MockWebSocket.instances.push(this);
  }

  send(data) {
    this.sent.push(data);
  }

  close(code = 1000) {
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.({ code });
  }

  emitOpen() {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.({});
  }

  emitMessage(data) {
    this.onmessage?.({ data });
  }

  emitError() {
    this.onerror?.({});
  }
}

const originalWebSocket = globalThis.WebSocket;

function installMockWebSocket() {
  MockWebSocket.instances = [];
  globalThis.WebSocket = MockWebSocket;
}

afterEach(() => {
  globalThis.WebSocket = originalWebSocket;
});

describe("CqBridgeClient JSON-RPC framing and transport behavior", () => {
  it("frames bridge.ping, engine.getState, tuner.setFrequency, and source.start burst", async () => {
    installMockWebSocket();
    const states = [];
    const frames = [];
    const events = [];
    const errors = [];

    const client = new CqBridgeClient(
      {
        onConnectionState: (s) => states.push(s),
        onFrame: (f) => frames.push(f),
        onEvent: (e) => events.push(e),
        onError: (e) => errors.push(e),
      },
      { url: "ws://127.0.0.1:5259", reconnect: false, rpcTimeoutMs: 500 },
    );

    client.connect();
    const ws = MockWebSocket.instances[0];
    assert.equal(ws.binaryType, "arraybuffer");
    assert.deepEqual(states, ["connecting"]);
    ws.emitOpen();
    assert.deepEqual(states, ["connecting", "connected"]);

    // 1. bridge.ping (omits params)
    const pingPromise = client.ping();
    assert.deepEqual(JSON.parse(ws.sent[0]), { id: 1, method: "bridge.ping" });
    assert.equal("params" in JSON.parse(ws.sent[0]), false);
    ws.emitMessage(
      JSON.stringify({
        id: 1,
        ok: true,
        result: { pong: true, clients: 1, uptimeMs: 42, port: 5259 },
      }),
    );
    assert.deepEqual(await pingPromise, {
      pong: true,
      clients: 1,
      uptimeMs: 42,
      port: 5259,
    });

    // 2. engine.getState (section 4.1 representative snapshot)
    const statePromise = client.getState();
    assert.deepEqual(JSON.parse(ws.sent[1]), { id: 2, method: "engine.getState" });
    const sampleState = {
      running: true,
      centerFreq: 145_775_000.0,
      sampleRate: 2_048_000.0,
      viewBandwidth: 2_048_000.0,
      viewOffset: 0.0,
      fftMin: -110.0,
      fftMax: -10.0,
      selectedVfo: "Radio",
      sources: ["sim:0"],
      selectedSource: "sim:0",
      audioStreaming: false,
      audioVfo: "Radio",
      vfos: [{ name: "Radio", offset: 0.0, bandwidth: 12_500.0, reference: 0 }],
      radio: {
        available: true,
        instance: "Radio",
        mode: "NFM",
        bandwidth: 12_500.0,
        squelchEnabled: false,
        squelchLevel: -60.0,
        deemphasisUs: 50,
        nbEnabled: false,
        fmnrEnabled: false,
        highPass: false,
      },
      decoders: [
        { instance: "adsb", module: "adsb", enabled: false },
        { instance: "aprs", module: "aprs", enabled: false },
      ],
    };
    ws.emitMessage(JSON.stringify({ id: 2, ok: true, result: sampleState }));
    assert.deepEqual(await statePromise, sampleState);

    // 3. tuner.setFrequency
    const tunePromise = client.tune(145_500_000.0, "Radio", "normal");
    assert.deepEqual(JSON.parse(ws.sent[2]), {
      id: 3,
      method: "tuner.setFrequency",
      params: { freq: 145_500_000.0, vfo: "Radio", mode: "normal" },
    });
    ws.emitMessage(JSON.stringify({ id: 3, ok: true, result: { centerFreq: 145_500_000.0 } }));
    assert.deepEqual(await tunePromise, { centerFreq: 145_500_000.0 });

    // 4. source.start followed by 5-frame snapshot burst (SFFT, SMTR, SAUD, SCON, SIMG)
    const startPromise = client.startSource();
    assert.deepEqual(JSON.parse(ws.sent[3]), { id: 4, method: "source.start" });
    ws.emitMessage(JSON.stringify({ id: 4, ok: true, result: { running: true } }));
    assert.deepEqual(await startPromise, { running: true });
    for (const vec of [VECTORS.SFFT, VECTORS.SMTR, VECTORS.SAUD, VECTORS.SCON, VECTORS.SIMG]) {
      ws.emitMessage(vec.buffer.slice(0));
    }
    assert.deepEqual(
      frames.map((f) => f.magic),
      ["SFFT", "SMTR", "SAUD", "SCON", "SIMG"],
    );

    // 5. SYNC magic frame
    client.sendSync();
    assert.deepEqual(Array.from(ws.sent[4]), [0x53, 0x59, 0x4e, 0x43]);

    // 6. Unsolicited event routing
    ws.emitMessage(
      JSON.stringify({
        event: "DecoderFrameEvent",
        data: { module: "aprs", text: "EA5XYZ>APRS" },
      }),
    );
    assert.deepEqual(events, [
      { event: "DecoderFrameEvent", data: { module: "aprs", text: "EA5XYZ>APRS" } },
    ]);

    assert.equal(errors.length, 0);
    client.disconnect();
    assert.equal(states.at(-1), "disconnected");
  });

  it("handles RPC error responses, malformed JSON, bad binary frames, and closed sockets", async () => {
    installMockWebSocket();
    const errors = [];

    const client = new CqBridgeClient(
      { onError: (e) => errors.push(e.message) },
      { url: "ws://127.0.0.1:5259", reconnect: false, rpcTimeoutMs: 100 },
    );

    // Calling before connect rejects cleanly
    await assert.rejects(() => client.ping(), /Cannot send bridge\.ping: WebSocket is not open/);

    client.connect();
    const ws = MockWebSocket.instances[0];
    ws.emitOpen();

    // Pending RPC receives ok:false error (ITU-R1 interlock vector)
    const armPromise = client.call("tx.setArmed", { armed: true });
    ws.emitMessage(
      JSON.stringify({
        id: 1,
        ok: false,
        error: "TX frequency outside legal ITU band",
      }),
    );
    await assert.rejects(() => armPromise, /TX frequency outside legal ITU band/);

    // Malformed JSON and non-object JSON do not break subsequent RPCs
    const followUp = client.ping();
    ws.emitMessage("{not valid json");
    ws.emitMessage("null");
    ws.emitMessage("42");
    ws.emitMessage(JSON.stringify({ id: null, ok: false, error: "invalid JSON: expected value" }));
    ws.emitMessage(JSON.stringify({ id: 99, ok: false, error: "unknown or invalid RPC method" }));
    ws.emitMessage(new TextEncoder().encode("XXXX1234").buffer);
    ws.emitMessage(
      JSON.stringify({
        id: 2,
        ok: true,
        result: { pong: true, clients: 1, uptimeMs: 100, port: 5259 },
      }),
    );
    assert.deepEqual(await followUp, { pong: true, clients: 1, uptimeMs: 100, port: 5259 });

    assert.equal(errors.length, 4);
    assert.match(errors[0], /^Malformed JSON frame:/);
    assert.equal(errors[1], "invalid JSON: expected value");
    assert.equal(errors[2], "unknown or invalid RPC method");
    assert.equal(errors[3], "Unknown binary frame magic");

    // RPC error response without `error` field falls back to default message
    const fallbackErrPromise = client.call("source.stop");
    ws.emitMessage(JSON.stringify({ id: 3, ok: false }));
    await assert.rejects(() => fallbackErrPromise, /Unknown bridge RPC error/);

    // Timeout rejection
    await assert.rejects(
      () => client.call("decoders.list"),
      /RPC timeout after 100ms: decoders\.list/,
    );

    // Pending RPC rejected on manual disconnect
    const pendingOnClose = client.getState();
    client.disconnect();
    await assert.rejects(() => pendingOnClose, /Client disconnected/);
  });

  it("encodes helper RPC methods matching section 4.1 vectors", async () => {
    installMockWebSocket();
    const client = new CqBridgeClient({}, { reconnect: false });
    client.connect();
    const ws = MockWebSocket.instances[0];
    ws.emitOpen();

    const calls = [
      client.activateDecoder("aprs", true),
      client.setDecoderEnabled("aprs", false),
      client.setSquelch(true, -55.0),
      client.configureAudio(true, "Radio"),
      client.setFftRange(-120.0, -20.0),
      client.setRadioMode("FM", "Radio"),
      client.setRadioBandwidth(12_500, "Radio"),
      client.setSourceParam("gain", 28, "sim:0"),
      client.configureFrontend({ fftSize: 1024, fftRate: 20 }),
    ];

    const sent = ws.sent.map((raw) => JSON.parse(raw));
    assert.deepEqual(sent, [
      { id: 1, method: "decoders.activate", params: { module: "aprs", enabled: true } },
      { id: 2, method: "decoders.setEnabled", params: { instance: "aprs", enabled: false } },
      { id: 3, method: "radio.setSquelch", params: { enabled: true, level: -55.0 } },
      { id: 4, method: "audio.configure", params: { enabled: true, vfo: "Radio" } },
      { id: 5, method: "fft.setRange", params: { min: -120.0, max: -20.0 } },
      { id: 6, method: "radio.setMode", params: { mode: "FM", radioName: "Radio" } },
      { id: 7, method: "radio.setBandwidth", params: { bandwidth: 12_500, radioName: "Radio" } },
      { id: 8, method: "source.setParams", params: { key: "gain", value: 28, source: "sim:0" } },
      { id: 9, method: "frontend.configure", params: { fftSize: 1024, fftRate: 20 } },
    ]);

    for (let i = 1; i <= calls.length; i += 1) {
      ws.emitMessage(JSON.stringify({ id: i, ok: true, result: { ok: true } }));
    }
    await Promise.all(calls);
    client.disconnect();
  });

  it("ignores stale WebSocket callbacks, prevents double disconnect, and cleans up send errors", async () => {
    installMockWebSocket();
    const states = [];
    const errors = [];
    const frames = [];

    const client = new CqBridgeClient(
      {
        onConnectionState: (s) => states.push(s),
        onError: (e) => errors.push(e.message),
        onFrame: (f) => frames.push(f),
      },
      { url: "ws://127.0.0.1:5259", reconnect: true, initialBackoffMs: Number.NaN, maxBackoffMs: -5, rpcTimeoutMs: 500 },
    );

    client.connect();
    const ws1 = MockWebSocket.instances[0];
    // Capture original handlers to simulate late async browser events after disconnect.
    const staleOpen = ws1.onopen;
    const staleMessage = ws1.onmessage;
    const staleError = ws1.onerror;
    const staleClose = ws1.onclose;
    ws1.emitOpen();

    client.disconnect();
    // Only a single disconnected transition should fire even when close() is synchronous.
    assert.deepEqual(states, ["connecting", "connected", "disconnected"]);

    // Reconnect with a fresh socket and verify stale ws1 callbacks are ignored.
    client.connect();
    const ws2 = MockWebSocket.instances[1];
    ws2.emitOpen();
    const livePing = client.ping();

    staleOpen?.({});
    staleMessage?.({ data: VECTORS.SMTR.slice() });
    staleError?.({});
    staleClose?.({ code: 1006 });

    assert.equal(frames.length, 0);
    assert.equal(errors.length, 0);

    // Non-RPC JSON objects/arrays are ignored without errors; Uint8Array binary frames decode.
    ws2.emitMessage("[]");
    ws2.emitMessage(JSON.stringify({ error: "not an rpc envelope" }));
    ws2.emitMessage(VECTORS.SMTR.slice());
    assert.equal(frames.length, 1);
    assert.equal(frames[0].magic, "SMTR");
    assert.equal(errors.length, 0);

    // ws2's pending RPC was NOT rejected by stale ws1.onclose.
    ws2.emitMessage(
      JSON.stringify({
        id: 1,
        ok: true,
        result: { pong: true, clients: 1, uptimeMs: 1, port: 5259 },
      }),
    );
    assert.deepEqual(await livePing, { pong: true, clients: 1, uptimeMs: 1, port: 5259 });

    // If send() throws, the pending promise rejects immediately without leaking timers.
    const originalSend = ws2.send;
    ws2.send = () => {
      throw new Error("socket send failed");
    };
    await assert.rejects(() => client.call("bridge.ping"), /socket send failed/);
    ws2.send = originalSend;

    client.disconnect();
  });

  it("applies exponential reconnect backoff capped at maxBackoffMs and resets on disconnect", async () => {
    installMockWebSocket();
    const stateEvents = [];
    const client = new CqBridgeClient(
      {
        onConnectionState: (state, detail) => stateEvents.push([state, detail]),
      },
      { url: "ws://127.0.0.1:5259", reconnect: true, initialBackoffMs: 10, maxBackoffMs: 25 },
    );

    client.connect();
    const ws1 = MockWebSocket.instances[0];
    ws1.close(1006);
    assert.deepEqual(stateEvents.at(-1), ["reconnecting", "retry in 10 ms"]);

    await new Promise((r) => setTimeout(r, 25));
    assert.equal(MockWebSocket.instances.length, 2);
    MockWebSocket.instances[1].close(1006);
    assert.deepEqual(stateEvents.at(-1), ["reconnecting", "retry in 20 ms"]);

    await new Promise((r) => setTimeout(r, 35));
    assert.equal(MockWebSocket.instances.length, 3);
    MockWebSocket.instances[2].close(1006);
    assert.deepEqual(stateEvents.at(-1), ["reconnecting", "retry in 25 ms"]);

    // Manual disconnect cancels pending reconnect timer and resets backoff counter.
    client.disconnect();
    await new Promise((r) => setTimeout(r, 40));
    assert.equal(MockWebSocket.instances.length, 3);
    client.connect();
    assert.deepEqual(stateEvents.at(-1), ["connecting", "ws://127.0.0.1:5259"]);
    client.disconnect();
  });
});
