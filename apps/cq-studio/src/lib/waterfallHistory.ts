/**
 * The bins behind each waterfall row, newest first. It outlives the component that drew
 * them, so changing level keeps the waterfall. Slots are reused: a push allocates nothing.
 */
const CAPACITY = 1024;
const slots = Array.from({ length: CAPACITY }, () => ({ bins: null as Float32Array | null, timeMs: 0 }));
let head = 0;
let size = 0;

export function pushRow(bins: Float32Array, timeMs: number): void {
  head = (head + CAPACITY - 1) % CAPACITY;
  slots[head].bins = bins;
  slots[head].timeMs = timeMs;
  if (size < CAPACITY) size += 1;
}

export const rowCount = (): number => size;

/** Row `index` from the top, 0 being the latest. */
export function rowAt(index: number): { bins: Float32Array; timeMs: number } | null {
  if (index < 0 || index >= size) return null;
  return slots[(head + index) % CAPACITY] as { bins: Float32Array; timeMs: number };
}

export function clearRows(): void {
  slots.forEach((s) => (s.bins = null));
  size = 0;
}

/** One waterfall row of `bins` into `rgba`, `width` pixels wide. */
export function colorRow(
  bins: Float32Array,
  rgba: Uint8ClampedArray,
  width: number,
  minDb: number,
  maxDb: number,
  lut: Uint8Array,
): void {
  const scale = 255 / Math.max(1, maxDb - minDb);
  for (let x = 0; x < width; x += 1) {
    const value = bins[Math.min(bins.length - 1, Math.floor((x / width) * bins.length))];
    const level = (value - minDb) * scale;
    const i = (level > 0 ? (level < 255 ? Math.round(level) : 255) : 0) * 3;
    const px = x * 4;
    rgba[px] = lut[i];
    rgba[px + 1] = lut[i + 1];
    rgba[px + 2] = lut[i + 2];
    rgba[px + 3] = 255;
  }
}
