# Trademark & Brand Policy

The source code of **CQ** is open source:

- `cq-sentinel`, `cq-engine`, `cq-decoders`, `cq-hw`, `cq-dsp`, and **CQ Studio** are licensed under **GNU AGPL-3.0-or-later** (see [`LICENSE`](LICENSE)).
- `cq-protocol` (wire frames, JSON/NDJSON schemas, Thin-Stream, and MCP schema types) is dual-licensed under **MIT OR Apache-2.0** (see [`crates/cq-protocol/LICENSE-MIT`](crates/cq-protocol/LICENSE-MIT) and [`crates/cq-protocol/LICENSE-APACHE`](crates/cq-protocol/LICENSE-APACHE)).

Your freedom to study, modify, redistribute, and fork the source code under those licenses is absolute. However, **those licenses do not grant permission to use the project's trademarks**.

## Protected Marks

The following names, wordmarks, icons, logos, and official distribution identities are reserved by **Pablo Escrivá (EA4JGC)**:

- **CQ** (in the context of software-defined radio / amateur radio software)
- **CQ Sentinel** (`cq-sentinel`)
- **CQ Studio**
- Official logos, icons, and wordmarks in `assets/`
- Official release channels and domains (`cqradio.dev`, `cqradio.app`, `cqsentinel.dev`, `cqstudio.dev`, and official `github.com/pescrv/cq` releases)

## Permitted Uses (No Permission Needed)

- Referring to CQ accurately in articles, videos, benchmarks, documentation, or educational material.
- Stating truthfully that a fork, package, or tool is *"based on CQ"*, *"compatible with `cq-protocol`"*, or *"derived from CQ Sentinel"* — provided it does not imply official endorsement.
- Unmodified redistribution (e.g., Linux distro packages, Homebrew/Scoop/Winget manifests) pointing to unmodified upstream source or official releases.

## Required Rebranding for Modified Forks

If you distribute a modified version or commercial derivative of CQ Sentinel or CQ Studio:

1. **Change the product name, binary name (if packaged alongside upstream), application ID, and icon** so users cannot confuse it with official CQ builds.
2. **Change the auto-updater and APT/package endpoints** so your fork never queries `cqradio.dev` or official GitHub releases.
3. **Remove official logos/wordmarks** and clearly mark the derivative as unofficial and unaffiliated with the CQ project.
4. Preserve all copyright notices, AGPL-3.0-or-later source obligations, and attribution to upstream authors.

For trademark questions, open a GitHub Discussion on `pescrv/cq`.
