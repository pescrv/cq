/** `virtual:bandplans`: the repository's `bandplans/*.toml`, turned into JSON at build time. */
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parse } from "smol-toml";

const DIR = fileURLToPath(new URL("../../../bandplans", import.meta.url));
const ID = "virtual:bandplans";

export default function bandplans() {
  return {
    name: "cq-bandplans",
    resolveId: (id) => (id === ID ? `\0${ID}` : undefined),
    load(id) {
      if (id !== `\0${ID}`) return undefined;
      const plans = readdirSync(DIR)
        .filter((name) => name.endsWith(".toml"))
        .sort()
        .map((name) => {
          const file = path.join(DIR, name);
          this.addWatchFile(file);
          const { meta, bands = [], utility = [] } = parse(readFileSync(file, "utf8"));
          return { id: meta.id, name: meta.name, bands, utility };
        });
      return `export default ${JSON.stringify(plans)};`;
    },
  };
}
