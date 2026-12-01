# Packaging

Release packages of the `pc-port` tool are built by `.github/workflows/release.yml`
(build-only on pull requests that touch packaging, build + publish on `v*` tags).

| Package | Source of truth | Built on |
|---|---|---|
| `.tar.gz` (Linux) | workflow | ubuntu-22.04 (glibc ≥ 2.35) |
| `.deb` | `[package.metadata.deb]` in `crates/cli/Cargo.toml` (cargo-deb) | ubuntu-22.04 |
| `.rpm` | `[package.metadata.generate-rpm]` in `crates/cli/Cargo.toml` (cargo-generate-rpm) | ubuntu-22.04 |
| `.flatpak` | `flatpak/io.github.engineer948.PcPort.yml` (+ metainfo) | ubuntu-24.04, freedesktop SDK 25.08 runtime |
| `.msi` / `.zip` | `windows/pc-port.wxs` (WiX Toolset v5) | windows-latest |
| universal `.tar.gz` (macOS) | workflow (`lipo` of x86_64 + arm64) | macos-latest |

Release notes: `release-notes/<tag>.md` (required; the publish job fails without it).

Release checklist:
1. Bump `version` in the root `Cargo.toml` (and the metainfo `<release>`), run `cargo build` to update `Cargo.lock`.
2. Add `release-notes/vX.Y.Z.md`.
3. Merge, then tag the commit: `git tag vX.Y.Z && git push origin vX.Y.Z`. Tags `v0.*` are published as pre-releases.

Not yet produced: AppImage, Homebrew formula (needs a tap repository), signed/notarized builds.
Recompiled games are **never** packaged or distributed by this project.
