# STATUS
_Last updated: 2026-12-22 late night (**version 1.0.0**; D104 **IOP CPU** runs a program's own IRX modules; D105 VU interpreter 1.3× faster, bit-exact; D106 Count = clk+1, native TyraCraft frame = interpreter frame; D107 packages learn while played; D100–D103 EE kernel pieces; 1179 tests)._

## Phase
**Phase 1 (PS2) IN PROGRESS — R5900 integer core DONE; HLE IOP, devices, GS software renderer started:** ELF32 loader (`platform-ps2`, 14 tests); decoder + oracle + lifter (`arch-mips`, 368 instructions: **MMI complete** — part 1 = 32 lane ops + PLZCW (D65), part 2 = 28 permutes/abs/variable shifts, 6 immediate shifts, 17 HI/LO lane multiply/divide/moves, PMFHL.SLW/SH, MULT1/DIV1/MADD1 family, SA register + MFSA/MTSA/MTSAB/MTSAH/QFSRV (D66), 129 integer/move ops, FPU arithmetic D49, VU0 macro mode D51 + D54 (upper ops, MAX/MINI, flags, DIV/SQRT/Q, ITOF/FTOI, moves, CLIP, vi ALU, CFC2/CTC2) incl. unaligned LWL/LWR/SWL/SWR + LDL/LDR/SDL/SDR, PREF/CACHE/EI/DI, LQ/SQ with 128-bit GPRs (D30), MFC0/MTC0 (D31), FPU moves LWC1/SWC1/MFC1/MTC1 (D34), VU0 moves LQC2/SQC2/QMFC2/QMTC2 (D35), HI1/LO1 + PMFHL/PMTHL (D36), 170 tests incl. MMI ×15 + MMI2 ×28): 618 random functions (IR layer) + 160+ functions × 40 states (C layer) + every opcode × 200 states all verified; mutation tests catch delay-slot bugs. ELF/MIPS works end to end in MCP/CLI (`analyze`, `show-function`, `test`, `progress`).
**VU1 interpreter DONE (D59–D61, XGKICK D63):** crate `crates/arch-vu` (oracle): VU0/VU1 state, 64-bit pair decoder,
all 95 upper ops on the shared `ps2vu` module (bit-identical to VU0 macro mode), I/E bits, pair write order; lower
moves, integer ALU, loads/stores, branches with MIPS-style delay slots (pc/npc), FDIV/Q, EFU/P (no ESIN/EATAN/EEXP),
R and flag ops, XTOP/XITOP, XGKICK (GIF packet → `Vu::gif_out`); disassembler; VU memories at EE 0x1100_0000.
**Vulkan presentation DONE (D68, SCHEDULE 9):** crate `gpu-vk` (ash, loader opened at run time) blits the GS software
frame into a winit window (FIFO swapchain, letterbox, NEAREST) — `pc-port run <elf> --window` runs one VSync interval
per chunk through the resumable `runtime-ps2::Session` (chunks ≡ one run, tested). Same commands offscreen with
readback → 13 tests on Mesa lavapipe in CI (Linux, `PCPORT_REQUIRE_VULKAN=1`); skipped on Windows/macOS runners.
**Vulkan rasterizer DONE (D70, D72, SCHEDULE 10/11):** `gpu-ps2` records a `GsOp` stream (draws, uploads, copies,
CLUT loads; `xfer` shared with the software renderer); `gpu-vk` `hwpack` + `hwraster` (`shaders/raster.comp`) draw it
on a 4 MiB VRAM mirror: flat/Gouraud/textured, blending, alpha/depth test (all Z formats), every memory layout, CLUT
snapshots, lines — random scenes match the software renderer word for word (STQ within 0.001 %). Used by
`run --renderer vulkan` since D82 (record-only GS + per-chunk GPU replay; no 2×/4× or forced bilinear there yet).
**Playable window part 1 DONE (D71, NEXT 1):** keyboard → pad port 0 in `run --window` (arrows, X/Z/S/A, Enter,
Backspace, Q/E, 1/3; focus loss releases all), deterministic `run --pad-script "600:cross,606:none"` (guest VSyncs;
headless too), 59.94 Hz frame deadlines (exact integer ns, re-anchor > 4 frames late) and `--unthrottled`; audsrv
HLE (server 0x0870884e; real audio since D75). Window loop is build-only here (no Vulkan driver in the session
container). **Speed estimate:** the interpreter runs ~20M guest instructions/s (TyraCraft: 3G in ~2.5 min) vs
4.92M × 59.94 ≈ 295M/s for full speed when the EE is busy → about 1/6–1/15 speed in the window; native ports
(SCHEDULE 18/19) are needed for real time.
**Audio 1 DONE (D75, SCHEDULE 14):** audsrv keeps the streamed PCM in a real ring buffer and renders every 512-frame
SPU2 block as 48 kHz stereo s16 (zero-order hold like ps2sdk's upsamplers, 8-bit/mono conversion, SPU volume
0..0x3fff; silence when stopped, so output time = guest time). `Session::take_audio`; `run --audio-out out.wav`
(headless in 10M-instruction chunks, and window runs); `run --window` plays through cpal (cargo feature `audio`,
ALSA/CoreAudio/WASAPI; 200 ms queue, linear resampling; "audio: off (…)" without device). The fill-buffer callback
is an IOP → EE RPC: BIND during INIT (retried per VSync), CALL fn 1 with rmode 1, one in flight; packet-level tests
only — **UNVERIFIED against a real ps2sdk EE sifrpc** (needs a homebrew using `audsrv_on_fillbuf`, or TyraCraft).
Playback on a real sound device not checked (no device in the container).
**Audio 2 DONE (D76, SCHEDULE 15):** `runtime-ps2/src/spu2.rs`: 2 MiB sound RAM, 2×24 voices, PS-ADPCM decode
(5 filters, shift rule, saturation), pitch counter (clamp 0x3fff), fixed L/R volume, loop START/END/REPEAT + ENDX,
KON/KOFF; audsrv LOAD copies sample data into sound RAM, PLAY/IS_PLAYING/SET_ADPCM_VOL/INIT_ADPCM/FREE follow
ps2sdk's rules, voices mix with the PCM stream (clamped). No ADSR, interpolation, reverb; libsd/freesd direct users
need IOP LLE. Not checked on a real device or game.
**Settings overlay 1+2 DONE (D79, D81, SCHEDULE 16/17):** internal resolution N ∈ {1, 2, 4} = N² − 1 sub-pixel
shifted shadow `Gs` copies (exactly the scene ×N; real GS bit-identical). `pc-port-settings.txt` next to the ELF
(`--settings`, `--scale`, `pc-port settings`) with `upscale = nearest|linear|fsr`, `sharpness`, `aspect = 4:3|16:9|
stretch|square` (default 4:3), `texture_filter = original|bilinear`, `frame_limiter`; F1 overlay (6 rows) in
`run --window` pauses the guest. **FSR 1** (AMD, MIT): CPU oracle `gpu-vk/src/fsr.rs` + EASU/RCAS compute shaders
(`fsrpass.rs`), GPU vs CPU within 1 LSB before RCAS (≤ 4 after, RCAS amplifies; equal-luma noise ties may diverge);
`render_offscreen_with` + `WindowPresenter::set_options`. Window wiring not checked on a real display (no driver here).
**North-star tools + speed (D77, D78, 2026-12-13, with the ELF):** `--pad-script` takes sticks (`lx=0+cross`, each
event a complete state); `run --frame-at "<vsync>:<png>,…"` and `--stop-at-vsync N` (headless, chunked, capture does
not change the run); `run --profile` = wall time per subsystem. **TyraCraft profile (3G insns): GS software drawing
81 %, EE interpreter + rest 18 %, DMA/VIF/IOP/syscalls < 1 %.** The rasterizer now walks exact spans, hoists
per-primitive work and uses a page table (D78); random scenes match a frozen copy of the old rasterizer VRAM-exact,
and TyraCraft's frames at VSync 800/1500/3G are byte-identical: gs_draw 490 s → 289 s, total ×1.5 (loaded machine).
**VIF1 DONE (D62, D63) — first VU1 triangle end to end:** `runtime-ps2/src/vif.rs`: DMA channel 1 (normal + chain,
TTE) and FIFO window 0x1000_5000 → VIFcode state machine; MPG, MSCAL/MSCALF/MSCNT run VU1 at once (TOPS/ITOP double
buffering), UNPACK (all formats, USN, CL/WL skip/fill, MASK/ROW/COL, offset/difference, FLG), DIRECT/HL (PATH2) and
XGKICK (PATH1) → GIF, i-bit stall + DMA suspend/resume + INTC cause 5, FBRST/ERR/MARK writes, PATH3 masking
(MSKPATH3, GIF_MODE). VIF0 not modelled. All register/format details UNVERIFIED (from memory).
**CDVD 1 DONE (D91, SCHEDULE 20):** `run --cd <image>` / `run <image.iso|.bin>` (boots `BOOT2` from `SYSTEM.CNF`);
`runtime-ps2/src/iso9660.rs` (own ECMA-119 reader, cooked 2048 + raw 2352 Mode 1/2, opened per access, fuzzed) +
`cdvd.rs` (servers 0x80000592/593/595/597/59A: init, disk ready, sceCdSearchFile with cdvdman's name rules, sceCdRead
2048-byte sectors, disk type/status/error/tray/break/mmode); FILEIO `cdrom0:` reads the image. **CDVD 2 (D92):** reads/
seeks/GETTOC complete after seek + transfer time (CD 24×, DVD 4×) in guest clocks — data + RPC_END wait in
`HleIop::delayed`, idle EE skips there (`--cd-timing instant` = old behaviour); NCMD 9 stream (`cdvd_stream.rs`),
2328/2340 sectors, layer-1 search + READDVDDUALINFO. Not tried on a real disc or a real libcdvd client.
**MCP debug tools DONE (D90, SCHEDULE 19b):** MCP `run_probe` (interpreter-only headless run: frames as summaries + ≤ 4 PNG images, `peek`, pc/ra histogram, FPU watch, `profile`, threads, unimplemented calls; caps rejected; deadline + client cancel; no writes), `disasm`, prompt `why_does_my_port_freeze`; CLI `pc-port probe` (same JSON). One loop `runtime-ps2::probe` for CLI `run` and MCP.
**Native ports 1 DONE (D83, SCHEDULE 18):** CPU pseudo-registers `clk`/`clk_limit` (oracle +1 per completed step,
lifter flushes counts before terminators and memory ops → checked by every difftest; loops exit at back edges when
`clk >= clk_limit`, an exit = an oracle prefix, property-tested); lifted loads/stores go through the `Devices` bus
(`PCP_BUS_LOAD/STORE`, Rust decides), the C dispatcher calls `pcp_rt_service` (interrupts, DMA-end, threads, idle)
when due; `PCPORT_REPORT` → `report_lines` equal to `pc-port run` on 5 device/interrupt programs. TyraCraft not built natively yet.
**`run --native` (D84):** lifted code built once into a shared library (`pcport-native/`, keyed by ELF + C) and run
by the `Session` (`native_run.rs`) with window, pads, audio, Vulkan, `--frame-at`; **never run on TyraCraft**.
**Native ports 2 DONE (D85):** `runtime-ps2/src/diverge.rs` re-runs each checked native run on the interpreter
(device accesses replayed, clock-exact) → first `Divergence`; `pc-port diverge` + MCP `diverge`. Security review:
H1 + M1 fixed, M2/L1/L2 open. **Not run on TyraCraft yet.**
**Hybrid runtime DONE (D26):** `pc-port run` (interpreter + syscall HLE); `pc-port build <elf>` → C + dispatcher
`main` linked with the Rust `pcport_rt` staticlib (unknown pc → interpreter fallback, logged, lifted next build).
**Hardware-truth tests (D93–D95, SCHEDULE 21b partial):** ps2autotests (ISC) built from source with gcc 3.2.3
(`ps2dev/ps2dev:v1.1` in Docker, `scripts/ps2autotests/`), stdout compared with the real-PS2 `.expected` (libc printing
and build-dependent code addresses normalised): **51/52 pass** — all of `cpu/ee`, `cpu/ee_simd`, `cpu/ee_fpu`,
`cpu/ee_cop0`, `vu0_macro`, `vu/upper`, `vu/lower` but efu, `kernel/ee/thread` + `interrupt`, `memory/ee`, `dma/*`.
D94: classic pc/npc branch chains + BC1 quirk, FCR31 flags, FPU Booth MUL. D95: BC0F/BC0T(L) on DMAC CPCOND (oracle
+ lifter read D_PCR/D_STAT through the bus), MFPS/MTPS/MFPC/MTPC + runtime counting (`runtime-ps2/src/perf.rs`),
RSQRT = a × RN(1/RN(√b)) truncated, VU cycle clock with Q latency 7/13, FDIV-busy and WAITQ stalls, FMAC
read-after-write stalls (latency 4). D99: all EFU ops on a unit model (`arch-vu/src/efu.rs`, from ARMSX2), 208/208
`efu.expected` lines in `arch-vu/tests/efu.rs`; still in known-failures until CI's from-source job passes it. `cargo test -p pc-port --test ps2autotests`
(env `PCPORT_PS2AUTOTESTS`), CI job `hardware-truth`.
**Phase 0 — core: complete.** CI green on 4 OSes + lint. v0.1.0 pre-release (2026-12-01).

## North star: TyraCraft (owner's prebuilt ELF, D28/D29) — each stop became the next task
| step | stop before → fix | decision |
|---|---|---|
| 1–7 | 8 insns → 0x1000A000 poll: LQ/SQ + 128-bit GPRs, COP0 + crt0 syscalls, SIF registers, HLE IOP (SIF commands, RPC, DMAC handler), FPU/VU0 moves, HI1/LO1, IOP reboot, MMIO bus + DMAC + scratchpad | D30–D38 |
| 8–15 | GS software renderer (first image), library HLE stubs, IOP RAM + LOADFILE/heap, FILEIO + CD clock, threads/semaphores/INTC/VSync, GS layouts/CLUT/filtering, FPU arithmetic, EE timers, MMI part 1, padman HLE | D39–D50, D64, D65, D67 |
| 18 | (12-12) language menu ignored Cross: IOP reboot wiped the pad HLE incl. the script → host input kept across reboots; `--pad-script "1600:cross,1800:none"` → **main menu** (Play Game / Options / How to Play / About) at 2341 VSyncs, 5G insns; audsrv answered ("Audio initialized!") | D71 |
| 19 | (12-12) Cross on "Play Game" → world list (Load/Create/Mini); R1 + Cross → "Stopping menu song", **Loading... screen, bar stays empty**: 11G insns but 6.3M VSyncs (idle skips dominate; ~2236 expected if busy), no new file opens, last pc 0x002a9174 is a compute loop → open (NEXT 1a) | — |
| 20 | (12-12) "Loading..." = main thread polling `gettimeofday` (newlib mktime loop) against a **fixed** CD clock → clock runs with guest VSyncs → world loads: **"Welcome to TyraCraft!" screen** (hotbar, sky, textured blocks) at 11G insns, 4458 VSyncs, 9.9M prims; the owner saw the world in the window on Fedora | D74 |
| 21 | (12-13) Cross at VSync 4520 closes the popup → sky + hotbar (owner sees the same) but **no primitive is drawn after ~VSync 4540** (prims stay 7 369 423 up to 13G insns); main thread 100 % busy (~5M insns/VSync, no idle) in float code (0x00154408, floor-like 0x00275eac); stick input changes nothing (frames byte-identical with/without `ly=0`). Open: heavy work or an endless float loop (FPU semantics?) → NEXT 1a | D77 |
| 22 | (12-13) cause: FPS counter reads **T3 COUNT** (expects H-BLANKs, kernel timer) → 0 → `dt = 1/0` = max → fixed-step loop never ends; T3 now counts from boot → **world drawn after the popup** (clouds, water, blocks, hand), lag ≈ 0.02 s, 20 updates/s of guest time, stick input changes the view; found with `--pc-histogram-from`/`--peek`/`--fpu-watch-from` | D80 |
Debug: `scripts/northstar.sh <elf> 3000000000`, `disasm`, `run --trace-pc|--frame|--pc-histogram-from|--peek|--fpu-watch-from`.

## What works (verified locally on Linux, clang 18+)
- `cargo build --workspace`, `cargo test --workspace` (1072 passed, 5 ignored, 2026-12-21 D94; 1037 on 2026-12-20 D93; 1016 on 2026-12-18 D92; 990 on 2026-12-17 D91; 904 on 2026-12-15 D85; 874 on 2026-12-14 D83 (no Vulkan driver: gpu-vk tests skip); 855 with lavapipe D81; 773 with `--features pc-port/gamepad,pc-port/audio` before D77; ignored: perf + long fuzz), `cargo clippy -D warnings`, `cargo fmt --check`.
- **IR** (`crates/ir`): i1..i64 types, block-local SSA, builder, validator, evaluator with total semantics.
- **C generator** (`crates/codegen-c` + `crates/runtime/c/pcport_rt.h`): UB-free C11; batch test harness.
- **Difftest** (`crates/difftest`): oracle ↔ IR evaluator ↔ compiled C; reports first register/memory diff.
- **Toy CPU** (`crates/arch-toy`): 15-instruction reference arch; 300 random programs + 160 functions × 40 states verified, mutation-tested.
- **scan-injection** (`crates/scan`, mirrored in injectguard D57): ~45 rules (AI directives, action/secret requests, hidden Unicode incl. controls, HTML comments, hidden CSS, base64 with recursive decode, whitespace, spaced-out letters D56; decoded rescans, i18n, exfiltration rules D58: 38/40 held-out attacks); `UntrustedText` sanitizer.
- **MCP** (`crates/mcp`): tools `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`, `diverge` (D85); workspace confinement; injection suite (hostile symbols/strings, confinement incl. symlinks, malformed-binary fuzz); real stdio JSON-RPC roundtrip test.
- **Security review (Opus, 2026-12-01):** no injection/confinement/code-injection holes found; DoS findings H1–H3, M1, M2, L1, L4 fixed (DECISIONS D12, D13). L3 fixed (combining-mark runs > 2 escaped); L2 mostly fixed (type/size re-checked on the open handle, bounded read; symlink swap between canonicalize and open remains). Spaced-letter bypass fixed (D56).
- **CLI** `pc-port`: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `run` (PS2 ELF, interpreter), `build` (PS2 ELF → native executable), `self-test`, `disasm` (any address), `toy-asm`, `mcp`; `--json`.

## What does not work / not done
- FPU arithmetic done (D49 + D93/D94 real-PS2 fixes incl. FCR31 flags and Booth MUL; RSQRT last bit open); VU0 macro
  mode complete except BC2x (D54/D93); VU0 microprograms + CMSAR1 run synchronously in the interpreter (D93), native
  code still traps on them; VU pipeline timing only for the clip flag (Q/FMAC stalls open); no indirect-jump IR terminator.
- HLE IOP: servers LOADFILE (fn 0/6), IOP heap (fn 1/2) (D41), FILEIO (D42/D69), CDVD on disc images (D91/D92; no READCHAIN/CDDA);
  writes only into the save overlay (D69), no memory card, no IOP CPU (IRX code never runs); native ports have no host root. Threads + semaphores real (D43; suspend/resume + handler order D94; no event flags/alarms). INTC + VSync from a deterministic instruction clock
  (D44; idle waits skip to the next VSync); DMA-end interrupts run enabled DMAC handlers (D55); EE timers T0..T3 (D64, no gate modes), EI/DI
  ignored, no interrupts in native code.
- GS renderer: textures + alpha blending (D45), depth + alpha test (D46), every memory layout + CLUT (CSM1) +
  indexed/16-bit textures + 16-bit frame/Z (D47), bilinear filtering (TEX1), local→local copies, SIGNAL/FINISH/LABEL
  → CSR/SIGLBLID + GS interrupt (D48); no CSM2, mipmaps, DATE, dithering, local→host. PATH1/2/3 all feed the GIF
  (D63); packets are atomic only because the model is instant (no real arbitration).
- Native ports use devices/interrupts since D83 (latency: next back edge/exit) but not tried on the north star. Runtime: guest data embedded in the C
  file; ~55 syscalls (crt0, SIF, DMAC handler, threads + semaphores); COP0 Count advances in the interpreter only (D44); Vulkan presents the software frame (D68); the compute rasterizer (D70, D72) runs with `--renderer vulkan` (D82): TyraCraft on an RTX 5060 ~35 ms GS replay per VSync, EE interpreter ~130 ms.
- **Port builder (D98):** `pc-port package` (self-contained folder: exe in launcher mode, game files, native
  library, settings, saves, `.desktop`/`.app`, `--zip`), `pc-port gui` (eframe/glow; window never opened here, no
  display), settings + F1: renderer/native/cd_timing. ISO packages run in the interpreter. Flatpak gets GUI permissions.
- **Native coverage (D97):** data code pointers → TyraCraft 98.7 % native to VSync 3000 (D86: 42 %); native and
  interpreter runs diverge in timing (other world/hotbar with the same pad script) — NEXT item 3.
- MCP tools missing: HLE skeleton + test-template generator, failing-function listing beyond `run_tests`. Audio:
  SPU2 minimal (D76: no ADSR/interpolation/reverb, no libsd users), CD audio not served, fill-buffer callback unverified on a real EE library (D75).
## Test counts
| crate | tests |
|---|---|
| scan | 48 (+2 ignored: perf, long fuzz) |
| arch-toy | 11 (6 unit + 5 difftest) |
| mcp | 9 (6 injection suite + 3 resource limits) + D90: probe ×12 (untrusted stdout/symbols, caps, confinement, deadline, cancel flag, frames/images, real server: tools/errors/prompt, concurrent calls, client cancel) + injection ×1 + unit ×4 (base64 RFC vectors, downscale, caps, f32 text) + diverge ×3 (caps/confinement, clean + untrusted stdout + nothing written, concurrent calls) |
| arch-vu | 89 + D99 efu ×7 (208-line hardware table on both interpreters, lanes, unit known values) (D95: pipeline known values ×6, hazard-dense fast vs reference ×1; XGKICK 11, core 7, decode cross-check 7, semantics/differential vs EE 14, lower ops 8, branches 5, D61 decode 10, micro-mode 17, disasm 4) |
| gpu-vk | 49 + D81: fsr ×9, target_rect ×1, present ×5 on lavapipe (FSR GPU vs CPU, linear blit, aspect, default = old) (hwpack ×10, hwraster ×17 incl. D72 known values (blend shift, CT16 dest alpha, ZTST, Z clamp, ZMSK, AFAIL, T4 + CLUT by hand, CLUT snapshot, upload between draws), random differential ×7 (flat/Gouraud, FST, STQ tolerance, blend+tests, indexed, transfers between draws, every frame format), lines ×2; offscreen/fit_rect/format ×13) |
| runtime-ps2 | 257 + D90 probe ×5 (every watch ≡ one run, stop/cancel/deadline/sampling known values, FPU div-by-zero event, sink errors) + L4 callback panic + read cap (diverge D85 ×8 fake-native bugs + ×9 real libraries incl. 3 corrupted-C bugs; SPU2 D76 ×32: decode known values, encoder round trips exact, voices/pitch/loops/ENDX, audsrv ADPCM RPC path end to end ×4, mixing + clamp; audsrv D75 ×8: PCM 48k/44.1k/8-bit/mono, volume, silence timeline + cap, callback bind/retry/call, reboot, IOP packet flow; new padman ×5 + clock ×2 + thread snapshot (D73/D74); audsrv ×16 incl. RPC path, pad script/buttons ×5 (D71); FILEIO D69 ×18: save overlay, copy on write, dirs, limits, symlinks, RPC; Session chunks ≡ one run ×4, timers ×41 (known values, per-tick reference property tests, MMIO, guest end-to-end), UNPACK ×25, VIF1 D63 ×11 (FIFO, FBRST/ERR/MARK, chain stall/resume, PATH3 mask), VU1 triangle ×2, i-bit stall, INTC device causes, VIF1 ×13: DMA normal/chain + TTE, split packets, MPG wrap/256, DIRECT/HL vs GIF DMA, double buffering, stops; VU memory windows ×5, LQ/SQ through VU1 data, DMA-end handler ×2, GS FINISH interrupt, GS events + SIGLBLID, INTC GS IMR, threads ×6, INTC/VSync ×4, FILEIO ×5, IOP RPC servers ×5, interpreter, crt0, SIF, HLE IOP + DMAC handler, IOP reboot, devices: GIF DMA → GS frame, scratchpad, libhle ×2) · gpu-ps2 | 53 (upscale D79 ×6: scale N ≡ coordinates ×N for flat/Gouraud/Z, real GS unchanged, mid-strip switch, uploads; xfer ×14: op recording/merging, CLD, cap, replay property, copy DIR, CLUT layouts; filtering ×4, local copies ×3, layouts ×6, CLUT/16-bit ×5, depth ×2, alpha test, textures ×3, alpha, sprite, PACKED, fill rule ×2, IMAGE + snapshot, REGLIST, PNG) · port-rt | 13 (native vs interpreter: loop/print, calls/returns, delay-slot syscall, 2× fallback, trap; D83: scratchpad/GS bus, timer polling, WaitSema VSync, long-loop VSync, GIF DMA, polled VSync handler, CSR polling — reports equal) · arch-mips clock ×6 (D83) |
| ir | 17 (incl. ps2vu ×7) · core | 3 · codegen-c | 3 · difftest | 1 (codegen fuzz) · cli | 56 (host_audio ×11: queue cap/underrun, resampler known values, channel maps (D75); WAV ×2 + `--audio-out` end to end ×2 + flag check; keys/bindings ×17 incl. taps + sticks, gamepad ×7 (D73); stdio MCP, `run`, `build`, `disasm` + stop pc, `--window` clean errors ×2, `--pad-script` headless; keys ×3, pacing ×5, flag checks ×2, …) |

## Last sessions
41. 2026-12-22 (owner, Podman session, ELF) — D96 verified (before/after frames); CLAUDE.md web-scan rule; D97
    (Sonnet) code pointers, D98 (Sonnet ×2) package + GUI, D99 (Opus) EFU; orchestrator re-ran all tests + 4 mutation
    checks (one weak test strengthened). Workspace 1129 tests green (+gui feature: pc-port 168).
40. 2026-12-22 (owner request, ELF) — D96: pad pressure mode; held buttons work, the player no longer rises.
