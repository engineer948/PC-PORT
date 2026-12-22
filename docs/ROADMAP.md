# ROADMAP

Each phase is done only when its acceptance criteria pass **in CI on Windows, Linux and macOS**.
Test corpus = homebrew built from source with open toolchains (never commercial games).

## Phase 0 — Architecture-independent core (current)
- Cargo workspace, CI matrix, memory docs, README with MCP setup.
- IR + validator + evaluator; IR → C11 generator; C runtime header.
- Generic `Arch`/`Loader` traits; differential test harness (oracle ↔ IR ↔ compiled C).
- Toy CPU end to end; `scan-injection`; MCP server with injection test suite.
- **Accept:** `cargo test --workspace` green on 3 OSes; toy fuzz verified on all layers;
  mutation test proves difftest catches lifter bugs; MCP injection tests green.

## Phase 1 — PS2 (MIPS R5900 + VU0/VU1), toolchain: ps2sdk
1. ELF loader (public ELF spec). 2. R5900 reference interpreter: MIPS III/IV subset + R5900 extensions (128-bit GPRs, MMI, LQ/SQ), branch delay slots, branch-likely, COP1 FPU (non-IEEE: no NaN/Inf, clamping), COP0 basics. 3. Function discovery (jal targets, symbol table, jump tables). 4. Lifter with delay-slot handling. 5. IR extensions: i128 or vector ops, f32 with explicit PS2 FPU semantics. 6. Runtime: memory map (RAM 32 MiB, scratchpad, mirrors), threads. 7. HLE: EE kernel syscalls used by ps2sdk homebrew. 8. GS → Vulkan, VU1 microcode (interpreter first). 9. Pad/audio.
- Progress (2026-12-03): 1, 3, 4 done. 2 = integer core + LQ/SQ + MFC0/MTC0 + FPU/VU0 moves + PMFHL (129 ops);
  MMI complete D65/D66 (FPU D49, VU0 macro mode D51 + D54 done, 271 instructions, 2026-12-06). 6 = 32 MiB RAM + MMIO device bus, DMAC, scratchpad (D38), EE threads + semaphores (D43).
  7 = crt0 syscalls, SIF registers, HLE IOP SIF/RPC channel + reboot (D32, D37), library HLE for ps2sdk SBV (D40);
  HLE RPC servers LOADFILE + IOP heap + RDATA (D41), FILEIO read-only + CD clock (D42), threads + semaphores (D43), INTC + deterministic VSync clock (D44); EE timers T0..T3 (D64, 2026-12-10). 8 = GS software renderer step 1 (D39):
  first image; step 2 (D45): PSMCT32/24 textures + alpha blending; step 3 (D46): depth + alpha test; step 4 (D47): all memory layouts, CLUT (CSM1) + indexed/16-bit textures,
  16-bit frame/Z; step 5 (D48): bilinear filtering, local→local copies, SIGNAL/FINISH/LABEL + GS interrupt; mipmaps,
  VIF1→VU1 open; Vulkan presentation of the software frame done (D68), compute rasterizer bit-exact vs the software renderer (D70) incl. blending, depth/alpha test, all layouts + CLUT, lines and VRAM transfers between draws (D72); wiring into `run --window` open; VU1 interpreter done except EFU transcendentals (D59–D61), VIF1 + XGKICK: first VU1 triangle (D62, D63). 9 open.
  5 = FPU f32 done as PS2 soft-float on i32 (`Inst::Fp`, D49); VU0 macro upper float ops done per lane on the same
  soft-float (`ps2vu`, D51, 2026-12-05); VU0 macro part 2 (flags, DIV/SQRT/Q, conversions, moves, CLIP, CFC2/CTC2) done (D54, 2026-12-06); DMA-end
  interrupts (D55). VU1 interpreter part 1 (`arch-vu`: upper ops, I/E bits, VU memory over MMIO, D59) and lower ops part 1
  (D60), 2026-12-08; lower ops part 2 (branches + delay slots, FDIV/Q, EFU/P, R and flag ops, XTOP/XITOP, D61),
  2026-12-08. VIF1 part 1 (VIFcodes, MPG, MSCAL runs VU1, DIRECT; D62) 2026-12-08. VIF1 part 2 (UNPACK, i-bit stall, FIFO,
  PATH3 mask) + XGKICK → first VU1 triangle (D63) 2026-12-08. MMI part 1 + PLZCW (D65, 304 instructions) 2026-12-10. MMI part 2 (D66, 368 instructions: MMI complete) + padman HLE (D67, TyraCraft passes pad init) 2026-12-10. Vulkan 1 (D68: `gpu-vk` presents the software frame in a winit window, offscreen tests on lavapipe in CI, resumable `Session` runs) 2026-12-11. FILEIO save overlay (D69: TyraCraft reaches its textured language menu) + Vulkan 2 compute rasterizer on a GS VRAM mirror (D70) 2026-12-11. Playable window part 1 (D71: keyboard → pad, `--pad-script`, real-time pacing, silent audsrv HLE) 2026-12-12. Vulkan 3 (D72: blending, depth/alpha test, CLUT, lines, `GsOp` replay with transfers) 2026-12-12. Pad input 2 (D73: new-padman protocol, key bindings file, gilrs gamepads, keyboard sticks) + running CD clock (D74: **TyraCraft loads its world**, owner saw it in the window on Fedora) 2026-12-12. Audio 1 (D75: audsrv PCM → 48 kHz, `--audio-out` WAV, cpal host output, fill-buffer callback RPC) 2026-12-13. Audio 2 (D76: minimal SPU2 — PS-ADPCM voices, pitch, volume, loops/ENDX; audsrv sound effects play) 2026-12-13. North-star tools (D77: stick script, `--frame-at`, `--profile`) + bit-exact GS rasterizer speed-up (D78, ×1.5–2.3; GS drawing was 81 % of run time) 2026-12-13; TyraCraft closes its welcome popup; Timer 3 from boot (D80) fixes the frozen frame-rate clock → **the world is drawn and reacts to input** 2026-12-13; speed is next. Settings overlay 1 (D79: settings file, F1 overlay, internal resolution 2×/4× by exact sub-pixel shadow renders) 2026-12-13. Settings overlay 2 (D81: FSR 1 EASU+RCAS as Vulkan compute with a CPU oracle, bilinear present, 4:3/16:9/stretch/square aspect, forced texture filtering, frame limiter setting) 2026-12-14. Vulkan GS renderer in runs (D82, `--renderer vulkan`: record-only GS + per-chunk GPU replay) 2026-12-14. Native ports 1 (D83: device bus, instruction clock and interrupts in lifted code; native == interpreter reports) 2026-12-14. Divergence finder (D85: `pc-port diverge` + MCP `diverge`, every native run checked against the interpreter) 2026-12-15. MCP debug tools (D90: `run_probe` with frames/peek/histogram/FPU watch/profile, `disasm`, prompt "why does my port freeze?", CLI `probe`) 2026-12-17. CDVD 1 (D91: user-supplied disc images — own ISO 9660 reader, cdvdfsv RPC HLE for init/ready/search/read/S-commands, `cdrom0:` on the image, `run <image.iso>` boots SYSTEM.CNF) 2026-12-17. CDVD 2 (D92: read timing model in guest clocks — delayed RPC completions, idle skip; `sceCdSt*` streaming, GETTOC, 2328/2340 sectors, dual-layer DVD images, `--cd-timing`) 2026-12-18. Hardware-truth tests (D93: ps2autotests built from source with gcc 3.2.3, compared with real-PS2 output; FPU rounding/FCR/MAX-MIN, VU0 microprograms, VU clip latency fixed) 2026-12-20. Hardware truth 2 (D94: branches in delay slots, FCR31 flags, FPU Booth multiplier, EE thread/INTC handler rules, scratchpad DMA, VIF0 — 47 of 52 suites match a real PS2) 2026-12-21. Hardware truth 3 (D95: BC0 on DMAC CPCOND, COP0 performance counters, FPU RSQRT last bit, VU Q/FMAC cycle timing — 51 of 52) 2026-12-22. Next: rest of 21b (EFU, PCSX2 comparison, TyraCraft re-check), then 21c/22. Day-by-day big tasks: `docs/SCHEDULE.md`.
