import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { DEFAULT_BOOKMARKS } from "../src/lib/bookmarks.ts";
import { EN, ES, initLang, resolveLang, setLang, tr } from "../src/lib/i18n.ts";

const placeholders = (text) => [...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

describe("dictionaries", () => {
  it("have every key in both languages", () => {
    assert.deepEqual(Object.keys(EN).filter((k) => !(k in ES)), [], "missing in Spanish");
    assert.deepEqual(Object.keys(ES).filter((k) => !(k in EN)), [], "missing in English");
    for (const dict of [EN, ES]) {
      assert.deepEqual(Object.entries(dict).filter(([, v]) => !v.trim()), []);
    }
  });

  it("fill the same variables in both", () => {
    for (const key of Object.keys(EN)) {
      assert.deepEqual(placeholders(ES[key]), placeholders(EN[key]), key);
    }
  });

  it("name every built-in bookmark", () => {
    for (const { id } of DEFAULT_BOOKMARKS) assert.ok(EN[`bookmark.${id}`], id);
  });
});

describe("choosing the language", () => {
  it("follows the browser until the user picks one", () => {
    assert.equal(resolveLang(null, ["es-ES", "en"]), "es");
    assert.equal(resolveLang(null, ["fr-FR"]), "en");
    assert.equal(resolveLang(null, []), "en");
    assert.equal(resolveLang("en", ["es-ES"]), "en");
    assert.equal(resolveLang("klingon", ["es"]), "es");
  });

  it("remembers the pick and translates with it", () => {
    const stored = new Map();
    const storage = { getItem: (k) => stored.get(k) ?? null, setItem: (k, v) => stored.set(k, v) };
    initLang(storage, ["en-GB"]);
    assert.equal(stored.size, 0);
    assert.equal(tr("sat.in", { span: "5:00" }), "in 5:00");
    setLang("es", storage);
    assert.equal(tr("sat.in", { span: "5:00" }), "en 5:00");
    initLang(storage, ["en-GB"]);
    assert.equal(tr("tab.planes"), "ADS-B");
    assert.equal(tr("tab.more"), "Más");
    setLang("en", storage);
  });
});
