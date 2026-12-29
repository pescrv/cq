import { useEffect, useRef } from "react";
import type { SFFT } from "../bridge/types";
import { formatAxisFreqMhz } from "../lib/signal";
import { tr } from "../lib/i18n";

interface MiniSpectrumProps {
  sfft: SFFT | null;
  /** Channels the decoder listens on. */
  freqsHz: readonly number[];
  widthHz: number;
}

/** The whole captured band at a glance, with the decoder's channels marked. */
export default function MiniSpectrum({ sfft, freqsHz, widthHz }: MiniSpectrumProps) {
  const ref = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = canvas.clientWidth;
    const h = canvas.clientHeight;
    canvas.width = Math.round(w * dpr);
    canvas.height = Math.round(h * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    if (!sfft || sfft.bins.length < 2) return;

    const sorted = Float32Array.from(sfft.bins).sort();
    const floor = sorted[Math.floor(sorted.length / 2)];
    const lo = floor - 12;
    const hi = Math.max(floor + 40, sorted[sorted.length - 1] + 4);
    const x = (hz: number) => ((hz - sfft.centerFreqHz) / sfft.sampleRateHz + 0.5) * w;

    ctx.fillStyle = "rgba(56, 189, 248, 0.16)";
    for (const freq of freqsHz) {
      const width = Math.max(3, (widthHz / sfft.sampleRateHz) * w);
      ctx.fillRect(x(freq) - width / 2, 0, width, h);
    }

    ctx.beginPath();
    ctx.strokeStyle = "#38bdf8";
    // One vertical value per pixel, keeping peaks: bursts are narrower than a pixel.
    for (let px = 0; px < w; px += 1) {
      const from = Math.floor((px / w) * sfft.bins.length);
      const to = Math.max(from + 1, Math.floor(((px + 1) / w) * sfft.bins.length));
      let peak = -Infinity;
      for (let i = from; i < to; i += 1) peak = Math.max(peak, sfft.bins[i]);
      const y = h - ((peak - lo) / (hi - lo)) * h;
      if (px === 0) ctx.moveTo(px, y);
      else ctx.lineTo(px, y);
    }
    ctx.stroke();

    ctx.fillStyle = "#8d97a6";
    ctx.font = "10px ui-monospace, monospace";
    ctx.textBaseline = "top";
    ctx.fillText(formatAxisFreqMhz(sfft.centerFreqHz - sfft.sampleRateHz / 2), 4, 3);
    ctx.textAlign = "right";
    ctx.fillText(formatAxisFreqMhz(sfft.centerFreqHz + sfft.sampleRateHz / 2), w - 4, 3);
    ctx.textAlign = "left";
  }, [sfft, freqsHz, widthHz]);

  return <canvas ref={ref} className="mini-spectrum" role="img" aria-label={tr("spectrum.band")} />;
}
