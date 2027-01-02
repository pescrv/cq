// Build cq-sentinel and copy it where `bundle.externalBin` expects it.
// Usage: node scripts/stage-sidecar.mjs [target-triple]   (default: this machine)
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const studio = join(dirname(fileURLToPath(import.meta.url)), "..");
const repo = join(studio, "..", "..");
const run = (cmd, args) => execFileSync(cmd, args, { cwd: repo, encoding: "utf8", maxBuffer: 1 << 26 });

const target = process.argv[2] ?? /^host: (.+)$/m.exec(run("rustc", ["-vV"]))[1];
const exe = target.includes("windows") ? ".exe" : "";
execFileSync("cargo", ["build", "--release", "--locked", "-p", "cq-sentinel", "--target", target], {
  cwd: repo,
  stdio: "inherit",
});
const targetDir = JSON.parse(run("cargo", ["metadata", "--format-version", "1", "--no-deps"])).target_directory;
const out = join(studio, "src-tauri", "binaries", `cq-studio-sentinel-${target}${exe}`);
mkdirSync(dirname(out), { recursive: true });
copyFileSync(join(targetDir, target, "release", `cq-sentinel${exe}`), out);
chmodSync(out, 0o755);
console.log(out);
