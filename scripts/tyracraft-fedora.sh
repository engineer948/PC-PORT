#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# One-shot setup for Fedora: builds PC-PORT and runs TyraCraft (homebrew) in a window.
# Run as your normal user (NOT root):  bash tyracraft-fedora.sh
# Re-run it any time to update to the latest main, rebuild and start the game.
# Extra arguments are passed to `pc-port run`, e.g. --renderer vulkan, --scale 2.
# It asks for your password once, for dnf only.
set -euo pipefail

BASE="$HOME/pcport"
REPO="$BASE/PC-PORT"
GAME="$BASE/tyracraft"
BRANCH="${PCPORT_BRANCH:-main}"   # test an unmerged branch: PCPORT_BRANCH=<branch> bash …
REL="https://github.com/Wellinator/tyracraft/releases/download/v0.86.140"
ELF_SHA="f4f62a54113796d7286ffbac1f235914e0abdb69d48bf3464ad7db68cef7b1eb"
ASSETS_SHA="2505a87bcd23b1d125c4cac9b97e54dc44c9ba21f6fe6c04a73981dc5ea8a661"

if [ "$(id -u)" = 0 ]; then echo "Run this as your normal user, not root."; exit 1; fi

echo "== 1/5 Fedora packages (official signed Fedora repos only)"
sudo dnf install -y rust cargo clang git systemd-devel pkgconf-pkg-config \
  alsa-lib-devel mesa-vulkan-drivers vulkan-loader libxkbcommon-x11 mesa-libGL mesa-libEGL p7zip p7zip-plugins curl

echo "== 2/5 PC-PORT source"
mkdir -p "$BASE"
if [ -d "$REPO/.git" ]; then
  git -C "$REPO" fetch origin "$BRANCH" && git -C "$REPO" checkout -q "$BRANCH" && git -C "$REPO" pull -q --ff-only origin "$BRANCH"
else
  git clone -q --branch "$BRANCH" https://github.com/engineer948/PC-PORT "$REPO"
fi

echo "== 3/5 Build (first time: a few minutes)"
(cd "$REPO" && cargo build --release --locked -p pc-port --features gamepad,audio,gui)
PCP="$REPO/target/release/pc-port"

echo "== 4/5 Game files (downloaded, then checked against known SHA-256)"
mkdir -p "$GAME"
cd "$GAME"
[ -f tyracraft.elf ] || curl -fL -o tyracraft.elf "$REL/Tyracraft.-.v0.86.140-pre-alpha.elf"
[ -f ASSETS.7z ] || curl -fL -o ASSETS.7z "$REL/ASSETS.7z"
echo "$ELF_SHA  tyracraft.elf" | sha256sum -c -
echo "$ASSETS_SHA  ASSETS.7z" | sha256sum -c -
[ -d textures ] || 7z x -y ASSETS.7z >/dev/null

echo "== 5/5 Start (keys: arrows, X=Cross Z=Circle S=Square A=Triangle, Enter=Start, Q/E=L1/R1, 1/3=L2/R2; gamepad works too)"
exec "$PCP" run "$GAME/tyracraft.elf" --window --max-steps 100000000000 "$@"
