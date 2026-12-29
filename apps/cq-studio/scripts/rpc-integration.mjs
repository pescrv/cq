/**
 * Call the bridge client's U3 methods against a real `cq-sentinel serve --device sim`,
 * started here on a free port and stopped at the end.
 *
 *   CQ_SENTINEL_BIN=/path/to/cq-sentinel [CQ_DATA_ROOT=/dir] node scripts/rpc-integration.mjs
 *
 * Prints what each call returned. Exits 1 if a call that should work is rejected, or one
 * that should be rejected is accepted.
 */
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";
import { build } from "esbuild";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const bin = process.env.CQ_SENTINEL_BIN;
if (!bin) {
  console.error("Set CQ_SENTINEL_BIN to a built cq-sentinel");
  process.exit(2);
}
const dataRoot = process.env.CQ_DATA_ROOT ?? tmpdir();
mkdirSync(dataRoot, { recursive: true });
const dataDir = mkdtempSync(path.join(dataRoot, "run-"));
const bundleDir = mkdtempSync(path.join(tmpdir(), "cq-rpc-"));
const bundle = path.join(bundleDir, "client.mjs");
await build({
  entryPoints: [path.join(root, "src/bridge/client.ts")],
  outfile: bundle,
  bundle: true,
  platform: "node",
  format: "esm",
  logLevel: "warning",
});
const { CqBridgeClient } = await import(pathToFileURL(bundle).href);

const env = { ...process.env, CQ_SENTINEL_DATA_DIR: dataDir };
delete env.CQ_SERVE_TOKEN;
const server = spawn(
  bin,
  // `--session` keeps this server from overwriting the discovery file of a running one.
  ["serve", "--device", "sim", "--port", "0", "--no-rigctl", "--json", "--session", path.join(dataDir, "session.json")],
  { env, stdio: ["ignore", "pipe", "inherit"] },
);
const exited = new Promise((resolve) => server.once("exit", resolve));

function ready() {
  return new Promise((resolve, reject) => {
    let out = "";
    server.stdout.on("data", (chunk) => {
      out += chunk;
      const line = out.indexOf("\n");
      if (line >= 0) resolve(JSON.parse(out.slice(0, line)));
    });
    server.once("error", reject);
    exited.then((code) => reject(new Error(`server exited early (${code}): ${out}`)));
  });
}

let failures = 0;
const short = (value) => {
  const text = JSON.stringify(value);
  return text.length > 400 ? `${text.slice(0, 400)}… (${text.length} chars)` : text;
};

async function ok(label, call) {
  try {
    const result = await call();
    console.log(`OK        ${label} -> ${short(result)}`);
    return result;
  } catch (err) {
    failures += 1;
    console.log(`REJECTED  ${label} -> ${err.message}`);
    return undefined;
  }
}

async function refused(label, call) {
  try {
    const result = await call();
    failures += 1;
    console.log(`ACCEPTED  ${label} (should be refused) -> ${short(result)}`);
  } catch (err) {
    console.log(`refused   ${label} -> ${err.message}`);
  }
}

