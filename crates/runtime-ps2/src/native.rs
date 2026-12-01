// SPDX-License-Identifier: GPL-3.0-or-later
//! Native build (hybrid runtime part 2): every discovered function is lifted
//! to C and linked with a generated `main` containing a dispatcher and the
//! same syscall HLE as [`crate::hle`] / [`crate::Machine::run_interp`].
//!
//! Entry points: the discovered function entries plus every address the
//! dispatcher must be able to resume at, namely call targets, call return
//! sites (`call + 8`) and the instruction after each `SYSCALL`. Adding them
//! splits functions there; leaving a function's instruction set is an exit,
//! so the semantics are unchanged.
//!
//! A pc without a lifted function (lift error, computed jump into the middle
//! of a function, `ds = 1` at an exit) cannot run natively yet: the program
//! stops with [`EXIT_NEEDS_INTERP`] and names the pc. Part 3 adds the
//! interpreter fallback inside the native program.
//!
//! Guest data is embedded as C byte arrays (capped at [`MAX_EMBEDDED_BYTES`]).
//! No text from the binary reaches the C source: only numbers.

use crate::{hle, INITIAL_SP, MAX_STDOUT, RAM_SIZE};
use pc_port_arch_mips::isa::{self, Br1, Op};
use pc_port_arch_mips::{discover, lift, MipsArch, TRAP_SYSCALL};
use pc_port_codegen_c::{emit_module, fn_symbol};
use pc_port_core::{Arch, CodeImage, FunctionInfo};
use pc_port_ir::{Endian, Function, MemModel};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// Native exit status: execution reached a pc that has no lifted function.
pub const EXIT_NEEDS_INTERP: i32 = 125;
/// Native exit status: a trap other than `SYSCALL` stopped the program.
pub const EXIT_TRAP: i32 = 126;
/// Maximum guest segment bytes embedded into the C source.
pub const MAX_EMBEDDED_BYTES: usize = 16 << 20;
/// Rounds of entry discovery (each round can only add entries).
const MAX_ROUNDS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("not a MIPS R5900 image (arch {0:?})")]
    WrongArch(String),
    #[error("guest segments too large to embed ({0} bytes, max {MAX_EMBEDDED_BYTES})")]
    TooLarge(usize),
    #[error("{0}")]
    Codegen(String),
}

/// Generated C program plus build statistics.
#[derive(Debug, Clone)]
pub struct NativeProgram {
    pub c_source: String,
    pub functions: usize,
    /// Entry addresses whose function failed to lift (they need the interpreter).
    pub lift_failures: Vec<u64>,
}

