// SPDX-License-Identifier: GPL-3.0-or-later
//! IR → portable C11 code generator.
//!
//! Output shape for an architecture with register file `rf`:
//! ```c
//! typedef struct pcp_ctx { uint8_t *mem; uint64_t mem_mask; uint32_t trap_code; uint32_t r_r0; ... } pcp_ctx;
//! uint32_t pcp_fn_<name>(pcp_ctx *ctx);   // returns PCP_STATUS_*
//! ```
//! Blocks become labels + `goto`; IR values become `const` locals. Guest
//! registers a function uses live in C locals between its entry and its one
//! common exit (D111). All arithmetic is done on `uint64_t` and then
//! truncated, which avoids C's integer promotion traps (e.g. `uint16_t * uint16_t` promotes to signed `int` and can
//! overflow = UB).
//!
//! **Security:** no text taken from a guest binary (symbol names, strings) is
//! ever written into generated C, not even in comments; identifiers come only
//! from our own code and are checked with [`is_c_ident`].

pub mod harness;

use pc_port_ir::*;
use std::fmt::Write as _;

pub use pc_port_runtime::{RUNTIME_H, RUNTIME_H_NAME};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodegenError(pub String);
impl std::fmt::Display for CodegenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "codegen: {}", self.0)
    }
}
impl std::error::Error for CodegenError {}

pub fn is_c_ident(s: &str) -> bool {
    let mut cs = s.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn c_type(t: Ty) -> &'static str {
    match t {
        Ty::I1 | Ty::I8 => "uint8_t",
        Ty::I16 => "uint16_t",
        Ty::I32 => "uint32_t",
        Ty::I64 => "uint64_t",
    }
}

/// C struct field name of a register.
pub fn reg_field(rf: &RegFile, r: RegId) -> String {
    format!("r_{}", rf.get(r).name)
}

/// Emits the `pcp_ctx` struct definition for a register file.
pub fn emit_ctx_struct(rf: &RegFile) -> Result<String, CodegenError> {
    let mut s = String::from(
        "typedef struct pcp_ctx {\n    uint8_t *mem;\n    uint64_t mem_mask;\n    uint32_t trap_code;\n",
    );
    for (i, r) in rf.regs.iter().enumerate() {
        if !is_c_ident(&r.name) {
            return Err(CodegenError(format!(
                "register {i} name is not a C identifier"
            )));
        }
        let _ = writeln!(s, "    {} r_{};", c_type(r.ty), r.name);
    }
    s.push_str("} pcp_ctx;\n");
    Ok(s)
}

pub fn fn_symbol(f: &Function) -> Result<String, CodegenError> {
    if !is_c_ident(&f.name) {
        return Err(CodegenError("function name is not a C identifier".into()));
    }
    Ok(format!("pcp_fn_{}", f.name))
}

/// Emits one function definition. The function must be valid IR.
pub fn emit_function(f: &Function, rf: &RegFile, mm: &MemModel) -> Result<String, CodegenError> {
    emit_function_with(f, rf, mm, &EmitOptions::default())
}

/// Code generation options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmitOptions {
    /// Device-bus mode (little-endian only): loads and stores are emitted as
    /// `PCP_BUS_LOAD(ctx, mem, mask, clk, addr, n)` / `PCP_BUS_STORE(ctx, mem,
    /// mask, clk, addr, value, n)` macros that the embedding program defines
    /// (D83); `mem`/`mask` are the context's RAM pointer and mask, `clk` is
    /// the current value of the register named `clk` (0 without one), and the
    /// register named `clk_limit` is accessed as `ctx->r_clk_limit` (the
    /// macros may lower it).
    pub bus: bool,
}

