// SPDX-License-Identifier: GPL-3.0-or-later
//! Native build (hybrid runtime parts 2+3, DECISIONS D24/D25): every
//! discovered function is lifted to C with a generated dispatcher `main`,
//! linked with the `pcport_rt` static library (`crates/port-rt`), which owns
//! guest RAM and provides the single syscall HLE ([`crate::hle`]) and the
//! interpreter fallback ([`crate::port::PortRt`]). Result: one executable.
//!
//! Entry points: the discovered function entries plus every address the
//! dispatcher must be able to resume at, namely call targets, call return
//! sites (`call + 8`) and the instruction after each `SYSCALL`. Adding them
//! splits functions there; leaving a function's instruction set is an exit,
//! so the semantics are unchanged.
//!
//! A pc without a lifted function (lift error, computed jump into the middle
//! of a function, `ds = 1` at an exit) runs in the interpreter until it
//! reaches a lifted entry again; each such pc is logged once on stderr.
//!
//! Guest data is embedded as C byte arrays (capped at [`MAX_EMBEDDED_BYTES`]).
//! No text from the binary reaches the C source: only numbers.

use crate::{INITIAL_SP, INITIAL_STATUS, RAM_SIZE};
use pc_port_arch_mips::isa::{self, Br1, Op};
use pc_port_arch_mips::{discover, lift, MipsArch, TRAP_SYSCALL};
use pc_port_codegen_c::{emit_module_with, fn_symbol, EmitOptions};
use pc_port_core::{Arch, CodeImage, FunctionInfo};
use pc_port_ir::{Endian, Function, Inst, MemModel};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// Native exit status: a trap other than `SYSCALL` stopped the program.
pub const EXIT_TRAP: i32 = 126;
/// Maximum guest segment bytes embedded into the C source.
pub const MAX_EMBEDDED_BYTES: usize = 16 << 20;
/// Rounds of entry discovery (each round can only add entries).
const MAX_ROUNDS: usize = 16;
/// Shortest run of code pointers accepted as a jump table (D97).
const MIN_TABLE_RUN: usize = 3;
/// Alignment `nop`s allowed between a `jr ra` delay slot and a function start.
const MAX_PAD_NOPS: usize = 4;
/// Lower bound of the cap on data-derived entries (D97).
const MIN_POINTER_CAP: usize = 4096;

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
    /// Entries derived from code pointers in the image's data (D97).
    pub static_code_pointers: usize,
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
            // Loop back edges: after the loop's exit (`clk >= clk_limit`) the
            // dispatcher resumes natively at the loop header (D83).
            match isa::decode(w) {
                Op::Br1 { off, .. }
                | Op::Br2 { off, .. }
                | Op::Bc1 { off, .. }
                | Op::Bc0 { off, .. }
                    if isa::branch_target(pc, off) <= pc =>
                {
                    out.insert(isa::branch_target(pc, off) as u64);
                }
                Op::J { index, .. } if isa::jump_target(pc, index) <= pc => {
                    out.insert(isa::jump_target(pc, index) as u64);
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
                    Op::Br1 { off, .. }
                    | Op::Br2 { off, .. }
                    | Op::Bc1 { off, .. }
                    | Op::Bc0 { off, .. } => {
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

/// Code pointers in the image's data (D97): vtable and function pointer
/// words that look like function starts, and runs of at least
/// [`MIN_TABLE_RUN`] words that point into one discovered function (switch
/// jump tables). Returns at most `cap` addresses that are not in `entries`
/// yet, in ascending order. A false positive only splits a function.
fn code_pointers(
    image: &CodeImage,
    funcs: &[FunctionInfo],
    entries: &BTreeSet<u64>,
    cap: usize,
) -> BTreeSet<u64> {
    let word_at = |a: u64| isa::fetch(image, a);
    let is_nop = |a: u64| word_at(a) == Some(0);
    // A jump that leaves the function: `jr` with any register (returns and
    // tail calls through a register) or `j` (tail calls); D121 extends D97
    // rule (a), which only knew `jr ra`. Always-taken branches (`b`) are
    // left out: compilers use them inside functions.
    let ends_flow = |a: u64| {
        word_at(a)
            .is_some_and(|w| matches!(isa::decode(w), Op::Jr { .. } | Op::J { link: false, .. }))
    };
    // Valid code address that is no delay slot.
    let candidate = |v: u64| -> bool {
        let Some(w) = word_at(v) else {
            return false;
        };
        if matches!(isa::decode(w), Op::Reserved(_)) {
            return false;
        }
        match word_at(v.wrapping_sub(4)) {
            Some(p) => !discover::successors(&isa::decode(p), (v - 4) as u32).0,
            None => true,
        }
    };
    // The words before `v` end a function: `jr` or `j` + its slot, then at
    // most 4 nops.
    let after_return = |v: u64| -> bool {
        let mut p = v.wrapping_sub(4);
        for _ in 0..=MAX_PAD_NOPS {
            if ends_flow(p.wrapping_sub(4)) {
                return true;
            }
            if !is_nop(p) {
                return false;
            }
            p = p.wrapping_sub(4);
        }
        false
    };
    let ranges: Vec<(u64, u64)> = funcs
        .iter()
        .filter_map(|f| Some((*f.insn_addrs.first()?, *f.insn_addrs.last()?)))
        .collect();
    let mut out = BTreeSet::new();
    let mut accept = |out: &mut BTreeSet<u64>, v: u64| {
        if out.len() < cap && !entries.contains(&v) {
            out.insert(v);
        }
    };
    for seg in &image.segments {
        // Targets of the current run of consecutive candidate words.
        let mut run: Vec<u64> = Vec::new();
        let first = (4 - seg.addr % 4) % 4;
        let flush = |run: &mut Vec<u64>,
                     out: &mut BTreeSet<u64>,
                     accept: &mut dyn FnMut(&mut BTreeSet<u64>, u64)| {
            if run.len() >= MIN_TABLE_RUN {
                let lo = *run.iter().min().unwrap();
                let hi = *run.iter().max().unwrap();
                if ranges.iter().any(|&(a, b)| a <= lo && hi <= b) {
                    for &v in run.iter() {
                        accept(out, v);
                    }
                }
            }
            run.clear();
        };
        for chunk in seg
            .bytes
            .get(first as usize..)
            .unwrap_or(&[])
            .as_chunks::<4>()
            .0
        {
            let v = u32::from_le_bytes(*chunk) as u64;
            if v.is_multiple_of(4) && candidate(v) {
                run.push(v);
                if entries.contains(&v) || after_return(v) {
                    accept(&mut out, v);
                }
            } else {
                flush(&mut run, &mut out, &mut accept);
            }
        }
        flush(&mut run, &mut out, &mut accept);
    }
    out
}

/// Discovery with resume points, iterated to a fixpoint (bounded).
/// `known` = extra entries from earlier runs (the port's fallback log).
pub fn discover_native(image: &CodeImage, known: &BTreeSet<u64>) -> Vec<FunctionInfo> {
    discover_native_stats(image, known).0
}

/// [`discover_native`] plus the number of entries that came only from code
/// pointers in the image's data (D97).
pub fn discover_native_stats(
    image: &CodeImage,
    known: &BTreeSet<u64>,
) -> (Vec<FunctionInfo>, usize) {
    let words: usize = image
        .segments
        .iter()
        .filter(|s| s.executable)
        .map(|s| s.bytes.len() / 4)
        .sum();
    let cap = MIN_POINTER_CAP.max(words / 4);
    let mut extra = known.clone();
    let mut pointers: BTreeSet<u64> = BTreeSet::new();
    let mut funcs = discover::discover_with_entries(image, &extra);
    for _ in 0..MAX_ROUNDS {
        let mut more = resume_points(image, &funcs);
        let mut all = discover::entries(image);
        all.extend(&extra);
        all.extend(&more);
        let ptrs = code_pointers(image, &funcs, &all, cap - pointers.len());
        pointers.extend(&ptrs);
        more.extend(ptrs);
        if more.is_subset(&extra) {
            break;
        }
        extra.extend(more);
        funcs = discover::discover_with_entries(image, &extra);
    }
    (funcs, pointers.len())
}

/// True if the lifted code writes PCCR or reads or writes PCR0/PCR1 (MTPS,
/// MFPC, MTPC). The runtime counts once per native chunk (D95), which is only
/// exact while a chunk neither changes PCCR nor looks at the counters.
fn changes_counters(f: &Function) -> bool {
    use pc_port_arch_mips::{PCCR, PCR0, PCR1};
    f.blocks.iter().flat_map(|b| &b.insts).any(|i| match *i {
        Inst::GetReg { reg, .. } => reg == PCR0 || reg == PCR1,
        Inst::SetReg { reg, .. } => [PCCR, PCR0, PCR1].contains(&reg),
        _ => false,
    })
}

type Lifted = (
    Vec<Function>,
    Vec<u64>,
    pc_port_ir::RegFile,
    MemModel,
    usize,
);

/// Discovers and lifts every function (sorted by entry); the second value
/// lists entries that failed to lift.
fn lift_all(image: &CodeImage, known: &BTreeSet<u64>) -> Result<Lifted, BuildError> {
    if image.arch != pc_port_arch_mips::ARCH_NAME {
        return Err(BuildError::WrongArch(image.arch.clone()));
    }
    let rf = MipsArch::new().reg_file().clone();
    let mm = MemModel::new(RAM_SIZE, Endian::Little);
    let mut lifted: Vec<Function> = Vec::new();
    let mut lift_failures = Vec::new();
    let (funcs, static_ptrs) = discover_native_stats(image, known);
    for f in funcs {
        match lift::lift(image, &f) {
            // Left to the interpreter: see `changes_counters`.
            Ok(func) if changes_counters(&func) => {}
            Ok(func) => lifted.push(func),
            Err(_) => lift_failures.push(f.entry),
        }
    }
    lifted.sort_by_key(|f| f.entry_addr);
    Ok((lifted, lift_failures, rf, mm, static_ptrs))
}

/// `pcp_save` / `pcp_load`: register exchange with the Rust side, in
/// register-file order.
fn reg_exchange_c(rf: &pc_port_ir::RegFile) -> String {
    let mut s = String::from("static void pcp_save(const pcp_ctx *c, uint64_t *r) {\n");
    for (i, r) in rf.regs.iter().enumerate() {
        let _ = writeln!(s, "    r[{i}] = (uint64_t)c->r_{};", r.name);
    }
    s.push_str("}\nstatic void pcp_load(pcp_ctx *c, const uint64_t *r) {\n");
    for (i, r) in rf.regs.iter().enumerate() {
        let _ = writeln!(
            s,
            "    c->r_{} = ({})r[{i}];",
            r.name,
            pc_port_codegen_c::c_type(r.ty)
        );
    }
    s.push_str("}\n");
    s
}

/// Lifts everything and emits the complete C program.
pub fn emit_native_program(
    image: &CodeImage,
    known: &BTreeSet<u64>,
) -> Result<NativeProgram, BuildError> {
    let embedded: usize = image.segments.iter().map(|s| s.bytes.len()).sum();
    if embedded > MAX_EMBEDDED_BYTES {
        return Err(BuildError::TooLarge(embedded));
    }
    let (lifted, lift_failures, rf, mm, static_code_pointers) = lift_all(image, known)?;
    let cg = |e: pc_port_codegen_c::CodegenError| BuildError::Codegen(e.to_string());

    let mut s = String::from(
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n\
         #include <stdint.h>\n#ifdef _WIN32\n#include <io.h>\n#include <fcntl.h>\n#endif\n",
    );
    s.push_str(BUS_EXE_PRELUDE_C);
    s.push_str(BUS_MACROS_C);
    s.push_str(&emit_module_with(&lifted, &rf, &mm, &EmitOptions { bus: true }).map_err(cg)?);
    s.push_str(BUS_HELPERS_C);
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
    s.push_str(
        "typedef struct { uint32_t addr; uint32_t len; const uint8_t *data; uint32_t executable; } pcp_seg;\n",
    );
    s.push_str("static const pcp_seg pcp_segs[] = {\n");
    for (i, seg) in image.segments.iter().enumerate() {
        let _ = writeln!(
            s,
            "    {{ {:#x}u, {}u, pcp_seg{i}, {}u }},",
            seg.addr as u32,
            seg.bytes.len(),
            seg.executable as u32
        );
    }
    if image.segments.is_empty() {
        s.push_str("    { 0u, 0u, 0, 0u }\n");
    }
    let _ = writeln!(s, "}};\n#define PCP_NSEGS {}u", image.segments.len());
    let _ = writeln!(s, "#define PCP_RAM_SIZE {RAM_SIZE}u");
    let _ = writeln!(s, "#define PCP_ENTRY {:#x}u", image.entry as u32);
    let _ = writeln!(s, "#define PCP_INITIAL_SP UINT64_C({INITIAL_SP:#x})");
    let _ = writeln!(s, "#define PCP_INITIAL_STATUS {INITIAL_STATUS:#x}u");
    let _ = writeln!(s, "#define PCP_TRAP_SYSCALL {TRAP_SYSCALL}u");
    let _ = writeln!(s, "#define PCP_EXIT_TRAP {EXIT_TRAP}");
    let _ = writeln!(s, "#define PCP_NREGS {}u", rf.len());
    s.push_str(&reg_exchange_c(&rf));
    s.push_str(MAIN_C);
    Ok(NativeProgram {
        c_source: s,
        functions: lifted.len(),
        lift_failures,
        static_code_pointers,
    })
}

/// Runtime declarations and the device-bus macros used by the lifted code
/// (codegen bus mode, D83). Macros expand at their use, so they may name
/// `ctx->r_clk` before `pcp_ctx` exists. The generated code only passes
/// side-effect-free `(uint64_t)vN` as `a`, so evaluating it twice is fine.
/// `PCP_IS_DEV` is a superset of what the Rust `Devices` claim (top nibble
/// 1, 7, 9, 0xB); Rust decides, unclaimed accesses use RAM. Main RAM (top
/// nibble 0) is ruled out by one compare first (D121).
const BUS_EXE_PRELUDE_C: &str = r#"
typedef struct pcp_rt pcp_rt;
static pcp_rt *pcp_g_rt;
extern uint32_t pcp_rt_bus_read(pcp_rt *rt, uint32_t addr, uint32_t n, uint64_t clk,
                                uint64_t *out, uint64_t *limit);
extern uint32_t pcp_rt_bus_write(pcp_rt *rt, uint32_t addr, uint32_t n, uint64_t v,
                                 uint64_t clk, uint64_t *limit);
"#;

/// The device-bus helper declarations and macros shared by the executable
/// and the library variant (see [`BUS_EXE_PRELUDE_C`]).
const BUS_MACROS_C: &str = r#"
static uint64_t pcp_dev_load(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                             uint64_t a, unsigned n);
static void pcp_dev_store(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                          uint64_t a, uint64_t v, unsigned n);
#define PCP_IS_DEV(a) \
    ((uint32_t)(a) >= 0x10000000u && ((0xA82u >> ((uint32_t)(a) >> 28)) & 1u))
#define PCP_BUS_LOAD(ctx, mem, mask, clk, a, n) \
    (PCP_IS_DEV(a) ? pcp_dev_load((mem), (mask), (clk), &(ctx)->r_clk_limit, (a), (n)) \
                   : pcp_load_le((mem), (mask), (a), (n)))
#define PCP_BUS_STORE(ctx, mem, mask, clk, a, v, n) \
    do { \
        if (PCP_IS_DEV(a)) \
            pcp_dev_store((mem), (mask), (clk), &(ctx)->r_clk_limit, (a), (v), (n)); \
        else \
            pcp_store_le((mem), (mask), (a), (v), (n)); \
    } while (0)
"#;

/// Bus helpers (need the runtime header's `pcp_load_le`, so they follow it).
const BUS_HELPERS_C: &str = r#"
static uint64_t pcp_dev_load(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                             uint64_t a, unsigned n) {
    uint64_t v = 0;
    if (pcp_rt_bus_read(pcp_g_rt, (uint32_t)a, n, clk, &v, limit)) return v;
    return pcp_load_le(mem, mask, a, n);
}
static void pcp_dev_store(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                          uint64_t a, uint64_t v, unsigned n) {
    if (!pcp_rt_bus_write(pcp_g_rt, (uint32_t)a, n, v, clk, limit))
        pcp_store_le(mem, mask, a, v, n);
}
"#;

/// Dispatcher with interpreter fallback; RAM, HLE and the interpreter live in
/// the `pcport_rt` library (`crates/port-rt`).
const MAIN_C: &str = r#"
extern pcp_rt *pcp_rt_new(const pcp_seg *segs, uint32_t nsegs, uint32_t entry);
extern uint8_t *pcp_rt_ram(pcp_rt *rt);
extern uint32_t pcp_rt_syscall(pcp_rt *rt, uint64_t *regs, uint32_t nregs, uint32_t *a, uint32_t *b);
extern uint32_t pcp_rt_interp(pcp_rt *rt, uint64_t *regs, uint32_t nregs,
                              uint32_t (*is_entry)(uint32_t), uint32_t *a, uint32_t *b);
extern uint32_t pcp_rt_service(pcp_rt *rt, uint64_t *regs, uint32_t nregs, uint32_t *a, uint32_t *b);
extern void pcp_rt_flush(void);
#define PCP_RT_NATIVE 0u
#define PCP_RT_EXIT 1u

static pcp_fn pcp_search(uint32_t pc) {
    uint32_t lo = 0, hi = PCP_NENTRIES;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2u;
        if (pcp_table[mid].pc == pc) return pcp_table[mid].fn;
        if (pcp_table[mid].pc < pc) lo = mid + 1u; else hi = mid;
    }
    return 0;
}
/* Direct-mapped cache of found entries in front of the binary search (D111):
 * every call and return passes through the dispatcher. A slot holds pc + 1
 * (0 = empty) and is only filled with a found function, so a hit returns
 * exactly what the search would. */
#define PCP_LOOKUP_SLOTS 4096u
static struct { uint32_t key; pcp_fn fn; } pcp_lookup_cache[PCP_LOOKUP_SLOTS];
static pcp_fn pcp_lookup(uint32_t pc) {
    uint32_t i = (pc >> 2) & (PCP_LOOKUP_SLOTS - 1u);
    pcp_fn fn;
    if (pcp_lookup_cache[i].key == pc + 1u) return pcp_lookup_cache[i].fn;
    fn = pcp_search(pc);
    if (fn) {
        pcp_lookup_cache[i].key = pc + 1u;
        pcp_lookup_cache[i].fn = fn;
    }
    return fn;
}
static uint32_t pcp_is_entry(uint32_t pc) { return pcp_lookup(pc) != 0; }

int main(void) {
    pcp_ctx ctx;
    uint64_t regs[PCP_NREGS];
    uint32_t a = 0, b = 0, r;
    pcp_rt *rt = pcp_rt_new(pcp_segs, PCP_NSEGS, PCP_ENTRY);
    pcp_g_rt = rt;
    memset(&ctx, 0, sizeof ctx);
    ctx.mem = pcp_rt_ram(rt);
    ctx.mem_mask = PCP_RAM_SIZE - 1u;
    ctx.r_pc = PCP_ENTRY;
    ctx.r_npc = PCP_ENTRY + 4u;
    ctx.r_ds = 0;
    ctx.r_clk = 0;
    ctx.r_clk_limit = 0; /* the first service call sets the real limit */
    ctx.r_r29 = PCP_INITIAL_SP;
    ctx.r_c0r12 = PCP_INITIAL_STATUS;
    for (;;) {
        pcp_fn fn = ctx.r_ds ? 0 : pcp_lookup(ctx.r_pc);
        uint32_t st;
        if (!fn) {
            pcp_save(&ctx, regs);
            r = pcp_rt_interp(rt, regs, PCP_NREGS, pcp_is_entry, &a, &b);
            pcp_load(&ctx, regs);
        } else {
            st = fn(&ctx);
            if (st == PCP_STATUS_EXIT) {
                if (ctx.r_clk < ctx.r_clk_limit) continue;
                pcp_save(&ctx, regs);
                r = pcp_rt_service(rt, regs, PCP_NREGS, &a, &b);
                pcp_load(&ctx, regs);
            } else if (st == PCP_STATUS_TRAP && ctx.trap_code == PCP_TRAP_SYSCALL) {
                pcp_save(&ctx, regs);
                r = pcp_rt_syscall(rt, regs, PCP_NREGS, &a, &b);
                pcp_load(&ctx, regs);
            } else {
                r = 2u;
                a = st == PCP_STATUS_TRAP ? ctx.trap_code : 0xffffffffu;
                b = (uint32_t)ctx.r_pc;
            }
        }
        if (r == PCP_RT_NATIVE) continue;
        pcp_rt_flush();
        if (r == PCP_RT_EXIT) return (int)(a & 0xffu);
        fprintf(stderr, "[pc-port] stopped: trap 0x%lx at pc 0x%08lx\n",
                (unsigned long)a, (unsigned long)b);
        return PCP_EXIT_TRAP;
    }
}
"#;

/// Header of every C file of the library variant: includes, the host
/// callback table, the shared device-bus macros and helpers. `pcp_g_host` is
/// defined once, in the table file.
const LIB_PRELUDE_C: &str = r#"
#include <stdint.h>
#include <string.h>
#ifdef _WIN32
#define PCP_EXPORT __declspec(dllexport)
#else
#define PCP_EXPORT __attribute__((visibility("default")))
#endif
typedef struct pcp_host {
    void *ctx;
    uint32_t (*bus_read)(void *ctx, uint32_t a, uint32_t n, uint64_t clk, uint64_t *out,
                         uint64_t *limit);
    uint32_t (*bus_write)(void *ctx, uint32_t a, uint32_t n, uint64_t v, uint64_t clk,
                          uint64_t *limit);
} pcp_host;
extern const pcp_host *pcp_g_host;
/* Direct exits between lifted functions (D121): an exit to a lifted entry
 * calls it when the dispatcher would (clock below the limit; `ds` = 0 is
 * checked at code generation), at most PCP_CHAIN_MAX times per dispatch. */
#define PCP_CHAIN_MAX 64u
#define PCP_CHAIN_OK(ctx) \
    ((ctx)->r_clk < (ctx)->r_clk_limit && (ctx)->chain != 0u && ((ctx)->chain--, 1))
"#;

/// Library variant of the bus helpers: the host callbacks decide.
const LIB_HELPERS_C: &str = r#"
static uint64_t pcp_dev_load(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                             uint64_t a, unsigned n) {
    uint64_t v = 0;
    if (pcp_g_host->bus_read(pcp_g_host->ctx, (uint32_t)a, n, clk, &v, limit)) return v;
    return pcp_load_le(mem, mask, a, n);
}
static void pcp_dev_store(uint8_t *mem, uint64_t mask, uint64_t clk, uint64_t *limit,
                          uint64_t a, uint64_t v, unsigned n) {
    if (!pcp_g_host->bus_write(pcp_g_host->ctx, (uint32_t)a, n, v, clk, limit))
        pcp_store_le(mem, mask, a, v, n);
}
"#;

/// Exported entry points of the library (D84). Stop codes match
/// `NativeStop`: 0 service, 1 syscall, 2 need interpreter, 3 trap.
const LIB_EXPORTS_C: &str = r#"
const pcp_host *pcp_g_host;
PCP_EXPORT uint32_t pcp_native_abi(void) { return PCP_NATIVE_ABI; }
PCP_EXPORT const uint32_t *pcp_native_entries(uint32_t *n) {
    *n = PCP_NENTRIES;
    return pcp_entry_pcs;
}
static pcp_fn pcp_search(uint32_t pc) {
    uint32_t lo = 0, hi = PCP_NENTRIES;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2u;
        if (pcp_table[mid].pc == pc) return pcp_table[mid].fn;
        if (pcp_table[mid].pc < pc) lo = mid + 1u; else hi = mid;
    }
    return 0;
}
/* Direct-mapped cache of found entries in front of the binary search (D111):
 * every call and return passes through the dispatcher. A slot holds pc + 1
 * (0 = empty) and is only filled with a found function, so a hit returns
 * exactly what the search would. */
#define PCP_LOOKUP_SLOTS 4096u
static struct { uint32_t key; pcp_fn fn; } pcp_lookup_cache[PCP_LOOKUP_SLOTS];
static pcp_fn pcp_lookup(uint32_t pc) {
    uint32_t i = (pc >> 2) & (PCP_LOOKUP_SLOTS - 1u);
    pcp_fn fn;
    if (pcp_lookup_cache[i].key == pc + 1u) return pcp_lookup_cache[i].fn;
    fn = pcp_search(pc);
    if (fn) {
        pcp_lookup_cache[i].key = pc + 1u;
        pcp_lookup_cache[i].fn = fn;
    }
    return fn;
}
PCP_EXPORT uint32_t pcp_native_run(const pcp_host *h, uint8_t *mem, uint64_t mem_mask,
                                   uint64_t *regs, uint32_t nregs, uint32_t *trap_code) {
    pcp_ctx ctx;
    *trap_code = 0;
    if (nregs != PCP_NREGS) {
        *trap_code = 0xfffffffeu;
        return 3u;
    }
    pcp_g_host = h;
    memset(&ctx, 0, sizeof ctx);
    ctx.mem = mem;
    ctx.mem_mask = mem_mask;
    pcp_load(&ctx, regs);
    for (;;) {
        pcp_fn fn = ctx.r_ds ? 0 : pcp_lookup((uint32_t)ctx.r_pc);
        uint32_t st;
        if (!fn) {
            pcp_save(&ctx, regs);
            return 2u;
        }
        ctx.chain = PCP_CHAIN_MAX;
        st = fn(&ctx);
        if (st == PCP_STATUS_EXIT) {
            if (ctx.r_clk < ctx.r_clk_limit) continue;
            pcp_save(&ctx, regs);
            return 0u;
        }
        pcp_save(&ctx, regs);
        if (st == PCP_STATUS_TRAP && ctx.trap_code == PCP_TRAP_SYSCALL) return 1u;
        *trap_code = st == PCP_STATUS_TRAP ? ctx.trap_code : 0xffffffffu;
        return 3u;
    }
}
"#;

/// The C sources of a native library, before they are split into files.
#[derive(Debug, Clone)]
pub struct LibraryParts {
    /// Shared by every file: includes, runtime header, ctx struct, helpers.
    pub(crate) header: String,
    /// One definition per lifted function: (symbol, C text).
    pub(crate) funcs: Vec<(String, String)>,
    /// Guest entry address of each function in `funcs`, ascending.
    pub(crate) entries: Vec<u64>,
    /// Entry table and exported functions.
    pub(crate) tail: String,
    pub functions: usize,
    pub lift_failures: Vec<u64>,
    pub static_code_pointers: usize,
}

/// More functions than this are split over several C files compiled in
/// parallel (see [`LibraryParts::sources`]).
pub const SPLIT_THRESHOLD: usize = 2000;

/// Guest address window of a part: `entry >> WINDOW_SHIFT` (16 KiB).
pub const WINDOW_SHIFT: u32 = 14;
/// A window with more functions than this is split into consecutive chunks
/// of this many functions (by ascending entry).
pub const MAX_FUNCS_PER_PART: usize = 400;
/// A chunk also ends before the function that would take its C text over
/// this many bytes (D111), so one huge function (which compiles at `-O0`,
/// see [`crate::nativelib::BIG_PART_BYTES`]) gets a part of its own instead
/// of taking a whole window of ordinary functions down to `-O0` with it.
pub const MAX_PART_FUNC_BYTES: usize = 4 << 20;

/// Functions with more C than this never chain (D121): they may compile at
/// `-O0` (see [`MAX_PART_FUNC_BYTES`]) with a big stack frame, which would
/// stay alive under the chained calls when the call is not turned into a jump.
pub const MAX_CHAIN_FUNC_BYTES: usize = 1 << 20;

/// One compilation unit of the library: the prelude plus the functions of
/// one guest address window (chunk). Text depends only on those functions,
/// so adding an entry elsewhere leaves it byte-identical (incremental builds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub window: u32,
    pub chunk: u32,
    pub text: String,
}

