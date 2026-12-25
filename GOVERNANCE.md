# Governance

CQ is **open source, not design-by-committee**.

## Model: Explicit BDFL

- **Maintainer / BDFL**: Pablo Escrivá (`@pescrv`, amateur radio callsign `EA4JGC`).
- The maintainer holds final decision authority over architecture, DSP invariants, protocol compatibility, hardware safety interlocks, UX direction, releases, and trademark usage.
- This policy exists to keep the project coherent, lean (~15 MB single binary, minimal dependencies), and sustainable over the long term.

## Decision Process

1. **Bug fixes & small improvements**: Discuss in an Issue first (or directly in a PR for vouched contributors).
2. **RFCs (`docs/rfcs/`)**: Required *before* implementing any of the following:
   - A new digital decoder in `cq-decoders`
   - A new hardware backend or C library dependency in `cq-hw`
   - A breaking change to `cq-protocol` (Bridge WS, Thin-Stream, or MCP tool schemas)
   - Any change affecting TX safety interlocks (`TxSafetyInterlock`)
3. **Non-coder Ham Fast Lane**: You do not need Rust or Git to improve CQ. Regional bandplans, repeater entries, hardware compatibility reports, and over-the-air SigMF captures are welcome directly via GitHub Issues and Discussions.

## Maintainer Continuity

If maintenance ever transfers to new maintainers or a dedicated GitHub organization, updates and APT repositories remain anchored at `cqradio.dev` so existing installations continue seamlessly.
