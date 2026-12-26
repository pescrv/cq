import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import {
  THEME_LINK_ELEMENT_ID,
  THEME_PRESETS,
  THEME_STORAGE_KEY,
  YAESU_THEME_URL,
  applyThemeLink,
  clearStoredThemeUrl,
  formatThemeDisplayName,
  loadStoredThemeUrl,
  matchThemePreset,
  readThemeQueryParam,
  removeThemeLink,
  resolveInitialTheme,
  saveStoredThemeUrl,
  validateThemeUrl,
} from "../src/lib/themeLoader.ts";

function createMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem: (key) => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => {
      map.set(key, String(value));
    },
    removeItem: (key) => {
      map.delete(key);
    },
    dump: () => Object.fromEntries(map.entries()),
  };
}

function createFakeDocument() {
  const elements = new Map();
  const appended = [];

  const createElement = (tagName) => {
    const attrs = new Map();
    const el = {
      tagName: tagName.toUpperCase(),
      id: "",
      rel: "",
      href: "",
      onload: null,
      onerror: null,
      removed: false,
      setAttribute(name, value) {
        attrs.set(name, String(value));
      },
      getAttribute(name) {
        return attrs.has(name) ? attrs.get(name) : null;
      },
      remove() {
        el.removed = true;
        if (el.id && elements.get(el.id) === el) {
          elements.delete(el.id);
        }
      },
    };
    return el;
  };

  const doc = {
    head: {
      appendChild(el) {
        if (el.id) elements.set(el.id, el);
        appended.push(el);
        return el;
      },
    },
    getElementById(id) {
      return elements.get(id) ?? null;
    },
    createElement,
    getLinkCount: () => elements.size,
    getAppended: () => appended,
  };

  return doc;
}

describe("validateThemeUrl", () => {
  it("accepts https:// URLs including raw GitHub Gist CSS snippets", () => {
    assert.equal(
      validateThemeUrl(
        "  https://gist.githubusercontent.com/user/abc123/raw/yaesu.css  ",
      ),
      "https://gist.githubusercontent.com/user/abc123/raw/yaesu.css",
    );
    assert.equal(
      validateThemeUrl("https://gist.githubusercontent.com/user/abc123/raw"),
      "https://gist.githubusercontent.com/user/abc123/raw",
    );
    assert.equal(
      validateThemeUrl("https://example.org/themes/rig.css?v=2#main"),
      "https://example.org/themes/rig.css?v=2#main",
    );
  });

  it("accepts http://localhost and http://127.0.0.1 for local testing", () => {
    assert.equal(
      validateThemeUrl("http://localhost:8080/yaesu.css"),
      "http://localhost:8080/yaesu.css",
    );
    assert.equal(
      validateThemeUrl("http://127.0.0.1:4173/themes/custom.css"),
      "http://127.0.0.1:4173/themes/custom.css",
    );
    assert.equal(
      validateThemeUrl("http://localhost/snippet"),
      "http://localhost/snippet",
    );
  });

  it("accepts same-origin relative .css paths", () => {
    assert.equal(validateThemeUrl("./themes/yaesu.css"), "./themes/yaesu.css");
    assert.equal(validateThemeUrl("/themes/yaesu.css"), "/themes/yaesu.css");
    assert.equal(
      validateThemeUrl("./themes/custom.CSS?v=123"),
      "./themes/custom.CSS?v=123",
    );
  });

  it("rejects empty, malformed, whitespace, and unsafe schemes", () => {
    const rejected = [
      "",
      "   ",
      "not-a-url",
      "yaesu.css",
      "themes/yaesu.css",
      "javascript:alert(1)",
      "JAVASCRIPT:alert(1)",
      "data:text/css,body{background:red}",
      "vbscript:msgbox(1)",
      "blob:https://example.com/1234",
      "file:///etc/passwd",
      "ftp://example.com/theme.css",
      "ws://127.0.0.1:5259/theme.css",
      "wss://example.com/theme.css",
      "http://example.com/theme.css",
      "http://192.168.1.10/theme.css",
      "//evil.example/theme.css",
      "/themes/yaesu.js",
      "./index.html",
      "./themes/",
      "./themes\\yaesu.css",
      "https://example.com/bad url.css",
      "https://example.com/a\n.css",
      "https://",
    ];
    for (const candidate of rejected) {
      assert.equal(
        validateThemeUrl(candidate),
        null,
        `expected rejection for ${JSON.stringify(candidate)}`,
      );
    }
  });
});

