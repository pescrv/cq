/**
 * Pure helpers for the Full workstation views (Decoders, Map, History),
 * the Ctrl/Cmd+K Command Palette, and Full keyboard shortcuts.
 */
import type { BridgeRemoteState, DecoderStatus, DemodMode } from "../bridge/types";
import { compatibility, moduleLabel, type Compatibility } from "./activity";
import { MAX_FREQ_HZ, type BookmarkEntry } from "./bookmarks";
import { isEditableTarget, type KeyboardEventLike } from "./keyboard";

export type FullWorkspaceTab = "radio" | "decoders" | "map" | "history";

export const FULL_WORKSPACE_TABS: readonly FullWorkspaceTab[] = [
  "radio",
  "decoders",
  "map",
  "history",
];

/** `cq-sentinel serve` allows at most 4 decoders running simultaneously. */
export const MAX_CONCURRENT_DECODERS = 4;

/** Order for the 1..7 demodulator mode shortcuts in Full mode (SPEC §6). */
export const FULL_MODE_SHORTCUTS: readonly DemodMode[] = [
  "NFM",
  "WFM",
  "AM",
  "SAM",
  "USB",
  "LSB",
  "CW",
];

export interface DecoderGroup {
  id: string;
  label: string;
  modules: readonly string[];
}

export const DECODER_GROUPS: readonly DecoderGroup[] = [
  { id: "aviation", label: "AVIATION", modules: ["adsb", "acars", "vor"] },
  { id: "maritime-space", label: "MARITIME & SPACE", modules: ["ais", "meteor-lrpt"] },
  { id: "amateur-ism", label: "AMATEUR & ISM", modules: ["aprs", "lora", "ft8", "ft4", "cw"] },
  { id: "voice-pagers", label: "VOICE & PAGERS", modules: ["dmr", "pocsag"] },
];

export interface DecoderBadge {
  kind: Compatibility;
  label: string;
  tone: "ok" | "cyan" | "warn" | "muted";
}

export function decoderBadge(
  decoder: DecoderStatus,
  state: Pick<BridgeRemoteState, "centerFreq" | "sampleRate">,
): DecoderBadge {
  const kind = compatibility(decoder, state);
  switch (kind) {
    case "on":
      return { kind, label: "ON", tone: "ok" };
    case "in-span":
      return { kind, label: "IN SPAN", tone: "cyan" };
    case "retune":
      return { kind, label: "RETUNE", tone: "warn" };
    case "out-of-range":
      return { kind, label: "OOR", tone: "muted" };
  }
}

export function activeDecoderCount(decoders: readonly DecoderStatus[]): number {
  return decoders.reduce((n, d) => n + (d.enabled ? 1 : 0), 0);
}

export function canStartConcurrently(decoders: readonly DecoderStatus[]): boolean {
  return activeDecoderCount(decoders) < MAX_CONCURRENT_DECODERS;
}

/** Group server decoders into rail sections while preserving any unknown modules. */
export function groupDecoders(
  decoders: readonly DecoderStatus[],
): { id: string; label: string; items: DecoderStatus[] }[] {
  const byModule = new Map<string, DecoderStatus>();
  for (const d of decoders) {
    if (!byModule.has(d.module)) byModule.set(d.module, d);
  }
  const seen = new Set<string>();
  const groups: { id: string; label: string; items: DecoderStatus[] }[] = [];

  for (const group of DECODER_GROUPS) {
    const items: DecoderStatus[] = [];
    for (const mod of group.modules) {
      const dec = byModule.get(mod);
      if (dec) {
        items.push(dec);
        seen.add(mod);
      }
    }
    if (items.length > 0) {
      groups.push({ id: group.id, label: group.label, items });
    }
  }

  const extra = decoders.filter((d) => !seen.has(d.module) && d.module !== "noaa-apt");
  if (extra.length > 0) {
    groups.push({ id: "other", label: "OTHER", items: extra });
  }
  return groups;
}

export function isValidLoraSyncWord(value: string): boolean {
  const v = value.trim();
  if (v.toLowerCase() === "any") return true;
  return /^0x[0-9a-fA-F]{2}$/.test(v);
}

/** Format byte count compactly for server recording lists. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

/** Format duration in seconds compactly (`12s`, `3m 05s`, `1h 12m`). */
export function formatDurationSec(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "—";
  const s = Math.round(seconds);
  if (s < 60) return `${s}s`;
  if (s < 3600) {
    const m = Math.floor(s / 60);
    const rem = s % 60;
    return `${m}m ${String(rem).padStart(2, "0")}s`;
  }
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return `${h}h ${String(m).padStart(2, "0")}m`;
}

/**
 * Parse a direct frequency entry from the Command Palette.
 * Accepts e.g. `1090`, `144.8`, `145.800 mhz`, `7074 khz`, `162000000 hz`.
 * Bare numbers `< 10000` are treated as MHz; bare numbers `>= 10000` as Hz.
 */
