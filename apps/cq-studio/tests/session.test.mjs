import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { loadSession, saveSession } from "../src/lib/session.ts";

const memory = () => {
  const m = new Map();
  return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v), removeItem: (k) => m.delete(k) };
};

describe("session", () => {
  it("keeps the connected server until it is cleared", () => {
    const storage = memory();
    assert.equal(loadSession(storage), null);
    saveSession(storage, "ws://127.0.0.1:5259");
    assert.equal(loadSession(storage), "ws://127.0.0.1:5259");
    saveSession(storage, null);
    assert.equal(loadSession(storage), null);
  });

  it("ignores junk and unavailable storage", () => {
    const storage = memory();
    saveSession(storage, "http://example.org");
    assert.equal(loadSession(storage), null);
    const broken = { getItem: () => { throw new Error(); }, setItem: () => { throw new Error(); }, removeItem: () => { throw new Error(); } };
    saveSession(broken, "ws://h:1");
    assert.equal(loadSession(broken), null);
  });
});
