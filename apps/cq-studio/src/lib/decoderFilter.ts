/**
 * Pure filtering, discovery, and counting helpers for decoder event logs.
 */

export interface FilterableDecoderEvent {
  decoderId?: string | null;
  decoder?: string | null;
  message?: string | null;
  summary?: string | null;
  raw?: unknown;
  freqHz?: number | null;
  snrDb?: number | null;
  source?: string | null;
}

export interface DecoderEventFilterOptions {
  query?: string | null;
  decoder?: string | null;
  minSnrDb?: number | null;
}

export interface DecoderEventCounts {
  total: number;
  byDecoder: Record<string, number>;
}

function getDecoderKind(event: FilterableDecoderEvent): string {
  const candidate =
    typeof event.decoderId === "string" && event.decoderId.trim().length > 0
      ? event.decoderId
      : typeof event.decoder === "string"
        ? event.decoder
        : "";
  return candidate.trim().toLowerCase();
}

function serializeRawPayload(raw: unknown): string {
  if (raw === null || raw === undefined) return "";
  if (typeof raw === "string") return raw;
  if (typeof raw === "number" || typeof raw === "boolean" || typeof raw === "bigint") {
    return String(raw);
  }
  try {
    return JSON.stringify(raw) ?? "";
  } catch {
    return "";
  }
}

function buildSearchableText(event: FilterableDecoderEvent): string {
  const parts: string[] = [];
  const kind = getDecoderKind(event);
  if (kind) parts.push(kind);
  if (typeof event.summary === "string" && event.summary.length > 0) {
    parts.push(event.summary);
  }
  if (typeof event.message === "string" && event.message.length > 0) {
    parts.push(event.message);
  }
  if (typeof event.source === "string" && event.source.length > 0) {
    parts.push(event.source);
  }
  const rawText = serializeRawPayload(event.raw);
  if (rawText) parts.push(rawText);
  return parts.join("\n").toLowerCase();
}

/**
 * Returns sorted unique lowercase decoder names present in the event log.
 */
export function extractDecoderKinds(
  events: readonly FilterableDecoderEvent[] | null | undefined,
): string[] {
  if (!Array.isArray(events) || events.length === 0) return [];
  const set = new Set<string>();
  for (const ev of events) {
    if (!ev || typeof ev !== "object") continue;
    const kind = getDecoderKind(ev);
    if (kind) set.add(kind);
  }
  return Array.from(set).sort((a, b) => a.localeCompare(b));
}

/**
 * Filters decoder events by case-insensitive substring query (across decoder,
 * summary/message, source, and raw payload), decoder kind, and optional finite
 * minimum SNR threshold in dB.
 */
export function filterDecoderEvents<T extends FilterableDecoderEvent>(
  events: readonly T[] | null | undefined,
  options: DecoderEventFilterOptions = {},
): T[] {
  if (!Array.isArray(events) || events.length === 0) return [];

  const normalizedQuery =
    typeof options?.query === "string" ? options.query.trim().toLowerCase() : "";
  const rawDecoder =
    typeof options?.decoder === "string" ? options.decoder.trim().toLowerCase() : "";
  const normalizedDecoder = rawDecoder === "all" ? "" : rawDecoder;
  const hasMinSnr =
    typeof options?.minSnrDb === "number" && Number.isFinite(options.minSnrDb);
  const minSnrDb = hasMinSnr ? (options.minSnrDb as number) : 0;

  return events.filter((ev) => {
    if (!ev || typeof ev !== "object") return false;

    if (normalizedDecoder) {
      const kind = getDecoderKind(ev);
      if (kind !== normalizedDecoder) return false;
    }

    if (hasMinSnr) {
      if (typeof ev.snrDb !== "number" || !Number.isFinite(ev.snrDb) || ev.snrDb < minSnrDb) {
        return false;
      }
    }

    if (normalizedQuery) {
      const haystack = buildSearchableText(ev);
      if (!haystack.includes(normalizedQuery)) return false;
    }

    return true;
  });
}

/**
 * Summarizes total event count and per-decoder counts for compact UI badges.
 */
export function summarizeDecoderCounts(
  events: readonly FilterableDecoderEvent[] | null | undefined,
): DecoderEventCounts {
  if (!Array.isArray(events) || events.length === 0) {
    return { total: 0, byDecoder: {} };
  }

  let total = 0;
  const byDecoder: Record<string, number> = {};

  for (const ev of events) {
    if (!ev || typeof ev !== "object") continue;
    total += 1;
    const kind = getDecoderKind(ev) || "unknown";
    byDecoder[kind] = (byDecoder[kind] ?? 0) + 1;
  }

  return { total, byDecoder };
}

/** Which visualization panels the currently enabled decoders call for. */
export function activeVisualDecoders(
  decoders: readonly { module: string; enabled: boolean }[],
): { adsb: boolean; meteor: boolean } {
  const on = (module: string) =>
    decoders.some((d) => d.enabled && d.module.trim().toLowerCase() === module);
  return { adsb: on("adsb"), meteor: on("meteor-lrpt") };
}
