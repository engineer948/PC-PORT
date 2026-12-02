# CREDITS

PC-PORT stands on the shoulders of other projects. We credit **every** reuse — code, algorithms, tables, specs or
design ideas — regardless of license (see CLAUDE.md legal rule 7). Code adapted from another project also carries a
header comment naming its source.

| Project | URL | License | What we used | Where in our tree |
|---|---|---|---|---|
| ps2sdk | https://github.com/ps2dev/ps2sdk | AFL-2.0 (file headers; GPL-incompatible → facts only, no code copied, D19) | Facts only: EE syscall numbers (`ee/kernel/include/syscallnr.h`), SIF register/status/command numbers (`ee/kernel/include/sifdma.h`, `common/include/sifcmd-common.h`), SIF/RPC packet layouts (`common/include/sifrpc-common.h`), sbv patch templates used as signatures only (`ee/sbv/src/patch_*.c`), LOADFILE/IOP-heap RPC server ids, function numbers and argument layouts (`ee/kernel/src/{loadfile,iopheap,sifrpc,sifcmd}.c`, `common/include/{loadfile,iopheap}-common.h`), IRX `.iopmod` header layout (`iop/system/loadcore/src/loadcore.c`), commit b5d7430 | `crates/runtime-ps2/src/{hle,iop,libhle}.rs` |
| Model Context Protocol Rust SDK (`rmcp`) | https://github.com/modelcontextprotocol/rust-sdk | Apache-2.0 | MCP server library (dependency) | `crates/mcp` |

Rule: a project is listed here **only** when something from it is actually used and its license has been verified
from its own LICENSE file. Planned or merely surveyed projects are not listed.
