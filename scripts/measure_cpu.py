#!/usr/bin/env python3
"""Measure the CPU cost of every decoder and of `serve` with the release binary.

Offline: CPU seconds (user+sys) of `decode --input` per second of signal.
Live: CPU seconds of `serve` per wall-clock second, fed by a paced fake `rtl_tcp` server
while a WebSocket client behaves like Studio (SYNC at 10 Hz, audio, decoders).

Signals come from independent generators where one exists (Dire Wolf `gen_packets`, WSJT-X
`ft8sim`/`ft4sim_mult`, a gr-lora_sdr sample capture, a real Meteor-M2 recording); the rest
runs on Gaussian noise, which exercises the front end and the search but no message path.

Linux only. Needs numpy and the release binary. See docs/guides/cpu-cost.md.
"""

import argparse
import base64
import json
import os
import socket
import struct
import subprocess
import tempfile
import threading
import time
import wave
from pathlib import Path
from statistics import median

import numpy as np

TICK = os.sysconf("SC_CLK_TCK")
CENTER = 145_000_000
OFFSET = 100_000


# --- Signals ---

def save_cu8(path, iq):
    out = np.empty(2 * len(iq), np.float32)
    out[0::2], out[1::2] = iq.real, iq.imag
    np.clip(np.round(out * 127.5 + 127.5), 0, 255).astype(np.uint8).tofile(path)


def noise(n, rms=0.05, seed=1):
    rng = np.random.default_rng(seed)
    return (rng.standard_normal(n) + 1j * rng.standard_normal(n)) * (rms / np.sqrt(2))


def read_wav(path):
    with wave.open(str(path)) as w:
        data = np.frombuffer(w.readframes(w.getnframes()), np.int16)
        return data[:: w.getnchannels()] / 32768.0, w.getframerate()


def upsample(x, rate_in, rate_out):
    t = np.arange(int(len(x) * rate_out / rate_in)) / rate_out
    return np.interp(t, np.arange(len(x)) / rate_in, x)


def carrier(n, hz, rate):
    return np.exp(2j * np.pi * ((hz * np.arange(n)) % rate) / rate)


def fm_iq(audio, rate_in, rate, deviation=3000.0):
    a = upsample(audio, rate_in, rate)
    a /= max(np.abs(a).max(), 1e-9)
    return np.exp(2j * np.pi * deviation * np.cumsum(a) / rate)


