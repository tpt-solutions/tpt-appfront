# Publishing to crates.io

Which crates are on crates.io, the order they must be published in, and how to do the next release.

Status checked against the crates.io API on 2027-01-01.

## Status

All 14 publishable crates are on crates.io at **0.2.0**. I checked the owner of six of them (`tpt-appfront`, `-macros`, `-core`, `-canvas-3d`, `-test`, `-cli`), and each is `PhillipC05`.

| # | Crate | Version | On crates.io | Depends on (workspace crates) |
| --- | --- | --- | --- | --- |
| 1 | `tpt-appfront-macros` | 0.2.0 | yes | none |
| 2 | `tpt-appfront-canvas-3d` | 0.2.0 | yes | none |
| 3 | `tpt-appfront-core` | 0.2.0 | yes | `macros` |
| 4 | `tpt-appfront-templates` | 0.2.0 | yes | `core` |
| 5 | `tpt-appfront-html` | 0.2.0 | yes | `core` |
| 6 | `tpt-appfront-ai-schema` | 0.2.0 | yes | `core` |
| 7 | `tpt-appfront-tui` | 0.2.0 | yes | `core` |
| 8 | `tpt-appfront-canvas` | 0.2.0 | yes | `core` |
| 9 | `tpt-appfront-dom` | 0.2.0 | yes | `core` |
| 10 | `tpt-appfront-mcp` | 0.2.0 | yes | `core` |
| 11 | `tpt-appfront-server` | 0.2.0 | yes | `core`, `html`, `ai-schema` |
| 12 | `tpt-appfront-test` | 0.2.0 | yes | `core`; optional: `html`, `tui`, `ai-schema` |
| 13 | `tpt-appfront` (umbrella) | 0.2.0 | yes | everything above, all optional except `core` |
| 14 | `tpt-appfront-cli` | 0.2.0 | yes | none |

Not published by design: `tpt-appfront-webview` (`publish = false` in its `Cargo.toml`, because it is a native shell with a platform-specific build).

Each crate is listed after every workspace crate it depends on, including optional ones. Optional dependencies must also exist on crates.io, or `cargo publish` fails. Dev-dependencies are stripped at packaging time, so they do not set the order. The `core` → `templates` dev-dependency is therefore not a cycle for publishing.

## Publish order

Use this order for every release. `.github/workflows/release.yml` follows it.

```
tpt-appfront-macros
tpt-appfront-core
tpt-appfront-templates
tpt-appfront-canvas-3d
tpt-appfront-html
tpt-appfront-ai-schema
tpt-appfront-tui
tpt-appfront-test
tpt-appfront-server
tpt-appfront-canvas
tpt-appfront-dom
tpt-appfront-mcp
tpt-appfront          # umbrella: after every crate it can enable
tpt-appfront-cli
```

The order was checked against `cargo metadata` on 2027-01-01. Each crate comes after its normal dependencies.

## Checklist for the next release

1. **Bump the version** in the root `Cargo.toml` (`[workspace.package] version`). Update the internal `version = "0.x"` requirements to match, then add a `## [x.y.z]` heading to each crate's `CHANGELOG.md`.
2. **Build and test:** `cargo build --workspace --all-targets` and `cargo test --workspace`.
3. **Clippy:** `cargo clippy --workspace --all-targets -- -D warnings`. See open item 2 below.
4. **Dry run:** run the `Release` workflow by hand with `dry_run` on. It packages every crate in the order above. The umbrella is skipped, because it cannot be packaged until `tpt-appfront-test` is on crates.io.
5. **Commit and tag:** commit the release, then `git tag vX.Y.Z` and push the tag. The workflow refuses a tag that does not match the workspace version.
6. **Publish:** either set the repository variable `RELEASE_PUBLISH` to `true` and let the tag trigger the workflow, or publish by hand in the order above with `cargo publish -p <crate>`. Wait about a minute between crates so the index can catch up.
7. **Verify:** check each crate's version on crates.io, then confirm the GitHub release was created.

The workflow needs the repository secret `CARGO_REGISTRY_TOKEN`.

## Open items

1. **Done (2027-01-01).** Tag `v0.2.0` is on origin (`git ls-remote --tags origin`).
2. **Done (2027-01-01).** `cargo clippy --workspace --all-targets -- -D warnings` and the wasm32 clippy for `tpt-appfront-dom`/`tpt-appfront-canvas` both pass. Two cargo manifest warnings remain (an unused `tpt-appfront-core` dependency in `tpt-appfront-dom`, seen on native only, and an unused `workspace.package.rust-version`). They are warnings, not errors, so CI still passes.
3. **Done (2027-01-01).** The root `CHANGELOG.md` has a `[0.1.1]` entry that says no changelog was written at publish time and points at the version bump commit. It also has a `[0.2.0]` heading for the 0.2.0 content, and an `[Unreleased]` section for the dependency bumps since 0.2.0.
4. **`tpt-appfront-canvas-3d` is published** as a 3D viewport contract. Confirm it is meant to stay public.
5. **Duplicate tracker.** [docs/release-progress.md](release-progress.md) holds the same status and the 0.2.0 history. Keep one of the two, so there is one place to update.
6. **CI.** The CI run was reported green by the maintainer. This file did not verify it.