/// [`emit_function`] with options.
pub fn emit_function_with(
    f: &Function,
    rf: &RegFile,
    mm: &MemModel,
    opts: &EmitOptions,
) -> Result<String, CodegenError> {
    if opts.bus && mm.endian == Endian::Big {
        return Err(CodegenError(
            "bus mode supports little-endian guests only".into(),
        ));
    }
    validate(f, rf).map_err(|e| CodegenError(format!("invalid IR: {e}")))?;
    let sym = fn_symbol(f)?;
    let end = match mm.endian {
        Endian::Big => "be",
        Endian::Little => "le",
    };
    let regs = RegLocals::new(f, rf, opts);
    let mut s = String::new();
    let _ = writeln!(s, "/* guest function at {:#x} */", f.entry_addr);
    let _ = writeln!(s, "uint32_t {sym}(pcp_ctx *ctx) {{");
    s.push_str("    uint32_t pcp_st = 0;\n");
    if regs.mem {
        // Stores into guest RAM may alias the context, so the RAM pointer
        // and mask are read once (the context's are never changed by
        // generated code).
        s.push_str("    uint8_t *const pcp_mem = ctx->mem;\n");
        s.push_str("    const uint64_t pcp_mem_mask = ctx->mem_mask;\n");
    }
    for &r in &regs.cached {
        let name = &rf.get(r).name;
        let _ = writeln!(s, "    {} r_{name} = ctx->r_{name};", c_type(rf.get(r).ty));
    }
    let mut returns = false;
    for b in &f.blocks {
        match b.guest_addr {
            Some(a) => {
                let _ = writeln!(s, "bb{}: {{ /* guest {:#x} */", b.id.0, a);
            }
            None => {
                let _ = writeln!(s, "bb{}: {{", b.id.0);
            }
        }
        for i in &b.insts {
            let _ = writeln!(s, "    {}", inst_c(i, f, rf, end, opts.bus, &regs));
        }
        let t = match b.term {
            Terminator::Jump(t) => format!("goto bb{};", t.0),
            Terminator::Branch {
                cond,
                then_bb,
                else_bb,
            } => {
                format!(
                    "if (v{}) goto bb{}; else goto bb{};",
                    cond.0, then_bb.0, else_bb.0
                )
            }
            Terminator::Exit { next_pc } => {
                returns = true;
                format!(
                    "{} = v{}; pcp_st = PCP_STATUS_EXIT; goto pcp_out;",
                    regs.lvalue(rf, rf.pc),
                    next_pc.0
                )
            }
            Terminator::Halt => {
                returns = true;
                "pcp_st = PCP_STATUS_HALT; goto pcp_out;".into()
            }
            Terminator::Trap { code } => {
                returns = true;
                format!("ctx->trap_code = {code}u; pcp_st = PCP_STATUS_TRAP; goto pcp_out;")
            }
        };
        let _ = writeln!(s, "    {t}\n}}");
    }
    if returns {
        // One epilogue for every exit: the written registers go back to the
        // context (D111).
        s.push_str("pcp_out:\n");
        for &r in &regs.written {
            let name = &rf.get(r).name;
            let _ = writeln!(s, "    ctx->r_{name} = r_{name};");
        }
        s.push_str("    return pcp_st;\n");
    }
    s.push_str("}\n");
    Ok(s)
}

/// Registers a function keeps in C locals (D111): loaded from the context
/// at entry, written back once at the common exit. Locals cannot alias guest
/// RAM (a `uint8_t` array, which may alias any object reached through a
/// pointer), so the C compiler can keep guest registers in host registers.
/// In bus mode the register named `clk_limit` stays in the context, because
/// device callbacks lower it through a pointer while the function runs (D83);
/// the register named `clk` is passed to the bus macros by value.
struct RegLocals {
    /// Cached registers in register-file order.
    cached: Vec<RegId>,
    /// Cached registers the function may change (written back at exit).
    written: Vec<RegId>,
    /// Bus mode: the clock register, if the register file has one.
    clk: Option<RegId>,
    /// The function loads or stores.
    mem: bool,
}

