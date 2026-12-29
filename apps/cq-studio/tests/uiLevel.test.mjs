import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  UI_LEVEL_STORAGE_KEY,
  autoLevel,
  getUiLevel,
  initUiLevel,
  resolveUiLevel,
  setUiLevel,
  subscribeUiLevel,
} from "../src/lib/uiLevel.ts";

const desktop = { width: 1440, height: 900, coarse: false };
const phone = { width: 390, height: 844, coarse: true };

describe("interface level", () => {
  it("follows the viewport: Field on phones and handhelds, else Simple", () => {
    assert.equal(autoLevel(desktop), "simple");
    assert.equal(autoLevel(phone), "field");
    assert.equal(autoLevel({ width: 767, height: 900, coarse: false }), "field");
    assert.equal(autoLevel({ width: 768, height: 900, coarse: false }), "simple");
    assert.equal(autoLevel({ width: 1280, height: 720, coarse: true }), "field");
    assert.equal(autoLevel({ width: 1280, height: 720, coarse: false }), "simple");
  });

  it("prefers the URL, then the stored pick, then the viewport", () => {
    assert.equal(resolveUiLevel("?ui=full", "field", phone), "full");
    assert.equal(resolveUiLevel("", "full", phone), "full");
    assert.equal(resolveUiLevel("?ui=expert", "full", phone), "full");
    assert.equal(resolveUiLevel("", "expert", phone), "field");
  });

  it("stores a pick, but neither the automatic choice nor the URL override", () => {
    const data = new Map();
    const storage = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => data.set(k, v) };
    initUiLevel("?ui=field", storage, desktop);
    assert.equal(getUiLevel(), "field");
    assert.equal(data.size, 0);
    let told = 0;
    const stop = subscribeUiLevel(() => (told += 1));
    setUiLevel("full", storage);
    stop();
    setUiLevel("simple", storage);
    assert.equal(told, 1);
    assert.equal(data.get(UI_LEVEL_STORAGE_KEY), "simple");
    initUiLevel("", storage, phone);
    assert.equal(getUiLevel(), "simple");
    initUiLevel("?ui=full", storage, phone);
    assert.equal(data.get(UI_LEVEL_STORAGE_KEY), "simple");
  });

  it("survives restricted storage", () => {
    const broken = {
      getItem() {
        throw new Error("denied");
      },
      setItem() {
        throw new Error("denied");
      },
    };
    initUiLevel("", broken, desktop);
    assert.equal(getUiLevel(), "simple");
    assert.doesNotThrow(() => setUiLevel("full", broken));
    assert.equal(getUiLevel(), "full");
  });
});