describe("query param & initial theme resolution", () => {
  it("reads and validates ?theme= query parameter", () => {
    assert.deepEqual(readThemeQueryParam(""), {
      raw: null,
      valid: null,
      invalid: false,
    });
    assert.deepEqual(
      readThemeQueryParam("?theme=.%2Fthemes%2Fyaesu.css"),
      {
        raw: "./themes/yaesu.css",
        valid: "./themes/yaesu.css",
        invalid: false,
      },
    );
    assert.deepEqual(readThemeQueryParam("?theme=javascript:alert(1)"), {
      raw: "javascript:alert(1)",
      valid: null,
      invalid: true,
    });
  });

  it("prioritizes valid ?theme= over localStorage", () => {
    const storage = createMemoryStorage({
      [THEME_STORAGE_KEY]: "./themes/yaesu.css",
    });
    const resolved = resolveInitialTheme({
      search: "?theme=https%3A%2F%2Fgist.githubusercontent.com%2Fu%2F1%2Fraw%2Frig.css",
      storage,
    });
    assert.deepEqual(resolved, {
      url: "https://gist.githubusercontent.com/u/1/raw/rig.css",
      source: "query",
      rejectedQueryUrl: null,
    });
  });

  it("falls back to stored valid theme when ?theme= is invalid", () => {
    const storage = createMemoryStorage({
      [THEME_STORAGE_KEY]: "./themes/yaesu.css",
    });
    const resolved = resolveInitialTheme({
      search: "?theme=data:text/css,body{}",
      storage,
    });
    assert.deepEqual(resolved, {
      url: "./themes/yaesu.css",
      source: "storage",
      rejectedQueryUrl: "data:text/css,body{}",
    });
  });

  it("falls back to default and ignores tampered storage entries", () => {
    const storage = createMemoryStorage({
      [THEME_STORAGE_KEY]: "javascript:alert(1)",
    });
    const resolved = resolveInitialTheme({ search: "", storage });
    assert.deepEqual(resolved, {
      url: null,
      source: "default",
      rejectedQueryUrl: null,
    });
  });
});

describe("safe localStorage persistence", () => {
  it("saves, loads, and clears valid theme URLs", () => {
    const storage = createMemoryStorage();
    assert.equal(saveStoredThemeUrl(YAESU_THEME_URL, storage), true);
    assert.equal(loadStoredThemeUrl(storage), YAESU_THEME_URL);
    assert.equal(clearStoredThemeUrl(storage), true);
    assert.equal(loadStoredThemeUrl(storage), null);
  });

  it("refuses to persist invalid theme URLs", () => {
    const storage = createMemoryStorage();
    assert.equal(saveStoredThemeUrl("javascript:alert(1)", storage), false);
    assert.deepEqual(storage.dump(), {});
  });

  it("guards against null or throwing storage backends", () => {
    assert.equal(loadStoredThemeUrl(null), null);
    assert.equal(saveStoredThemeUrl(YAESU_THEME_URL, null), false);
    assert.equal(clearStoredThemeUrl(null), false);

    const broken = {
      getItem() {
        throw new Error("SecurityError");
      },
      setItem() {
        throw new Error("QuotaExceededError");
      },
      removeItem() {
        throw new Error("SecurityError");
      },
    };
    assert.equal(loadStoredThemeUrl(broken), null);
    assert.equal(saveStoredThemeUrl(YAESU_THEME_URL, broken), false);
    assert.equal(clearStoredThemeUrl(broken), false);
  });
});

