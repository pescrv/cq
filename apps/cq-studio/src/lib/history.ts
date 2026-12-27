/**
 * What `cq-sentinel serve` heard before this page was listening, merged with what it has
 * heard since. A server message has the fields of a `decoder.frame` event.
 */
import type { BridgeRpcEvent, DecoderEventRow } from "../bridge/types";
import { describePayload } from "./describe";
import { addFrame, type History } from "./tracks";

export function extractEventRow(ev: BridgeRpcEvent): DecoderEventRow {
  const data = (typeof ev.data === "object" && ev.data !== null ? ev.data : {}) as Record<
    string,
    unknown
  >;
  const decoderId =
    typeof data.decoder === "string"
      ? data.decoder
      : typeof data.module === "string"
        ? data.module
        : ev.event;
  const freqHz =
    typeof data.freqHz === "number" && Number.isFinite(data.freqHz)
      ? data.freqHz
      : typeof data.freq === "number" && Number.isFinite(data.freq)
        ? data.freq
        : undefined;
  const snrDb =
    typeof data.snrDb === "number" && Number.isFinite(data.snrDb)
      ? data.snrDb
      : typeof data.snr === "number" && Number.isFinite(data.snr)
        ? data.snr
        : undefined;
  const message =
    describePayload(decoderId, data.payload) ??
    (typeof data.callsign === "string"
      ? `${data.callsign}${typeof data.summary === "string" ? ` · ${data.summary}` : ""}`
      : typeof data.message === "string"
        ? // Time and frequency have their own columns.
          data.message.replace(/^\S+Z\s+\d+ Hz\s+/, "")
        : typeof data.summary === "string"
          ? data.summary
          : typeof data.payload === "string"
            ? data.payload
            : JSON.stringify(ev.data).slice(0, 120));
  const ts =
    typeof data.timestampMs === "number" && Number.isFinite(data.timestampMs)
      ? data.timestampMs
      : Date.now();
  return {
    id: `${ev.event}-${ts}-${Math.random().toString(36).slice(2, 8)}`,
    timestampMs: ts,
    decoderId,
    freqHz,
    message,
    snrDb,
    source: "event",
    receivedMs: Date.now(),
    simulated: data.simulated === true,
    payload: data.payload,
  };
}

const key = (row: DecoderEventRow) => `${row.timestampMs}|${row.freqHz}|${row.message}`;

/**
 * Add the server's `messages` to `history`, each once and in the order it was heard. Their
 * age counts from when they were heard, not from when this page learnt of them.
 */
export function mergeHistory(history: History, messages: readonly unknown[]): History {
  const added = new Map<string, DecoderEventRow[]>();
  for (const data of messages) {
    const decoder = (data as { decoder?: unknown } | null)?.decoder;
    if (typeof decoder !== "string") continue;
    const row = extractEventRow({ event: "decoder.frame", data });
    const rows = added.get(decoder) ?? [];
    rows.push({ ...row, receivedMs: row.timestampMs });
    added.set(decoder, rows);
  }
  let next: History = history;
  for (const [module, rows] of added) {
    const have = history[module]?.events ?? [];
    const seen = new Set(have.map(key));
    const fresh = rows.filter((row) => !seen.has(key(row)));
    if (fresh.length === 0) continue;
    const { [module]: _, ...others } = next;
    next = [...have, ...fresh]
      .sort((a, b) => a.receivedMs - b.receivedMs)
      .reduce((acc, row) => addFrame(acc, module, row, row.payload), others as History);
  }
  return next;
}
