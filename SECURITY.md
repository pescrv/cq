# Security & RF Safety Policy

## Reporting a Vulnerability

Please report security issues privately via **GitHub Security Advisories** (`pescrv/cq` → *Security* → *Report a vulnerability*). Do not open public issues for exploitable vulnerabilities.

We aim to acknowledge reports within 72 hours.

## Mandatory RF / Transmit Safety Invariants

CQ is designed primarily as a receive, monitoring, and analysis instrument. Any future TX path (`cq-hw::TxSafetyInterlock`) is bound by non-negotiable hardware-layer rules:

1. **Explicit ITU Regional Interlock**: Transmission frequencies are blocked at the lowest hardware layer unless they fall strictly inside the configured region's legal amateur allocations (e.g., `ITU-R1-ES` enforces `7.000–7.200 MHz` and `144.000–146.000 MHz`, explicitly blocking out-of-band frequencies such as `7.250 MHz` or `146.500 MHz`).
2. **Time-Out Timer (TOT)**: Hard maximum transmission duration enforced inside `cq-hw`.
3. **Dead-Man's Switch (500 ms)**: If the control loop stops heartbeating for >500 ms, TX aborts immediately.
4. **MCP Isolation**: `cq-sentinel mcp` is strictly **RX-only + Loopback-TX** by default. Real RF transmission must never be enabled silently by an LLM or untrusted RF payload.

## Supply Chain & Network Security

- Zero telemetry and zero mandatory cloud accounts.
- `cq-sentinel serve` binds to `127.0.0.1` by default; exposing Thin-Stream over LAN or Tailscale requires explicit configuration and a token (`CQ_SERVE_TOKEN`). Browser pages from origins other than loopback, the desktop app or `--allow-origin` are refused. `rigctl` has no authentication and stays on loopback unless `--allow-unauthenticated-rigctl` is given.
- Hardware-in-the-Loop (HIL) CI runners execute **only** on trusted maintainer tags/branches — never on untrusted external PRs.
- Dependencies are audited with `cargo-deny` (`deny.toml`).
