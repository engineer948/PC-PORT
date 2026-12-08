# CREDITS

PC-PORT stands on the shoulders of other projects. We credit **every** reuse — code, algorithms, tables, specs or
design ideas — regardless of license (see CLAUDE.md legal rule 7). Code adapted from another project also carries a
header comment naming its source.

| Project | URL | License | What we used | Where in our tree |
|---|---|---|---|---|
| ps2sdk | https://github.com/ps2dev/ps2sdk | AFL-2.0 (file headers; GPL-incompatible → facts only, no code copied, D19) | Facts only: EE syscall numbers (`ee/kernel/include/syscallnr.h`), SIF register/status/command numbers (`ee/kernel/include/sifdma.h`, `common/include/sifcmd-common.h`), SIF/RPC packet layouts (`common/include/sifrpc-common.h`), sbv patch templates used as signatures only (`ee/sbv/src/patch_*.c`), LOADFILE/IOP-heap RPC server ids, function numbers and argument layouts (`ee/kernel/src/{loadfile,iopheap,sifrpc,sifcmd}.c`, `common/include/{loadfile,iopheap}-common.h`), IRX `.iopmod` header layout (`iop/system/loadcore/src/loadcore.c`), FILEIO server id, function numbers, argument layouts and `FIO_O_*`/`FIO_SEEK_*` values (`ee/kernel/src/fileio.c`, `common/include/{fileio,io}-common.h`), CD sCmd server id 0x80000593 + READCLOCK reply layout (`ee/rpc/cdvd/src/scmd.c`, `common/include/libcdvd-common.h`), thread/semaphore syscall numbers, `ee_thread_t`/`ee_thread_status_t`/`ee_sema_t` layouts, `THS_*`, `TH_SELF`, limits (`ee/kernel/include/{syscallnr,kernel}.h`), `InitThread` startup pattern as a test scenario (`ee/kernel/src/thread.c`), INTC syscall numbers and cause numbers, handler signatures (`ee/kernel/include/{syscallnr,kernel}.h`), commit b5d7430 | `crates/runtime-ps2/src/{hle,iop,libhle,fileio,threads,intc}.rs` |
| PCSX2 | https://github.com/PCSX2/pcsx2 | GPL-3.0-or-later (file header `GPL-3.0+`, `COPYING.GPLv3`) | Fact only, no code copied: the VU R-register RNEXT feedback taps (new bit 0 = bit 4 XOR bit 22, shift left, 23 bits) from `pcsx2/VUops.cpp` (`AdvanceLFSR`), commit 8f1e37b5, used to confirm D61 | `crates/arch-vu/src/interp.rs` (`rnext`) |
| Model Context Protocol Rust SDK (`rmcp`) | https://github.com/modelcontextprotocol/rust-sdk | Apache-2.0 | MCP server library (dependency) | `crates/mcp` |

Rule: a project is listed here **only** when something from it is actually used and its license has been verified
from its own LICENSE file. Planned or merely surveyed projects are not listed.