export function parseFrequencyInput(raw: string): number | null {
  const s = raw.trim().toLowerCase().replace(/,/g, ".").replace(/\s+/g, " ");
  if (!s) return null;
  const m = /^(\d+(?:\.\d+)?)\s*(hz|khz|mhz|ghz|k|m|g)?$/.exec(s);
  if (!m) return null;
  const value = Number(m[1]);
  if (!Number.isFinite(value) || value <= 0) return null;
  const unit = m[2];
  let hz: number;
  if (unit === "ghz" || unit === "g") hz = value * 1e9;
  else if (unit === "mhz" || unit === "m") hz = value * 1e6;
  else if (unit === "khz" || unit === "k") hz = value * 1e3;
  else if (unit === "hz") hz = value;
  else hz = value < 10_000 ? value * 1e6 : value;
  const rounded = Math.round(hz);
  if (rounded <= 0 || rounded > MAX_FREQ_HZ) return null;
  return rounded;
}

export type CommandPaletteCategory =
  | "Tune"
  | "Workspace"
  | "Bookmarks"
  | "Decoders"
  | "Mode"
  | "Action";

export type CommandPaletteAction =
  | { type: "tune"; freqHz: number }
  | { type: "workspace"; tab: FullWorkspaceTab }
  | { type: "bookmark"; entry: BookmarkEntry }
  | { type: "decoder"; module: string }
  | { type: "mode"; mode: DemodMode }
  | { type: "toggle_source" }
  | { type: "toggle_mute" }
  | { type: "toggle_freeze" }
  | { type: "auto_db" }
  | { type: "toggle_sigmf" }
  | { type: "add_bookmark" }
  | { type: "open_settings" };

export interface CommandPaletteItem {
  id: string;
  category: CommandPaletteCategory;
  label: string;
  detail?: string;
  shortcut?: string;
  keywords: string;
  action: CommandPaletteAction;
}

export interface PaletteContext {
  bookmarks: readonly BookmarkEntry[];
  decoders: readonly DecoderStatus[];
  running: boolean;
  muted: boolean;
  frozen: boolean;
  sigmfActive: boolean;
}

export function buildPaletteItems(ctx: PaletteContext): CommandPaletteItem[] {
  const items: CommandPaletteItem[] = [
    {
      id: "ws-radio",
      category: "Workspace",
      label: "Radio",
      detail: "Spectrum & Waterfall",
      shortcut: "Alt+1",
      keywords: "workspace radio spectrum waterfall vfo tune",
      action: { type: "workspace", tab: "radio" },
    },
    {
      id: "ws-decoders",
      category: "Workspace",
      label: "Decoders",
      detail: "12 decoders · SCON · Passes",
      shortcut: "Alt+2",
      keywords: "workspace decoders adsb ais aprs lora meteor lrpt constellation",
      action: { type: "workspace", tab: "decoders" },
    },
    {
      id: "ws-map",
      category: "Workspace",
      label: "Map",
      detail: "ADS-B · AIS · APRS · Meteor · QTH",
      shortcut: "Alt+3",
      keywords: "workspace map leaflet radar aircraft ships qth passes",
      action: { type: "workspace", tab: "map" },
    },
    {
      id: "ws-history",
      category: "Workspace",
      label: "History",
      detail: "Messages · Signals · Coverage · Recordings",
      shortcut: "Alt+4",
      keywords: "workspace history coverage signals recordings sigmf log",
      action: { type: "workspace", tab: "history" },
    },
  ];

  for (const b of ctx.bookmarks) {
    const mhz = (b.freqHz / 1e6).toFixed(3);
    items.push({
      id: `bm-${b.id}`,
      category: "Bookmarks",
      label: b.label,
      detail: `${mhz} MHz · ${b.mode}`,
      keywords: `bookmark ${b.label} ${mhz} ${b.mode}`.toLowerCase(),
      action: { type: "bookmark", entry: b },
    });
  }

  for (const d of ctx.decoders) {
    if (d.module === "noaa-apt") continue;
    const freqLabel = d.defaultFrequency !== undefined ? `${(d.defaultFrequency / 1e6).toFixed(3)} MHz` : "—";
    const status = d.enabled ? "ON" : d.unavailable ? "OOR" : "Inspect";
    items.push({
      id: `dec-${d.instance}`,
      category: "Decoders",
      label: moduleLabel(d.module),
      detail: `${freqLabel} · ${status}`,
      keywords: `decoder ${d.module} ${moduleLabel(d.module)} ${freqLabel}`.toLowerCase(),
      action: { type: "decoder", module: d.module },
    });
  }

  FULL_MODE_SHORTCUTS.forEach((mode, idx) => {
    items.push({
      id: `mode-${mode}`,
      category: "Mode",
      label: `Mode ${mode}`,
      shortcut: String(idx + 1),
      keywords: `mode demod ${mode.toLowerCase()}`,
      action: { type: "mode", mode },
    });
  });

  items.push(
    {
      id: "act-source",
      category: "Action",
      label: ctx.running ? "Stop Receiver" : "Start Receiver",
      shortcut: "Space",
      keywords: "action start stop receiver radio source",
      action: { type: "toggle_source" },
    },
    {
      id: "act-mute",
      category: "Action",
      label: ctx.muted ? "Unmute Audio" : "Mute Audio",
      shortcut: "M",
      keywords: "action audio mute unmute sound",
      action: { type: "toggle_mute" },
    },
    {
      id: "act-freeze",
      category: "Action",
      label: ctx.frozen ? "Resume Waterfall" : "Freeze Waterfall",
      shortcut: "Z",
      keywords: "action freeze pause resume waterfall spectrum",
      action: { type: "toggle_freeze" },
    },
    {
      id: "act-autodb",
      category: "Action",
      label: "Auto dB Range",
      shortcut: "A",
      keywords: "action auto db range waterfall scale",
      action: { type: "auto_db" },
    },
    {
      id: "act-sigmf",
      category: "Action",
      label: ctx.sigmfActive ? "Stop SigMF IQ Recording" : "Start SigMF IQ Recording",
      shortcut: "R",
      keywords: "action record rec iq sigmf",
      action: { type: "toggle_sigmf" },
    },
    {
      id: "act-bookmark",
      category: "Action",
      label: "Save Bookmark at Current Frequency",
      shortcut: "B",
      keywords: "action bookmark save add frequency",
      action: { type: "add_bookmark" },
    },
    {
      id: "act-settings",
      category: "Action",
      label: "Open Settings",
      keywords: "action settings server qth theme language diagnostics",
      action: { type: "open_settings" },
    },
  );

  return items;
}