impl LibraryParts {
    /// One C file with everything (the single-file form of the library).
    pub fn single_source(&self) -> String {
        let mut s = self.header.clone();
        for (_, f) in &self.funcs {
            s.push_str(f);
            s.push('\n');
        }
        s.push_str(&self.tail);
        s
    }

    /// Function parts grouped by guest window (see [`WINDOW_SHIFT`],
    /// [`MAX_FUNCS_PER_PART`], [`MAX_PART_FUNC_BYTES`]), ordered by (window,
    /// chunk). Deterministic.
    pub fn window_parts(&self) -> Vec<Part> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.funcs.len() {
            let window = (self.entries[i] >> WINDOW_SHIFT) as u32;
            let mut j = i;
            while j < self.funcs.len() && (self.entries[j] >> WINDOW_SHIFT) as u32 == window {
                j += 1;
            }
            let mut chunk = 0u32;
            let mut k = i;
            while k < j {
                let (mut e, mut bytes) = (k, 0usize);
                while e < j
                    && e - k < MAX_FUNCS_PER_PART
                    && (e == k || bytes + self.funcs[e].1.len() <= MAX_PART_FUNC_BYTES)
                {
                    bytes += self.funcs[e].1.len();
                    e += 1;
                }
                let mut text = self.header.clone();
                for (_, f) in &self.funcs[k..e] {
                    text.push_str(f);
                    text.push('\n');
                }
                out.push(Part {
                    window,
                    chunk,
                    text,
                });
                chunk += 1;
                k = e;
            }
            i = j;
        }
        out
    }

    /// The file with the declarations, the dispatch table and the exports.
    pub fn table_source(&self) -> String {
        let mut t = self.header.clone();
        for (sym, _) in &self.funcs {
            let _ = writeln!(t, "uint32_t {sym}(pcp_ctx *ctx);");
        }
        t.push_str(&self.tail);
        t
    }

    /// All C files of the incremental build: the window parts, then the table.
    pub fn incremental_sources(&self) -> Vec<String> {
        let mut v: Vec<String> = self.window_parts().into_iter().map(|p| p.text).collect();
        v.push(self.table_source());
        v
    }

    /// C files for the one-shot build: one file up to `threshold` functions,
    /// else the window parts plus the table file.
    pub fn sources(&self, threshold: usize) -> Vec<String> {
        if self.funcs.len() <= threshold.max(1) {
            return vec![self.single_source()];
        }
        self.incremental_sources()
    }
}

