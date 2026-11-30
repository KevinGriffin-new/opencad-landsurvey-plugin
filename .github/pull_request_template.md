Thank you for the pull request. A few notes help the review go quickly.

## What and why

<!-- What does this change, and why? Link the issue if there is one. -->

- Issue: #

## Checks

- [ ] I ran `cargo test --workspace --locked` and it passed.
- [ ] Host build I tested against (see `host-build.json` for the current pin):
- [ ] Test tiers added or updated (tick those that apply):
  - [ ] Inline `#[cfg(test)]` geometry tests
  - [ ] Numeric golden under `crates/landsurvey/tests/` (expected values from an authoritative source, not this crate's own output)
  - [ ] `TestHost` draw + XDATA + DWG round-trip in `src/dispatch.rs`
  - [ ] None needed (docs / typo / comment-only)
- [ ] GUI smoke test on the pinned Open CAD Studio build (ribbon, command line, and any dialog): done / not done, because:
- [ ] `PLUGIN.md` updated, or no new/changed commands
