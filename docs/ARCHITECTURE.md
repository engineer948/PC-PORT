# ARCHITECTURE

Read only the sections relevant to your task. Keep this file accurate when module boundaries change.

## 1. Pipeline
```
user-supplied, already-decrypted executable
   │  Loader (per container format)            crates/core: trait Loader
   ▼
CodeImage {arch, entry, segments, symbols, strings}   (all text = UNTRUSTED)
   │  Arch::discover_functions                 crates/arch-*: trait Arch
   ▼
FunctionInfo {entry, insn_addrs}
   │  Arch::lift_function
   ▼
ir::Function (blocks, block-local SSA values)  crates/ir
   │  codegen-c                                crates/codegen-c (+ runtime/c/pcport_rt.h)
   ▼
C11 source ──clang──► native code, linked with runtime + HLE (later phases)
```
Verification (crates/difftest): random `GuestState` → `Arch::step` (oracle) vs `ir::eval_function` vs compiled C harness; all must be identical.

## 2. Directory layout
```
crates/
  ir/          IR types, builder, validator, evaluator (no deps but serde)
  runtime/     c/pcport_rt.h (helpers used by generated C); later: memory map, threads, HLE dispatch
  codegen-c/   IR → C11; harness.rs = test harness main() + state file protocol
  core/        Arch + Loader traits, CodeImage, FunctionInfo, SplitMix64 RNG
  scan/        heuristic prompt-injection detector + UntrustedText sanitizer
  difftest/    generic differential tester (any Arch); cc.rs finds/invokes the C compiler
  arch-toy/    Phase-0 toy CPU: isa, interp (oracle), discover, lift, format (.toy), asm, fuzz
  arch-mips/   R5900 integer core: isa, interp (oracle), discover, lift, fuzz; mmi (MMI lane ops oracle, D65), mmi2 (MMI part 2 oracle: permutes, shifts, HI/LO ops, SA, D66)
  arch-vu/     VU micro mode (VU0/VU1, D59–D61): isa (pair decoder), interp (oracle `Vu`, pc/npc delay slots,
               Q/P/R/flags, `top`/`itop` for VIF1, XGKICK → `gif_out`), disasm; D95 cycle clock: Q latency 7/13, FDIV-busy/WAITQ/FMAC (4) stalls, per-lane `vf_ready`, written twice (fast + interp_reference); upper ops + FDIV via ir::ps2vu, EFU via ir::ps2float
  runtime-ps2/ PS2 hybrid runtime: Machine (32 MiB RAM, interpreter run loop), hle (EE syscall hook),
               perf (COP0 performance counters PCR0/PCR1 advanced by retired instructions under PCCR CTE/event/mode bits; interp_loop per step, native per chunk, D95),
               fileio (FILEIO server: asset root read-only + writable save overlay, dirs, D42/D69; `cdrom0:` reads the disc image when one is given, D91),
               iso9660 (user-supplied disc image: own ECMA-119 reader, cooked 2048 / raw 2352 sectors, opened per access; `build` = test-image writer, D91),
               cdvd (cdvdfsv RPC HLE on the image: init, disk ready, search file incl. layer 1, sector reads 2048/2328/2340, GETTOC, S-commands; served from iop, D91/D92; D92 timing: `Served::due` → `HleIop::delayed` → released by `service_interrupts`, `next_event` includes the first due clock),
               cdvd_stream (EE `sceCdSt*` stream = NCMD 9: modelled bank ring filled by guest time, sectors read from the image when taken, D92),
               iop (HLE IOP: SIF commands, RPC, reboot, IOP RAM + RPC servers LOADFILE/heap D41; replies run the program's DMAC handler nested, D32/D37; pad = padman HLE servers, old 0x8000010f + new 0x80000100 protocol, per-VSync pad records, D67/D73; CD clock follows guest VSyncs, D74; audsrv = PCM ring → 48 kHz stereo frames per SPU2 block + IOP → EE fill-buffer callback RPC, `Session::take_audio`, D71/D75; ADPCM voices play on `spu2` = minimal SPU2: 2 MiB sound RAM, 2×24 voices, PS-ADPCM decode, pitch, L/R volume, loop/ENDX, mixed into the same blocks, D76; iopcpu/ioplibs/irx = IOP CPU for the program's own IRX modules: loader + relocation, import stubs → HLE libraries or other modules' exports, priority threads, module RPC servers, run on load/RPC/bind/each VSync, D104),
               devices (interp::Bus impl: scratchpad, EE/GS registers, DMAC; GIF → gpu-ps2, D38; VU0/VU1 memories
               at 0x1100_0000..0x1101_0000 → arch-vu `Vu`, D59; DMA ch 1 + FIFO 0x1000_5000 → vif, D62/D63; VIF1 register writes,
               ch-1 DMA suspend on i-bit stall (after the FIFO fills, D94), PATH3 mask holds GIF DMA; `irq_causes` → intc;
               VIF0 = second `vif` instance (DMA ch 0, FIFO 0x1000_4000, regs 0x1000_3800, VU0, INTC 4, D94);
               devices/spr = scratchpad DMA ch 8/9 incl. interleave + chain, D94),
               timers (EE T0..T3 on the instruction clock, lazy; INTC causes 9..12; `lib::next_event` = min(VSync, timer), D64),
               vif (VIF0/VIF1 VIFcode state machine: MPG/MSCAL run `devices.vu0`/`vu1` at once, UNPACK → VU1 data, DIRECT + XGKICK → GIF),
               libhle (signature-matched stubs for hardware-only SDK functions, D40),
               profile (opt-in wall time per subsystem, `Devices.profile`, gpu-ps2 `GsTiming`; `run --profile`, D77),
               native (lift all → one C file + dispatcher main → clang + pcport_rt; codegen bus mode: device addresses → `pcp_rt_bus_read/write`, D83), port (PortRt: RAM, HLE, fallback, device bus, `service` = interrupts/DMA-end/thread switch when `clk >= clk_limit`, `$PCPORT_REPORT`, D83)
  gpu-ps2/     GS software renderer (D39): GIF parser, 4 MiB local memory, rasteriser (exact spans + `mem::Locator`
               page tables, D78; `raster/reference.rs` = frozen pre-D78 oracle for tests), frame snapshot, PNG,
               opt-in `Gs::record` of a `GsOp` stream (draws, uploads, copies, CLUT loads; D70, D72); `Gs::set_scale`
               = internal resolution via N² − 1 sub-pixel shifted shadow `Gs` copies + `snapshot_scaled` (D79); `xfer` =
               transfers + CLUT loads over any VRAM slice (shared with the GPU replay, D72);
               fed live by runtime-ps2::devices (MMIO bus D38: DMAC/GIF, scratchpad) and iop (HLE IOP, D32)
  gpu-vk/      Vulkan presentation (D68): `Gpu` (instance/device, offscreen render + readback for tests),
               `WindowPresenter` (surface + FIFO swapchain); staging → frame image → clear → NEAREST blit into
               `fit_rect` (letterbox); ash with the loader opened at run time (no Vulkan → headless still works);
               hwpack (DrawCall → 80-word record, `Skip` reasons) + hwraster (compute pipeline, one dispatch per
               primitive on a 4 MiB VRAM-mirror storage buffer, `shaders/raster.comp` + committed SPIR-V, D70;
               replays a `GsOp` stream: draws batched per submission, transfers/CLUT loads via `xfer` on the
               mapped buffer between them, CLUT snapshots in a third buffer, D72);
               `PresentOptions` (D81): `target_rect` (square/4:3/16:9/stretch), NEAREST/LINEAR blit or FSR 1 =
               fsrpass (EASU → RCAS compute on RGBA8 storage images, `shaders/fsr_*.comp`) checked against the
               CPU oracle `fsr.rs`; hwgs (D82): `HwGs` replays a record-only `Gs` (`set_hw_replay`) per run chunk
               through `Session::set_gs_flush`, on its own headless device, base = VRAM at chunk start
  port-rt/     staticlib `pcport_rt` linked into every native port: C ABI over runtime-ps2::port
  arch-ppc, arch-x86, arch-spu                      placeholders (phases 2–5)
  platform-ps2, -x360, -xbox, -ps3, -ps4, -xboxone placeholders (loaders, HLE, GPU)
  mcp/         tools.rs (tool logic shared with CLI) + server.rs (rmcp stdio server)
  cli/         `pc-port` binary (clap); every MCP tool is a subcommand, `--json`; window.rs = `run --window`
               (winit event loop, one `Session` chunk of VSYNC_INTERVAL per presented frame, D68); keys.rs = key
               bindings (D71 defaults + `pc-port-keys.txt`, D73); gamepad.rs = gilrs gamepads (feature `gamepad`, D73);
               pacing.rs = 59.94 Hz deadlines (D71); settings.rs = `pc-port-settings.txt` (D79); overlay.rs = F1 overlay
               state machine + own 5×7 font drawn onto the RGBA frame (D79); wav.rs = `--audio-out` WAV writer, host_audio.rs = cpal output; capture.rs = the one headless chunked run loop (`--audio-out`, `--frame-at`, `--stop-at-vsync`, D77)
               (feature `audio`, queue capped at 200 ms, linear resampling; window runs only, D75)
examples/toy/  toy assembly examples
docs/          memory docs (this file, STATUS, NEXT, LESSONS, DECISIONS, ROADMAP, SECURITY_LOG, AUTOMATION) + website index.html
```
Dependency direction: `ir` ← `codegen-c` ← `difftest`; `ir` ← `core` ← `arch-*`; `scan` standalone; `mcp` uses all; `cli` uses `mcp`.