/// Lifts everything like [`emit_native_program`] and emits the library
/// variant (D84) in pieces: no embedded segments, no `main`, no `pcp_rt_*`.
/// Exports `pcp_native_abi`, `pcp_native_entries` and `pcp_native_run`.
pub fn emit_native_library_parts(
    image: &CodeImage,
    known: &BTreeSet<u64>,
) -> Result<LibraryParts, BuildError> {
    let (lifted, lift_failures, rf, mm, static_code_pointers) = lift_all(image, known)?;
    let cg = |e: pc_port_codegen_c::CodegenError| BuildError::Codegen(e.to_string());
    let mut header = String::from(LIB_PRELUDE_C);
    header.push_str(BUS_MACROS_C);
    header.push_str(&emit_module_with(&[], &rf, &mm, &EmitOptions { bus: true }).map_err(cg)?);
    header.push_str(LIB_HELPERS_C);
    let opts = EmitOptions { bus: true };
    let symbols: std::collections::BTreeMap<u64, String> = lifted
        .iter()
        .map(|f| Ok((f.entry_addr, fn_symbol(f)?)))
        .collect::<Result<_, pc_port_codegen_c::CodegenError>>()
        .map_err(cg)?;
    let target = |pc: u64| symbols.get(&pc).cloned();
    let chain = pc_port_codegen_c::Chain {
        target: &target,
        zero_reg: pc_port_arch_mips::DS,
    };
    let mut funcs = Vec::new();
    for f in &lifted {
        let mut text = pc_port_codegen_c::emit_function_chained(f, &rf, &mm, &opts, Some(&chain))
            .map_err(cg)?;
        if text.len() > MAX_CHAIN_FUNC_BYTES {
            // Huge functions may compile at -O0 with a big stack frame: no
            // nested calls out of them (D121).
            text = pc_port_codegen_c::emit_function_with(f, &rf, &mm, &opts).map_err(cg)?;
        }
        funcs.push((fn_symbol(f).map_err(cg)?, text));
    }
    let mut tail = String::from(
        "typedef uint32_t (*pcp_fn)(pcp_ctx *);\n\
         typedef struct { uint32_t pc; pcp_fn fn; } pcp_entry;\n\
         static const pcp_entry pcp_table[] = {\n",
    );
    for ((sym, _), f) in funcs.iter().zip(&lifted) {
        let _ = writeln!(tail, "    {{ {:#x}u, {sym} }},", f.entry_addr);
    }
    if lifted.is_empty() {
        tail.push_str("    { 0u, 0 }\n");
    }
    tail.push_str("};\nstatic const uint32_t pcp_entry_pcs[] = {\n");
    for f in &lifted {
        let _ = writeln!(tail, "    {:#x}u,", f.entry_addr);
    }
    if lifted.is_empty() {
        tail.push_str("    0u\n");
    }
    let _ = writeln!(tail, "}};\n#define PCP_NENTRIES {}u", lifted.len());
    let _ = writeln!(tail, "#define PCP_TRAP_SYSCALL {TRAP_SYSCALL}u");
    let _ = writeln!(tail, "#define PCP_NREGS {}u", rf.len());
    let _ = writeln!(
        tail,
        "#define PCP_NATIVE_ABI {}u",
        crate::nativelib::NATIVE_ABI
    );
    tail.push_str(&reg_exchange_c(&rf));
    tail.push_str(LIB_EXPORTS_C);
    Ok(LibraryParts {
        header,
        funcs,
        entries: lifted.iter().map(|f| f.entry_addr).collect(),
        tail,
        functions: lifted.len(),
        lift_failures,
        static_code_pointers,
    })
}