impl RegLocals {
    fn new(f: &Function, rf: &RegFile, opts: &EmitOptions) -> Self {
        let mut used = vec![false; rf.len()];
        let mut set = vec![false; rf.len()];
        let mut mem = false;
        for b in &f.blocks {
            for i in &b.insts {
                match *i {
                    Inst::GetReg { reg, .. } => used[reg.0 as usize] = true,
                    Inst::SetReg { reg, .. } => {
                        used[reg.0 as usize] = true;
                        set[reg.0 as usize] = true;
                    }
                    Inst::Load { .. } | Inst::Store { .. } => mem = true,
                    _ => {}
                }
            }
            if matches!(b.term, Terminator::Exit { .. }) {
                used[rf.pc.0 as usize] = true;
                set[rf.pc.0 as usize] = true;
            }
        }
        let clk = if opts.bus { rf.find("clk") } else { None };
        if let (Some(c), true) = (clk, mem) {
            used[c.0 as usize] = true;
        }
        if let Some(l) = opts.bus.then(|| rf.find("clk_limit")).flatten() {
            used[l.0 as usize] = false;
            set[l.0 as usize] = false;
        }
        let ids = |v: &[bool]| -> Vec<RegId> {
            (0..v.len())
                .filter(|&i| v[i])
                .map(|i| RegId(i as u32))
                .collect()
        };
        RegLocals {
            cached: ids(&used),
            written: ids(&set),
            clk,
            mem,
        }
    }

    fn is_cached(&self, r: RegId) -> bool {
        self.cached.binary_search(&r).is_ok()
    }

    /// C lvalue of register `r` inside the function.
    fn lvalue(&self, rf: &RegFile, r: RegId) -> String {
        if self.is_cached(r) {
            reg_field(rf, r)
        } else {
            format!("ctx->{}", reg_field(rf, r))
        }
    }

    /// The clock argument of the bus macros.
    fn clk_expr(&self, rf: &RegFile) -> String {
        match self.clk {
            Some(c) => self.lvalue(rf, c),
            None => "UINT64_C(0)".into(),
        }
    }
}

/// Truncates a `uint64_t` expression to type `t`.
fn wrap(t: Ty, e: &str) -> String {
    match t {
        Ty::I1 => format!("(uint8_t)(({e}) & 1u)"),
        _ => format!("({})({e})", c_type(t)),
    }
}

fn u(v: Value) -> String {
    format!("(uint64_t)v{}", v.0)
}

