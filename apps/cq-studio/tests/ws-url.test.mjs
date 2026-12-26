import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CqBridgeClient } from "../src/bridge/client.ts";
import { LOCAL_DEFAULT_WS_URL, resolveDefaultWsUrl, validateWsUrl } from "../src/lib/wsUrl.ts";

describe("validateWsUrl", () => {
  it("accepts valid ws:// and wss:// URLs and trims whitespace", () => {
    assert.equal(validateWsUrl("ws://127.0.0.1:5259"), "ws://127.0.0.1:5259");
    assert.equal(
      validateWsUrl("  wss://hub.pabloescriva.com/cq-studio/ws  "),
      "wss://hub.pabloescriva.com/cq-studio/ws",
    );
    assert.equal(validateWsUrl("wss://cq.pabloescriva.com/ws?token=abc"), "wss://cq.pabloescriva.com/ws?token=abc");
  });

  it("rejects empty, malformed, and non-WebSocket schemes", () => {
    assert.equal(validateWsUrl(""), null);
    assert.equal(validateWsUrl("   "), null);
    assert.equal(validateWsUrl("not-a-url"), null);
    assert.equal(validateWsUrl("http://127.0.0.1:5259"), null);
    assert.equal(validateWsUrl("https://cq.pabloescriva.com/ws"), null);
    assert.equal(validateWsUrl("javascript:alert(1)"), null);
    assert.equal(validateWsUrl("ws://"), null);
  });
});

describe("resolveDefaultWsUrl", () => {
  it("falls back to local bridge URL when location is missing", () => {
    assert.equal(resolveDefaultWsUrl(null), LOCAL_DEFAULT_WS_URL);
  });

  it("prefers valid ?ws= query parameter override", () => {
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "hub.pabloescriva.com",
        hostname: "hub.pabloescriva.com",
        pathname: "/cq-studio/",
        search: "?ws=wss%3A%2F%2Fcustom.example%3A9000%2Fbridge",
      }),
      "wss://custom.example:9000/bridge",
    );
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "http:",
        host: "localhost:1420",
        hostname: "localhost",
        pathname: "/",
        search: "?ws=ws://100.64.0.5:5259",
      }),
      "ws://100.64.0.5:5259",
    );
  });

  it("ignores invalid ?ws= override and falls back to location matching", () => {
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "cq.pabloescriva.com",
        hostname: "cq.pabloescriva.com",
        pathname: "/",
        search: "?ws=http://evil.example",
      }),
      "wss://cq.pabloescriva.com/ws",
    );
  });

  it("auto-matches HTTPS root and Homelab Hub subpath origins", () => {
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "cq.pabloescriva.com",
        hostname: "cq.pabloescriva.com",
        pathname: "/",
      }),
      "wss://cq.pabloescriva.com/ws",
    );
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "hub.pabloescriva.com",
        hostname: "hub.pabloescriva.com",
        pathname: "/cq-studio/",
      }),
      "wss://hub.pabloescriva.com/cq-studio/ws",
    );
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "hub.pabloescriva.com",
        hostname: "hub.pabloescriva.com",
        pathname: "/cq-studio/index.html",
      }),
      "wss://hub.pabloescriva.com/cq-studio/ws",
    );
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "https:",
        host: "hub.pabloescriva.com",
        hostname: "hub.pabloescriva.com",
        pathname: "/cq-studio",
      }),
      "wss://hub.pabloescriva.com/cq-studio/ws",
    );
  });

  it("auto-matches non-loopback HTTP origins with ws://", () => {
    assert.equal(
      resolveDefaultWsUrl({
        protocol: "http:",
        host: "sdr.local:8080",
        hostname: "sdr.local",
        pathname: "/studio/",
      }),
      "ws://sdr.local:8080/studio/ws",
    );
  });

  it("uses local bridge URL for localhost, loopback, and Tauri/file protocols", () => {
    for (const loc of [
      { protocol: "http:", host: "localhost:1420", hostname: "localhost", pathname: "/" },
      { protocol: "http:", host: "127.0.0.1:1420", hostname: "127.0.0.1", pathname: "/" },
      { protocol: "http:", host: "[::1]:1420", hostname: "[::1]", pathname: "/" },
      { protocol: "tauri:", host: "localhost", hostname: "localhost", pathname: "/" },
      { protocol: "file:", host: "", hostname: "", pathname: "/index.html" },
      { protocol: "asset:", host: "localhost", hostname: "localhost", pathname: "/" },
      { protocol: "https:", host: "tauri.localhost", hostname: "tauri.localhost", pathname: "/" },
    ]) {
      assert.equal(
        resolveDefaultWsUrl(loc),
        LOCAL_DEFAULT_WS_URL,
        `expected local default for ${loc.protocol}//${loc.host}`,
      );
    }
  });
});

describe("CqBridgeClient invalid URL handling", () => {
  it("reports error state cleanly instead of throwing synchronously on invalid URL", () => {
    const states = [];
    const errors = [];
    const client = new CqBridgeClient(
      {
        onConnectionState: (state, detail) => states.push({ state, detail }),
        onError: (err) => errors.push(err.message),
      },
      { url: "http://not-websocket.example", reconnect: false },
    );

    assert.doesNotThrow(() => client.connect());
    assert.deepEqual(states, [{ state: "error", detail: "invalid URL" }]);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /Invalid WebSocket URL/);
  });
});
