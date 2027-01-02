import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import DesktopConnectionControl from "../src/components/DesktopConnectionControl.tsx";
import DesktopSourceModal from "../src/components/DesktopSourceModal.tsx";
import { FirstLaunchServerSection } from "../src/components/FirstLaunchModal.tsx";
import {
  DESKTOP_MODE_STORAGE_KEY,
  DESKTOP_REMOTE_URL_STORAGE_KEY,
  engineError,
  isDesktop,
  loadDesktopMode,
  loadRemoteUrl,
  prepareRemoteConnection,
  resolveDesktopStartup,
  rtlTcpUri,
  runDesktopStartup,
  saveDesktopMode,
  saveRemoteUrl,
} from "../src/lib/desktop.ts";
import { setLang } from "../src/lib/i18n.ts";
import { saveSession } from "../src/lib/session.ts";
import { saveToken } from "../src/lib/token.ts";

const memoryStorage = () => {
  const map = new Map();
  return {
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => map.set(k, v),
    removeItem: (k) => map.delete(k),
  };
};

const brokenStorage = () => ({
  getItem: () => {
    throw new Error("blocked");
  },
  setItem: () => {
    throw new Error("blocked");
  },
  removeItem: () => {
    throw new Error("blocked");
  },
});

describe("desktop app", () => {
  it("builds an rtl_tcp URI from a typed address", () => {
    assert.equal(rtlTcpUri(" 192.168.1.10 "), "rtl_tcp://192.168.1.10:1234");
    assert.equal(rtlTcpUri("pi.local:2000"), "rtl_tcp://pi.local:2000");
    assert.equal(rtlTcpUri("rtl_tcp://[::1]:1234"), "rtl_tcp://[::1]:1234");
    for (const bad of ["", "host:0", "host:99999", "a b", "http://host"]) assert.equal(rtlTcpUri(bad), null);
  });

  it("is off in a browser, and reads the host's errors", () => {
    assert.equal(isDesktop(), false);
    assert.deepEqual(engineError({ noDevice: true, message: "none" }), { noDevice: true, message: "none" });
    assert.deepEqual(engineError("boom"), { noDevice: false, message: "boom" });
  });

  it("persists local vs remote mode and remote URL cleanly", () => {
    const storage = memoryStorage();
    assert.equal(loadDesktopMode(storage), "local");
    assert.equal(loadRemoteUrl(storage), null);

    saveDesktopMode(storage, "remote");
    assert.equal(storage.getItem(DESKTOP_MODE_STORAGE_KEY), "remote");
    assert.equal(loadDesktopMode(storage), "remote");

    saveRemoteUrl(storage, "  wss://pi.tail035c1.ts.net/ws  ");
    assert.equal(storage.getItem(DESKTOP_REMOTE_URL_STORAGE_KEY), "wss://pi.tail035c1.ts.net/ws");
    assert.equal(loadRemoteUrl(storage), "wss://pi.tail035c1.ts.net/ws");

    // Invalid URLs are ignored rather than corrupting the saved remote target.
    saveRemoteUrl(storage, "http://evil.example");
    assert.equal(loadRemoteUrl(storage), "wss://pi.tail035c1.ts.net/ws");

    saveRemoteUrl(storage, null);
    assert.equal(loadRemoteUrl(storage), null);

    // Switching back to local persists cleanly.
    saveDesktopMode(storage, "local");
    assert.equal(loadDesktopMode(storage), "local");

    // Unavailable storage falls back gracefully.
    const broken = brokenStorage();
    saveDesktopMode(broken, "remote");
    saveRemoteUrl(broken, "ws://100.115.193.117:5259");
    assert.equal(loadDesktopMode(broken), "local");
    assert.equal(loadRemoteUrl(broken), null);
  });

  it("does not start the local engine on startup when remote mode is remembered", () => {
    const storage = memoryStorage();
    saveDesktopMode(storage, "remote");
    saveRemoteUrl(storage, "ws://100.115.193.117:5259");
    saveSession(storage, "ws://100.115.193.117:5259");

    assert.deepEqual(resolveDesktopStartup(storage), {
      mode: "remote",
      url: "ws://100.115.193.117:5259",
      autoConnect: true,
    });

    let localStarts = 0;
    const urlsSet = [];
    const remoteConnects = [];
    runDesktopStartup({
      storage,
      startLocal: () => {
        localStarts += 1;
      },
      setUrl: (u) => urlsSet.push(u),
      connectRemote: (u) => remoteConnects.push(u),
    });

    assert.equal(localStarts, 0, "local sidecar must never be started when remote mode is remembered");
    assert.deepEqual(urlsSet, ["ws://100.115.193.117:5259"]);
    assert.deepEqual(remoteConnects, ["ws://100.115.193.117:5259"]);
  });

  it("stays offline with remembered remote URL without starting local engine after manual disconnect", () => {
    const storage = memoryStorage();
    saveDesktopMode(storage, "remote");
    saveRemoteUrl(storage, "wss://pi.tail035c1.ts.net/ws");
    saveSession(storage, null);

    assert.deepEqual(resolveDesktopStartup(storage), {
      mode: "remote",
      url: "wss://pi.tail035c1.ts.net/ws",
      autoConnect: false,
    });

    let localStarts = 0;
    const urlsSet = [];
    const remoteConnects = [];
    runDesktopStartup({
      storage,
      startLocal: () => {
        localStarts += 1;
      },
      setUrl: (u) => urlsSet.push(u),
      connectRemote: (u) => remoteConnects.push(u),
    });

    assert.equal(localStarts, 0);
    assert.deepEqual(urlsSet, ["wss://pi.tail035c1.ts.net/ws"]);
    assert.deepEqual(remoteConnects, []);
  });

  it("starts local engine on startup by default and after switching back from remote", () => {
    const storage = memoryStorage();
    let localStarts = 0;
    const remoteConnects = [];

    runDesktopStartup({
      storage,
      startLocal: () => {
        localStarts += 1;
      },
      setUrl: () => {},
      connectRemote: (u) => remoteConnects.push(u),
    });
    assert.equal(localStarts, 1);
    assert.deepEqual(remoteConnects, []);

    // Switch to remote, then back to local.
    saveDesktopMode(storage, "remote");
    saveRemoteUrl(storage, "ws://100.115.193.117:5259");
    saveDesktopMode(storage, "local");

    runDesktopStartup({
      storage,
      startLocal: () => {
        localStarts += 1;
      },
      setUrl: () => {},
      connectRemote: (u) => remoteConnects.push(u),
    });
    assert.equal(localStarts, 2);
    assert.deepEqual(remoteConnects, []);
  });

  it("normalizes remote URLs and validates optional or remembered session tokens", () => {
    const session = memoryStorage();
    const store = () => session;

    assert.deepEqual(prepareRemoteConnection("100.115.193.117", "", store), {
      ok: true,
      url: "ws://100.115.193.117:5259",
      token: "",
    });
    assert.deepEqual(prepareRemoteConnection("pi.tail035c1.ts.net:6000", "secret-token_1234", store), {
      ok: true,
      url: "ws://pi.tail035c1.ts.net:6000",
      token: "secret-token_1234",
    });

    // Falls back to token remembered in sessionStorage for the normalized URL.
    saveToken(store, "wss://pi.tail035c1.ts.net/ws", "0123456789abcdef");
    assert.deepEqual(prepareRemoteConnection("  wss://pi.tail035c1.ts.net/ws ", "", store), {
      ok: true,
      url: "wss://pi.tail035c1.ts.net/ws",
      token: "0123456789abcdef",
    });

    // Typed token wins over remembered token.
    assert.deepEqual(prepareRemoteConnection("wss://pi.tail035c1.ts.net/ws", "override_token_99", store), {
      ok: true,
      url: "wss://pi.tail035c1.ts.net/ws",
      token: "override_token_99",
    });

    // Rejects invalid URLs and illegal tokens.
    assert.deepEqual(prepareRemoteConnection("http://100.115.193.117:5259", "", store), {
      ok: false,
      reason: "invalid_url",
    });
    assert.deepEqual(prepareRemoteConnection("", "", store), {
      ok: false,
      reason: "invalid_url",
    });
    assert.deepEqual(prepareRemoteConnection("ws://100.115.193.117:5259", "bad token/secret", store), {
      ok: false,
      reason: "invalid_token",
    });
  });

  it("renders DesktopConnectionControl cleanly for local, remote, settings, and compact modes", () => {
    setLang("en", memoryStorage());

    const localOffline = renderToStaticMarkup(
      createElement(DesktopConnectionControl, {
        mode: "local",
        onModeChange: () => {},
        wsUrl: "ws://127.0.0.1:5259",
        onWsUrlChange: () => {},
        token: "",
        onTokenChange: () => {},
        offline: true,
        engineStarting: false,
        urlLabel: "Server address",
        onStartLocal: () => {},
        onConnectRemote: () => {},
      }),
    );
    assert.match(localOffline, /Local engine/);
    assert.match(localOffline, /Remote Sentinel/);
    assert.match(localOffline, /aria-pressed="true"[^>]*>Local engine/);
    assert.match(localOffline, /Detect radio/);
    assert.doesNotMatch(localOffline, /type="password"/);

    const remoteOffline = renderToStaticMarkup(
      createElement(DesktopConnectionControl, {
        mode: "remote",
        onModeChange: () => {},
        wsUrl: "ws://100.115.193.117:5259",
        onWsUrlChange: () => {},
        token: "",
        onTokenChange: () => {},
        offline: true,
        engineStarting: false,
        urlLabel: "Server address",
        onStartLocal: () => {},
        onConnectRemote: () => {},
      }),
    );
    assert.match(remoteOffline, /aria-pressed="true"[^>]*>Remote Sentinel/);
    assert.match(remoteOffline, /value="ws:\/\/100\.115\.193\.117:5259"/);
    assert.match(remoteOffline, /type="password"/);
    assert.match(remoteOffline, />Connect</);
    assert.doesNotMatch(remoteOffline, /Detect radio/);

    const localConnectedInSettings = renderToStaticMarkup(
      createElement(DesktopConnectionControl, {
        mode: "local",
        onModeChange: () => {},
        wsUrl: "ws://127.0.0.1:5259",
        onWsUrlChange: () => {},
        token: "",
        onTokenChange: () => {},
        offline: false,
        engineStarting: false,
        urlLabel: "Server address",
        inSettings: true,
        onStartLocal: () => {},
        onConnectRemote: () => {},
      }),
    );
    assert.match(localConnectedInSettings, /Remote Sentinel/);
    assert.match(localConnectedInSettings, /Using local engine/);
    assert.match(localConnectedInSettings, /ws:\/\/127\.0\.0\.1:5259/);

    // Spanish localization check.
    setLang("es", memoryStorage());
    const spanishRemote = renderToStaticMarkup(
      createElement(DesktopConnectionControl, {
        mode: "remote",
        onModeChange: () => {},
        wsUrl: "",
        onWsUrlChange: () => {},
        token: "",
        onTokenChange: () => {},
        offline: true,
        engineStarting: false,
        urlLabel: "Dirección del servidor",
        compact: true,
        onStartLocal: () => {},
        onConnectRemote: () => {},
      }),
    );
    assert.match(spanishRemote, /Motor local/);
    assert.match(spanishRemote, /Sentinel remoto/);
    assert.match(spanishRemote, /desktop-conn-compact/);
    setLang("en", memoryStorage());
  });

  it("renders remote Sentinel option in DesktopSourceModal and FirstLaunchServerSection", () => {
    setLang("en", memoryStorage());

    const sourceModalHtml = renderToStaticMarkup(
      createElement(DesktopSourceModal, {
        problem: { noDevice: true, message: "no RTL-SDR dongle found" },
        onStart: () => {},
        onUseRemote: () => {},
        onClose: () => {},
      }),
    );
    assert.match(sourceModalHtml, /Connect to remote Sentinel/);
    assert.doesNotMatch(sourceModalHtml, /Use the simulator|SIMULATED/);

    const firstLaunchRemoteHtml = renderToStaticMarkup(
      createElement(FirstLaunchServerSection, {
        desktop: true,
        mode: "remote",
        url: "ws://100.115.193.117:5259",
        token: "",
        onModeChange: () => {},
        onUrlChange: () => {},
        onTokenChange: () => {},
        onSubmit: () => {},
      }),
    );
    assert.match(firstLaunchRemoteHtml, /Local engine/);
    assert.match(firstLaunchRemoteHtml, /Remote Sentinel/);
    assert.match(firstLaunchRemoteHtml, /ws:\/\/100\.115\.193\.117:5259/);
    assert.match(firstLaunchRemoteHtml, /type="password"/);

    const firstLaunchLocalHtml = renderToStaticMarkup(
      createElement(FirstLaunchServerSection, {
        desktop: true,
        mode: "local",
        url: "",
        token: "",
        onModeChange: () => {},
        onUrlChange: () => {},
        onTokenChange: () => {},
        onSubmit: () => {},
      }),
    );
    assert.match(firstLaunchLocalHtml, /built-in cq-sentinel engine/);
    assert.doesNotMatch(firstLaunchLocalHtml, /type="password"/);

    const firstLaunchWebHtml = renderToStaticMarkup(
      createElement(FirstLaunchServerSection, {
        desktop: false,
        mode: "remote",
        url: "ws://127.0.0.1:5259",
        token: "",
        onModeChange: () => {},
        onUrlChange: () => {},
        onTokenChange: () => {},
        onSubmit: () => {},
      }),
    );
    assert.doesNotMatch(firstLaunchWebHtml, /Local engine/);
    assert.match(firstLaunchWebHtml, /ws:\/\/127\.0\.0\.1:5259/);
  });

  it("invokes mode switch, local start, and remote connect callbacks from DesktopConnectionControl", () => {
    setLang("en", memoryStorage());
    const findElements = (node, pred, out = []) => {
      if (!node || typeof node !== "object") return out;
      if (Array.isArray(node)) {
        for (const item of node) findElements(item, pred, out);
        return out;
      }
      if (pred(node)) out.push(node);
      if (node.props?.children) findElements(node.props.children, pred, out);
      return out;
    };

    const modeChanges = [];
    let localStarts = 0;
    let remoteConnects = 0;

    const localTree = DesktopConnectionControl({
      mode: "local",
      onModeChange: (m) => modeChanges.push(m),
      wsUrl: "ws://127.0.0.1:5259",
      onWsUrlChange: () => {},
      token: "",
      onTokenChange: () => {},
      offline: true,
      engineStarting: false,
      urlLabel: "Server address",
      onStartLocal: () => {
        localStarts += 1;
      },
      onConnectRemote: () => {
        remoteConnects += 1;
      },
    });
    const localButtons = findElements(localTree, (el) => el.type === "button");
    localButtons.find((b) => b.props.children === "Remote Sentinel").props.onClick();
    localButtons.find((b) => b.props.children === "Detect radio").props.onClick();
    assert.deepEqual(modeChanges, ["remote"]);
    assert.equal(localStarts, 1);

    const remoteTree = DesktopConnectionControl({
      mode: "remote",
      onModeChange: (m) => modeChanges.push(m),
      wsUrl: "ws://100.115.193.117:5259",
      onWsUrlChange: () => {},
      token: "0123456789abcdef",
      onTokenChange: () => {},
      offline: true,
      engineStarting: false,
      urlLabel: "Server address",
      onStartLocal: () => {
        localStarts += 1;
      },
      onConnectRemote: () => {
        remoteConnects += 1;
      },
    });
    const remoteButtons = findElements(remoteTree, (el) => el.type === "button");
    remoteButtons.find((b) => b.props.children === "Local engine").props.onClick();
    const forms = findElements(remoteTree, (el) => el.type === "form");
    let prevented = false;
    forms[0].props.onSubmit({ preventDefault: () => { prevented = true; } });
    assert.deepEqual(modeChanges, ["remote", "local"]);
    assert.equal(prevented, true);
    assert.equal(remoteConnects, 1);
  });

  it("keeps Tauri CSP minimally broadened to ws: and wss: only in connect-src", () => {
    const confPath = path.resolve(process.cwd(), "src-tauri", "tauri.conf.json");
    const conf = JSON.parse(readFileSync(confPath, "utf8"));
    const csp = conf.app?.security?.csp ?? "";
    assert.match(csp, /default-src 'self'/);
    const connectSrc = csp
      .split(";")
      .map((s) => s.trim())
      .find((s) => s.startsWith("connect-src "));
    assert.ok(connectSrc, "connect-src directive must exist");
    const tokens = connectSrc.split(/\s+/);
    assert.ok(tokens.includes("ws:"), "connect-src must allow ws:");
    assert.ok(tokens.includes("wss:"), "connect-src must allow wss:");
    assert.ok(!tokens.includes("http:"), "connect-src must not open arbitrary http:");
    assert.ok(!tokens.includes("https:"), "connect-src must not open arbitrary https:");
    assert.ok(!tokens.includes("*"), "connect-src must not use wildcard *");
  });
});