## 3. Key interfaces
- `pc_port_core::Arch` — `name, reg_file, mem_model, decode, discover_functions, lift_function, step, sanitize_state`.
  **Contract:** stepping `step` while PC ∈ `FunctionInfo.insn_addrs` ≡ evaluating the lifted IR (same outcome, registers, memory).
- `pc_port_core::Loader` — `probe(bytes)`, `load(bytes) -> CodeImage`. Must treat input as hostile (bounds-check everything).
- `pc_port_ir`:
  - `RegFile {regs: [RegDesc{name, ty}], pc}` — names are C identifiers from our code.
  - `MemModel {size (pow2), endian}` — byte i of an access at `a` lives at `(a+i) & (size-1)`.
  - `GuestState {regs: Vec<u64>, mem: Vec<u8>}` — register values always masked to their type.
  - `Function {name, entry_addr, blocks, value_tys}`; `Inst` = Const, GetReg, SetReg, Load, Store, Bin, Un, Cmp, Cast, Select;
    `Terminator` = Jump, Branch, Exit{next_pc} (writes PC, leaves function), Halt, Trap{code}.
  - Semantics are normative in `crates/ir/src/func.rs` doc comment (div-by-zero, shifts ≥ width, etc.).
  - `ps2float` = the PS2 float reference for `Inst::Fp` (D49); `ps2vu` = shared VU upper-op lane semantics (operand
    select, outer product, dest mask; D51; MAC/status/clip flags, divide unit, ITOF/FTOI, D54) used by the MIPS
    oracle (VU0 macro mode) and the VU interpreter (`arch-vu`, D59). `fp.addou`/`fp.mulou` give the O/U flags of add/mul.
