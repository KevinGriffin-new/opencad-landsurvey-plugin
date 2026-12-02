# Contributing

Thank you for wanting to help. Contributions are welcome — a bug fix, a test, a
docs tweak, or a new `LS_*` command. This guide is the short version of what
reviewers look for, so you don't have to wait on a back-and-forth to learn the
conventions.

For anything larger than a small fix, please [open an issue](https://github.com/KevinGriffin-new/opencad-landsurvey-plugin/issues/new/choose)
first. We would rather settle architecture and scope in the issue than at review
time.

## Two layers

The repo is two layers. Keeping them apart is the one rule that governs almost
everything else.

- **Engine** — `crates/landsurvey/`. Host-free survey geometry and file
  parsing (`std` + `serde` only; no CAD or host types). It also builds as the
  headless `landsurvey-cli`. Put new algorithms here.
- **Plugin glue** — `src/`. Command routing, ribbon, and drawing. This layer
  wraps engine output in host entities and XDATA. `src/dispatch.rs` is the
  usual home for a new handler; `src/ribbon.rs` is the Land Survey tab.

Don't introduce CAD types in the engine, and don't reimplement geometry in the
plugin. Reuse existing engine types rather than inventing a parallel set — for
surfaces, that means `Surface`, `Node`, and `Tri` in
`crates/landsurvey/src/surface.rs`, plus helpers such as `edges()` and
`interpolate_z`. Look at a nearby command first and extend it; a surface
command, for example, can follow `datum_volume` in `src/dispatch.rs`.

## Layers, XDATA, and drawing

- New drawing goes on the `LS-` layer family (see [`PLUGIN.md`](PLUGIN.md) for
  the layers each command already uses).
- Tag entities with the existing XDATA applications rather than inventing a
  new one. They are listed in [`PLUGIN.md`](PLUGIN.md); surface-related
  entities use `LANDSURVEY_SURFACE` (with a kind such as `TIN`, `CUTFILL`,
  `CONTOUR`, or `LABEL`). **Please discuss a new XDATA application or a
  manifest change before adding one.**
- Draw through `batch::Batch` in `src/batch.rs` (entities are committed in
  chunks of 5,000), not with a per-entity `add_entity` loop. The host has a
  30-second dispatch deadline; a dense import or contour set that exceeds it
  marks the plugin dead for the rest of the session (that was the root of
  [#38](https://github.com/KevinGriffin-new/opencad-landsurvey-plugin/issues/38)).
- Named surfaces should go through `resolve_named_surface` in
  `src/dispatch.rs`, so session-store, in-drawing tagged geometry, and
  DWG-reopen survival stay consistent.

## Registering a command

1. Add an arm in `dispatch_verb` (`src/dispatch.rs`). Command names use the
   `LS_` prefix, which the manifest already advertises (`command_prefixes` in
   `src/lib.rs` and `plugin.toml`).
2. Add a ribbon button in the appropriate group in `src/ribbon.rs`, typically
   a `ModuleEvent::Command` tool. File-picking commands use
   `ModuleEvent::PluginFileDialog` instead; copy a neighbour in the same group.
3. Update [`PLUGIN.md`](PLUGIN.md) with the command syntax, the layers it
   draws on, and any XDATA it writes.

## Tests

Match the three tiers already in the tree:

1. **Pure geometry** — inline `#[cfg(test)]` modules next to the engine code
   (edge cases, determinism, obvious degeneracies).
2. **Numeric golden** — an integration test under `crates/landsurvey/tests/`.
   Follow `road_surface_volume_golden.rs`: source the expected values from an
   authoritative generator (Civil 3D, a published key, or elementary geometry
   you can check by hand), not from this crate's own output. A golden that
   only proves self-consistency is not enough.
3. **Draw + XDATA + DWG round-trip** — a `TestHost` test in `src/dispatch.rs`,
   modelled on `surface_survives_dwg_save_reopen` or
   `contours_survive_dwg_roundtrip_with_layers_elevations_and_xdata`.

The existing suite is the regression guard. A change should not break commands
that already work.

## Build and test

The compiler is pinned in `rust-toolchain.toml` (rustup will pick it up). From
the repo root:

```bash
cargo build --release --locked
cargo test --workspace --locked
```

Please run both before opening a PR. CI runs the same test command, plus a
Windows smoke test against the pinned host.

## Host ABI

The plugin is a `cdylib` loaded by Open CAD Studio, and it is pinned to an
**exact host build**. A binary built for one release is refused by any other.

The current pin is the `tag` field in [`host-build.json`](host-build.json)
(it moves with each re-pin, so check the file rather than any version quoted elsewhere).
Keep any `codec::` types you touch within what that release exposes;
maintainers handle a re-pin to a newer host.

Background: [`docs/build-compatibility.md`](docs/build-compatibility.md) and
[`docs/repin.md`](docs/repin.md). The host itself is
[HakanSeven12/OpenCADStudio](https://github.com/HakanSeven12/OpenCADStudio).

## Pull requests

- Prefer a **narrow first PR** that lands the core path and the three test
  tiers. Smoothing, extra commands, preview modes, and similar extras make
  good follow-ups.
- Link the issue you opened.
- In the description, note which host build you tested against (the pin in
  `host-build.json`, or a later one if you tried it) and whether you smoked
  the change in the Open CAD Studio GUI — dialogs, ribbon buttons, and
  command-line usage. A GUI pass is easy to miss in `cargo test` alone.

A short [pull request template](.github/pull_request_template.md) will prompt
for those.

## License

This plugin is [GPL-3.0-only](LICENSE), matching Open CAD Studio. Contributions
are accepted under the same license.
