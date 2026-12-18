# SCHEDULE — day-by-day big tasks (owner, 2026-12-03)

One scheduled session per day does **the first item below whose status is not `done`** (AUTOMATION §4b). Big tasks
are split into day-sized parts; if a part does not finish, it stays open and the next day continues it (the plan
slips, the order never changes). Every session: Opus orchestrates, writes the design (DECISIONS) and the semantic
core; everything else goes to Sonnet subagents in worktrees (AUTOMATION §3). Mark the item `done` (with PR number) or
`partial: <what is left>` here before finishing. The owner may reorder or edit items at any time.
North-star items in `docs/NEXT.md` that need the TyraCraft ELF are done first when the ELF is in `.quarantine/`.
**Owner 2026-12-11: before item 11, do `docs/NEXT.md` item 1 (TyraCraft opens and is playable in the window:
host input, button script, live real-time loop, audsrv) — with or without the ELF; it pulls items 12, 13, 14 forward.**
2026-12-12 (PR #45, D71): keyboard → pad, `--pad-script`, real-time pacing + `--unthrottled`, silent audsrv HLE done
without the ELF; NEXT 1 stays first until TyraCraft is checked past its language menu (needs the ELF).
2026-12-12 (PR #48, D72): item 11 done; item 12's leftover needs a real display (not possible in the session container).
2026-12-12 (PR #49): item 13 done (D73); ELF uploaded → north star first: CD clock runs with guest time (D74).
2026-12-13 (PR #50): item 14 done (D75); item 12 still waits for the owner's real-display check.
2026-12-13 (PR #51): item 15 done (D76); next: item 16 (item 12 still waits for the owner).
2026-12-13 (PR #52, ELF uploaded → north star first, D77/D78): stick script, frame capture, profile, rasterizer ×1.5–2.3; TyraCraft stops drawing after the welcome popup (NEXT 1a). Item 16 still next.
2026-12-13 (PR #53): item 16 done (D79); next: item 17 (item 12 still waits for the owner).
2026-12-13: owner added item 19b (MCP debug tools) after item 19.
2026-12-13 (PR #54, ELF uploaded → north star first, D80): T3 from boot, TyraCraft draws the world after the popup. Item 17 next.
2026-12-14 (PR #56): item 17 done (D81). Owner 2026-12-14: speed first → item 17b (Vulkan GS renderer in runs) before item 18.
2026-12-14 (PR #59, same day on owner request): item 17b done (D82); next: item 18.
2026-12-14 (PR #63): item 18 done (D83); next: item 19 (+ 19b).
2026-12-15 (PR #65): item 19 done (D85). Owner the same day: `--native` too slow (58 % interpreted) → D86 learned entries (PR #66); the big rebuild crashed the owner's PC → `--native-learn` opt-in + fewer compile jobs (PR #67); **owner: speed first → 19a (native builds), 19c (GS batching), 19d (VIF/VU1/transfers), then 19b.** Same day (PR #68): 19a + 19c done on the owner's request; PR #69: 19d done, FPS meter, learned entries always used, big parts -O0; next: 19b (or VU1 lifting if the owner's world FPS stays low).
2026-12-17 (PR #71): item 19b done (D90); next: item 20 (CDVD 1); item 12 still waits for the owner.
2026-12-17 (PR #72): item 20 done (D91); next: item 21 (CDVD 2); item 12 still waits for the owner.
2026-12-18 (PR #73): item 21 done (D92); next: item 22 (memory card); item 12 still waits for the owner.
2026-12-18 (owner): TyraCraft world breaks (blocks vanish, view rises above the clouds, no input; menu Steve face wrong; `--native` assert in bvh) → **item 21b hardware-truth tests first**, then 22.
2026-12-14 (owner, same day): `run --native` = lifted code as a shared library inside the normal run, with window, pads, audio, assets and the Vulkan renderer (D84). Item 19 still next.

| # | planned | item | status |
|---|---|---|---|
| 1 | 12-04 | VU0 macro 1: design D51 (VU float vs FPU: clamping, flags, xyzw masks, D35 layout) + shared VU op module + VADD/VSUB/VMUL/VMADD/VMSUB/VOPMULA/VOPMSUB with ACC/i/q/bc variants | done (PR #34) |
| 2 | 12-05 | VU0 macro 2: VDIV/VSQRT/VRSQRT/VWAITQ, VITOF/VFTOI, VMOVE/VMR32/VMFIR/VMTIR, VABS/VMAX/VMINI, VCLIP, MAC/status/clip flags, CFC2/CTC2, VCALLMS stub; north star: DMA-end interrupt (NEXT 1) | done (PR #35) |
| 3 | 12-06 | VU1 1: design (crate, timing simplifications, oracle-first) + state, decoder, upper ops on the shared module, VU memory over MMIO | done (PR #37) |
| 4 | 12-07 | VU1 2: lower ops (integer, branches + delay slots, LQ/SQ/LQI/…, ILW/ISW, FDIV/FSQRT/FRSQRT Q pipeline, EFU as needed), E/I bits, microprogram tests | done (PR #37 part 1 D60, PR #38 rest D61; XGKICK = item 6, ESIN/EATAN/EEXP when a run needs them) |
| 5 | 12-08 | VIF1 1: DMA channel 1, VIFcodes (NOP, STCYCL, OFFSET, BASE, ITOP, STMOD, MSKPATH3, MARK, FLUSH*, STMASK, STROW, STCOL, MPG, DIRECT/HL), MSCAL/MSCALF/MSCNT run VU1 | done (PR #38 part 1 D62, PR #39 rest D63: FIFO window, register writes, i-bit stall + DMA suspend/resume → INTC 5; VIF0 not needed yet) |
| 6 | 12-09 | VIF1 2: UNPACK all formats + masking/modes/skip-fill + TOPS/ITOP double buffering, XGKICK → GIF PATH1 + path arbitration → first VU1 triangle | done (PR #39, D63; arbitration = PATH3 masking only) |
| 7 | 12-10 | MMI 1: Ghidra EE spec (license check, quarantine, facts only, CREDITS) → verify encodings + LESSONS assumptions; parallel add/sub/sat, compares, logic | done (PR #40, D65; + PLZCW from item 8; north star first: EE timers D64) |
| 8 | 12-11 | MMI 2: PMULT/PDIV/PMADD/PHMADH…, MULT1/DIV1/MADD1, shifts, PEXT/PPAC/PINT/PCPY/PEXCH/PROT3W/PREVH, (PLZCW done in D65), SA register + QFSRV/MTSA* | done (PR #41, D66; north star first: pad HLE D67) |
| 9 | 12-12 | Vulkan 1: design + dependencies (ash, windowing; licenses, pinned), CI system packages, window presenting the software frame, headless path kept | done (PR #43, D68) |
| 10 | 12-13 | Vulkan 2: hardware raster of sprites/triangles (flat, Gouraud, textured) into a VRAM-mirroring target, compared with the software renderer | done (PR #44, D70: compute shader on a VRAM mirror; flat/Gouraud/FST bit-exact, STQ ~0.001 % off; north star first: FILEIO save dir D69) |
| 11 | 12-14 | Vulkan 3: blending, depth/alpha test, texture cache + VRAM transfer sync, all formats/CLUT | done (PR #48, D72: + lines; texture cache moot on the VRAM mirror; wiring into `run --window` = NEXT 2) |
| 12 | 12-15 | Live window run loop: continuous run, real-time VSync pacing (fake-clock tests), unthrottled option | partial: done in D71 (PR #45: 59.94 Hz deadlines, re-anchor, `--unthrottled`); left: runtime check on a real display (no Vulkan driver in the session container) |
| 13 | 12-16 | Pad input: keyboard + gamepad (open-source dependency), padman/libpad HLE (ps2sdk facts only), key bindings next to the port | done (PR #49, D73: new-padman protocol 0x80000100, `--keys`/`pc-port-keys.txt`, gilrs gamepads behind feature `gamepad`; D67/D71 earlier parts) |
| 14 | 12-17 | Audio 1: audsrv RPC HLE, host audio output (dependency decision), `--audio-out out.wav` | done (PR #50, D75: PCM ring → 48 kHz frames, `--audio-out`, cpal behind feature `audio`, IOP → EE callback RPC; D71 earlier part) |
| 15 | 12-18 | Audio 2: minimal SPU2 (voices, ADPCM decode, volume) for libsd/freesd users | done (PR #51, D76: SPU2 voice model + audsrv ADPCM; libsd/freesd direct users need IOP LLE → item 26) |
| 16 | 12-19 | Settings overlay 1: F1 overlay, config file next to the port, internal resolution scaling | done (PR #53, D79: N² sub-pixel shadow renders, `pc-port-settings.txt`, F1 overlay; Vulkan path later) |
| 17 | 12-20 | Settings overlay 2: FSR 1 (MIT, license check + CREDITS), texture filtering, aspect ratio, frame limiter | done (PR #56, D81: FSR in the window path only; Vulkan GS renderer still NEXT 2) |
| 17b | 12-15 | **Speed (owner 2026-12-14):** Vulkan GS renderer in runs (NEXT 2): `run --window --renderer vulkan` — `Gs::record` replay per VSync chunk with `HwRaster::draw` on a persistent VRAM/CLUT mirror, software rasterization skipped (transfers/CLUT still applied), present from the mirror; DECISIONS first; headless test: both renderers give the same frames; `--profile` before/after on a GS-heavy test scene | done (PR #59, D82: record-only GS + per-chunk GPU replay; speed on TyraCraft still to be measured by the owner) |
| 18 | 12-21 | Native ports 1: lifted loads/stores through the MMIO device bus, interrupts + VSync in native code, native == interpreter reports | done (PR #63, D83: `clk`/`clk_limit` pseudo-registers, loop exits, bus mode, `PCPORT_REPORT`; TyraCraft as a native port not tried yet) |
| 19 | 12-22 | Native ports 2: `pc-port diverge` + MCP `diverge` (untrusted fields, injection suite, Opus security review) | done (PR #65, D85: checked native runs vs reference interpreter, record/replay device bus; TyraCraft not diverged yet) |
| 19a | 12-16 | **Owner 2026-12-15 (first!): native builds safe + fast.** Owner's PC shut down during the 289 MB / 24 236-function rebuild after `--native-learn` (all cores × clang RAM). (1) Incremental library: C files split by stable guest address windows, each object cached by hash of its source, only changed parts recompiled, then link; (2) memory-safe compile: jobs from available RAM (D86 `compile_jobs`), progress lines "native: compiling part i/N", stale `.build-*` removed at start, Ctrl+C-safe; (3) size budget + clear message before a huge build (security review M2); (4) measure on a generated big ELF in CI-like test; then ask the owner to retry `--native --native-learn` and send the `native split` line | done (PR #68, D87: window parts + object cache + progress + budget; owner measures later) |
| 19c | 12-17 | **Speed 2 (owner 2026-12-15): GS on the GPU without per-primitive submits.** Owner profile: `gs_vulkan` ≈ 50 ms per frame (58k submits, 102k dispatches per 470 frames). Batch runs of non-overlapping primitives into one dispatch (overlap/order test on bounding boxes, keep exact results vs the software renderer), one submit per chunk, VRAM stays on the GPU and is presented from there (no 4 MiB copy back), GPU-side CLUT loads/copies; `--profile` before/after on a recorded TyraCraft-like op stream; owner re-measures | done (PR #68, D88: one submit per flush, tile-binned batches, GPU CLUT loads/copies, written-page readback) |
| 19d | 12-18 | **Speed 3 (owner 2026-12-15): VIF/VU1 + GS transfers.** Owner profile: vif_vu1 ≈ 10 ms, gs_transfer ≈ 10 ms per frame. Profile hot paths (UNPACK per qword, VU1 interpreter dispatch, IMAGE uploads byte by byte), cache decoded VU1 microprograms, bulk transfer paths, bit-exact vs current code; owner re-measures; target: full frame < 33 ms on the owner's PC | done (PR #69, D89: VU1 decode table + pair cache, bulk DMA/VIF1/IMAGE paths; synthetic VSync 72.8 → 8 ms, bit-exact; owner measures) |
| 19b | 12-22 | MCP debug tools (owner 2026-12-13): `run_probe` tool = headless run with `pc_histogram_from`, `peek`, `fpu_watch_from`, `frame_at`, `stop_at_vsync`, `pad_script`, `profile` (D77/D80 flags), plus `disasm`; results as structured JSON, guest-derived text in `UntrustedText`, CPU/time/output limits, workspace confinement, injection-suite cases; MCP prompt "why does my port freeze?" that drives histogram → peek → fpu watch; shared with item 19's security review | done (PR #71, D90: `run_probe` + `disasm` + prompt `why_does_my_port_freeze`, CLI `probe`; D85 leftovers L3/L4/L5 fixed, M2/L1/L2 open) |
| 20 | 12-23 | CDVD 1: user-supplied ISO image input (no decryption), ISO 9660 reader, cdvdfsv/cdvdman RPC HLE (sceCdRead, search file, disk type) | done (PR #72, D91: `run --cd`, `run <image>` boots SYSTEM.CNF BOOT2, `cdrom0:` on the image, 2048-byte reads only) |
| 21 | 12-24 | CDVD 2: streaming (sceCdSt*), NCMD/SCMD leftovers, DVD layers, read timing model | done (PR #73 + #74 lint fix, D92: guest-clock timing with delayed RPC_END + `--cd-timing`, NCMD 9 stream, GETTOC, 2328/2340, dual layer; READCHAIN/READIOPMEM/CDDA not served) |
| 21b | 12-19 | **Hardware-truth tests (owner 2026-12-18, first!):** ps2autotests (github.com/unknownbrackets/ps2autotests, ISC, commit 97469ff, scan-injection clean) — build its tests FROM SOURCE with an open ps2sdk toolchain in CI/container (do not run the prebuilt `.elf`s: auto mode refused it, CLAUDE.md rule 4), run them in `pc-port run`, diff stdout with the real-PS2 `.expected` files; start with `cpu/ee_fpu` (9), `cpu/vu0_macro`, `vu/*`, `cpu/ee`, `cpu/ee_simd`; fix every mismatch (oracle + lifter + tests); `cargo test` harness that runs all built tests; CREDITS. Then re-check the TyraCraft repro (NEXT) | open |
| 22 | 12-25 | Memory card: mcserv/mcman RPC HLE on host files (open/read/write/dir/format/info), save tests | open |
| 23 | 12-26 | EE kernel 2: timers, alarms, event flags, suspend/resume, remaining syscalls from runs + generated syscall name table (accel C) | open |
| 24 | 12-27 | IOP LLE 1: design (when HLE vs real IRX code), R3000A interpreter on the arch-mips decoder, IOP memory map | open |
| 25 | 12-28 | IOP LLE 2: IOP kernel HLE (loadcore, sysmem, intrman, thbase, thsemap, sifman/sifcmd) so IRX modules load and link | open |
| 26 | 12-29 | IOP LLE 3: IOP devices (real SIF DMA, CDVD/SPU2 hooks), per-module HLE/LLE switch, tests with homebrew IRX | open |
| 27 | 12-30 | IPU 1: design (clean-room MPEG-2), VLC tables, IDCT, colour conversion | open |
| 28 | 12-31 | IPU 2: commands, FIFO/DMA channels 3/4, tests with own encoded streams | open |
| 29 | 01-01 | Performance: incremental rebuild cache (accel D), RAM fast path, profiling of lifted code, report in STATUS | open |
| 30 | 01-02 | ps2sdk samples in CI (accel E, build only) with "N of M samples work" + `missing_report` CLI/MCP (accel G) | open |
| 31 | 01-03 | GS accuracy: mipmaps, CSM2, DATE/DATM, dithering, fog, local→host; second open-source homebrew north star | open |
| 32 | 01-04 | Release prep for the owner (version bump, release notes, packages of user ports, AppImage) — publishing needs owner approval | open |
| 33 | 01-05 | Generic RT 1 (D52): scene recovery from GS vertices (X, Y, Z, Q=1/w → camera space; FOV estimate/override), HUD separation, captured-scene debug view | open |
| 34 | 01-06 | Generic RT 2: per-frame BVH (Vulkan ray tracing via `ash`, feature-gated, off by default), ambient occlusion + reflections added on top of the original image | open |
| 35 | 01-07 | Generic RT 3: sun-direction shadows, own open denoiser (SVGF-style), texture-based material/emissive heuristics, performance budget | open |
| 36 | 01-08 | Patch system 1 (D53): TOML patch format (serial + ELF sha256, `expect`/`replace` only), parser with strict validation + size limits, applier (exact hash, all OFF by default), ed25519 signature check of the pack index, `pc-port patches list/apply`; tests with fake games only | open |
| 37 | 01-09 | Patch system 2 (D53): `pc-port patches update` (explicit, from the signed index only), F1 overlay "Patches" page, `patches-template/` with schema, CI workflow (schema, sizes, no binaries, scan-injection), review checklist, CONTRIBUTING + DMCA text. The separate community repo is created only by the owner (or with explicit owner permission) | open |
| 38 | 01-10 | Generic RT 4: "graphics pack" data format (FOV, sun, HUD hints, material tags — data only, no shaders) on top of the patch system: loader, validation, signature, OFF by default | open |