/// [`emit_native_library_parts`] as one C file.
pub fn emit_native_library(
    image: &CodeImage,
    known: &BTreeSet<u64>,
) -> Result<NativeProgram, BuildError> {
    let parts = emit_native_library_parts(image, known)?;
    Ok(NativeProgram {
        c_source: parts.single_source(),
        functions: parts.functions,
        lift_failures: parts.lift_failures,
        static_code_pointers: parts.static_code_pointers,
    })
}

/// Compiles already emitted parts into `dir/<library file for stem>`.
pub fn compile_library_parts(
    parts: &LibraryParts,
    dir: &std::path::Path,
    stem: &str,
    cc: Option<&str>,
    split_threshold: usize,
) -> Result<std::path::PathBuf, String> {
    let cc = pc_port_difftest::cc::find_c_compiler(cc)?;
    pc_port_difftest::cc::compile_shared_library(&cc, &parts.sources(split_threshold), dir, stem)
}

/// Emits and compiles the shared library of `image` (D84); big programs are
/// split over several C files ([`SPLIT_THRESHOLD`]).
pub fn build_native_library(
    image: &CodeImage,
    dir: &std::path::Path,
    stem: &str,
    cc: Option<&str>,
    known: &BTreeSet<u64>,
) -> Result<std::path::PathBuf, String> {
    let parts = emit_native_library_parts(image, known).map_err(|e| e.to_string())?;
    compile_library_parts(&parts, dir, stem, cc, SPLIT_THRESHOLD)
}

