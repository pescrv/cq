# Draft: RTL-SDR.com Editorial Pitch

**Subject:** Open-source Rust SDR engine (`cq-sentinel`) with plug-and-play RTL-SDR Blog V4 support

---

Hi Carl / RTL-SDR.com team,

I'm Pablo (`EA4JGC`, `IM99UF`) and I'm launching **CQ** (`github.com/pescrv/cq`, `cqradio.dev`), an open-source (`AGPL-3.0-or-later`) single-binary Rust SDR engine and CLI with an optional Tauri desktop UI (`CQ Studio`).

It's designed specifically for plug-and-play **RTL-SDR Blog V4** (R828D + HF upconverter) stability across Linux, Raspberry Pi, macOS, and Windows:
- Signed installers and a ~15 MB standalone CLI (`cq-sentinel`)
- `cq-sentinel doctor --fix` for automated `udev` / DVB blacklist / driver diagnostics
- Verified 60-minute `2.4 MSPS` soak test with `0 dropped blocks`
- Reproducible `benchmarks/` comparing against `WSJT-X`, `Dire Wolf`, `readsb`/`dump1090`, and `SatDump` on downloadable SigMF captures

I waited until `v0.1`/`v0.2` was signed, packaged, and tested on real hardware before reaching out. Here are the links and real captures from `EA4JGC`:

- Website & hardware matrix: `https://cqradio.dev`
- GitHub: `https://github.com/pescrv/cq`
- Benchmarks & SigMF fixtures: `*(insert URL)*`
- Real capture screenshot/clip: `*(insert URL)*`

Thanks as always for everything you and the **rtl-sdr-blog** maintainers do for the community.

73 de EA4JGC