- **Accept:** per-instruction difftests for every implemented opcode; ps2sdk samples built in CI;
  first homebrew (text/console output) runs natively; a 2D graphics homebrew renders.

## Phase 2 — Xbox 360 (PowerPC Xenon + VMX128), toolchain: libxenon
XEX loader for **already decrypted/decompressed** executables only (no keys, no decryption in the tool).
PowerPC 64 interpreter + lifter (CR/XER flags, rlwinm family, VMX128 with 128 registers), kernel HLE, Xenos GPU → Vulkan.
XenonRecomp is prior art: study its approach, respect its license, record what we reuse in DECISIONS.
- **Accept:** VMX128 difftests; libxenon homebrew runs natively.

## Phase 3 — Original Xbox (x86-32 + NV2A), toolchain: nxdk
XBE loader; x86-32 decoder/interpreter (EFLAGS, x87/SSE as used by nxdk output); kernel HLE; NV2A pushbuffer → Vulkan.
- **Accept:** x86 flag difftests; nxdk samples run natively.

## Phase 4 — PS3 (Cell PPU + SPU), toolchain: PSL1GHT
Reuse the Phase-2 PowerPC lifter for the PPU; new SPU interpreter + lifter (128-bit SIMD, local store, DMA/MFC). Input: user-decrypted ELF (SELF decryption is never done by the tool). LV2 syscall HLE; RSX → Vulkan.
**Never copy RPCS3 code (GPL-2.0-only).**
- **Accept:** SPU difftests; PSL1GHT samples run natively.

