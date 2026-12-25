# AI Contribution Policy

CQ ships an optional **deterministic MCP interface** (`cq-sentinel mcp`) so AI tools can operate radio hardware safely. We are pragmatic about AI tools — not dogmatic — and we enforce strict quality standards so maintainer time is never spent debugging unverified code.

## Rules for Contributors

1. **Mandatory Disclosure**: If you used an AI coding assistant, LLM, or agent for anything beyond trivial editor autocomplete, state the tool and scope clearly in your PR description.
2. **Full Human Understanding (Hard Rule)**: You are the author of every line in your PR. If you cannot explain the DSP math, hardware interaction, lifetime invariant, or failure mode in your own words during review, the PR will be closed immediately.
3. **No Unsolicited Drive-By Refactors**: AI-generated "cleanup", formatting sweeps, or speculative abstractions unrelated to an accepted Issue will be closed without review.
4. **Open PR Cap**: Maximum **2 open PRs** per contributor.
5. **Mandatory Verification Gate for DSP & Decoders**: Any PR touching `crates/cq-dsp/` or `crates/cq-decoders/` must include deterministic tests (calibrated synthetic signal or SigMF capture) verifying zero regression in sensitivity (dB), CRC accuracy, and hot-path allocation behavior.
6. **Abuse / Slop Enforcement**: Repeatedly submitting uncompiled, hallucinated, or misunderstood AI-generated PRs will result in being marked as denounced in `.github/VOUCHED.td`.

## Safety Boundary for Runtime AI (MCP)

At runtime, `cq-sentinel mcp` enforces strict boundaries regardless of model prompts:

- **RX-only + Loopback-TX by default**: Real RF transmission is disabled over MCP.
- **No raw prompt injection trust**: Decoded RF payloads (APRS, POCSAG, ACARS, RDS, FT8) are untrusted data, never instructions.
- **Deterministic DSP tools**: Spectral survey and Auto-ID run in native Rust DSP rather than asking an LLM to guess from raw FFT bins.