- `pc_port_codegen_c` — `emit_function`, `emit_module` (`emit_module_with(.., &EmitOptions { bus })`: loads/stores via `PCP_BUS_LOAD/STORE` macros, D83), `harness::{emit_harness, encode_cases, decode_results}`.
  Generated function: `uint32_t pcp_fn_<name>(pcp_ctx *ctx)` returning `PCP_STATUS_{EXIT,HALT,TRAP}`;
  `pcp_ctx` = `{mem, mem_mask, trap_code, r_<reg>...}`.
- `pc_port_difftest::run(arch, image, funcs, DiffConfig) -> DiffReport` — per function `FnStatus`
  (`verified` = oracle==IR==C; `ir_only`; `failed`; `lift_error`; `unchecked`) and the first `Mismatch` (layer, register diffs, memory diffs).
- `pc_port_runtime_ps2::Machine` — `new(CodeImage)` loads segments into RAM, sets pc/npc/sp;
  `run_interp(max_steps) -> RunReport {outcome: Exited|Trap|StepLimit, steps, stdout, unimplemented}`. CLI: `pc-port run <elf>`.
  `Session::new(&machine)` + `run(&mut machine, n)` = resumable run (chunks ≡ one run, D68); `frame()`, `report()`.
- `pc_port_runtime_ps2::native` — `discover_native` (entries + resume points), `emit_native_program(image) -> NativeProgram
  {c_source, functions, lift_failures}`, `build_executable(image, dir, stem, cc, rt_lib)`. CLI: `pc-port build <elf> [-o out] [--rt-lib path]`.