describe("applyThemeLink & removeThemeLink", () => {
  it("injects a single link element and reuses it on subsequent updates", () => {
    const doc = createFakeDocument();
    const events = [];

    const first = applyThemeLink(
      "./themes/yaesu.css",
      { onLoad: (u) => events.push(["load", u]) },
      doc,
    );
    assert.equal(first.ok, true);
    assert.equal(doc.getLinkCount(), 1);
    const link = doc.getElementById(THEME_LINK_ELEMENT_ID);
    assert.ok(link);
    assert.equal(link.rel, "stylesheet");
    assert.equal(link.href, "./themes/yaesu.css");

    link.onload?.();
    assert.deepEqual(events, [["load", "./themes/yaesu.css"]]);

    const second = applyThemeLink(
      "https://gist.githubusercontent.com/user/id/raw/custom.css",
      { onLoad: (u) => events.push(["load", u]) },
      doc,
    );
    assert.equal(second.ok, true);
    assert.equal(doc.getLinkCount(), 1);
    assert.equal(doc.getAppended().length, 1);
    assert.equal(
      doc.getElementById(THEME_LINK_ELEMENT_ID).href,
      "https://gist.githubusercontent.com/user/id/raw/custom.css",
    );
  });

  it("removes broken link element and reports error without breaking default UI", () => {
    const doc = createFakeDocument();
    const errors = [];

    const res = applyThemeLink(
      "https://example.com/missing.css",
      { onError: (url, msg) => errors.push({ url, msg }) },
      doc,
    );
    assert.equal(res.ok, true);
    const link = doc.getElementById(THEME_LINK_ELEMENT_ID);
    assert.ok(link);

    link.onerror?.();
    assert.equal(doc.getElementById(THEME_LINK_ELEMENT_ID), null);
    assert.equal(errors.length, 1);
    assert.match(errors[0].msg, /Default UI preserved/);
  });

  it("ignores stale onload/onerror after a newer theme request or reset", () => {
    const doc = createFakeDocument();
    const events = [];

    const first = applyThemeLink(
      "https://example.com/slow.css",
      {
        onLoad: (u) => events.push(["load", u]),
        onError: (u) => events.push(["error", u]),
      },
      doc,
    );
    const staleOnLoad = first.element.onload;
    const staleOnError = first.element.onerror;

    applyThemeLink(
      "./themes/yaesu.css",
      { onLoad: (u) => events.push(["load", u]) },
      doc,
    );
    staleOnLoad?.();
    staleOnError?.();
    assert.deepEqual(events, []);

    assert.equal(removeThemeLink(doc), true);
    assert.equal(removeThemeLink(doc), false);
    assert.equal(doc.getElementById(THEME_LINK_ELEMENT_ID), null);
  });

  it("rejects invalid URLs without touching the DOM and handles missing document", () => {
    const doc = createFakeDocument();
    const res = applyThemeLink("javascript:alert(1)", undefined, doc);
    assert.equal(res.ok, false);
    assert.equal(doc.getLinkCount(), 0);
    assert.equal(applyThemeLink(YAESU_THEME_URL, undefined, null).ok, false);
    assert.equal(removeThemeLink(null), false);
  });

  it("immediately invokes onLoad when re-applying an already-loaded URL", () => {
    const doc = createFakeDocument();
    const loaded = [];
    const first = applyThemeLink(
      YAESU_THEME_URL,
      { onLoad: (u) => loaded.push(u) },
      doc,
    );
    first.element.onload?.();
    const second = applyThemeLink(
      YAESU_THEME_URL,
      { onLoad: (u) => loaded.push(u) },
      doc,
    );
    assert.equal(second.ok, true);
    assert.deepEqual(loaded, [YAESU_THEME_URL, YAESU_THEME_URL]);
  });
});

describe("presets & bundled Yaesu theme", () => {
  it("matches presets and formats display names cleanly", () => {
    assert.deepEqual(
      THEME_PRESETS.map((p) => p.id),
      ["default", "yaesu", "custom"],
    );
    assert.equal(matchThemePreset(null), "default");
    assert.equal(matchThemePreset(""), "default");
    assert.equal(matchThemePreset("./themes/yaesu.css"), "yaesu");
    assert.equal(matchThemePreset("/themes/yaesu.css"), "yaesu");
    assert.equal(matchThemePreset("https://example.com/my.css"), "custom");

    assert.equal(formatThemeDisplayName(YAESU_THEME_URL), "Yaesu FT-710 / DX");
    assert.equal(
      formatThemeDisplayName("https://gist.githubusercontent.com/u/1/raw/cockpit.css"),
      "cockpit.css",
    );
    assert.equal(
      formatThemeDisplayName("https://gist.githubusercontent.com/u/1/raw"),
      "gist.githubusercontent.com",
    );
  });

  it("ships a self-contained public/themes/yaesu.css with core cockpit variables", () => {
    const cssPath = path.resolve(process.cwd(), "public/themes/yaesu.css");
    const css = readFileSync(cssPath, "utf8");
    for (const token of [
      ":root",
      "--bg:",
      "--panel:",
      "--border:",
      "--text:",
      "--accent:",
      "--vfo-color:",
      "--vfo-glow:",
      "--smeter-fill:",
      "--smeter-glow:",
      "--btn-bg:",
    ]) {
      assert.ok(css.includes(token), `expected yaesu.css to define ${token}`);
    }
    const cssWithoutComments = css.replace(/\/\*[\s\S]*?\*\//g, "");
    assert.equal(
      /url\s*\(/i.test(cssWithoutComments),
      false,
      "yaesu.css must not depend on external URLs",
    );
    assert.equal(
      /@import\b/i.test(cssWithoutComments),
      false,
      "yaesu.css must be standalone",
    );
  });
});
