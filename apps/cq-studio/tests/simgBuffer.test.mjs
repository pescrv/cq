import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { SimgRowBuffer } from "../src/lib/simgBuffer.ts";

/** A strip of 2x2 RGB pixels, all of one value. */
function strip(seq, rowIndex, value, isFinalTile = false) {
  return {
    magic: "SIMG",
    width: 2,
    rowIndex,
    rowCount: 2,
    channels: 3,
    flags: isFinalTile ? 1 : 0,
    isFinalTile,
    seq,
    timestampMs: 1_000 + seq,
    pixels: new Uint8Array(12).fill(value),
  };
}

const pixel = (buffer, row) => [...buffer.rgba.subarray(row * 8, row * 8 + 4)];
const panelBuffer = () => new SimgRowBuffer({ allowOverwrite: true, resetOnFormatChange: true });

describe("SimgRowBuffer", () => {
  it("leaves rows that were not received black and opaque", () => {
    const buffer = panelBuffer();
    buffer.push(strip(0, 0, 50));
    buffer.push(strip(1, 6, 70));
    assert.equal(buffer.height, 8);
    assert.deepEqual(pixel(buffer, 0), [50, 50, 50, 255]);
    assert.deepEqual(pixel(buffer, 3), [0, 0, 0, 255]);
    assert.deepEqual(pixel(buffer, 7), [70, 70, 70, 255]);
    assert.equal(buffer.receivedRows, 4);
  });

  it("accepts late tiles into the same image", () => {
    const buffer = panelBuffer();
    buffer.push(strip(5, 4, 50));
    const late = buffer.push(strip(4, 2, 40));
    assert.equal(late.accepted && late.didReset, false);
    assert.deepEqual(pixel(buffer, 4), [50, 50, 50, 255]);
  });

  it("starts over after a final tile, which repeats the last strip", () => {
    const buffer = panelBuffer();
    buffer.push(strip(0, 0, 50));
    buffer.push(strip(1, 2, 60));
    const final = buffer.push(strip(2, 2, 60, true));
    assert.equal(final.accepted && final.didReset, false);
    assert.equal(buffer.snapshot().isFinal, true);
    assert.equal(buffer.push(strip(3, 0, 70)).didReset, true);
    assert.equal(buffer.height, 2);
    assert.equal(buffer.isFinal, false);
  });

  it("starts over when a newer tile goes back up, as after switching a decoder off and on", () => {
    const buffer = panelBuffer();
    buffer.push(strip(7, 40, 50));
    buffer.push(strip(8, 42, 50));
    assert.equal(buffer.startsNewImage(strip(9, 44, 0)), false);
    assert.equal(buffer.push(strip(9, 0, 70)).didReset, true);
    assert.equal(buffer.height, 2);
  });

  it("goes on after a reconnect, unless the server started again", () => {
    const buffer = panelBuffer();
    buffer.push(strip(7, 40, 50));
    buffer.resetSeenSeqs();
    assert.equal(buffer.push(strip(9, 44, 60)).didReset, false);
    buffer.resetSeenSeqs();
    assert.equal(buffer.push(strip(0, 0, 70)).didReset, true);
  });
});
