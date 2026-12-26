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

Every package also ships the **runtime library for native ports** (`crates/port-rt`, DECISIONS D25):
`libpcport_rt.a` / `pcport_rt.lib` next to the binary (tar.gz, zip, msi, macOS universal via `lipo`) or in
`/usr/lib/pc-port/` (deb, rpm) and `/app/lib/pc-port/` (Flatpak). `pc-port build` finds it there (or via `--rt-lib` /
`PCPORT_RT_LIB`). Each package job's smoke test runs `pc-port self-test` (build + run a tiny native port).

All Linux packages ship `linux/io.github.engineer948.PcPort.desktop` ("PC-PORT Port builder", `Exec=pc-port gui`) and are built with the `gui` feature
(egui on OpenGL; the libraries are loaded at run time, so no extra build packages; the deb recommends `libgl1`, `libegl1`, `libxkbcommon0`).
The Flatpak has the Wayland/X11/DRI/audio sockets for it. Inside the Flatpak "Open folder" needs a desktop that provides `xdg-open`; the file chooser goes through the portal.

Release notes: `release-notes/<tag>.md` (required; the publish job fails without it).

Release checklist:
1. Bump `version` in the root `Cargo.toml` (and the metainfo `<release>`), run `cargo build` to update `Cargo.lock`.
2. Add `release-notes/vX.Y.Z.md`.
3. Tag the commit (`git tag vX.Y.Z && git push origin vX.Y.Z`) **or** in the GitHub UI: Releases → Draft a new release → new tag `vX.Y.Z` on the right branch → Publish. The workflow builds everything and attaches the files (and the notes from `release-notes/`). Tags `v0.*` are pre-releases.
   Note: the AI cloud sessions cannot create tags/releases (proxy policy); a maintainer does this step.

Not yet produced: AppImage, Homebrew formula (needs a tap repository), signed/notarized builds.
Recompiled games are **never** packaged or distributed by this project.