/// Native libraries the Rust staticlib needs, per target OS (from
/// `rustc --print native-static-libs`; verified in CI on every OS).
pub fn rt_link_args() -> Vec<String> {
    let libs: &[&str] = if cfg!(windows) {
        &[
            "-lkernel32",
            "-ladvapi32",
            "-lntdll",
            "-luserenv",
            "-lws2_32",
            "-ldbghelp",
            "-lbcrypt",
            "-lsynchronization",
        ]
    } else if cfg!(target_os = "macos") {
        &["-lSystem", "-lc", "-lm"]
    } else {
        &[
            "-lgcc_s",
            "-lutil",
            "-lrt",
            "-lpthread",
            "-lm",
            "-ldl",
            "-lc",
        ]
    };
    let mut v: Vec<String> = libs.iter().map(|s| s.to_string()).collect();
    if cfg!(windows) {
        // Rust's std links the dynamic CRT; make clang use the same one.
        v.push("-fms-runtime-lib=dll".into());
    }
    v
}

/// File name of the runtime library for this OS.
pub fn rt_lib_name() -> &'static str {
    if cfg!(windows) {
        "pcport_rt.lib"
    } else {
        "libpcport_rt.a"
    }
}

/// Emits the program and compiles it with the C compiler (`cc` override, else
/// `$PCPORT_CC`, clang, cc, gcc) into `dir/<stem>[.exe]`, linked with the
/// runtime library `rt_lib` (see [`rt_lib_name`]).
pub fn build_executable(
    image: &CodeImage,
    dir: &std::path::Path,
    stem: &str,
    cc: Option<&str>,
    rt_lib: &std::path::Path,
    known: &BTreeSet<u64>,
) -> Result<(std::path::PathBuf, NativeProgram), String> {
    let prog = emit_native_program(image, known).map_err(|e| e.to_string())?;
    let cc = pc_port_difftest::cc::find_c_compiler(cc)?;
    let mut extra: Vec<std::ffi::OsString> = vec![rt_lib.as_os_str().to_owned()];
    extra.extend(rt_link_args().into_iter().map(Into::into));
    let exe =
        pc_port_difftest::cc::compile_executable_with(&cc, &prog.c_source, dir, stem, &extra)?;
    Ok((exe, prog))
}