let client;
try {
  const info = await ready();
  console.log(`server: ${info.wsUrl} simulated=${info.simulated} dataDir=${dataDir}`);
  const scon = [];
  let connected;
  const open = new Promise((resolve) => (connected = resolve));
  client = new CqBridgeClient(
    {
      onConnectionState: (state) => state === "connected" && connected(),
      onConstellation: (frame) => scon.push(frame),
      onError: (err) => console.log(`client error: ${err.message}`),
    },
    { url: info.wsUrl, reconnect: false },
  );
  client.connect();
  await Promise.race([open, sleep(5000).then(() => Promise.reject(new Error("no connection")))]);

  const state = await client.getState();
  const sim = state.selectedSource;
  const center = state.centerFreq;
  console.log(`state: source=${sim} center=${center} rate=${state.sampleRate} vfo=${state.selectedVfo}`);

  await ok("refreshDevices()", () => client.refreshDevices());
  await refused("refreshDevices('nope')", () => client.refreshDevices("nope"));
  await ok(`selectSource('${sim}')`, () => client.selectSource(sim));
  await refused("selectSource('nope')", () => client.selectSource("nope"));

  await ok("vfoCreate('U3')", () => client.vfoCreate("U3", { offset: 50_000, mode: "NFM" }));
  await refused("vfoCreate duplicate", () => client.vfoCreate("U3"));
  await ok("vfoSelect('U3')", () => client.vfoSelect("U3"));
  await refused("vfoSelect('nope')", () => client.vfoSelect("nope"));
  await ok("vfoSetBandwidth(10000, 'U3')", () => client.vfoSetBandwidth(10_000, "U3"));
  await refused("vfoSetBandwidth(5e6)", () => client.vfoSetBandwidth(5e6));
  await ok("setDeemphasis(50)", () => client.setDeemphasis(50));
  await refused("setDeemphasis(60)", () => client.setDeemphasis(60));
  await ok("vfoRemove('U3')", () => client.vfoRemove("U3"));
  await refused("vfoRemove last", () => client.vfoRemove("Radio"));

  await refused("recorderStop() when idle", () => client.recorderStop());
  await ok("recorderStart()", () => client.recorderStart());
  await sleep(500);
  await ok("recorderStop()", () => client.recorderStop());

  await refused("sigmfStop() when idle", () => client.sigmfStop());
  await ok("sigmfStart()", () => client.sigmfStart());
  await sleep(500);
  const iq = await ok("sigmfStop()", () => client.sigmfStop());
  const list = await ok("recordingsList()", () => client.recordingsList());

  await refused("replayDumpLast(1) while disabled", () => client.replayDumpLast(1));
  await refused("replayConfigure(seconds: 5)", () => client.replayConfigure({ enabled: true, seconds: 5 }));
  await ok("replayConfigure(15 s)", () => client.replayConfigure({ enabled: true, seconds: 15 }));
  await sleep(1500);
  await ok("replayDumpLast(1)", () => client.replayDumpLast(1));
  await ok("replayConfigure(off)", () => client.replayConfigure({ enabled: false }));

  const loraHz = center + 100_000;
  await ok("setDecoderEnabled('lora', syncWord 0x34)", () =>
    client.setDecoderEnabled("lora", true, loraHz, { syncWord: "0x34", spreadingFactor: 9, bandwidthHz: 125_000 }),
  );
  await refused("lora syncWord 'zz'", () => client.setDecoderEnabled("lora", true, loraHz, { syncWord: "zz" }));
  await refused("sweepStart while a decoder runs", () => client.sweepStart({ startHz: 144e6, endHz: 148e6 }));
  await ok("setDecoderEnabled('lora', off)", () => client.setDecoderEnabled("lora", false));

  await ok("sweepStart(144-148 MHz)", () => client.sweepStart({ startHz: 144e6, endHz: 148e6, dwellMs: 500 }));
  await refused("sweepStart twice", () => client.sweepStart({ startHz: 144e6, endHz: 148e6 }));
  await sleep(1200);
  await ok("sweepStatus()", () => client.sweepStatus());
  await ok("stopSweep()", () => client.stopSweep());
  await refused("stopSweep() when idle", () => client.stopSweep());

  await ok("windowWatch(centerHz)", () => client.windowWatch({ centerHz: 145_000_000 }));
  await ok("windowWatch(start, end)", () => client.windowWatch({ startHz: 144_500_000, endHz: 145_500_000 }));
  await refused("windowWatch({})", () => client.windowWatch({}));

  await sleep(500);
  await ok("historyQuery()", () => client.historyQuery());
  await ok("historyQuery(coverage, range)", () =>
    client.historyQuery({ kind: "coverage", limit: 2, startHz: 144e6, endHz: 148e6 }),
  );
  await refused("historyQuery(startHz only)", () => client.historyQuery({ startHz: 144e6 }));

  const name = list?.files.find((file) => file.name.startsWith("cq-iq-") && file.name.endsWith(".sigmf-meta"))?.name;
  const metaPath = iq?.metaPath ?? (name && path.join(list.directory, name));
  await refused("sigmfLoad missing file", () => client.sigmfLoad(path.join(dataDir, "missing.sigmf-meta")));
  await ok("sigmfLoad(recording, autoStart)", () => client.sigmfLoad(metaPath, true));
  await ok(`selectSource('${sim}') back from the recording`, () => client.selectSource(sim));

  await ok("source.start (asks for SCON)", () => client.startSource());
  await sleep(1500);
  const before = scon.length;
  client.sendSync();
  await sleep(1500);
  const first = scon[0];
  if (first) {
    console.log(`OK        onConstellation -> count=${first.count} snrDb=${first.snrDb} flags=${first.flags}`);
    console.log(`          SCON frames: ${before} after source.start, ${scon.length - before} after SYNC`);
  } else {
    failures += 1;
    console.log("REJECTED  onConstellation -> no SCON frame received");
  }
} catch (err) {
  failures += 1;
  console.log(`FAILED    ${err.stack ?? err}`);
} finally {
  client?.disconnect();
  server.kill("SIGTERM");
  const code = await Promise.race([exited, sleep(10_000).then(() => "timeout")]);
  if (code === "timeout") server.kill("SIGKILL");
  console.log(`server stopped (exit ${code})`);
  rmSync(bundleDir, { recursive: true, force: true });
}
console.log(failures === 0 ? "All calls behaved as expected." : `${failures} unexpected outcome(s).`);
process.exit(failures === 0 ? 0 : 1);