def usb_iq(audio, rate_in, rate):
    """Analytic signal of `audio`, resampled: its spectrum sits above the dial frequency."""
    spectrum = np.fft.fft(audio)
    spectrum[len(audio) // 2 :] = 0
    spectrum[1 : len(audio) // 2] *= 2
    analytic = np.fft.ifft(spectrum)
    return upsample(analytic.real, rate_in, rate) + 1j * upsample(analytic.imag, rate_in, rate)


def adsb_iq(seconds, rate, frames_per_second=500):
    """A published DF17 example frame (The 1090 MHz Riddle), PPM keyed at random times."""
    bits = f"{int('8D4840D6202CC371C32CE0576098', 16):0112b}"
    fine = 8 * rate  # key at 8x the rate, then average down
    pulses = [0.0, 1.0, 3.5, 4.5] + [8.0 + i + (0.0 if b == "1" else 0.5) for i, b in enumerate(bits)]
    burst = np.zeros(int(122e-6 * fine))
    for start in pulses:
        burst[round(start * 1e-6 * fine) : round((start + 0.5) * 1e-6 * fine)] = 0.6
    keyed = np.zeros(int(seconds * fine), np.float32)
    rng = np.random.default_rng(2)
    period = fine // frames_per_second
    for at in range(0, len(keyed) - period, period):
        start = at + rng.integers(0, period - len(burst))
        keyed[start : start + len(burst)] = burst
    return keyed[: len(keyed) // 8 * 8].reshape(-1, 8).mean(axis=1) + noise(int(seconds * rate), 0.02)


def build_signals(work, tools):
    """Returns {name: (path, rate, centre_hz, seconds, origin)}."""
    signals = {}

    def add(name, iq, rate, origin, center=CENTER):
        path = work / f"{name}.cu8"
        save_cu8(path, iq)
        signals[name] = (path, rate, center, len(iq) / rate, origin)

    for rate in (1_024_000, 2_048_000):
        add(f"noise{rate // 1000}", noise(30 * rate), rate, "Gaussian noise")

    add("adsb", adsb_iq(30, 2_048_000), 2_048_000, "published DF17 frame, 500 per second")

    rate = 1_024_000
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        tmp = Path(tmp)
        wav = tmp / "aprs.wav"
        subprocess.run(
            [tools / "x-direwolf/usr/bin/gen_packets", "-n", "40", "-r", "48000", "-o", wav],
            check=True, stdout=subprocess.DEVNULL,
        )
        audio, audio_rate = read_wav(wav)
        iq = fm_iq(audio, audio_rate, rate)
        iq = 0.5 * iq * carrier(len(iq), OFFSET, rate) + noise(len(iq), 0.02)
        add("aprs", iq, rate, "gen_packets -n 40, FM modulated")

        def add_slots(mode, audio, origin):
            audio = audio / max(np.abs(audio).max(), 1e-9)
            iq = usb_iq(audio, 12_000, rate)
            iq = 0.4 * iq * carrier(len(iq), OFFSET, rate) + noise(len(iq), 0.005)
            add(mode, iq, rate, origin)

        subprocess.run([tools / "x-wsjtx/usr/bin/ft8sim", "CQ K1ABC FN42", "1500", "0.0", "0.1",
                        "1.0", "4", "-5"], cwd=tmp, check=True, stdout=subprocess.DEVNULL)
        slots = [read_wav(wav)[0][:180_000] for wav in sorted(tmp.glob("000000_*.wav"))]
        add_slots("ft8", np.concatenate([np.pad(x, (0, 180_000 - len(x))) for x in slots]),
                  "ft8sim, 4 slots, USB modulated")

        # A crowded band: 20 stations in the same slot, one `ft8sim` file each.
        busy = tmp / "busy"
        busy.mkdir()
        total = 0
        for n in range(20):
            station = busy / str(n)
            station.mkdir()
            subprocess.run([tools / "x-wsjtx/usr/bin/ft8sim", f"CQ K1ABC FN{n:02d}",
                            str(400 + 110 * n), "0.0", "0.1", "1.0", "1", "5"],
                           cwd=station, check=True, stdout=subprocess.DEVNULL)
            total = total + read_wav(next(station.glob("*.wav")))[0][:180_000]
        add_slots("ft8busy", np.tile(np.pad(total, (0, 180_000 - len(total))), 4),
                  "20 ft8sim stations in one slot, 4 slots")

        # `ft4sim_mult` as packaged does not run here: take WSJT-X's channel symbols from
        # `ft4code` and key them as continuous-phase FSK (no Gaussian shaping).
        text = subprocess.run([tools / "x-wsjtx/usr/bin/ft4code", "CQ K1ABC FN42"], check=True,
                              capture_output=True, text=True).stdout
        symbols = [int(c) for c in text.split("Channel symbols")[1].splitlines()[-1]
                   if c.isdigit()]
        if len(symbols) != 105:
            raise RuntimeError(f"ft4code: expected 105 symbols, got {len(symbols)}")
        tones = np.repeat(1500.0 + np.array(symbols) * 12_000 / 576, 576)
        burst = np.sin(2 * np.pi * np.cumsum(tones) / 12_000)
        slot = np.pad(burst, (6_000, 90_000 - 6_000 - len(burst)))
        add_slots("ft4", np.tile(slot, 4), "ft4code symbols keyed here, 4 slots, USB modulated")

    lora = np.fromfile(tools / "x-gr-lora_sdr/captures/usrp.sigmf-data", np.complex64)
    lora = lora / max(np.abs(lora).max(), 1e-9) * 0.8
    add("lora", np.tile(lora, 8), 1_000_000, "gr-lora_sdr sample capture (USRP), 8 times over", 868_000_000)

    real = tools.parent / "artifacts/w37-2/slice120_1024000sps.cu8"
    if real.exists():
        signals["meteor"] = (real, 1_024_000, 137_900_000, real.stat().st_size / 2 / 1_024_000,
                             "real Meteor-M2 recording (off air)")
    return signals


# --- Offline decoding ---

def run_timed(args):
    """CPU seconds, peak RSS in MiB and stdout of one process.

    A child inherits the peak RSS of the process that forked it, so `time` does the forking.
    """
    with tempfile.TemporaryFile() as out, tempfile.NamedTemporaryFile("r") as rss:
        child = subprocess.Popen(["/usr/bin/time", "-f", "%M", "-o", rss.name, *args],
                                 stdout=out, stderr=subprocess.DEVNULL)
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            raise RuntimeError(f"exit {child.returncode}: {args}")
        out.seek(0)
        return usage.ru_utime + usage.ru_stime, int(rss.read()) / 1024, out.read()


OFFLINE = [
    # decoder, signal, offset of the tuned frequency from the centre
    ("adsb", "adsb", 0),
    ("adsb", "noise2048", 0),
    ("ais", "noise1024", OFFSET),
    ("aprs", "aprs", OFFSET),
    ("aprs", "noise1024", OFFSET),
    ("aprs", "noise2048", OFFSET),
    ("acars", "noise1024", OFFSET),
    ("cw", "noise1024", OFFSET),
    ("dmr", "noise1024", OFFSET),
    ("ft8", "ft8", OFFSET),
    ("ft8", "ft8busy", OFFSET),
    ("ft8", "noise1024", OFFSET),
    ("ft4", "ft4", OFFSET),
    ("ft4", "noise1024", OFFSET),
    ("lora", "lora", 100_000),
    ("lora", "noise1024", OFFSET),
    ("pocsag", "noise1024", OFFSET),
    ("vor", "noise1024", OFFSET),
    ("noaa-apt", "noise1024", OFFSET),
    ("meteor-lrpt", "meteor", 0),
    ("meteor-lrpt", "noise1024", OFFSET),
]


def offline(binary, signals, runs, only):
    print("\n## Offline `decode --input` (CPU ms per second of signal)\n")
    print("| decoder | input | rate MS/s | median | min | max | messages | peak RSS MiB |")
    print("|---|---|---|---|---|---|---|---|")
    for decoder, name, offset in OFFLINE:
        if name not in signals or (only and decoder not in only):
            continue
        path, rate, center, seconds, _ = signals[name]
        args = [binary, "decode", "--decoder", decoder, "--input", path, "--sample-rate", str(rate),
                "--center-freq", str(center), "--freq", str(center + offset), "--json"]
        if decoder in ("ft8", "ft4"):
            # Aligned UTC slots, as in `serve`; without it windows overlap and cost more.
            args += ["--start-utc", "2026-01-01T00:00:00Z"]
        if decoder == "lora":
            args += ["--sync-word", "any"]  # the sample capture uses 0x34
        results = [run_timed(args) for _ in range(runs)]
        cost = [1000 * cpu / seconds for cpu, _, _ in results]
        print(f"| {decoder} | {name} | {rate / 1e6:.3f} | {median(cost):.1f} | {min(cost):.1f} | "
              f"{max(cost):.1f} | {json.loads(results[0][2])["decoded_count"]} | {max(r[1] for r in results):.0f} |",
              flush=True)


# --- Live `serve` ---

class FakeRtlTcp(threading.Thread):
    """Loops a cu8 file at its sample rate to one client; ignores the tuning commands."""

    def __init__(self, path, rate):
        super().__init__(daemon=True)
        self.data, self.rate = Path(path).read_bytes(), rate
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.stop = threading.Event()

    def run(self):
        while not self.stop.is_set():
            try:
                client, _ = self.listener.accept()
                threading.Thread(target=self.feed, args=(client,), daemon=True).start()
            except OSError:
                return

    def feed(self, client):
        block = self.rate // 100 * 2
        try:
            client.sendall(b"RTL0" + struct.pack(">II", 5, 29))
            start, sent, at = time.monotonic(), 0, 0
            while not self.stop.is_set():
                if at + block > len(self.data):
                    at = 0
                client.sendall(self.data[at : at + block])
                at += block
                sent += block
                time.sleep(max(0.0, start + sent / (2 * self.rate) - time.monotonic()))
        except OSError:
            pass


class Studio:
    """The minimum of a Studio client: RPC, a drain thread and SYNC polling."""

    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), 10)
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall(
            f"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        self.reader = self.sock.makefile("rb")
        while self.reader.readline() not in (b"\r\n", b""):
            pass
        self.lock = threading.Lock()
        self.replies, self.tags, self.next_id = {}, {}, 0
        self.got_reply = threading.Condition()
        self.closed = False
        self.syncing = threading.Event()
        threading.Thread(target=self.drain, daemon=True).start()
        threading.Thread(target=self.sync, daemon=True).start()

    def send(self, opcode, payload):
        mask = os.urandom(4)
        head = bytes([0x80 | opcode])
        head += bytes([0x80 | len(payload)]) if len(payload) < 126 else \
            bytes([0x80 | 126]) + struct.pack(">H", len(payload))
        with self.lock:
            self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def drain(self):
        try:
            while True:
                first, second = self.reader.read(2)
                size = second & 0x7F
                if size >= 126:
                    size = int.from_bytes(self.reader.read(2 if size == 126 else 8), "big")
                data = self.reader.read(size)
                if first & 0x0F == 1:
                    value = json.loads(data)
                    if "id" in value:
                        with self.got_reply:
                            self.replies[value["id"]] = value
                            self.got_reply.notify_all()
                else:
                    tag = data[:4].decode(errors="replace")
                    self.tags[tag] = self.tags.get(tag, 0) + 1
        except (OSError, ValueError):
            self.closed = True

    def sync(self):
        while not self.closed:
            if self.syncing.is_set():
                try:
                    self.send(2, b"SYNC")
                except OSError:
                    return
            time.sleep(0.1)

    def rpc(self, method, **params):
        self.next_id += 1
        ident = self.next_id
        request = {"id": ident, "method": method}
        if params:
            request["params"] = params
        self.send(1, json.dumps(request).encode())
        with self.got_reply:
            if not self.got_reply.wait_for(lambda: ident in self.replies, 20):
                raise RuntimeError(f"no reply to {method}")
            reply = self.replies.pop(ident)
        if not reply["ok"]:
            raise RuntimeError(f"{method}: {reply.get('error')}")
        return reply.get("result")


def cpu_of(stat_path):
    fields = Path(stat_path).read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / TICK


def thread_times(pid):
    times = {}
    for task in Path(f"/proc/{pid}/task").iterdir():
        try:
            times[task.name] = ((task / "comm").read_text().strip(), cpu_of(task / "stat"))
        except OSError:
            pass
    return times


def free_port():
    with socket.create_server(("127.0.0.1", 0)) as s:
        return s.getsockname()[1]


def scenario(binary, work, signal, *, client=False, audio=None, decoders=(), settle, window, runs):
    path, rate, center, _, _ = signal
    source = FakeRtlTcp(path, rate)
    source.start()
    port = free_port()
    server = subprocess.Popen(
        [binary, "serve", "--device", f"rtl_tcp://127.0.0.1:{source.port}", "--freq", str(center),
         "--sample-rate", str(rate), "--port", str(port), "--no-rigctl",
         "--session", work / "session.json", "--json"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
    )
    try:
        if not server.stdout.readline():
            raise RuntimeError("serve did not start")
        studio = None
        control = Studio(port)
        control.rpc("source.start")
        if audio:
            control.rpc("radio.setMode", mode=audio)
        for decoder, offset in decoders:
            control.rpc("decoders.setEnabled", instance=decoder, enabled=True, freqHz=center + offset)
        if client:
            studio = control
            studio.syncing.set()
            if audio:
                studio.rpc("audio.configure", enabled=True)
        else:
            control.sock.shutdown(socket.SHUT_RDWR)
        time.sleep(settle)
        samples, per_thread = [], {}
        for _ in range(runs):
            before, threads = cpu_of(f"/proc/{server.pid}/stat"), thread_times(server.pid)
            start = time.monotonic()
            time.sleep(window)
            after, later = cpu_of(f"/proc/{server.pid}/stat"), thread_times(server.pid)
            wall = time.monotonic() - start
            samples.append(100 * (after - before) / wall)
            for tid, (name, value) in later.items():
                delta = 100 * (value - threads.get(tid, (name, 0))[1]) / wall / runs
                per_thread[name] = per_thread.get(name, 0) + delta
        status = Path(f"/proc/{server.pid}/status").read_text()
        rss = next(int(l.split()[1]) / 1024 for l in status.splitlines() if l.startswith("VmRSS"))
        check = Studio(port)
        state = check.rpc("engine.getState")
        live = state.get("live") or {}
        drops = {k: v for k, v in live.items() if ("Dropped" in k or "Slips" in k) and v}
        frames = dict(studio.tags) if studio else {}
        return samples, per_thread, rss, drops, frames
    finally:
        server.terminate()
        server.wait(10)
        source.stop.set()
        source.listener.close()


def live(binary, work, signals, settle, window, runs):
    print("\n## Live `serve` (percent of one core; rtl_tcp source)\n")
    print("| scenario | rate MS/s | median | min | max | RSS MiB | busiest threads | drops |")
    print("|---|---|---|---|---|---|---|---|")
    # Centre the noise on 145 MHz and place every decoder inside the captured spectrum.
    four = [("meteor-lrpt", 150_000), ("adsb", 0), ("dmr", -200_000), ("ft8", 300_000)]
    light = [("aprs", OFFSET), ("pocsag", -OFFSET), ("ft8", 200_000), ("acars", -200_000)]
    plain = []
    for name in ("noise1024", "noise2048"):
        plain += [
            (f"source only, no client", name, {}),
            ("waterfall (SYNC 10 Hz)", name, {"client": True}),
            ("waterfall + NFM audio", name, {"client": True, "audio": "nfm"}),
            ("waterfall + WFM audio", name, {"client": True, "audio": "wfm"}),
            ("waterfall + audio + 4 light decoders", name,
             {"client": True, "audio": "nfm", "decoders": light}),
        ]
    plain.append(("waterfall + audio + 4 heavy decoders", "noise2048",
                  {"client": True, "audio": "nfm", "decoders": four}))
    if "meteor" in signals:
        plain.append(("waterfall + meteor-lrpt (real recording)", "meteor",
                      {"client": True, "decoders": [("meteor-lrpt", 0)]}))
    for label, name, options in plain:
        samples, threads, rss, drops, frames = scenario(
            binary, work, signals[name], settle=settle, window=window, runs=runs, **options)
        top = ", ".join(f"{n} {v:.1f}" for n, v in
                        sorted(threads.items(), key=lambda kv: -kv[1])[:5] if v >= 0.5)
        print(f"| {label} | {signals[name][1] / 1e6:.3f} | {median(samples):.1f} | {min(samples):.1f} | "
              f"{max(samples):.1f} | {rss:.0f} | {top} | {drops or 'none'} |", flush=True)
        if options.get("client") and not frames.get("SFFT"):
            raise RuntimeError(f"{label}: no spectrum frames arrived: {frames}")
        if options.get("audio") and not frames.get("SAUD"):
            raise RuntimeError(f"{label}: no audio frames arrived: {frames}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", type=Path, required=True, help="release cq-sentinel")
    parser.add_argument("--tools", type=Path, default=Path("/mnt/data/cq/tools-ref"))
    parser.add_argument("--work", type=Path, default=Path("/mnt/data/cq/artifacts/w40-cpu"))
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--window", type=float, default=10.0, help="seconds per live sample")
    parser.add_argument("--settle", type=float, default=5.0)
    parser.add_argument("--only", nargs="*", help="offline: only these decoders")
    parser.add_argument("--skip-offline", action="store_true")
    parser.add_argument("--skip-live", action="store_true")
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    binary = args.binary.resolve()
    signals = build_signals(args.work, args.tools)
    print(f"load average at start: {os.getloadavg()}, cores: {os.cpu_count()}")
    print("\n## Inputs\n")
    for name, (_, rate, _, seconds, origin) in signals.items():
        print(f"- {name}: {origin}, {seconds:.1f} s at {rate / 1e6:.3f} MS/s")
    if not args.skip_offline:
        offline(binary, signals, args.runs, args.only)
    if not args.skip_live:
        live(binary, args.work, signals, args.settle, args.window, args.runs)
    print(f"\nload average at end: {os.getloadavg()}")


if __name__ == "__main__":
    main()
