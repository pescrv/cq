import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CqBridgeClient } from "../src/bridge/client.ts";
import { loadToken, saveToken, tokenProtocols } from "../src/lib/token.ts";

const URL_A = "wss://radio.example/ws";

describe("access token", () => {
  it("is offered as a subprotocol and never put in the URL", () => {
    const calls = [];
    const original = globalThis.WebSocket;
    globalThis.WebSocket = class {
      static CONNECTING = 0;
      static OPEN = 1;
      constructor(...args) {
        calls.push(args);
      }
    };
    try {
      new CqBridgeClient({}, { url: URL_A, token: "0123456789abcdef" }).connect();
      new CqBridgeClient({}, { url: URL_A }).connect();
    } finally {
      globalThis.WebSocket = original;
    }
    assert.deepEqual(calls, [
      [URL_A, ["cq", "cq.token.0123456789abcdef"]],
      [URL_A, undefined],
    ]);
    assert.equal(tokenProtocols(""), undefined);
  });

  it("is not quoted back when it cannot be sent", () => {
    const errors = [];
    const client = new CqBridgeClient(
      { onError: (e) => errors.push(e.message), onConnectionState: (_s, d) => errors.push(d ?? "") },
      { url: URL_A, token: "bad token/secret" },
    );
    client.connect();
    assert.ok(errors.length > 0);
    assert.ok(!errors.join(" ").includes("secret"));
  });

  it("is remembered per server and survives unavailable storage", () => {
    const m = new Map();
    const storage = () => ({
      getItem: (k) => m.get(k) ?? null,
      setItem: (k, v) => m.set(k, v),
      removeItem: (k) => m.delete(k),
    });
    saveToken(storage, URL_A, "0123456789abcdef");
    assert.equal(loadToken(storage, URL_A), "0123456789abcdef");
    assert.equal(loadToken(storage, "ws://127.0.0.1:5259"), "");
    saveToken(storage, URL_A, "");
    assert.equal(m.size, 0);
    const blocked = () => {
      throw new Error("blocked");
    };
    saveToken(blocked, URL_A, "x");
    assert.equal(loadToken(blocked, URL_A), "");
  });
});
