## Summary

<!-- Explain what this PR changes and why in your own words. -->

Related issue / RFC: #

## Checklist

- [ ] Commits are signed off with DCO (`git commit -s`).
- [ ] My GitHub handle is vouched in `.github/VOUCHED.td` (or this is a maintainer-requested fix).
- [ ] **AI Disclosure**: `None` / `<tool & scope used>` *(required per `AI_POLICY.md`)*.
- [ ] I fully understand every line of this diff and can explain trade-offs in review.
- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass locally.
- [ ] *(If touching `cq-dsp` or `cq-decoders`)* Includes deterministic synthetic or SigMF fixture test with measured SNR/frame/latency numbers.
