import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { EN } from "../src/lib/i18n.ts";
import { checkUpdate, updateErrorKey } from "../src/lib/update.ts";

// Tests run from the package directory.
const read = (file) => readFileSync(file, "utf8");
const versionOf = (toml, table) =>
  new RegExp(`\\[${table}\\][^\\[]*?^version = "([^"]+)"`, "m").exec(toml)?.[1];

describe("check for updates", () => {
  it("shows what the host found", async () => {
    const found = { status: "available", version: "9.0.0", notesUrl: "n", downloadUrl: "d" };
    assert.deepEqual(await checkUpdate(async () => found), found);
  });

  it("turns each host error into its own message", async () => {
    for (const kind of ["network", "rateLimit", "badResponse"]) {
      const state = await checkUpdate(() => Promise.reject(kind));
      assert.deepEqual(state, { status: "error", error: `update.error.${kind}` });
      assert.ok(EN[state.error]);
    }
    assert.equal(updateErrorKey(new Error("boom")), "update.error.badResponse");
  });

  it("has one version for the package, the host and the engine", () => {
    const { version } = JSON.parse(read("package.json"));
    assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, "../package.json");
    assert.equal(versionOf(read("src-tauri/Cargo.toml"), "package"), version);
    assert.equal(versionOf(read("../../Cargo.toml"), "workspace\\.package"), version);
  });
});
