import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  computeSteppedFrequency,
  isEditableTarget,
  resolveStudioShortcut,
} from "../src/lib/keyboard.ts";

describe("isEditableTarget", () => {
  it("detects input, textarea, select, and contentEditable elements", () => {
    assert.equal(isEditableTarget({ tagName: "INPUT" }), true);
    assert.equal(isEditableTarget({ tagName: "input" }), true);
    assert.equal(isEditableTarget({ tagName: "TEXTAREA" }), true);
    assert.equal(isEditableTarget({ tagName: "SELECT" }), true);
    assert.equal(isEditableTarget({ tagName: "DIV", isContentEditable: true }), true);
  });

  it("returns false for buttons, body, null, and non-editable nodes", () => {
    assert.equal(isEditableTarget(null), false);
    assert.equal(isEditableTarget(undefined), false);
    assert.equal(isEditableTarget({ tagName: "BODY" }), false);
    assert.equal(isEditableTarget({ tagName: "BUTTON" }), false);
    assert.equal(isEditableTarget({ tagName: "DIV", isContentEditable: false }), false);
  });
});

describe("computeSteppedFrequency", () => {
  it("steps down/up by stepHz and 10x with shiftKey", () => {
    assert.equal(computeSteppedFrequency(145_500_000, 1, 25_000, false), 145_525_000);
    assert.equal(computeSteppedFrequency(145_500_000, -1, 25_000, false), 145_475_000);
    assert.equal(computeSteppedFrequency(145_500_000, 1, 25_000, true), 145_750_000);
    assert.equal(computeSteppedFrequency(145_500_000, -1, 25_000, true), 145_250_000);
  });

  it("clamps to minHz and maxHz and rejects invalid inputs", () => {
    assert.equal(computeSteppedFrequency(10_000, -1, 25_000, false), 0);
    assert.equal(
      computeSteppedFrequency(5_999_990_000, 1, 25_000, false),
      6_000_000_000,
    );
    assert.equal(computeSteppedFrequency(Number.NaN, 1, 25_000, false), null);
    assert.equal(computeSteppedFrequency(145_500_000, 1, 0, false), null);
    assert.equal(computeSteppedFrequency(145_500_000, 1, -100, false), null);
  });
});

describe("resolveStudioShortcut", () => {
  it("maps arrows to step and Shift+arrows to seek", () => {
    assert.deepEqual(resolveStudioShortcut({ key: "ArrowLeft" }), {
      type: "step_freq",
      direction: -1,
    });
    assert.deepEqual(resolveStudioShortcut({ key: "ArrowRight", shiftKey: true }), {
      type: "seek",
      direction: 1,
    });
    assert.deepEqual(resolveStudioShortcut({ key: "ArrowLeft", shiftKey: true }), {
      type: "seek",
      direction: -1,
    });
    assert.equal(
      resolveStudioShortcut({ key: "ArrowLeft", shiftKey: true, target: { tagName: "INPUT" } }),
      null,
    );
  });

  it("maps M/m to toggle_mute and Escape to escape", () => {
    assert.deepEqual(resolveStudioShortcut({ key: "m" }), { type: "toggle_mute" });
    assert.deepEqual(resolveStudioShortcut({ key: "M" }), { type: "toggle_mute" });
    assert.deepEqual(resolveStudioShortcut({ key: "Escape" }), { type: "escape" });
  });

  it("ignores non-Escape shortcuts inside editable elements or with modifiers", () => {
    assert.equal(
      resolveStudioShortcut({ key: "ArrowLeft", target: { tagName: "INPUT" } }),
      null,
    );
    assert.equal(
      resolveStudioShortcut({ key: "m", target: { tagName: "TEXTAREA" } }),
      null,
    );
    assert.equal(
      resolveStudioShortcut({ key: "ArrowRight", target: { tagName: "SELECT" } }),
      null,
    );
    assert.equal(resolveStudioShortcut({ key: "m", ctrlKey: true }), null);
    assert.equal(resolveStudioShortcut({ key: "ArrowRight", metaKey: true }), null);
    assert.equal(resolveStudioShortcut({ key: "ArrowLeft", altKey: true }), null);
    assert.deepEqual(
      resolveStudioShortcut({ key: "Escape", target: { tagName: "INPUT" } }),
      { type: "escape" },
    );
  });

  it("returns null for unmapped keys", () => {
    assert.equal(resolveStudioShortcut({ key: "Enter" }), null);
    assert.equal(resolveStudioShortcut({ key: "a" }), null);
  });
});