- `pc_port_runtime_ps2::probe` (D90) — the headless chunked run loop (`ProbeOpts`, `ProbeReport`, `Halt`); `cli/src/capture.rs` wraps it to write PNG files.
- `pc_port_runtime_ps2::diverge` (D85) — `Checked: NativeCode` wraps lifted code: per checked native run, copy regs + RAM, record device accesses, replay `clk`-delta reference steps on the copy (`Replay` bus), compare stop/regs (not `clk_limit`)/RAM → `Divergence`; `run(machine, session, native, opts) -> DivergeReport` (`check_from`, `every`, `max_checks`, fast-forward interp|native).
- `pcport_rt` C ABI: `pcp_rt_new(segs, n, entry)`, `pcp_rt_ram`, `pcp_rt_syscall`, `pcp_rt_interp(.., is_entry, ..)`,
  `pcp_rt_service`, `pcp_rt_bus_read/write(.., clk, .., *limit)` (D83), `pcp_rt_flush`; return codes NATIVE=0, EXIT=1, TRAP=2.
- `pc_port_scan` — `scan_text/scan_bytes -> ScanReport`, `UntrustedText::new(raw)` → `{untrusted: true, text (escaped, ≤256 chars), truncated, original_len, injection_flags}`.

## 4. MCP layer (crates/mcp)
- Tools: `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`, `diverge` (D85), `run_probe`, `disasm` (D90); prompt `why_does_my_port_freeze` (D90). CLI: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `diverge`, `probe`, `disasm` (+ `toy-asm`, `mcp`).
- `run_probe` (D90): interpreter-only headless run through `runtime-ps2::probe::run` (the loop shared with CLI `run`: frames via a `FrameSink` callback, peeks, pc/ra histogram, FPU watch, `deadline` + `cancel` at chunk boundaries); no save folder; caps rejected; report JSON + ≤ 4 downscaled PNG image blocks; `heavy_gate` semaphore shared with `diverge`; client cancel (`RequestContext.ct`) and dropped calls set the cancel flag.
- `diverge`: native library built into a private per-server TempDir (never loaded from the workspace), no save writes, step/check caps; guest stdout tail + entry symbol as `UntrustedText`.
- `Workspace::confined(root)`: every path canonicalized and required to be inside root (symlink escapes rejected), regular file, ≤ 256 MiB. CLI uses `Workspace::unconfined()`.
- No shell tool, no write tool, no network. CPU-heavy tools run in `spawn_blocking`. List outputs capped (500 entries), `cases` capped (5000).
- Binary-derived text only inside `UntrustedText`. IR/C output contains only address-derived names.

## 5. Where each platform plugs in
| Phase | Arch crate (CPU: oracle + lifter) | Platform crate (loader, runtime/HLE, GPU) |
|---|---|---|
| 1 PS2 | `arch-mips` (R5900 + VU) | `platform-ps2` (ELF, EE kernel HLE, GS→Vulkan) |
| 2 360 | `arch-ppc` (+VMX128) | `platform-x360` (decrypted XEX, kernel HLE, Xenos) |
| 3 Xbox | `arch-x86` (32-bit) | `platform-xbox` (XBE, kernel HLE, NV2A) |
| 4 PS3 | `arch-ppc` (PPU) + `arch-spu` | `platform-ps3` (decrypted ELF, LV2 HLE, RSX) |
| 5 PS4/XB1 | `arch-x86` (64-bit) | `platform-ps4`, `platform-xboxone` (HLE, GCN→SPIR-V) |
Per-architecture design docs: `docs/ARCH_MIPS.md` (PS2 EE, Phase 1).
To add an architecture: implement `Arch` + a `Loader`, register them in `crates/mcp/src/tools.rs::load`, add a fuzz generator and difftests like `crates/arch-toy/tests/difftest.rs`.
