import assert from "node:assert/strict";
import { it } from "node:test";
import { closeFirstLaunch, isFirstLaunch } from "../src/lib/firstLaunch.ts";

function storage(entries = []) {
  const map = new Map(entries);
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => map.set(k, v),
    key: (i) => [...map.keys()][i] ?? null,
    get length() {
      return map.size;
    },
  };
}

it("is shown on an empty browser until it is closed, even across a reload", () => {
  const s = storage([["other-app", "x"]]);
  assert.equal(isFirstLaunch(s), true);
  s.setItem("cq-studio.bookmarks.v1", "[]");
  assert.equal(isFirstLaunch(s), true);
  closeFirstLaunch(s);
  assert.equal(isFirstLaunch(s), false);
});

it("is not shown to someone who already has settings", () => {
  assert.equal(isFirstLaunch(storage([["cq-studio.qth.v1", "{}"]])), false);
});

it("is not shown when storage is blocked", () => {
  assert.equal(isFirstLaunch({ getItem: () => { throw new Error("blocked"); } }), false);
});
