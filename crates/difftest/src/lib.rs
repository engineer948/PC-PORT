// SPDX-License-Identifier: GPL-3.0-or-later
//! Generic differential testing for any [`Arch`].
//!
//! For every function and every random initial state, three executions must
//! agree bit for bit (outcome, every register, every memory byte):
//! 1. the architecture's reference interpreter ([`Arch::step`]) — the oracle,
//! 2. the IR evaluator on the lifted IR (fast, no C compiler needed),
//! 3. the C code generated from that IR, compiled with clang and run in a
//!    harness process (one compile per batch of functions).
//!
//! A function counts as **verified** only when layers 2 and 3 both match the
//! oracle on every terminating case. "It compiles" is not verification.

pub mod cc;

use pc_port_codegen_c::harness::{decode_results, emit_harness, encode_cases};
use pc_port_core::{Arch, CodeImage, FunctionInfo, SplitMix64, StepResult};
use pc_port_ir::{eval_function, validate, Function, GuestState, Outcome, RegFile};
use serde::Serialize;

/// IR blocks allowed per oracle step (worst case today: a `jr` dispatch by
/// binary search over ≤ 20 000 addresses ≈ 15 blocks, plus trap splits).
pub const IR_BLOCKS_PER_STEP: u64 = 64;

#[derive(Clone, Debug)]
pub struct DiffConfig {
    /// Random initial states per function.
    pub cases: usize,
    pub seed: u64,
    /// Step budget of the oracle. The IR evaluator gets
    /// `max_steps * IR_BLOCKS_PER_STEP` blocks, because one guest instruction
    /// can cost several IR blocks (trap splits, `jr` dispatch). Cases where
    /// the oracle does not finish are skipped (the generated C has no budget
    /// and would hang).
    pub max_steps: u64,
    /// Also compile and run the generated C (required for "verified").
    pub check_c: bool,
    /// C compiler override; default: `$PCPORT_CC`, then clang, cc, gcc.
    pub cc: Option<String>,
    /// Functions with more IR instructions than this are not C-checked
    /// (keeps compile time and memory bounded on hostile inputs).
    pub max_c_insts_per_fn: usize,
    /// Upper bound on IR instructions in one harness translation unit.
    pub max_c_insts_total: usize,
}

