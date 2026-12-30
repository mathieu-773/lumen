#!/usr/bin/env python3
"""Download GeoNames cities5000.zip and build a compact gzip-compressed binary index.

Binary format (little-endian):
  magic: b"LGEO" (4 bytes)
  version: u16 = 1
  count: u32
  repeated `count` times:
    lat: f32
    lon: f32
    country: [u8; 2] (ISO-3166 alpha-2 ASCII uppercase)
    name_len: u8
    name: [u8; name_len] (UTF-8, English/ASCII preferred)
"""

from __future__ import annotations

import gzip
import io
import os
import struct
import sys
import unicodedata
import urllib.request
import zipfile
from collections import Counter
from pathlib import Path

GEONAMES_URL = "https://download.geonames.org/export/dump/cities5000.zip"
REQUIRED_COUNTRIES = [
    "CN", "TW", "JP", "CH", "US",
    "DE", "FR", "IT", "GB", "ES", "NL", "AT",
]
OUT_PATH = Path(__file__).resolve().parent.parent / "crates" / "viewer-core" / "assets" / "cities5000.bin.gz"


def is_latin_name(s: str) -> bool:
    return bool(s) and all((not ch.isalpha()) or ("LATIN" in unicodedata.name(ch, "")) for ch in s)


def fetch_zip(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "lumen-build-geonames/1.0"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read()


def main() -> None:
    local_zip = os.environ.get("GEONAMES_ZIP")
    if local_zip:
        raw_zip = Path(local_zip).read_bytes()
    else:
        print(f"Downloading {GEONAMES_URL} ...", file=sys.stderr)
        raw_zip = fetch_zip(GEONAMES_URL)

    counts: Counter[str] = Counter()
    records: list[bytes] = []

    with zipfile.ZipFile(io.BytesIO(raw_zip)) as zf:
        txt_name = next((n for n in zf.namelist() if n.endswith("cities5000.txt")), None)
        if not txt_name:
            raise RuntimeError(f"cities5000.txt not found in archive: {zf.namelist()}")
        with zf.open(txt_name) as fh:
            for line_bytes in fh:
                line = line_bytes.decode("utf-8", errors="replace").rstrip("\r\n")
                if not line:
                    continue
                cols = line.split("\t")
                if len(cols) < 15:
                    continue
                # GeoNames columns:
                # 1: name (UTF-8), 2: asciiname, 4: lat, 5: lon, 7: feature code, 8: country code, 14: population
                feature_code = cols[7].strip().upper()
                if feature_code == "PPLX":
                    continue
                utf8_name = cols[1].strip()
                ascii_name = cols[2].strip()
                name = utf8_name if is_latin_name(utf8_name) else (ascii_name or utf8_name)
                if not name:
                    continue
                country = cols[8].strip().upper()
                if len(country) != 2 or not country.isascii():
                    continue
                try:
                    lat = float(cols[4])
                    lon = float(cols[5])
                    pop = int(cols[14]) if cols[14] else 0
                except ValueError:
                    continue
                if pop < 5000 and country not in REQUIRED_COUNTRIES:
                    continue
                name_bytes = name.encode("utf-8")
                if len(name_bytes) > 255:
                    name_bytes = name_bytes[:255]
                pop_u32 = max(0, min(pop, 0xFFFF_FFFF))
                records.append(
                    struct.pack("<ffI2sB", lat, lon, pop_u32, country.encode("ascii"), len(name_bytes))
                    + name_bytes
                )
                counts[country] += 1

    missing = [cc for cc in REQUIRED_COUNTRIES if counts[cc] == 0]
    if missing:
        raise RuntimeError(f"Missing required countries in cities5000 index: {missing}")

    OUT_PATH.parent.mkdir(parents=True, exist_ok=True)
    header = struct.pack("<4sHI", b"LGEO", 2, len(records))
    payload = header + b"".join(records)
    compressed = gzip.compress(payload, compresslevel=9)
    OUT_PATH.write_bytes(compressed)

    print(
        f"Wrote {OUT_PATH} ({len(records)} cities, "
        f"{len(payload) / 1024:.1f} KiB raw, {len(compressed) / 1024:.1f} KiB gzip)"
    )
    summary = ", ".join(f"{cc}={counts[cc]}" for cc in REQUIRED_COUNTRIES)
    print(f"Coverage check OK: {summary}")


if __name__ == "__main__":
    main()