export function filterPaletteItems(
  items: readonly CommandPaletteItem[],
  query: string,
): CommandPaletteItem[] {
  const trimmed = query.trim();
  const freqHz = parseFrequencyInput(trimmed);
  const direct: CommandPaletteItem[] =
    freqHz !== null
      ? [
          {
            id: `tune-${freqHz}`,
            category: "Tune",
            label: `Tune to ${(freqHz / 1e6).toFixed(6)} MHz`,
            detail: `${freqHz.toLocaleString("en-US")} Hz`,
            keywords: trimmed.toLowerCase(),
            action: { type: "tune", freqHz },
          },
        ]
      : [];

  if (!trimmed) return items.slice();
  const tokens = trimmed.toLowerCase().split(/\s+/).filter(Boolean);
  const matched = items.filter((item) => {
    const hay = `${item.category} ${item.label} ${item.detail ?? ""} ${item.keywords}`.toLowerCase();
    return tokens.every((t) => hay.includes(t));
  });
  return [...direct, ...matched];
}

export type FullShortcutAction =
  | { type: "palette" }
  | { type: "workspace"; tab: FullWorkspaceTab }
  | { type: "mode"; mode: DemodMode }
  | { type: "bookmark" }
  | { type: "freeze" }
  | { type: "auto_db" }
  | { type: "sigmf_toggle" }
  | { type: "focus_freq" }
  | { type: "toggle_source" }
  | null;

/**
 * Full-level keyboard shortcuts (SPEC §6).
 * Kept separate from `resolveStudioShortcut` so existing `keyboard.test.mjs`
 * and Simple/Field behavior remain untouched.
 */
export function resolveFullShortcut(
  ev: KeyboardEventLike,
  opts?: { modalOpen?: boolean; paletteOpen?: boolean },
): FullShortcutAction {
  const mod = Boolean(ev.ctrlKey || ev.metaKey);

  // Ctrl/Cmd+K always toggles the command palette (even from an input, unless another modal owns it).
  if (mod && !ev.altKey && (ev.key === "k" || ev.key === "K")) {
    if (opts?.modalOpen) return null;
    return { type: "palette" };
  }

  if (opts?.modalOpen || opts?.paletteOpen) return null;

  // Alt+1..4 switches Full workspace tabs.
  if (ev.altKey && !mod) {
    const idx = Number(ev.key) - 1;
    if (idx >= 0 && idx < FULL_WORKSPACE_TABS.length && ev.key.length === 1) {
      return { type: "workspace", tab: FULL_WORKSPACE_TABS[idx] };
    }
    return null;
  }

  if (mod || ev.altKey || ev.shiftKey) return null;
  if (isEditableTarget(ev.target)) return null;

  if (ev.key >= "1" && ev.key <= "7" && ev.key.length === 1) {
    return { type: "mode", mode: FULL_MODE_SHORTCUTS[Number(ev.key) - 1] };
  }

  switch (ev.key) {
    case "b":
    case "B":
      return { type: "bookmark" };
    case "z":
    case "Z":
      return { type: "freeze" };
    case "a":
    case "A":
      return { type: "auto_db" };
    case "r":
    case "R":
      return { type: "sigmf_toggle" };
    case "f":
    case "F":
      return { type: "focus_freq" };
    case " ":
      return { type: "toggle_source" };
    default:
      return null;
  }
}
