import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  BUTTON,
  GamepadInputProcessor,
  REPEAT_DELAY_MS,
  REPEAT_INTERVAL_MS,
  applyDeadzone,
  stickDirection,
  stickStepsPerSec,
} from "../src/input/gamepadController.ts";
import { Aim, clampBandwidth, cycle, stepItem } from "../src/input/gamepadValues.ts";
import { pickNeighbour } from "../src/input/spatialFocus.ts";
import { toggleQuickBookmark } from "../src/lib/bookmarks.ts";

const rest = { leftX: 0, leftY: 0, rightX: 0, rightY: 0 };

function recorder() {
  const buttons = [];
  const axes = [];
  return {
    buttons,
    axes,
    handlers: { onButton: (b, repeat) => buttons.push([b, repeat]), onAxes: (a) => axes.push(a) },
  };
}

describe("sticks", () => {
  it("ignore drift inside the deadzone and rescale the rest", () => {
    assert.equal(applyDeadzone(0.2), 0);
    assert.equal(applyDeadzone(-0.19), 0);
    assert.equal(applyDeadzone(Number.NaN), 0);
    assert.ok(Math.abs(applyDeadzone(0.6) - 0.5) < 1e-9);
    assert.equal(applyDeadzone(-1), -1);
    assert.equal(applyDeadzone(1.2), 1);
  });

  it("tune finely near the centre and fast at the edge", () => {
    assert.equal(stickStepsPerSec(0), 0);
    assert.equal(stickStepsPerSec(1), 17.5);
    assert.equal(stickStepsPerSec(-1), -17.5);
    assert.ok(stickStepsPerSec(0.2) < 0.6);
    assert.ok(stickStepsPerSec(0.5) < stickStepsPerSec(1) / 4);
  });

  it("read as one direction, the stronger axis", () => {
    assert.equal(stickDirection(0.4, 0.4), null);
    assert.equal(stickDirection(-0.9, 0.6), BUTTON.STICK_LEFT);
    assert.equal(stickDirection(0.1, -0.8), BUTTON.STICK_UP);
  });
});

describe("holding a button", () => {
  it("repeats after 280 ms, then every 130 ms", () => {
    assert.equal(REPEAT_DELAY_MS, 280);
    assert.equal(REPEAT_INTERVAL_MS, 130);
    const p = new GamepadInputProcessor();
    const r = recorder();
    const at = [];
    for (let t = 0; t <= 600; t += 10) {
      const before = r.buttons.length;
      p.process([BUTTON.RIGHT], rest, t, 10, r.handlers);
      if (r.buttons.length > before) at.push(t);
    }
    assert.deepEqual(at, [0, 280, 410, 540]);
    p.process([], rest, 610, 10, r.handlers);
    p.process([BUTTON.RIGHT], rest, 620, 10, r.handlers);
    assert.deepEqual(r.buttons.at(-1), [BUTTON.RIGHT, false]);
  });

  it("does not repeat A or the triggers: a second seek would cancel the first", () => {
    const p = new GamepadInputProcessor();
    const r = recorder();
    for (let t = 0; t <= 1000; t += 10) p.process([BUTTON.A, BUTTON.LT, BUTTON.RT], rest, t, 10, r.handlers);
    assert.equal(r.buttons.length, 3);
  });

  it("ignores what was already down when the controller appeared", () => {
    const p = new GamepadInputProcessor();
    const r = recorder();
    p.prime([BUTTON.A]);
    p.process([BUTTON.A], rest, 0, 10, r.handlers);
    p.process([BUTTON.A], rest, 5000, 10, r.handlers);
    assert.equal(r.buttons.length, 0);
    p.process([], rest, 5010, 10, r.handlers);
    p.process([BUTTON.A], rest, 5020, 10, r.handlers);
    assert.deepEqual(r.buttons, [[BUTTON.A, false]]);
  });

  it("reports the sticks only off centre", () => {
    const p = new GamepadInputProcessor();
    const r = recorder();
    p.process([], { ...rest, leftX: 0.1 }, 0, 16, r.handlers);
    assert.equal(r.axes.length, 0);
    p.process([], { ...rest, rightY: -1 }, 16, 16, r.handlers);
    assert.equal(r.axes[0].rightY, -1);
  });
});

describe("spatial focus", () => {
  const box = (left, top, width = 40, height = 40) => ({ left, top, width, height });
  // a row of three, one under the first and a wide one below all
  const from = box(100, 100);
  const others = [box(0, 100), box(200, 100), box(100, 200), box(0, 300, 340)];

  it("goes to the nearest in the direction asked", () => {
    assert.equal(pickNeighbour(from, others, "left"), 0);
    assert.equal(pickNeighbour(from, others, "right"), 1);
    assert.equal(pickNeighbour(from, others, "down"), 2);
  });

  it("stays put at an edge", () => {
    assert.equal(pickNeighbour(from, others, "up"), -1);
    assert.equal(pickNeighbour(from, [], "right"), -1);
  });

  it("prefers the one in line over a closer one off to the side", () => {
    assert.equal(pickNeighbour(from, [box(150, 190), box(240, 100)], "right"), 1);
  });
});

describe("values a controller changes", () => {
  it("cycles lists and stops at the ends of the step list", () => {
    assert.equal(cycle(["a", "b", "c"], "c", 1), "a");
    assert.equal(cycle(["a", "b", "c"], "a", -1), "c");
    assert.equal(stepItem([10, 100, 1000], 100, 1), 1000);
    assert.equal(stepItem([10, 100, 1000], 1000, 1), 1000);
    assert.equal(stepItem([10, 100, 1000], 500, -1), 100);
  });

  it("keeps the bandwidth inside what the server accepts for the mode", () => {
    assert.equal(clampBandwidth("WFM", 1e6), 250_000);
    assert.equal(clampBandwidth("cw", 1), 50);
    assert.equal(clampBandwidth("DRM", 5000), null);
  });

  it("sends one request at a time, with only the latest value waiting", async () => {
    const aim = new Aim();
    const sent = [];
    const release = [];
    const request = (v) => {
      sent.push(v);
      return new Promise((resolve) => release.push(resolve));
    };
    aim.send(1, 0, request);
    aim.send(2, 1, request);
    aim.send(3, 2, request);
    assert.deepEqual(sent, [1]);
    assert.equal(aim.base(0, 10_000), 3);
    release[0]();
    await new Promise((r) => setImmediate(r));
    assert.deepEqual(sent, [1, 3]);
    release[1]();
    await new Promise((r) => setImmediate(r));
    assert.equal(aim.base(0, 100), 3);
    assert.equal(aim.base(7, 10_000), 7);
  });

  it("saves a frequency, forgets it, and leaves presets alone", () => {
    const saved = toggleQuickBookmark([], 145_775_000, "nfm");
    assert.equal(saved.length, 1);
    assert.equal(saved[0].mode, "NFM");
    assert.deepEqual(toggleQuickBookmark(saved, 145_775_000, "NFM"), []);
    assert.deepEqual(toggleQuickBookmark([], 145_500_000, "NFM"), []);
  });
});