## Phase 5 — PS4 / Xbox One (x86-64 + AMD GCN), toolchain: OpenOrbis
CPU code is already x86-64: focus on loading (user-decrypted ELF), kernel/library HLE, and GCN shader → SPIR-V translation.
- **Accept:** OpenOrbis samples run natively; GCN shader translator has its own differential tests.

## Cross-cutting (any phase)
- MCP fix workflow (DECISIONS D20): the user's MCP client drives diverge → missing_report → fix → verify; no API keys in the tool.
- MCP tools: HLE stub + test-template generator, missing-syscall listing, coverage reports.

## Distribution (packages)
Two different products — never confuse them:
1. **The `pc-port` tool** (we distribute it). Built by a tag-triggered release workflow (`v*`) and attached to GitHub Releases:
   Windows `.msi` + portable `.zip`; Linux `.rpm` (Fedora/RHEL/openSUSE), `.deb` (Ubuntu/Debian), `.tar.gz`, AppImage, **Flatpak**;
   macOS universal (x86_64 + arm64) `.tar.gz` + Homebrew formula; `cargo install` for developers.
   Packages declare `clang` as a dependency. First release: end of Phase 1 (first PS2 homebrew running).
2. **Recompiled games** (we NEVER distribute them — they contain the game's code). Users build their own port locally from
   their own executable. Later: a `pc-port package` command that packages the user's own build for their OS
   (exe/zip, AppImage or Flatpak, .app).
   Flatpak of the tool must solve: clang inside the sandbox (bundle it or use an SDK extension), workspace access
   (`--filesystem` permission / portal), offline cargo build (generated cargo-sources list), and MCP clients launching it
   as `flatpak run <app-id> mcp --workspace ...` (document in README). App id must not contain console trademarks.
CI also builds/tests on Fedora (distro rust + clang in a `fedora:latest` container) besides ubuntu/windows/macos.

## Quality features (owner request, 2026-12-01; generic, never per-game in the core)
- **Shadow mode (done, D85 `diverge`):** run recompiled code and the interpreter side by side at runtime, stop at the first divergence and
  report it (feeds the MCP fix workflow, DECISIONS D20).
- IR optimization passes (constant folding, dead flag elimination) for faster ports.
- Generic enhancements: higher internal resolution, texture filtering.
- Mod/patch system: community patches (widescreen, 60 FPS) in separate files, never in the core.
- Memory card / save files on the PC; SDL (zlib license) for controllers and audio output.
- Compatibility list (boots / stops at …) without any game data; a simple GUI ("pick dump → Port") later.
- **Upscaling / frame generation:** AMD FidelityFX FSR (MIT license — verify), works on all GPUs; other options only if
  fully open source. **No DLSS or any closed-source component, not even optional** (CLAUDE.md rule 8).
- **Settings panel:** in-game overlay + config file; every enhancement (resolution, filtering, FSR/frame generation,
  patches) individually switchable, all OFF by default (original look).
- **Output layout:** one native executable containing recompiled code + embedded interpreter fallback + runtime/HLE/GPU
  layers; game data is read from the user's own dump next to it (never bundled for distribution).
- **Candidates for later (after the GS → Vulkan layer; verify licenses from their LICENSE files first):**
  the open-source parts of NVIDIA RTX Remix / dxvk-remix (reported MIT/zlib) ONLY if usable without the proprietary RTX
  SDK; OptiScaler (reported GPL-3.0) as a reference for switching between open upscalers. No closed-source parts.

## PS2 image & performance enhancements (generic, open source, all switchable, OFF by default)
Image: internal resolution scaling (2x–8x); MSAA/FXAA/SMAA; bilinear/trilinear/anisotropic filtering; texture dumping +
user/community HD texture packs; widescreen (generic aspect handling, per-game fixes only as separate patch files);
FSR 1 spatial upscaling + CAS sharpening; de-interlacing, colour correction, optional CRT filter; high-precision
rendering fixes for upscaling artefacts.
Performance: slowdown removal (native code + EE speed-up option); community 60 FPS patch files; frame pacing / VSync;
fast loading (skip disc-seek delays).
FSR plan (owner, 2026-12-01): FSR 1 right after the GS layer (no motion vectors needed). Then FSR 2/3 upscaling and
frame generation, which need per-frame motion vectors + depth that PS2 games do not produce — we generate them:
(a) primary: geometry-based, tracking primitives across frames inside our GS layer (exact);
(b) fallback: image-based optical flow between consecutive frames (works everywhere, may artefact in fast scenes).
Settings live in an in-game overlay (hotkey) of every port, saved next to it; all enhancements OFF by default.
"Swapping" (like DLSS Swapper for PC games) is built in: rebuilding a port with a newer `pc-port` brings the newest
enhancement layers; no closed-source upscaler is ever included (CLAUDE.md rule 8).

## Community patch system (owner, 2026-12-04, DECISIONS D53)
Separate community repository (never the core repo, CLAUDE.md rule 6). Patches are data only (TOML: serial + ELF sha256,
"if this word is X, write Y"), checked by CI (schema, sizes, no binaries, scan-injection), reviewed daily by an AI
scheduled task (comments only, never merges), approved by the owner, published as an ed25519-signed index. PC-PORT
downloads only on explicit `pc-port patches update`, applies only on an exact hash + `expect` match, everything OFF by
default and toggled in the F1 overlay. SCHEDULE items 36–37; graphics packs (RT data) build on it (item 38).

## Generic ray tracing layer (owner, 2026-12-04, DECISIONS D52) — after the GS → Vulkan layer and native ports
No per-game shaders. Core: recover camera-space geometry from GS vertices (Z + Q = 1/w, FOV estimated or set),
separate the HUD, build a BVH per frame (Vulkan ray tracing, open standard), add AO, reflections and sun shadows on top
of the original (baked) lighting, own open denoiser. Full path tracing is not generic (baked lighting would count
twice) and needs per-game data. Per-game "graphics packs" are data only (FOV, sun, HUD hints, material tags), go through
the community patch pipeline (CI + AI review + owner approval + signature) and are OFF by default. SCHEDULE items 33–35 and 38.

## Test ladder (owner, 2026-12-01, DECISIONS D28)
ps2sdk samples → PS2 Doom port with Freedoom data (2D, audio, pad) → Tyra engine demos (3D via VU1) → **TyraCraft**
(north star: built in CI early; its first stop point is always the next task) → the owner's own commercial 3D game,
tested locally on the owner's machine (never in CI or the repo).

## PS2 accelerators (owner, 2026-12-01)
Ghidra EE specs → verified encodings + generated MMI/FPU tables; automatic divergence finder (`pc-port diverge`);
generated PS2 syscall table + stubs (behaviour from Play!, BSD); incremental rebuild cache; ps2sdk sample corpus in CI
with a daily "N of M samples work" number; GS tests from homebrew command streams.
Estimate (re-measured 2026-12-01 from git history: ~2.5 small tasks per run; ~195 small tasks left for the general PS2
part, +50–80 % debugging against real programs ≈ 300–350): most simple/medium PS2 programs convert automatically after
~5–6 months at 1 run/day, ~3–4 months at 2 runs/day. Re-measure once the ps2sdk sample corpus gives "N of M".

## ARM targets (owner request, 2026-12-01) — after the first commercial-game-class PS2 program is playable on PC
- macOS Apple Silicon: already covered (universal packages).
- Linux ARM64 (Raspberry Pi, ARM laptops): add an aarch64 build + packages to CI — generated C compiles as is.
- Windows ARM64: clang target + packaging.
- **Android:** cross-compile ports with the Android NDK into an APK; Vulkan (graphics) and SDL (input/audio, zlib)
  both run on Android; game data read from the user's own storage; touch-screen + controller input.