/// Output of the [`self_test_image`] program.
pub const SELF_TEST_OUTPUT: &[u8] = b"pc-port self-test ok\n";
/// Exit status of the [`self_test_image`] program (sum 1..=10 + 2 * 3).
pub const SELF_TEST_STATUS: i32 = 61;

/// A tiny built-in program for `pc-port self-test`: a loop, a call/return,
/// a computed jump (interpreter fallback), a debug print and `Exit`.
/// Checks that the C compiler and the runtime library work together.
pub fn self_test_image() -> CodeImage {
    use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Shift};
    const CODE: u32 = 0x0010_0000;
    const DATA: u32 = 0x0020_0000;
    let li = |rt: u8, v: u16| Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: 0,
        imm: v,
    };
    let addu = |rd: u8, rs: u8, rt: u8| Op::Alu3 {
        op: Alu3::Addu,
        rd,
        rs,
        rt,
    };
    let nop = Op::Shift {
        op: Shift::Sll,
        rd: 0,
        rt: 0,
        sa: 0,
    };
    let f = CODE + 4 * 24;
    let jal_f = Op::J {
        link: true,
        index: (f >> 2) & 0x03ff_ffff,
    };
    let interp_target = CODE + 4 * 16;
    let ops = [
        li(8, 0),      // 0: t0 = 0
        li(9, 10),     // 1: t1 = 10
        addu(8, 8, 9), // 2: loop
        Op::AluImm {
            op: AluImm::Addiu,
            rt: 9,
            rs: 9,
            imm: 0xffff,
        },
        Op::Br2 {
            op: Br2::Bne,
            rs: 9,
            rt: 0,
            off: -3,
        },
        nop,
        jal_f, // 6
        nop,
        addu(8, 8, 2), // 8: t0 += f()
        Op::Lui {
            rt: 25,
            imm: (interp_target >> 16) as u16,
        },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 25,
            rs: 25,
            imm: (interp_target & 0xffff) as u16,
        },
        Op::Jr { rs: 25 }, // 11: computed jump → interpreter
        nop,
        Op::Break { code: 0 },
        nop,
        nop,
        addu(8, 8, 2), // 16: (interpreted) t0 += 3
        Op::Lui { rt: 4, imm: 0x0020 },
        li(5, SELF_TEST_OUTPUT.len() as u16),
        Op::Lui {
            rt: 3,
            imm: (crate::hle::SYS_PCPORT_DEBUG_PRINT as u32 >> 16) as u16,
        },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 3,
            rs: 3,
            imm: (crate::hle::SYS_PCPORT_DEBUG_PRINT as u32 & 0xffff) as u16,
        },
        Op::Syscall { code: 0 }, // 21
        addu(4, 8, 0),
        Op::J {
            link: false,
            index: ((CODE + 4 * 27) >> 2) & 0x03ff_ffff,
        }, // 23 → exit
        li(2, 3), // 24: f — v0 = 3 (delay-slot-free body)
        Op::Jr { rs: 31 },
        nop,
        li(3, crate::hle::SYS_EXIT as u16), // 27
        Op::Syscall { code: 0 },
    ];
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let seg = |addr: u32, bytes: Vec<u8>, executable: bool| pc_port_core::Segment {
        name: String::new(),
        addr: addr as u64,
        bytes,
        executable,
    };
    CodeImage {
        arch: pc_port_arch_mips::ARCH_NAME.into(),
        format: "self-test".into(),
        entry: CODE as u64,
        segments: vec![
            seg(CODE, code, true),
            seg(DATA, SELF_TEST_OUTPUT.to_vec(), false),
        ],
        symbols: Vec::new(),
        strings: Vec::new(),
    }
}

