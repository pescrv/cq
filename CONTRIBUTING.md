# Contributing to CQ

Thank you for helping make CQ a fast, accurate, and dependable SDR tool.

## Two Ways to Contribute

### 1. Non-Coder Ham Fast Lane (No Rust, No Git Required)

Amateur radio operators and listeners can make huge contributions directly via **GitHub Issues & Discussions**:

- Submit regional ITU bandplans or regulator citations (e.g., CNAF in Spain, FCC Part 97, Ofcom).
- Share local repeater lists and real reception reports.
- Upload/link verified **SigMF** recordings (`.sigmf-meta` + `.sigmf-data`) for decoder regression tests.
- Report dongle compatibility using `cq-sentinel doctor --json`.

These contributions do **not** require being on `.github/VOUCHED.td`.

### 2. Code Pull Requests (`VOUCHED.td` + DCO)

To protect maintainer bandwidth against drive-by spam and unreviewed auto-generated PRs, code contributions follow an explicit trust model modeled on `mitchellh/vouch`:

1. **Get vouched first**: If your GitHub handle is not yet listed in [`.github/VOUCHED.td`](.github/VOUCHED.td), open an Issue or Discussion explaining what you want to change *in your own words*. Once a maintainer replies `!vouch`, your account is added and PRs are welcomed.
2. **Read [`AI_POLICY.md`](AI_POLICY.md)**: AI assistance must be disclosed, and you must fully understand every line you submit.
3. **Sign off commits (DCO)**: Every commit must include a Developer Certificate of Origin trailer (`git commit -s`). We do **not** require a CLA.
4. **Conventional Commits**: Use concise scopes, e.g.:
   - `feat(dsp): add half-band x2 SIMD decimator`
   - `fix(hw-v4): guard R828D HF upconverter boundary`
   - `test(decoders): add WA8LMF APRS vector regression`
5. **Open PR cap**: Maximum **2 open PRs per contributor** at a time.

## Quality Gates Before Opening a PR

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Any PR modifying `cq-dsp` or `cq-decoders` **must** include a deterministic test fixture (synthetic calibrated vector or SigMF clip) reporting SNR threshold / frame count / latency impact.

## License Agreement

By submitting a contribution, you certify under the DCO that you have the right to submit it under the license of the modified crate:

- `crates/cq-protocol/`: `MIT OR Apache-2.0`
- All other crates and `CQ Studio`: `AGPL-3.0-or-later`
