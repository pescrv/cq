import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { SpectrumAverager, findStations, nextStation, seekGuardHz, seekHops } from "../src/lib/seek.ts";
// 30 consecutive spectrum lines received off air with an RTL-SDR.
import fm from "./fixtures/fm-97.68MHz.json";

const RATE = 2_048_000;
const N = 2048;

/** Lines with exponentially distributed noise power, as a real FFT has. */
function lines(signals, count, center = 145_000_000, seed = 1) {
  let s = seed;
  const rnd = () => ((s = (s * 16807) % 2147483647), s / 2147483647);
  return Array.from({ length: count }, () => {
    const bins = Float32Array.from({ length: N }, (_, i) => {
      const f = center + (i - N / 2) * (RATE / N);
      const level = signals.reduce(
        (p, [hz, bw, db]) => p + (Math.abs(f - hz) <= bw / 2 ? 10 ** (db / 10) : 0),
        1,
      );
      return -90 + 10 * Math.log10(level * -Math.log(rnd()));
    });
    return { bins, centerFreqHz: center, sampleRateHz: RATE };
  });
}
function averaged(frames) {
  const avg = new SpectrumAverager();
  for (const f of frames) avg.push(f);
  return avg.average();
}

describe("seek on a real FM recording", () => {
  const frames = fm.frames.map((bins) => ({
    bins,
    centerFreqHz: fm.centerFreqHz,
    sampleRateHz: fm.sampleRateHz,
  }));

  it("finds the same stations in every one-second window", () => {
    for (let start = 0; start + 10 <= frames.length; start += 5) {
      const found = findStations(averaged(frames.slice(start, start + 10)), "WFM");
      for (const mhz of [96.9, 97.7, 98.4]) assert.ok(found.includes(mhz * 1e6), `${start}: ${found}`);
      assert.ok(found.length <= 5, `${start}: ${found}`);
    }
  });

  it("walks the band station by station and never lands between channels", () => {
    const found = findStations(averaged(frames), "WFM");
    const guard = seekGuardHz("WFM", 180_000, fm.centerFreqHz);
    const up = [];
    for (let f = 96_900_000; f !== null; f = nextStation(found, f, 1, guard)) up.push(f);
    assert.deepEqual(up, found);
    for (const f of up) assert.equal(f % 100_000, 0);
    const down = [];
    for (let f = up.at(-1); f !== null; f = nextStation(found, f, -1, guard)) down.push(f);
    assert.deepEqual(down, [...found].reverse());
  });
});

describe("seek in a narrow mode over broadcast FM", () => {
  const frames = fm.frames.map((bins) => ({
    bins,
    centerFreqHz: fm.centerFreqHz,
    sampleRateHz: fm.sampleRateHz,
  }));

  it("stops on station centres, not on their edges", () => {
    const sp = averaged(frames);
    const wfm = findStations(sp, "WFM");
    for (const mode of ["NFM", "AM", "USB"]) {
      assert.deepEqual(findStations(sp, mode), wfm, mode);
      assert.equal(seekGuardHz(mode, 12_500, 97_700_000), seekGuardHz("WFM", 180_000, 97_700_000));
    }
    assert.ok(seekHops(107_000_000, RATE, 1)[0] < 90e6);
  });
});

describe("seek on narrow signals", () => {
  it("returns the channel centre, not the strongest bin", () => {
    const sp = averaged(lines([[145_775_000, 9_000, 20], [144_600_000, 9_000, 15]], 12));
    assert.deepEqual(findStations(sp, "NFM"), [144_600_000, 145_775_000]);
  });

  it("finds nothing in noise, over many draws", () => {
    for (let seed = 1; seed <= 20; seed += 1) {
      const sp = averaged(lines([], 12, 145_000_000, seed * 7919));
      assert.deepEqual(findStations(sp, "WFM"), []);
      assert.deepEqual(findStations(sp, "NFM"), []);
    }
  });

  it("ignores the DC spike", () => {
    const sp = averaged(lines([[145_000_000, 100, 40]], 12));
    assert.deepEqual(findStations(sp, "NFM"), []);
  });
});

describe("SpectrumAverager", () => {
  it("waits for settled lines and starts over on a retune", () => {
    const avg = new SpectrumAverager();
    const a = lines([], 7);
    for (const f of a.slice(0, 5)) avg.push(f);
    assert.equal(avg.average(), null);
    for (const f of a.slice(5)) avg.push(f);
    assert.notEqual(avg.average(), null);
    avg.push(lines([], 1, 146_000_000)[0]);
    assert.equal(avg.average(), null);
  });
});

describe("seekHops", () => {
  it("covers broadcast FM once, wrapping at the band edge", () => {
    const hops = seekHops(107_000_000, RATE, 1);
    assert.ok(hops.every((h) => h >= 87.5e6 && h <= 108e6));
    assert.ok(hops[0] < 90e6);
    const seen = [107_000_000, ...hops].sort((x, y) => x - y);
    for (let i = 1; i < seen.length; i += 1) assert.ok(seen[i] - seen[i - 1] <= RATE * 0.9);
  });

  it("goes a bounded distance elsewhere", () => {
    const hops = seekHops(145_000_000, RATE, -1);
    assert.equal(hops.length, 10);
    assert.ok(hops[0] < 145_000_000 && hops[9] < hops[0]);
  });
});
