/** What a controller changes: lists it steps through and values it pushes to the server. */

/** Next or previous item, wrapping around. */
export function cycle<T>(items: readonly T[], current: T, direction: -1 | 1): T {
  const i = items.indexOf(current);
  if (i < 0) return items[0];
  return items[(i + direction + items.length) % items.length];
}

/** Next larger or smaller value of an ascending list, stopping at the ends. */
export function stepItem(items: readonly number[], current: number, direction: -1 | 1): number {
  const found =
    direction > 0 ? items.find((x) => x > current) : [...items].reverse().find((x) => x < current);
  return found ?? (direction > 0 ? items[items.length - 1] : items[0]);
}

/** The server's ranges, `LiveMode::bandwidth_range_hz` in cq-engine. */
const BANDWIDTH_HZ: Record<string, [number, number]> = {
  NFM: [5_000, 50_000],
  WFM: [100_000, 250_000],
  AM: [2_000, 20_000],
  SAM: [2_000, 20_000],
  USB: [500, 6_000],
  LSB: [500, 6_000],
  CW: [50, 2_400],
};

export function clampBandwidth(mode: string, hz: number): number | null {
  const range = BANDWIDTH_HZ[mode.toUpperCase()];
  return range ? Math.max(range[0], Math.min(range[1], hz)) : null;
}

/** How long after the last push the server's value is not yet believed. */
const SETTLE_MS = 500;

/**
 * A value moved faster than the server answers: changes add up on what was asked for, and
 * requests go one at a time with only the latest waiting.
 */
export class Aim {
  private value: number | null = null;
  private at = 0;
  private sending = false;

  /** What the next change starts from. */
  base(current: number, nowMs: number): number {
    return this.value !== null && (this.sending || nowMs - this.at < SETTLE_MS) ? this.value : current;
  }

  send(next: number, nowMs: number, request: (value: number) => Promise<unknown>): void {
    this.value = next;
    this.at = nowMs;
    if (this.sending) return;
    this.sending = true;
    void (async () => {
      let sent: number | null = null;
      try {
        while (this.value !== null && this.value !== sent) {
          sent = this.value;
          await request(sent);
        }
      } finally {
        this.sending = false;
      }
    })();
  }
}