fn inst_c(i: &Inst, f: &Function, rf: &RegFile, end: &str, bus: bool, regs: &RegLocals) -> String {
    let decl = |d: Value| format!("const {} v{} =", c_type(f.ty(d)), d.0);
    match *i {
        Inst::Const { dst, value } => {
            format!(
                "{} {};",
                decl(dst),
                wrap(f.ty(dst), &format!("UINT64_C({value:#x})"))
            )
        }
        Inst::GetReg { dst, reg } => format!("{} {};", decl(dst), regs.lvalue(rf, reg)),
        Inst::SetReg { reg, src } => format!("{} = v{};", regs.lvalue(rf, reg), src.0),
        Inst::Load { dst, addr } => {
            let t = f.ty(dst);
            let n = t.bytes().unwrap_or(1);
            let e = if bus {
                format!(
                    "PCP_BUS_LOAD(ctx, pcp_mem, pcp_mem_mask, {}, {}, {n})",
                    regs.clk_expr(rf),
                    u(addr)
                )
            } else {
                format!("pcp_load_{end}(pcp_mem, pcp_mem_mask, {}, {n})", u(addr))
            };
            format!("{} {};", decl(dst), wrap(t, &e))
        }
        Inst::Store { addr, src } => {
            let n = f.ty(src).bytes().unwrap_or(1);
            if bus {
                format!(
                    "PCP_BUS_STORE(ctx, pcp_mem, pcp_mem_mask, {}, {}, {}, {n});",
                    regs.clk_expr(rf),
                    u(addr),
                    u(src)
                )
            } else {
                format!(
                    "pcp_store_{end}(pcp_mem, pcp_mem_mask, {}, {}, {n});",
                    u(addr),
                    u(src)
                )
            }
        }
        Inst::Bin { dst, op, a, b } => {
            let t = f.ty(a);
            let w = t.bits();
            let (ua, ub) = (u(a), u(b));
            let e = match op {
                BinOp::Add => format!("{ua} + {ub}"),
                BinOp::Sub => format!("{ua} - {ub}"),
                BinOp::Mul => format!("{ua} * {ub}"),
                BinOp::And => format!("{ua} & {ub}"),
                BinOp::Or => format!("{ua} | {ub}"),
                BinOp::Xor => format!("{ua} ^ {ub}"),
                BinOp::UDiv => format!("{ub} == 0 ? UINT64_C({:#x}) : {ua} / {ub}", t.mask()),
                BinOp::URem => format!("{ub} == 0 ? {ua} : {ua} % {ub}"),
                BinOp::SDiv => format!("pcp_sdiv({ua}, {ub}, {w})"),
                BinOp::SRem => format!("pcp_srem({ua}, {ub}, {w})"),
                BinOp::Shl => format!("{ub} >= {w} ? 0 : {ua} << {ub}"),
                BinOp::LShr => format!("{ub} >= {w} ? 0 : {ua} >> {ub}"),
                BinOp::AShr => format!("pcp_ashr({ua}, {ub}, {w})"),
            };
            format!("{} {};", decl(dst), wrap(t, &e))
        }
        Inst::Un { dst, op, a } => {
            let e = match op {
                UnOp::Not => format!("~{}", u(a)),
                UnOp::Neg => format!("UINT64_C(0) - {}", u(a)),
            };
            format!("{} {};", decl(dst), wrap(f.ty(dst), &e))
        }
        Inst::Cmp { dst, cond, a, b } => {
            let t = f.ty(a);
            let sb = format!("UINT64_C({:#x})", t.sign_bit());
            let (ua, ub) = (u(a), u(b));
            let (sa, sbv) = (format!("({ua} ^ {sb})"), format!("({ub} ^ {sb})"));
            let e = match cond {
                Cond::Eq => format!("{ua} == {ub}"),
                Cond::Ne => format!("{ua} != {ub}"),
                Cond::Ult => format!("{ua} < {ub}"),
                Cond::Ule => format!("{ua} <= {ub}"),
                Cond::Ugt => format!("{ua} > {ub}"),
                Cond::Uge => format!("{ua} >= {ub}"),
                Cond::Slt => format!("{sa} < {sbv}"),
                Cond::Sle => format!("{sa} <= {sbv}"),
                Cond::Sgt => format!("{sa} > {sbv}"),
                Cond::Sge => format!("{sa} >= {sbv}"),
            };
            format!("{} (uint8_t)({e});", decl(dst))
        }
        Inst::Cast { dst, op, src } => {
            let e = match op {
                CastOp::Zext | CastOp::Trunc => u(src),
                CastOp::Sext => format!("pcp_sext({}, {})", u(src), f.ty(src).bits()),
            };
            format!("{} {};", decl(dst), wrap(f.ty(dst), &e))
        }
        Inst::Select { dst, cond, a, b } => {
            format!("{} v{} ? v{} : v{};", decl(dst), cond.0, a.0, b.0)
        }
        // PS2-style float (D49): helpers in pcport_rt.h, on uint32_t patterns.
        Inst::Fp { dst, op, a, b } => {
            let e = format!(
                "pcp_f_{}((uint32_t){}, (uint32_t){})",
                op.name(),
                u(a),
                u(b)
            );
            if op.is_compare() {
                format!("{} (uint8_t)({e});", decl(dst))
            } else {
                format!("{} {e};", decl(dst))
            }
        }
    }
}

