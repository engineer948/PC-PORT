# CREDITS

PC-PORT stands on the shoulders of other projects. We credit **every** reuse — code, algorithms, tables, specs or
design ideas — regardless of license (see CLAUDE.md legal rule 7). Code adapted from another project also carries a
header comment naming its source.

| Project | URL | License | What we used | Where in our tree |
|---|---|---|---|---|
| ps2sdk | https://github.com/ps2dev/ps2sdk | AFL-2.0 (file headers; GPL-incompatible → facts only, no code copied, D19) | Facts only: EE syscall numbers (`ee/kernel/include/syscallnr.h`), SIF register/status/command numbers (`ee/kernel/include/sifdma.h`, `common/include/sifcmd-common.h`), SIF/RPC packet layouts (`common/include/sifrpc-common.h`), sbv patch templates used as signatures only (`ee/sbv/src/patch_*.c`), LOADFILE/IOP-heap RPC server ids, function numbers and argument layouts (`ee/kernel/src/{loadfile,iopheap,sifrpc,sifcmd}.c`, `common/include/{loadfile,iopheap}-common.h`), IRX `.iopmod` header layout (`iop/system/loadcore/src/loadcore.c`), FILEIO server id, function numbers, argument layouts and `FIO_O_*`/`FIO_SEEK_*` values (`ee/kernel/src/fileio.c`, `common/include/{fileio,io}-common.h`), CD sCmd server id 0x80000593 + READCLOCK reply layout (`ee/rpc/cdvd/src/scmd.c`, `common/include/libcdvd-common.h`), thread/semaphore syscall numbers, `ee_thread_t`/`ee_thread_status_t`/`ee_sema_t` layouts, `THS_*`, `TH_SELF`, limits (`ee/kernel/include/{syscallnr,kernel}.h`), `InitThread` startup pattern as a test scenario (`ee/kernel/src/thread.c`), INTC syscall numbers and cause numbers, handler signatures (`ee/kernel/include/{syscallnr,kernel}.h`), commit b5d7430 | `crates/runtime-ps2/src/{hle,iop,libhle,fileio,threads,intc}.rs` |
| PCSX2 | https://github.com/PCSX2/pcsx2 | GPL-3.0-or-later (file header `GPL-3.0+`, `COPYING.GPLv3`) | Fact only, no code copied: the VU R-register RNEXT feedback taps (new bit 0 = bit 4 XOR bit 22, shift left, 23 bits) from `pcsx2/VUops.cpp` (`AdvanceLFSR`), commit 8f1e37b5, used to confirm D61 | `crates/arch-vu/src/interp.rs` (`rnext`) |
| ghidra-emotionengine (Ghidra extension for the PS2 Emotion Engine) | https://github.com/beardypig/ghidra-emotionengine | Apache-2.0 (repository `LICENSE`; the `.sinc` files carry no per-file header) | Facts only, no code copied: R5900 MMI encodings (opcode 0x1C, MMI0..3 funct 0x08/0x28/0x09/0x29, sub-op bits 10..6, PLZCW funct 0x04), operand order of the lane ops, PLZCW semantics, MADD/MADDU funct 0x00/0x01, from `data/languages/eecore.sinc` + `base.sinc`, commit 19738256 (2026-12-10); MMI part 2 encodings (MMI0..3 sub-ops, MULT1/DIV1/MADD1 funct, PSLL/PSRL/PSRA funct, PMFHL fmt, MFSA/MTSA/MTSAB/MTSAH) from `eecore.sinc`, commit 1973825 (2026-12-10). Its saturation macros were not used (they do not clamp unsigned subtraction) | `crates/arch-mips/src/mmi.rs`, `mmi2.rs` (encoding tables) |
| ps2sdk (`ee/rpc/pad/src/libpad.c`, EE pad client library) | https://github.com/ps2dev/ps2sdk | AFL-2.0 (repository `LICENSE`) — facts only, no code copied | Old-padman RPC protocol facts: server ids 0x8000010f/0x8000011f, RPC function 1, command numbers 0x80000100..0x8000010e, request/reply word offsets, the 64-byte double-buffered `pad_data_old` record layout, pad state/request-state values, `padInfoMode` selectors; commit 5089653 (2026-12-10). New-padman protocol facts (D73): servers 0x80000100/0x80000101, command numbers 0x01..0x12, the 128-byte `pad_data_new` and `open_slot` layouts and which fields libpad's `padInfoMode`/`padInfoAct`/`padGetState` read; commit f59ffda (2026-12-12) | `crates/runtime-ps2/src/pad.rs` |
| ps2sdk (`ee/rpc/audsrv/src/audsrv_rpc.c`, `audsrv_rpc.h`, `include/audsrv.h`; `iop/sound/audsrv/src/rpc_server.c`, `audsrv.c`, `adpcm.c`, `upsamplers.c`, `rpc_client.c`, `spu.h`; `common/include/sifrpc-common.h`, `ee/kernel/src/sifrpc.c` (AFL-2.0)) | https://github.com/ps2dev/ps2sdk | LGPL-2 ("GNU Library General Public License version 2", file headers) — facts only, no code copied | audsrv RPC protocol facts: server id 0x0870884e, function numbers, argument/reply words, error codes, supported stream formats, ring-buffer/feed sizes and read-head behaviour, ADPCM header fields and SPU2 address model; also the libpad `PAD_*` button bit values (`ee/rpc/pad/include/libpad.h`, AFL-2.0); commit f59ffda (2026-12-12). D75 (commit f59ffda, 2026-12-12): upsampling rule (source sample floor(j·freq/48000) per 512-frame block, 8-bit `b·257−32768`), SET_VOLUME range 0..0x3fff, the fill-buffer callback as an IOP → EE RPC (EE server 0x0870884e, functions 1/2, bind during INIT, one call in flight), SIF RPC bind/call/end packet word layouts and how the EE sifrpc answers them. D76 (commit f59ffda, 2026-12-13, `iop/sound/audsrv/src/adpcm.c`, `rpc_server.c`, `include/audsrv.h`): ADPCM sample placement in sound RAM (after the last loaded sample), PLAY/IS_PLAYING/SET_ADPCM_VOL/INIT_ADPCM argument words and rules (ENDX = free voice, auto-pick from voice 1, error codes incl. NO_MORE_CHANNELS 7), core 1 voices | `crates/runtime-ps2/src/audsrv.rs`, `crates/runtime-ps2/src/pad.rs`, `crates/runtime-ps2/src/spu2.rs` |
| psx-spx (public PlayStation hardware documentation, "Nocash PSX specifications" lineage) | https://psx-spx.consoledev.net/ | documentation, no code taken | Facts only (D76): PS-ADPCM block layout, the five prediction filters and `+32 >> 6` rounding, shift > 12 rule, loop flags (START/END/REPEAT) and ENDX behaviour, pitch counter (0x1000 = base rate, clamp 0x3fff), fixed-volume register format; written from our own knowledge of the documented behaviour, no text copied | `crates/runtime-ps2/src/spu2.rs` |
| AMD FidelityFX Super Resolution 1 (FSR 1) | https://github.com/GPUOpen-Effects/FidelityFX-FSR | MIT (`license.txt` + header of `ffx-fsr/ffx_fsr1.h`; notice below) | EASU + RCAS 32-bit float algorithms (`ffx-fsr/ffx_fsr1.h`: `FsrEasuCon`, `FsrEasuF`/`TapF`/`SetF`, `FsrRcasCon`, `FsrRcasF`) and the approximations `APrxLoRcpF1`, `APrxMedRcpF1`, `APrxLoRsqF1` (`ffx-fsr/ffx_a.h`), commit a21ffb8f6c13233ba336352bdff293894c706575 (2026-12-14), ported to Rust and GLSL (D81) | `crates/gpu-vk/src/fsr.rs`, `crates/gpu-vk/shaders/fsr_easu.comp`, `crates/gpu-vk/shaders/fsr_rcas.comp` |
| Model Context Protocol Rust SDK (`rmcp`) | https://github.com/modelcontextprotocol/rust-sdk | Apache-2.0 | MCP server library (dependency) | `crates/mcp` |
| ash (Vulkan bindings) | https://github.com/ash-rs/ash | MIT OR Apache-2.0 (crate `LICENSE-MIT`/`LICENSE-APACHE`) | Vulkan API bindings, v0.38.0 (dependency, D68) | `crates/gpu-vk` |
| ash-window | https://github.com/ash-rs/ash | MIT OR Apache-2.0 | Per-OS Vulkan surface creation, v0.13.0 (dependency, D68) | `crates/gpu-vk` |
| raw-window-handle | https://github.com/rust-windowing/raw-window-handle | MIT OR Apache-2.0 OR Zlib | Window handle types, v0.6.2 (dependency, D68) | `crates/gpu-vk`, `crates/cli` |
| winit | https://github.com/rust-windowing/winit | Apache-2.0 (crate `LICENSE`) | Cross-platform windowing, v0.30.13 (dependency, D68) | `crates/cli` |
| Mesa lavapipe | https://www.mesa3d.org | MIT | Software Vulkan driver installed in Linux CI only (not shipped, D68) | `.github/workflows/ci.yml` |

Rule: a project is listed here **only** when something from it is actually used and its license has been verified
from its own LICENSE file. Planned or merely surveyed projects are not listed.

## License notices

### AMD FidelityFX Super Resolution 1 (MIT)

Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
