/**
 * One readable line for what a decoder heard. `null` when the payload is not understood:
 * the caller then shows the server's own text.
 */
import { tr } from "./i18n";

const str = (v: unknown) => (typeof v === "string" && v.trim() ? v.trim() : undefined);
const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
const join = (...parts: (string | undefined)[]) => parts.filter(Boolean).join(" · ") || null;

/** Server errors nest each layer's prefix; keep what the operator can act on. */
export function tidyError(message: string): string {
  const socket = /^WebSocket error on (.+)$/.exec(message);
  if (socket) return tr("error.socket", { url: socket[1] });
  const timeout = /^RPC timeout after \d+ms: (.+)$/.exec(message);
  if (timeout) return tr("error.timeout", { method: timeout[1] });
  const unreachable = /^failed to open source: .*failed to connect to (.+?)(?: \(os error \d+\))?$/.exec(message);
  if (unreachable) return tr("error.unreachable", { detail: unreachable[1].replace(/^\S+ at /, "") });
  return message.replace(/(?:protocol error: |I\/O error: |source error: )/g, "").replace(/ \(os error \d+\)/g, "");
}

/** APRS info without the position it starts with: the map and the table already show that. */
export function aprsComment(info: string): string {
  const rest = info.replace(/^(?:[!=]|[/@]\d{6}[zh/])\d{4}\.\d{2}[NS].\d{5}\.\d{2}[EW]./, "");
  return rest.trim() || (rest === info ? info : "");
}

export function describePayload(module: string, payload: unknown): string | null {
  if (typeof payload !== "object" || payload === null) return null;
  const p = payload as Record<string, unknown>;
  switch (module) {
    case "vor": {
      const bearing = num(p.bearing_deg);
      return join(
        str(p.station_id),
        bearing === undefined ? tr("decode.noBearing") : `${Math.round(bearing) % 360}°`,
      );
    }
    case "dmr": {
      const lc = (typeof p.link_control === "object" && p.link_control) as Record<string, unknown> | false;
      const cc = num(p.color_code);
      let call: string | undefined;
      if (lc && num(lc.dst_id) !== undefined) {
        // FLCO 0 is a group call.
        const to = lc.flco === 0 ? `TG ${lc.dst_id}` : String(lc.dst_id);
        call = num(lc.src_id) === undefined ? to : `${lc.src_id} → ${to}`;
      }
      return join(call, cc === undefined ? undefined : `CC${cc}`, str(p.data_type)?.replace(/_lc(?=_|$)/, "").replace(/_/g, " "));
    }
    case "lora": {
      const sf = num(p.sf);
      return join(
        str(p.payload_ascii) ?? str(p.payload_hex),
        sf === undefined ? undefined : `SF${sf}`,
        p.crc_valid === false ? tr("decode.crc") : undefined,
      );
    }
    case "pocsag": {
      const address = num(p.address);
      return address === undefined ? null : join(String(address), str(p.text) ?? str(p.msg_type));
    }
    case "acars":
      return join(str(p.reg), str(p.flight) === str(p.reg) ? undefined : str(p.flight), str(p.label), str(p.text));
    case "ft8":
    case "ft4": {
      const hz = num(p.audio_hz);
      const message = str(p.message);
      return message ? join(message, hz === undefined ? undefined : `${Math.round(hz)} Hz`) : null;
    }
    case "cw": {
      const wpm = num(p.wpm);
      const text = str(p.text);
      return text ? join(text, wpm === undefined ? undefined : `${Math.round(wpm)} WPM`) : null;
    }
    default:
      return null;
  }
}
