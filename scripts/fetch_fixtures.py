#!/usr/bin/env python3
"""Fetch the off-air recordings listed in fixtures/recordings.json.

Each recording goes into its own directory. Downloads are untrusted data: they
are verified against the SHA-256 in the manifest before anything reads them.
IQ becomes a SigMF pair; audio becomes mono WAV files for `decode --input`
(needs ffmpeg). Nothing is turned into IQ that was not recorded as IQ.

    python3 scripts/fetch_fixtures.py [--dir DIR] [ID ...]
"""

import argparse
import hashlib
import json
import lzma
import os
import subprocess
import sys
import urllib.request
from pathlib import Path

MANIFEST = Path(__file__).resolve().parent.parent / "fixtures" / "recordings.json"
DEFAULT_DIR = "/mnt/data/cq/fixtures"
AGENT = "cq-fixtures/1.0"
CHUNK = 1 << 20


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        while block := f.read(CHUNK):
            digest.update(block)
    return digest.hexdigest()


def download(url, path, expected, length=None):
    """Download `url` (its first `length` bytes) to `path`, keeping it only if it matches."""
    if path.is_file() and sha256(path) == expected:
        return
    headers = {"User-Agent": AGENT}
    if length:
        headers["Range"] = f"bytes=0-{length - 1}"
    part = path.with_name(path.name + ".part")
    digest = hashlib.sha256()
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=120) as src:
        if length and src.status != 206:
            raise SystemExit(f"{url}: the server ignored the byte range")
        with open(part, "wb") as dst:
            while block := src.read(CHUNK):
                digest.update(block)
                dst.write(block)
    if digest.hexdigest() != expected:
        part.unlink()
        raise SystemExit(f"{url}: SHA-256 {digest.hexdigest()}, expected {expected}")
    part.replace(path)


def write_iq(entry, source, directory):
    data = directory / f"{entry['id']}.sigmf-data"
    steps = entry.get("convert", [])
    opener = lzma.open if "xz" in steps else open
    # cs8 to cu8 is an exact change of representation: SigMF input has no signed bytes.
    flip = bytes((i + 128) % 256 for i in range(256)) if "cs8_to_cu8" in steps else None
    with opener(source, "rb") as src, open(data, "wb") as dst:
        while block := src.read(CHUNK):
            dst.write(block.translate(flip) if flip else block)
    iq = entry["iq"]
    capture = {"core:sample_start": 0, "core:frequency": iq["center_freq"]}
    if "datetime" in iq:
        capture["core:datetime"] = iq["datetime"]
    meta = {
        "global": {
            "core:datatype": iq["datatype"],
            "core:sample_rate": iq["sample_rate"],
            "core:version": "1.0.0",
            "core:description": entry["title"] + ("" if entry["decoders"] else " (no CQ decoder)"),
            "core:author": entry["author"],
            "core:license": entry["license_url"],
        },
        "captures": [capture],
        "annotations": [],
    }
    (directory / f"{entry['id']}.sigmf-meta").write_text(json.dumps(meta, indent=2) + "\n")


def write_audio(entry, source, directory):
    channels = entry["audio"]["channels"]
    for channel in range(channels):
        suffix = f"-ch{channel + 1}" if channels > 1 else ""
        out = directory / f"{entry['id']}{suffix}.wav"
        subprocess.run(
            ["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-protocol_whitelist", "file",
             "-i", str(source.resolve()), "-af", f"pan=mono|c0=c{channel}",
             "-c:a", "pcm_s16le", "-f", "wav", str(out.resolve())],
            check=True,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dir", default=os.environ.get("CQ_FIXTURES", DEFAULT_DIR))
    parser.add_argument("ids", nargs="*", help="recordings to fetch (default: all)")
    args = parser.parse_args()

    entries = json.loads(MANIFEST.read_text(encoding="utf-8"))["recordings"]
    unknown = set(args.ids) - {e["id"] for e in entries}
    if unknown:
        sys.exit(f"unknown recording(s): {', '.join(sorted(unknown))}")
    for entry in entries:
        if args.ids and entry["id"] not in args.ids:
            continue
        directory = Path(args.dir) / entry["id"]
        directory.mkdir(parents=True, exist_ok=True)
        source = directory / "download"
        print(f"{entry['id']}: {entry['license']}, {entry['author']}", flush=True)
        download(entry["url"], source, entry["sha256"], entry.get("range_bytes"))
        if reference := entry.get("reference"):
            download(reference["url"], directory / "reference.txt", reference["sha256"])
        (write_audio if "audio" in entry else write_iq)(entry, source, directory)


if __name__ == "__main__":
    main()
