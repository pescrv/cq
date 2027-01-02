import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "..");
const testsDir = path.join(rootDir, "tests");

const testFiles = readdirSync(testsDir)
  .filter((name) => name.endsWith(".test.mjs") || name.endsWith(".test.ts"))
  .sort()
  .map((name) => path.join(testsDir, name));

if (testFiles.length === 0) {
  console.error(`No test files found in ${testsDir}`);
  process.exit(1);
}

const cacheDir = path.join(rootDir, "node_modules", ".cache");
mkdirSync(cacheDir, { recursive: true });
const outDir = mkdtempSync(path.join(cacheDir, "cq-studio-tests-"));

try {
  const bundledFiles = [];
  for (const entry of testFiles) {
    const outFile = path.join(
      outDir,
      `${path.basename(entry, path.extname(entry))}.mjs`,
    );
    await build({
      entryPoints: [entry],
      outfile: outFile,
      bundle: true,
      platform: "node",
      format: "esm",
      packages: "external",
      jsx: "automatic",
      target: "es2022",
      sourcemap: "inline",
      logLevel: "warning",
    });
    bundledFiles.push(outFile);
  }

  execFileSync(process.execPath, ["--test", ...bundledFiles], {
    stdio: "inherit",
    cwd: rootDir,
  });
} catch (err) {
  if (err && typeof err === "object" && "status" in err && typeof err.status === "number") {
    process.exitCode = err.status;
  } else {
    console.error(err);
    process.exitCode = 1;
  }
} finally {
  rmSync(outDir, { recursive: true, force: true });
}