impl Default for DiffConfig {
    fn default() -> Self {
        DiffConfig {
            cases: 100,
            seed: 1,
            max_steps: 100_000,
            check_c: true,
            cc: None,
            max_c_insts_per_fn: 50_000,
            max_c_insts_total: 400_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Ir,
    C,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FnStatus {
    /// Oracle == IR == C on all cases.
    Verified,
    /// Oracle == IR, C not checked.
    IrOnly,
    Failed,
    LiftError,
    /// Nothing could be checked (all cases skipped, or C toolchain error).
    Unchecked,
}

#[derive(Clone, Debug, Serialize)]
pub struct RegDiff {
    pub reg: String,
    pub expected: u64,
    pub actual: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct MemDiff {
    pub addr: u64,
    pub expected: u8,
    pub actual: u8,
}

#[derive(Clone, Debug, Serialize)]
pub struct Mismatch {
    pub layer: Layer,
    pub case: usize,
    pub expected_outcome: Outcome,
    pub actual_outcome: Outcome,
    /// Initial register values of the failing case (to reproduce it).
    pub initial_regs: Vec<(String, u64)>,
    pub reg_diffs: Vec<RegDiff>,
    /// First differing bytes (capped at [`MAX_MEM_DIFFS`]).
    pub mem_diffs: Vec<MemDiff>,
    pub mem_diff_count: usize,
}

pub const MAX_MEM_DIFFS: usize = 16;

#[derive(Clone, Debug, Serialize)]
pub struct FunctionReport {
    pub entry: u64,
    pub name: String,
    pub status: FnStatus,
    pub cases_run: usize,
    pub cases_skipped: usize,
    pub ir_mismatches: usize,
    pub c_mismatches: usize,
    pub c_checked: bool,
    pub error: Option<String>,
    pub first_mismatch: Option<Mismatch>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiffReport {
    pub arch: String,
    pub seed: u64,
    pub cases_per_function: usize,
    pub c_compiler: Option<String>,
    /// Toolchain/harness failure, if any (functions are then `unchecked`).
    pub c_error: Option<String>,
    /// Functions not tested in this call because of per-call limits
    /// (set by the caller; use a function filter to test them).
    pub functions_omitted: usize,
    pub functions: Vec<FunctionReport>,
}

impl DiffReport {
    pub fn verified_count(&self) -> usize {
        self.functions
            .iter()
            .filter(|f| f.status == FnStatus::Verified)
            .count()
    }
    pub fn all_verified(&self) -> bool {
        !self.functions.is_empty() && self.verified_count() == self.functions.len()
    }
}

/// Builds a random, architecturally valid initial state with PC = `entry`.
pub fn random_state(arch: &dyn Arch, entry: u64, rng: &mut SplitMix64) -> GuestState {
    let rf = arch.reg_file();
    let mut st = GuestState::new(rf, arch.mem_model());
    for (i, r) in rf.regs.iter().enumerate() {
        st.regs[i] = rng.interesting(r.ty.mask());
    }
    rng.fill(&mut st.mem);
    st.set_reg(rf, rf.pc, entry);
    arch.sanitize_state(&mut st);
    debug_assert!(
        rf.regs
            .iter()
            .zip(&st.regs)
            .all(|(d, v)| v & !d.ty.mask() == 0),
        "random state has register values wider than their type"
    );
    st
}

/// Runs the reference interpreter until control leaves `f`, it halts/traps,
/// or `max_steps` is exhausted.
pub fn run_oracle(
    arch: &dyn Arch,
    image: &CodeImage,
    f: &FunctionInfo,
    st: &mut GuestState,
    max_steps: u64,
) -> Outcome {
    let pc = arch.reg_file().pc;
    for _ in 0..max_steps {
        if !f.contains(st.reg(pc)) {
            return Outcome::Exit;
        }
        match arch.step(image, st) {
            StepResult::Continue => {}
            StepResult::Halt => return Outcome::Halt,
            StepResult::Trap(c) => return Outcome::Trap(c),
        }
    }
    Outcome::Limit
}

/// Lifted code may leave its function early at an instruction boundary
/// inside the function (D111: a dynamic jump to an address that is not a
/// block start exits with the exact state there, and the runtime resumes at
/// that pc). For the comparison the reference interpreter finishes such a
/// run: `out` is the lifted outcome on `st`; an `Exit` whose `pc` is still
/// inside `f` continues in [`run_oracle`] (same step budget).
pub fn resume_inside(
    arch: &dyn Arch,
    image: &CodeImage,
    f: &FunctionInfo,
    out: Outcome,
    st: &mut GuestState,
    max_steps: u64,
) -> Outcome {
    if out == Outcome::Exit && f.contains(st.reg(arch.reg_file().pc)) {
        run_oracle(arch, image, f, st, max_steps)
    } else {
        out
    }
}

fn compare(
    rf: &RegFile,
    layer: Layer,
    case: usize,
    init: &GuestState,
    exp: (&Outcome, &GuestState),
    act: (&Outcome, &GuestState),
) -> Option<Mismatch> {
    if exp.0 == act.0 && exp.1 == act.1 {
        return None;
    }
    let reg_diffs = rf
        .regs
        .iter()
        .enumerate()
        .filter(|(i, _)| exp.1.regs[*i] != act.1.regs[*i])
        .map(|(i, r)| RegDiff {
            reg: r.name.clone(),
            expected: exp.1.regs[i],
            actual: act.1.regs[i],
        })
        .collect();
    let all: Vec<MemDiff> = exp
        .1
        .mem
        .iter()
        .zip(&act.1.mem)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, (a, b))| MemDiff {
            addr: i as u64,
            expected: *a,
            actual: *b,
        })
        .collect();
    Some(Mismatch {
        layer,
        case,
        expected_outcome: *exp.0,
        actual_outcome: *act.0,
        initial_regs: rf
            .regs
            .iter()
            .zip(&init.regs)
            .map(|(r, v)| (r.name.clone(), *v))
            .collect(),
        reg_diffs,
        mem_diff_count: all.len(),
        mem_diffs: all.into_iter().take(MAX_MEM_DIFFS).collect(),
    })
}

struct Case {
    fn_slot: usize,
    index: usize,
    init: GuestState,
    expected: (Outcome, GuestState),
}

/// Differentially tests `funcs` of `image`.
pub fn run(
    arch: &dyn Arch,
    image: &CodeImage,
    funcs: &[FunctionInfo],
    cfg: &DiffConfig,
) -> DiffReport {
    let rf = arch.reg_file();
    let mm = arch.mem_model();
    let mut reports = Vec::new();
    let mut lifted: Vec<Function> = Vec::new();
    let mut lifted_slot: Vec<usize> = Vec::new(); // lifted[i] belongs to reports[lifted_slot[i]]
    let mut cases: Vec<Case> = Vec::new();
    let mut c_insts = 0usize;

    for f in funcs {
        let mut rep = FunctionReport {
            entry: f.entry,
            name: f.c_name(),
            status: FnStatus::Unchecked,
            cases_run: 0,
            cases_skipped: 0,
            ir_mismatches: 0,
            c_mismatches: 0,
            c_checked: false,
            error: None,
            first_mismatch: None,
        };
        let ir = match arch.lift_function(image, f) {
            Ok(ir) => ir,
            Err(e) => {
                rep.status = FnStatus::LiftError;
                rep.error = Some(e.to_string());
                reports.push(rep);
                continue;
            }
        };
        if let Err(e) = validate(&ir, rf) {
            rep.status = FnStatus::LiftError;
            rep.error = Some(format!("lifter produced invalid IR: {e}"));
            reports.push(rep);
            continue;
        }
        let slot = reports.len();
        for i in 0..cfg.cases {
            let mut rng = SplitMix64::derive(cfg.seed, &[f.entry, i as u64]);
            let init = random_state(arch, f.entry, &mut rng);
            let mut exp = init.clone();
            let out = run_oracle(arch, image, f, &mut exp, cfg.max_steps);
            if out == Outcome::Limit {
                rep.cases_skipped += 1;
                continue;
            }
            rep.cases_run += 1;
            let mut act = init.clone();
            let ir_budget = cfg.max_steps.saturating_mul(IR_BLOCKS_PER_STEP).max(1);
            let ir_out = eval_function(&ir, rf, mm, &mut act, ir_budget);
            let ir_out = resume_inside(arch, image, f, ir_out, &mut act, cfg.max_steps);
            if let Some(m) = compare(rf, Layer::Ir, i, &init, (&out, &exp), (&ir_out, &act)) {
                rep.ir_mismatches += 1;
                rep.first_mismatch.get_or_insert(m);
            }
            cases.push(Case {
                fn_slot: slot,
                index: i,
                init,
                expected: (out, exp),
            });
        }
        rep.status = if rep.cases_run == 0 {
            FnStatus::Unchecked
        } else if rep.ir_mismatches > 0 {
            FnStatus::Failed
        } else {
            FnStatus::IrOnly
        };
        // Only functions with at least one terminating case go to the C layer,
        // and only while the translation unit stays within its size budget.
        let n = ir.inst_count();
        if rep.cases_run > 0 {
            if n > cfg.max_c_insts_per_fn || c_insts + n > cfg.max_c_insts_total {
                rep.error = Some(format!(
                    "function too large for the C check ({n} IR instructions)"
                ));
                cases.retain(|c| c.fn_slot != slot);
            } else {
                c_insts += n;
                lifted_slot.push(slot);
                lifted.push(ir);
            }
        }
        reports.push(rep);
    }

    let mut c_compiler = None;
    let mut c_error = None;
    if cfg.check_c && !lifted.is_empty() {
        match run_c(arch, &lifted, &lifted_slot, &cases, cfg) {
            Ok((cc_name, results)) => {
                c_compiler = Some(cc_name);
                for (case, (status, trap, mut st)) in cases.iter().zip(results) {
                    let out = match status {
                        0 => Outcome::Exit,
                        1 => Outcome::Halt,
                        2 => Outcome::Trap(trap),
                        _ => Outcome::Limit,
                    };
                    // One report per function, in order: slot = index in `funcs`.
                    let f = &funcs[case.fn_slot];
                    let out = resume_inside(arch, image, f, out, &mut st, cfg.max_steps);
                    let rep = &mut reports[case.fn_slot];
                    rep.c_checked = true;
                    let exp = (&case.expected.0, &case.expected.1);
                    if let Some(m) = compare(rf, Layer::C, case.index, &case.init, exp, (&out, &st))
                    {
                        rep.c_mismatches += 1;
                        if rep.first_mismatch.is_none() {
                            rep.first_mismatch = Some(m);
                        }
                    }
                }
                for &slot in &lifted_slot {
                    let rep = &mut reports[slot];
                    if rep.status == FnStatus::IrOnly && rep.c_checked {
                        rep.status = if rep.c_mismatches == 0 {
                            FnStatus::Verified
                        } else {
                            FnStatus::Failed
                        };
                    }
                }
            }
            Err(e) => c_error = Some(e),
        }
    }

    DiffReport {
        arch: arch.name().to_string(),
        seed: cfg.seed,
        cases_per_function: cfg.cases,
        c_compiler,
        c_error,
        functions_omitted: 0,
        functions: reports,
    }
}

fn run_c(
    arch: &dyn Arch,
    lifted: &[Function],
    lifted_slot: &[usize],
    cases: &[Case],
    cfg: &DiffConfig,
) -> Result<(String, Vec<pc_port_codegen_c::harness::CaseResult>), String> {
    let rf = arch.reg_file();
    let mm = arch.mem_model();
    let src = emit_harness(lifted, rf, mm).map_err(|e| e.to_string())?;
    let compiler = cc::find_c_compiler(cfg.cc.as_deref())?;
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let exe = cc::compile_executable(&compiler, &src, dir.path(), "harness")?;
    // Map report slot -> index into `lifted`.
    let enc: Vec<(u32, &GuestState)> = cases
        .iter()
        .map(|c| {
            let idx = lifted_slot
                .iter()
                .position(|&s| s == c.fn_slot)
                .expect("lifted") as u32;
            (idx, &c.init)
        })
        .collect();
    let input = dir.path().join("in.bin");
    let output = dir.path().join("out.bin");
    std::fs::write(&input, encode_cases(&enc)).map_err(|e| format!("write input: {e}"))?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(&input).arg(&output);
    let st = cc::output_with_timeout(cmd, cc::RUN_TIMEOUT, "C harness")?;
    if !st.status.success() {
        return Err(format!(
            "harness failed ({}): {}",
            st.status,
            cc::truncate(&String::from_utf8_lossy(&st.stderr), 2000)
        ));
    }
    let data = std::fs::read(&output).map_err(|e| format!("read output: {e}"))?;
    let res = decode_results(&data, cases.len(), rf, mm)?;
    Ok((compiler, res))
}
