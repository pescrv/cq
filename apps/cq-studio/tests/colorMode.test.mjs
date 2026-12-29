import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { COLOR_MODE_STORAGE_KEY, applyColorMode, loadColorMode, saveColorMode } from "../src/lib/colorMode.ts";

describe("color mode", () => {
  it("defaults to dark and persists light", () => {
    const data = new Map();
    const storage = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => data.set(k, v) };
    assert.equal(loadColorMode(storage), "dark");
    saveColorMode("light", storage);
    assert.equal(data.get(COLOR_MODE_STORAGE_KEY), "light");
    assert.equal(loadColorMode(storage), "light");
    data.set(COLOR_MODE_STORAGE_KEY, "sepia");
    assert.equal(loadColorMode(storage), "dark");
  });

  it("survives restricted storage and marks the root element", () => {
    const broken = {
      getItem() {
        throw new Error("denied");
      },
      setItem() {
        throw new Error("denied");
      },
    };
    assert.equal(loadColorMode(broken), "dark");
    assert.doesNotThrow(() => saveColorMode("light", broken));
    const attrs = {};
    applyColorMode("light", { setAttribute: (k, v) => (attrs[k] = v) });
    assert.equal(attrs["data-theme"], "light");
  });
});