/// A complete translation unit: runtime header inlined, ctx struct, functions.
pub fn emit_module(fns: &[Function], rf: &RegFile, mm: &MemModel) -> Result<String, CodegenError> {
    emit_module_with(fns, rf, mm, &EmitOptions::default())
}

/// [`emit_module`] with options.
pub fn emit_module_with(
    fns: &[Function],
    rf: &RegFile,
    mm: &MemModel,
    opts: &EmitOptions,
) -> Result<String, CodegenError> {
    let mut s = String::from("/* Generated by PC-PORT. Do not edit. */\n");
    s.push_str(RUNTIME_H);
    s.push('\n');
    s.push_str(&emit_ctx_struct(rf)?);
    s.push('\n');
    for f in fns {
        s.push_str(&emit_function_with(f, rf, mm, opts)?);
        s.push('\n');
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idents() {
        assert!(is_c_ident("fn_00000010"));
        assert!(!is_c_ident("a b"));
        assert!(!is_c_ident("1a"));
        assert!(!is_c_ident("x*/"));
        assert!(!is_c_ident(""));
    }

    fn mem_fn() -> (Function, RegFile) {
        let rf = RegFile {
            regs: vec![RegDesc {
                name: "pc".into(),
                ty: Ty::I32,
            }],
            pc: RegId(0),
        };
        let mut b = FunctionBuilder::new("f", 0);
        let bb = b.new_block(None);
        b.switch_to(bb);
        let a = b.konst(Ty::I32, 0x7000_0000);
        let v = b.load(Ty::I32, a);
        b.store(a, v);
        b.terminate(Terminator::Halt);
        (b.finish(), rf)
    }

    #[test]
    fn bus_mode_uses_macros_default_unchanged() {
        let (f, rf) = mem_fn();
        let mm = MemModel::new(16, Endian::Little);
        let plain = emit_module(std::slice::from_ref(&f), &rf, &mm).unwrap();
        let same = emit_module_with(std::slice::from_ref(&f), &rf, &mm, &Default::default());
        assert_eq!(plain, same.unwrap());
        assert!(plain.contains("pcp_load_le(pcp_mem, pcp_mem_mask, (uint64_t)v0, 4)"));
        // No clock register in this register file: the macros get 0.
        let bus = emit_module_with(
            std::slice::from_ref(&f),
            &rf,
            &mm,
            &EmitOptions { bus: true },
        )
        .unwrap();
        assert!(
            bus.contains("PCP_BUS_LOAD(ctx, pcp_mem, pcp_mem_mask, UINT64_C(0), (uint64_t)v0, 4)"),
            "{bus}"
        );
        assert!(bus.contains(
            "PCP_BUS_STORE(ctx, pcp_mem, pcp_mem_mask, UINT64_C(0), (uint64_t)v0, (uint64_t)v1, 4);"
        ));
        // Only the runtime header's helper definitions mention pcp_load_le.
        let body = &bus[bus.find("uint32_t pcp_fn_f").unwrap()..];
        assert!(!body.contains("pcp_load_le") && !body.contains("pcp_store_le"));
        let be = MemModel::new(16, Endian::Big);
        assert!(emit_module_with(&[f], &rf, &be, &EmitOptions { bus: true }).is_err());
    }

    #[test]
    fn rejects_bad_function_name() {
        let rf = RegFile {
            regs: vec![RegDesc {
                name: "pc".into(),
                ty: Ty::I32,
            }],
            pc: RegId(0),
        };
        let mm = MemModel::new(16, Endian::Little);
        let mut b = FunctionBuilder::new("evil */ system(\"x\"); /*", 0);
        let bb = b.new_block(None);
        b.switch_to(bb);
        b.terminate(Terminator::Halt);
        assert!(emit_function(&b.finish(), &rf, &mm).is_err());
    }
}