/// Addresses the dispatcher must resume at, found in `funcs`.
fn resume_points(image: &CodeImage, funcs: &[FunctionInfo]) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for f in funcs {
        for &a in &f.insn_addrs {
            let Some(w) = isa::fetch(image, a) else {
                continue;
            };
            let pc = a as u32;
            let after_slot = pc.wrapping_add(8) as u64;
            match isa::decode(w) {
                Op::J { link: true, index } => {
                    out.insert(isa::jump_target(pc, index) as u64);
                    out.insert(after_slot);
                }
                Op::Jalr { .. } => {
                    out.insert(after_slot);
                }
                Op::Br1 {
                    op: Br1::Bltzal | Br1::Bgezal | Br1::Bltzall | Br1::Bgezall,
                    off,
                    ..
                } => {
                    out.insert(isa::branch_target(pc, off) as u64);
                    out.insert(after_slot);
                }
                Op::Syscall { .. } => {
                    out.insert(pc.wrapping_add(4) as u64);
                }
                _ => {}
            }
            // A syscall in a static branch's delay slot resumes at the target
            // when the branch is taken.
            let op = isa::decode(w);
            let slot_is_syscall = isa::fetch(image, after_slot.wrapping_sub(4))
                .is_some_and(|sw| matches!(isa::decode(sw), Op::Syscall { .. }));
            if slot_is_syscall {
                match op {
                    Op::Br1 { off, .. } | Op::Br2 { off, .. } => {
                        out.insert(isa::branch_target(pc, off) as u64);
                    }
                    Op::J { index, .. } => {
                        out.insert(isa::jump_target(pc, index) as u64);
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// Discovery with resume points, iterated to a fixpoint (bounded).
pub fn discover_native(image: &CodeImage) -> Vec<FunctionInfo> {
    let mut extra = BTreeSet::new();
    let mut funcs = discover::discover_with_entries(image, &extra);
    for _ in 0..MAX_ROUNDS {
        let more = resume_points(image, &funcs);
        if more.is_subset(&extra) {
            break;
        }
        extra.extend(more);
        funcs = discover::discover_with_entries(image, &extra);
    }
    funcs
}

/// Lifts everything and emits the complete C program.
pub fn emit_native_program(image: &CodeImage) -> Result<NativeProgram, BuildError> {
    if image.arch != pc_port_arch_mips::ARCH_NAME {
        return Err(BuildError::WrongArch(image.arch.clone()));
    }
    let embedded: usize = image.segments.iter().map(|s| s.bytes.len()).sum();
    if embedded > MAX_EMBEDDED_BYTES {
        return Err(BuildError::TooLarge(embedded));
    }
    let rf = MipsArch::new().reg_file().clone();
    let mm = MemModel::new(RAM_SIZE, Endian::Little);
    let mut lifted: Vec<Function> = Vec::new();
    let mut lift_failures = Vec::new();
    for f in discover_native(image) {
        match lift::lift(image, &f) {
            Ok(func) => lifted.push(func),
            Err(_) => lift_failures.push(f.entry),
        }
    }
    lifted.sort_by_key(|f| f.entry_addr);
    let cg = |e: pc_port_codegen_c::CodegenError| BuildError::Codegen(e.to_string());

    let mut s = String::from(
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n\
         #ifdef _WIN32\n#include <io.h>\n#include <fcntl.h>\n#endif\n",
    );
    s.push_str(&emit_module(&lifted, &rf, &mm).map_err(cg)?);
    s.push_str(
        "typedef uint32_t (*pcp_fn)(pcp_ctx *);\n\
         typedef struct { uint32_t pc; pcp_fn fn; } pcp_entry;\n\
         static const pcp_entry pcp_table[] = {\n",
    );
    for f in &lifted {
        let _ = writeln!(
            s,
            "    {{ {:#x}u, {} }},",
            f.entry_addr,
            fn_symbol(f).map_err(cg)?
        );
    }
    if lifted.is_empty() {
        s.push_str("    { 0u, 0 }\n");
    }
    let _ = writeln!(s, "}};\n#define PCP_NENTRIES {}u", lifted.len());
    for (i, seg) in image.segments.iter().enumerate() {
        let _ = write!(s, "static const uint8_t pcp_seg{i}[] = {{");
        for (j, b) in seg.bytes.iter().enumerate() {
            if j % 24 == 0 {
                s.push('\n');
            }
            let _ = write!(s, "{b},");
        }
        if seg.bytes.is_empty() {
            s.push('0');
        }
        s.push_str("\n};\n");
    }
    s.push_str("typedef struct { uint32_t addr; uint32_t len; const uint8_t *data; } pcp_seg;\n");
    s.push_str("static const pcp_seg pcp_segs[] = {\n");
    for (i, seg) in image.segments.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ {:#x}u, {}u, pcp_seg{i} }},",
            seg.addr as u32,
            seg.bytes.len()
        );
    }
    if image.segments.is_empty() {
        s.push_str("    { 0u, 0u, 0 }\n");
    }
    let _ = writeln!(s, "}};\n#define PCP_NSEGS {}u", image.segments.len());
    let _ = writeln!(s, "#define PCP_RAM_SIZE {RAM_SIZE}u");
    let _ = writeln!(s, "#define PCP_ENTRY {:#x}u", image.entry as u32);
    let _ = writeln!(s, "#define PCP_INITIAL_SP UINT64_C({INITIAL_SP:#x})");
    let _ = writeln!(s, "#define PCP_TRAP_SYSCALL {TRAP_SYSCALL}u");
    let _ = writeln!(s, "#define PCP_SYS_EXIT {}u", hle::SYS_EXIT as u32);
    let _ = writeln!(
        s,
        "#define PCP_SYS_DEBUG_PRINT {:#x}u",
        hle::SYS_PCPORT_DEBUG_PRINT as u32
    );
    let _ = writeln!(s, "#define PCP_MAX_PRINT_LEN {}u", hle::MAX_PRINT_LEN);
    let _ = writeln!(s, "#define PCP_MAX_STDOUT {MAX_STDOUT}u");
    let _ = writeln!(s, "#define PCP_EXIT_NEEDS_INTERP {EXIT_NEEDS_INTERP}");
    let _ = writeln!(s, "#define PCP_EXIT_TRAP {EXIT_TRAP}");
    s.push_str(MAIN_C);
    Ok(NativeProgram {
        c_source: s,
        functions: lifted.len(),
        lift_failures,
    })
}

/// Dispatcher + syscall HLE. Must stay in sync with `Machine::syscall`.
const MAIN_C: &str = r#"
static uint8_t pcp_ram[PCP_RAM_SIZE];

static pcp_fn pcp_lookup(uint32_t pc) {
    uint32_t lo = 0, hi = PCP_NENTRIES;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2u;
        if (pcp_table[mid].pc == pc) return pcp_table[mid].fn;
        if (pcp_table[mid].pc < pc) lo = mid + 1u; else hi = mid;
    }
    return 0;
}

int main(void) {
    pcp_ctx ctx;
    uint32_t i, j, n_seen = 0, out_total = 0;
    uint32_t seen[256];
#ifdef _WIN32
    _setmode(_fileno(stdout), _O_BINARY);
#endif
    memset(&ctx, 0, sizeof ctx);
    ctx.mem = pcp_ram;
    ctx.mem_mask = PCP_RAM_SIZE - 1u;
    for (i = 0; i < PCP_NSEGS; i++)
        for (j = 0; j < pcp_segs[i].len; j++)
            pcp_ram[(pcp_segs[i].addr + j) & (PCP_RAM_SIZE - 1u)] = pcp_segs[i].data[j];
    ctx.r_pc = PCP_ENTRY;
    ctx.r_npc = PCP_ENTRY + 4u;
    ctx.r_ds = 0;
    ctx.r_r29 = PCP_INITIAL_SP;
    for (;;) {
        pcp_fn fn = ctx.r_ds ? 0 : pcp_lookup(ctx.r_pc);
        uint32_t st;
        if (!fn) {
            fflush(stdout);
            fprintf(stderr, "[pc-port] needs interpreter at pc 0x%08lx\n", (unsigned long)ctx.r_pc);
            return PCP_EXIT_NEEDS_INTERP;
        }
        st = fn(&ctx);
        if (st == PCP_STATUS_EXIT) continue;
        if (st == PCP_STATUS_TRAP && ctx.trap_code == PCP_TRAP_SYSCALL) {
            uint32_t num = (uint32_t)ctx.r_r3;
            if (num == PCP_SYS_EXIT) {
                fflush(stdout);
                return (int)(ctx.r_r4 & 0xffu);
            } else if (num == PCP_SYS_DEBUG_PRINT) {
                uint64_t addr = ctx.r_r4, len = ctx.r_r5, k;
                if (len > PCP_MAX_PRINT_LEN) len = PCP_MAX_PRINT_LEN;
                for (k = 0; k < len && out_total < PCP_MAX_STDOUT; k++, out_total++)
                    putchar(pcp_ram[(addr + k) & (PCP_RAM_SIZE - 1u)]);
                ctx.r_r2 = len;
            } else {
                for (i = 0; i < n_seen && seen[i] != num; i++) {}
                if (i == n_seen && n_seen < 256u) {
                    seen[n_seen++] = num;
                    fprintf(stderr, "[pc-port] unimplemented syscall %lu at pc 0x%08lx\n",
                            (unsigned long)num, (unsigned long)ctx.r_pc);
                }
                ctx.r_r2 = 0;
            }
            ctx.r_pc = ctx.r_npc;
            ctx.r_npc = ctx.r_pc + 4u;
            ctx.r_ds = 0;
            continue;
        }
        fflush(stdout);
        fprintf(stderr, "[pc-port] stopped: trap 0x%lx at pc 0x%08lx\n",
                (unsigned long)(st == PCP_STATUS_TRAP ? ctx.trap_code : 0xffffffffu),
                (unsigned long)ctx.r_pc);
        return PCP_EXIT_TRAP;
    }
}
"#;

/// Emits the program and compiles it with the C compiler (`cc` override, else
/// `$PCPORT_CC`, clang, cc, gcc) into `dir/<stem>[.exe]`.
pub fn build_executable(
    image: &CodeImage,
    dir: &std::path::Path,
    stem: &str,
    cc: Option<&str>,
) -> Result<(std::path::PathBuf, NativeProgram), String> {
    let prog = emit_native_program(image).map_err(|e| e.to_string())?;
    let cc = pc_port_difftest::cc::find_c_compiler(cc)?;
    let exe = pc_port_difftest::cc::compile_executable(&cc, &prog.c_source, dir, stem)?;
    Ok((exe, prog))
}