/// File name of a port's fallback log, next to the executable:
/// `<exe stem>.fallback.txt`, one `0x%08x` pc per line.
pub fn fallback_log_name(exe_stem: &str) -> String {
    format!("{exe_stem}.fallback.txt")
}

/// Maximum entries read from a fallback log.
pub const MAX_KNOWN_ENTRIES: usize = 65_536;

/// Parses a fallback log / entry list: one hex (`0x…`) or decimal address per
/// line; blank lines and `#` comments are ignored. The file is untrusted
/// input: malformed lines are errors, the count is capped.
pub fn parse_entry_list(text: &str) -> Result<BTreeSet<u64>, String> {
    let mut out = BTreeSet::new();
    for (i, line) in text.lines().enumerate() {
        let t = line.split('#').next().unwrap_or("").trim();
        if t.is_empty() {
            continue;
        }
        let v = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            Some(h) => u32::from_str_radix(h, 16),
            None => t.parse::<u32>(),
        }
        .map_err(|_| format!("line {}: not a 32-bit address", i + 1))?;
        if out.len() >= MAX_KNOWN_ENTRIES {
            return Err(format!("more than {MAX_KNOWN_ENTRIES} entries"));
        }
        out.insert(v as u64);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_core::Segment;

    /// Parts with functions of the given C sizes, all in one window.
    fn parts_of(sizes: &[usize]) -> Vec<Vec<usize>> {
        let lp = LibraryParts {
            header: String::new(),
            funcs: sizes
                .iter()
                .enumerate()
                .map(|(i, &n)| (format!("f{i}"), "x".repeat(n - 1)))
                .collect(),
            entries: (0..sizes.len() as u64).map(|i| 0x10_0000 + 4 * i).collect(),
            tail: String::new(),
            functions: sizes.len(),
            lift_failures: vec![],
            static_code_pointers: 0,
        };
        // Each function's text is `n - 1` bytes plus a newline.
        lp.window_parts()
            .iter()
            .map(|p| {
                assert_eq!(p.window, 0x40);
                p.text.split_inclusive('\n').map(str::len).collect()
            })
            .collect()
    }

    /// D111: a huge function gets a part of its own; ordinary functions stay
    /// together up to `MAX_PART_FUNC_BYTES` (so they compile at -O1).
    #[test]
    fn huge_function_gets_its_own_part() {
        const M: usize = 1 << 20;
        let p = parts_of(&[M, M, 18 * M, 2 * M, 2 * M, M]);
        assert_eq!(
            p,
            vec![vec![M, M], vec![18 * M], vec![2 * M, 2 * M], vec![M]]
        );
        // The function-count limit still applies.
        let small = parts_of(&vec![10; MAX_FUNCS_PER_PART + 1]);
        assert_eq!(
            small.iter().map(Vec::len).collect::<Vec<_>>(),
            [MAX_FUNCS_PER_PART, 1]
        );
    }

    const BASE: u64 = 0x0010_0000;
    const DATA: u64 = 0x0020_0000;
    const JR_RA: u32 = 0x03E0_0008;
    const JALR_T0: u32 = 0x0100_F809; // jalr ra, t0
    const ADDIU_V0_1: u32 = 0x2402_0001;
    const ADDIU_V0_2: u32 = 0x2402_0002;
    const ADDIU_V0_3: u32 = 0x2402_0003;

    fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn image(code: &[u32], data: &[u32]) -> CodeImage {
        let seg = |name: &str, addr, w: &[u32], executable| Segment {
            name: name.into(),
            addr,
            bytes: words(w),
            executable,
        };
        CodeImage {
            arch: pc_port_arch_mips::ARCH_NAME.into(),
            format: "test".into(),
            entry: BASE,
            segments: vec![
                seg(".text", BASE, code, true),
                seg(".data", DATA, data, false),
            ],
            symbols: vec![],
            strings: vec![],
        }
    }

    fn scan(img: &CodeImage, cap: usize) -> BTreeSet<u64> {
        let funcs = discover::discover(img);
        let entries = discover::entries(img);
        code_pointers(img, &funcs, &entries, cap)
    }

    /// Entry function at +0 (`jr ra` at +4, slot +8, nop +12), second function at +0x10.
    fn two_functions() -> Vec<u32> {
        vec![
            ADDIU_V0_1, JR_RA, 0, 0, //
            ADDIU_V0_2, ADDIU_V0_3, JR_RA, 0,
        ]
    }

    #[test]
    fn vtable_word_at_function_start_accepted() {
        let img = image(&two_functions(), &[(BASE + 0x10) as u32]);
        assert_eq!(scan(&img, 100), BTreeSet::from([BASE + 0x10]));
    }

    /// D121: a function start after a tail jump (`j` or `jr` with any
    /// register) + slot is accepted; after an always-taken branch it is not.
    #[test]
    fn vtable_word_after_tail_jump_accepted() {
        let j_base = 0x0800_0000 | ((BASE as u32 >> 2) & 0x03FF_FFFF);
        let jr_t9 = 0x0320_0008;
        let b_back = 0x1000_FFFF; // beq zero, zero, -1
        for (jump, ok) in [(j_base, true), (jr_t9, true), (b_back, false)] {
            let code = [ADDIU_V0_1, jump, 0, ADDIU_V0_2, JR_RA, 0];
            let img = image(&code, &[(BASE + 12) as u32]);
            let want = if ok {
                BTreeSet::from([BASE + 12])
            } else {
                BTreeSet::new()
            };
            assert_eq!(scan(&img, 100), want, "{jump:#x}");
        }
    }

    #[test]
    fn pointer_into_function_middle_rejected() {
        let img = image(&two_functions(), &[(BASE + 0x14) as u32]);
        assert!(scan(&img, 100).is_empty());
    }

    #[test]
    fn pointer_at_delay_slot_rejected() {
        let img = image(&two_functions(), &[(BASE + 8) as u32]);
        assert!(scan(&img, 100).is_empty());
        // A delay slot breaks a jump-table run (it would lie inside the function).
        let code = [
            ADDIU_V0_1, ADDIU_V0_2, ADDIU_V0_3, ADDIU_V0_1, ADDIU_V0_2, JR_RA, 0,
        ];
        let t = |i: u64| (BASE + 4 * i) as u32;
        assert!(scan(&image(&code, &[t(3), t(4), t(6)]), 100).is_empty());
    }

    #[test]
    fn jump_table_of_three_accepted_two_rejected() {
        let code = [
            ADDIU_V0_1, ADDIU_V0_2, ADDIU_V0_3, ADDIU_V0_1, ADDIU_V0_2, JR_RA, 0,
        ];
        let t = |i: u64| (BASE + 4 * i) as u32;
        let three = image(&code, &[t(1), t(2), t(3)]);
        assert_eq!(
            scan(&three, 100),
            BTreeSet::from([t(1) as u64, t(2) as u64, t(3) as u64])
        );
        let two = image(&code, &[t(1), t(2)]);
        assert!(scan(&two, 100).is_empty());
        // Separated by a non-pointer word: runs of two and two.
        let split = image(&code, &[t(1), t(2), 0xFFFF_FFFF, t(3), t(1)]);
        assert!(scan(&split, 100).is_empty());
    }

    #[test]
    fn outside_code_and_unaligned_rejected() {
        let data = [
            (BASE + 0x11) as u32, // unaligned
            0x0030_0000,          // outside code
            DATA as u32,          // data segment is not executable
            (BASE + 0x40) as u32, // past the end of code
        ];
        let img = image(&two_functions(), &data);
        assert!(scan(&img, 100).is_empty());
    }

    #[test]
    fn cap_limits_accepted_entries() {
        let mut code = vec![];
        for _ in 0..8 {
            code.extend([ADDIU_V0_1, JR_RA, 0, 0]);
        }
        let data: Vec<u32> = (1..8).map(|i| (BASE + 0x10 * i) as u32).collect();
        let img = image(&code, &data);
        assert_eq!(scan(&img, 100).len(), 7);
        assert_eq!(
            scan(&img, 3),
            BTreeSet::from([BASE + 0x10, BASE + 0x20, BASE + 0x30])
        );
    }

    #[test]
    fn function_reachable_only_through_data_pointer_is_discovered() {
        let code = [
            0x3C08_0020, // lui t0, 0x0020
            0x8D08_0000, // lw t0, 0(t0)
            JALR_T0,
            0,
            JR_RA,
            0,
            0, // padding
            ADDIU_V0_1,
            JR_RA,
            0,
        ];
        let callee = BASE + 4 * 7;
        let img = image(&code, &[callee as u32]);
        let plain = discover::discover_with_entries(&img, &BTreeSet::new());
        assert!(!plain.iter().any(|f| f.entry == callee));
        let (funcs, n) = discover_native_stats(&img, &BTreeSet::new());
        assert_eq!(n, 1);
        assert!(funcs.iter().any(|f| f.entry == callee));
        assert!(discover_native(&img, &BTreeSet::new())
            .iter()
            .any(|f| f.entry == callee));
    }
}
