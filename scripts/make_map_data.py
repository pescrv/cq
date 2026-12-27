#!/usr/bin/env python3
"""Packs Natural Earth lines for the picture overlay (crates/cq-sentinel/data).

usage: python3 -I make_map_data.py <input.geojson> <output.bin>

Output: for each line, u16 point count, then that many (i16 longitude, i16 latitude) pairs in
units of 1/180 degree, all little-endian.
"""
import json
import struct
import sys

SCALE = 180


def lines(geometry):
    if geometry["type"] == "LineString":
        yield geometry["coordinates"]
    elif geometry["type"] == "MultiLineString":
        yield from geometry["coordinates"]
    else:
        raise SystemExit(f"unexpected geometry {geometry['type']}")


def main():
    source, target = sys.argv[1:3]
    with open(source, encoding="utf-8") as file:
        features = json.load(file)["features"]
    out = bytearray()
    for feature in features:
        for line in lines(feature["geometry"]):
            points = []
            for lon, lat in (p[:2] for p in line):
                point = (round(lon * SCALE), round(lat * SCALE))
                if not points or points[-1] != point:
                    points.append(point)
            # Lines longer than a count can hold are split, sharing the joining point.
            for start in range(0, len(points) - 1, 65534):
                part = points[start : start + 65535]
                out += struct.pack("<H", len(part))
                for point in part:
                    out += struct.pack("<hh", *point)
    with open(target, "wb") as file:
        file.write(out)


if __name__ == "__main__":
    main()
