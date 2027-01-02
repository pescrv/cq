import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { CqBridgeClient } from "../src/bridge/client.ts";
import {
  getWsEndpointPresets,
  LOCAL_DEFAULT_WS_URL,
  matchWsEndpointPreset,
  normalizeRemoteWsUrl,
  resolveDefaultWsUrl,
  resolveOriginWsUrl,
  validateWsUrl,
} from "../src/lib/wsUrl.ts";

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

describe("endpoint presets", () => {
  it("resolves same-origin /ws URL only for http/https origins with host", () => {
    assert.equal(resolveOriginWsUrl(null), null);
    assert.equal(
      resolveOriginWsUrl({ protocol: "file:", host: "", hostname: "", pathname: "/index.html" }),
      null,
    );
    assert.equal(
      resolveOriginWsUrl({
        protocol: "https:",
        host: "hub.pabloescriva.com",
        hostname: "hub.pabloescriva.com",
        pathname: "/cq-studio/",
      }),
      "wss://hub.pabloescriva.com/cq-studio/ws",
    );
    assert.equal(
      resolveOriginWsUrl({
        protocol: "http:",
        host: "localhost:5173",
        hostname: "localhost",
        pathname: "/",
      }),
      "ws://localhost:5173/ws",
    );
  });

  it("builds local, origin, and custom presets for web origins", () => {
    const presets = getWsEndpointPresets({
      protocol: "https:",
      host: "hub.pabloescriva.com",
      hostname: "hub.pabloescriva.com",
      pathname: "/cq-studio/",
    });
    assert.deepEqual(
      presets.map((p) => p.id),
      ["local", "origin", "custom"],
    );
    assert.equal(presets[0].url, LOCAL_DEFAULT_WS_URL);
    assert.equal(presets[1].url, "wss://hub.pabloescriva.com/cq-studio/ws");
    assert.equal(presets[2].url, null);
  });

  it("omits origin preset for non-HTTP desktop/file origins and Windows tauri.localhost", () => {
    const presets = getWsEndpointPresets({
      protocol: "file:",
      host: "",
      hostname: "",
      pathname: "/app/index.html",
    });
    assert.deepEqual(
      presets.map((p) => p.id),
      ["local", "custom"],
    );
    assert.equal(
      resolveOriginWsUrl({
        protocol: "http:",
        host: "tauri.localhost",
        hostname: "tauri.localhost",
        pathname: "/",
      }),
      null,
    );
    assert.equal(
      resolveOriginWsUrl({
        protocol: "https:",
        host: "tauri.localhost",
        hostname: "tauri.localhost",
        pathname: "/",
      }),
      null,
    );
    assert.deepEqual(
      getWsEndpointPresets({
        protocol: "http:",
        host: "tauri.localhost",
        hostname: "tauri.localhost",
        pathname: "/",
      }).map((p) => p.id),
      ["local", "custom"],
    );
  });

  it("normalizes remote Sentinel WebSocket addresses and rejects unsafe schemes", () => {
    assert.equal(normalizeRemoteWsUrl("ws://100.115.193.117:5259"), "ws://100.115.193.117:5259");
    assert.equal(normalizeRemoteWsUrl("  wss://pi.tail035c1.ts.net/ws  "), "wss://pi.tail035c1.ts.net/ws");
    assert.equal(normalizeRemoteWsUrl("100.115.193.117"), "ws://100.115.193.117:5259");
    assert.equal(normalizeRemoteWsUrl("pi.tail035c1.ts.net:6000"), "ws://pi.tail035c1.ts.net:6000");
    assert.equal(normalizeRemoteWsUrl("[fd7a:115c:a1e0::1]"), "ws://[fd7a:115c:a1e0::1]:5259");
    assert.equal(normalizeRemoteWsUrl("[fd7a:115c:a1e0::1]:5259"), "ws://[fd7a:115c:a1e0::1]:5259");
    assert.equal(normalizeRemoteWsUrl("sdr.example/ws"), "ws://sdr.example/ws");
    for (const bad of [
      "",
      "   ",
      "http://100.115.193.117:5259",
      "https://sdr.example/ws",
      "javascript:alert(1)",
      "ws://",
      "host:0",
      "host:99999",
      "a b",
      "bad..host",
    ]) {
      assert.equal(normalizeRemoteWsUrl(bad), null, `expected null for ${JSON.stringify(bad)}`);
    }
  });

  it("matches URLs to presets with whitespace trimming and custom fallback", () => {
    const presets = getWsEndpointPresets({
      protocol: "https:",
      host: "hub.pabloescriva.com",
      hostname: "hub.pabloescriva.com",
      pathname: "/cq-studio/",
    });
    assert.equal(matchWsEndpointPreset(`  ${LOCAL_DEFAULT_WS_URL}  `, presets), "local");
    assert.equal(matchWsEndpointPreset("wss://hub.pabloescriva.com/cq-studio/ws", presets), "origin");
    assert.equal(matchWsEndpointPreset("wss://other.example:9000/ws", presets), "custom");
    assert.equal(matchWsEndpointPreset("invalid", presets), "custom");
  });
});
