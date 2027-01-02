import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";

const readSrc = (rel) => readFileSync(path.resolve("src", rel), "utf8");

describe("Simple view layout", () => {
  it("keeps desktop spectrum full-height, 360px side column, 7-mode row and contained bookmark scroll", () => {
    const css = readSrc("styles.css");
    assert.match(css, /\[data-ui-level="simple"\]\s*\{\s*--side-w:\s*360px;/);
    assert.match(css, /\[data-ui-level="simple"\]\s+main\.grid\s*\{[\s\S]*?flex:\s*1;[\s\S]*?grid-template-areas:\s*"spectrum vfo"\s*"spectrum side";/);
    assert.match(css, /\[data-ui-level="simple"\]\s+\.spectrum-stage\s*\{[\s\S]*?flex:\s*1;[\s\S]*?height:\s*auto;/);
    assert.match(css, /\[data-ui-level="simple"\]\s+\.mode-row\s*\{[\s\S]*?grid-template-columns:\s*repeat\(7,\s*minmax\(0,\s*1fr\)\);/);
    assert.match(css, /\[data-ui-level="simple"\]\s+\.control-toggle\s*\{[\s\S]*?white-space:\s*nowrap;/);
    assert.match(css, /@media\s*\(min-width:\s*901px\)\s*\{[\s\S]*?\[data-ui-level="simple"\]\s+\.side-stack\s*\{[\s\S]*?contain:\s*size;[\s\S]*?\[data-ui-level="simple"\]\s+\.bookmark-strip\s*\{[\s\S]*?overflow-y:\s*auto;/);
    assert.match(css, /\[data-ui-level="simple"\]\.shell-offline\s+\.panel-vfo\s*>\s*\*/);
    assert.match(css, /@media\s*\(max-width:\s*520px\)\s*\{[\s\S]*?\[data-ui-level="simple"\]\s+\.topbar\s+\.conn-controls\s*\{[\s\S]*?flex-wrap:\s*nowrap;/);
  });

  it("renders the bookmarks section heading and explicit add-bookmark class", () => {
    const src = readSrc("components/BookmarksPanel.tsx");
    assert.match(src, /className="bookmarks-head"[\s\S]*?tr\("bookmarks\.section"\)/);
    assert.match(src, /className="bookmark-chip bookmark-chip-add"/);
  });

  it("supports in-spectrum start action and offline card overlay", () => {
    const spec = readSrc("components/SpectrumWaterfall.tsx");
    assert.match(spec, /onStart\?:\s*\(\)\s*=>\s*void;/);
    assert.match(spec, /offlineContent\?:\s*ReactNode;/);
    assert.match(spec, /className="btn btn-primary spectrum-start"/);

    const app = readSrc("App.tsx");
    assert.match(app, /shell-offline/);
    assert.match(app, /hidden=\{full \? fullTab !== "radio" \|\| offline : view !== null\}/);
    assert.match(app, /offlineContent=\{!field && offline \? offlineCard : undefined\}/);
    assert.match(app, /onStart=\{!field && isConnected && !isSourceRunning && !recovering \? handleStartSource : undefined\}/);
  });
});
