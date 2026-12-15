// SPDX-License-Identifier: GPL-3.0-or-later
//! Divergence finder (D85): a correct "native" implementation never
//! diverges; each kind of injected bug is found at the native run it was
//! injected into, with the right kind and details.

use pc_port_arch_mips::interp::{step_bus, Bus};
use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_arch_mips::{CLK, CLK_LIMIT, TRAP_SYSCALL};
use pc_port_core::{CodeImage, Loader, StepResult};
use pc_port_ir::{GuestState, MemModel};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::diverge::{
    self, is_device_addr, CheckConfig, DivergeKind, DivergeOptions, FastForward, TRAP_DIVERGED,
};
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::native_run::{NativeCode, NativeHost, NativeStop};
use pc_port_runtime_ps2::{Machine, Outcome, Session};

const CODE: u32 = 0x0010_0000;
const FUNC: u32 = CODE + 0x100;
const DATA: u32 = 0x0020_0000;
const ITER: i16 = 40;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T3: u8 = 11;
const T4: u8 = 12;
const T5: u8 = 13;
const S0: u8 = 16;
const RA: u8 = 31;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

fn addiu(rt: u8, rs: u8, v: i16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs,
        imm: v as u16,
    }
}
fn li32(rt: u8, v: u32) -> [Op; 2] {
    [
        Op::Lui {
            rt,
            imm: (v >> 16) as u16,
        },
        Op::AluImm {
            op: AluImm::Ori,
            rt,
            rs: rt,
            imm: v as u16,
        },
    ]
}
fn mem(op: Mem, rt: u8, base: u8, imm: i16) -> Op {
    Op::Mem { op, rt, base, imm }
}

/// Loop of `ITER` iterations: scratchpad write + read (device), Timer 0
/// read (device), RAM store, a call, a debug print (syscall); then exit.
fn program() -> Machine {
    let mut ops = vec![addiu(T0, 0, 0), addiu(T5, 0, ITER)];
    ops.push(Op::Lui {
        rt: T3,
        imm: 0x7000,
    });
    ops.push(Op::Lui {
        rt: T4,
        imm: 0x1000,
    });
    ops.extend(li32(S0, DATA));
    let top = ops.len();
    ops.push(mem(Mem::Sw, T0, T3, 0));
    ops.push(mem(Mem::Lw, T1, T3, 0));
    ops.push(mem(Mem::Lw, T2, T4, 0));
    ops.push(mem(Mem::Sw, T1, S0, 0x100));
    ops.push(addiu(S0, S0, 4));
    ops.push(Op::J {
        link: true,
        index: (FUNC >> 2) & 0x03FF_FFFF,
    });
    ops.push(NOP);
    ops.extend(li32(A0, DATA));
    ops.push(addiu(A1, 0, 2));
    ops.extend(li32(V1, SYS_PCPORT_DEBUG_PRINT as u32));
    ops.push(Op::Syscall { code: 0 });
    ops.push(addiu(T0, T0, 1));
    let at = ops.len();
    ops.push(Op::Br2 {
        op: Br2::Bne,
        rs: T0,
        rt: T5,
        off: top as i16 - at as i16 - 1,
    });
    ops.push(NOP);
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: A0,
        rs: V0,
        rt: 0,
    });
    ops.push(addiu(V1, 0, SYS_EXIT as i16));
    ops.push(Op::Syscall { code: 0 });
    ops.resize(((FUNC - CODE) / 4) as usize, NOP);
    ops.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: V0,
        rs: V0,
        rt: T1,
    });
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut data = vec![0u8; 0x1000];
    data[..2].copy_from_slice(b"ok");
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &data, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap()
}

/// Bugs a fake "native" implementation can inject into one native run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Bug {
    None,
    /// Flip bit 0 of `v0` at the end of the run.
    FlipV0,
    /// Change one RAM byte that the run did not write.
    PokeRam,
    /// Write `value + 1` to a device instead of `value`.
    DeviceValue,
    /// Report the access one instruction late (`clk + 1`).
    DeviceClock,
    /// Skip the device access entirely (use RAM instead).
    SkipDevice,
    /// Count one instruction too many in `clk`.
    ExtraClock,
    /// Return `Syscall` at a pc that is no syscall.
    FalseSyscall,
    /// Not a bug: the host lowered `clk_limit` (an interrupt became due
    /// during a device access); the reference never sees that.
    LimitDrop,
}

/// The interpreter dressed up as lifted code: every pc in the code segment
/// is an "entry"; a run stops at a syscall, a trap, after `max_run` steps,
/// or when `clk >= clk_limit`. `bug` is applied to native run `bug_at`.
struct FakeNative {
    image: CodeImage,
    mm: MemModel,
    st: GuestState,
    end: u32,
    max_run: u64,
    runs: u64,
    bug: Bug,
    bug_at: u64,
    pending: Bug,
}

struct HostBus<'a> {
    host: &'a mut dyn NativeHost,
    clk: u64,
    limit: u64,
    bug: Bug,
    hit: bool,
}

impl Bus for HostBus<'_> {
    fn read(&mut self, mem: &mut [u8], addr: u32, n: u32) -> Option<u64> {
        if !is_device_addr(addr) {
            return None;
        }
        let mut clk = self.clk;
        if self.bug == Bug::DeviceClock && !self.hit {
            self.hit = true;
            clk += 1;
        }
        self.host.bus_read(mem, addr, n, clk, &mut self.limit)
    }
    fn write(&mut self, mem: &mut [u8], addr: u32, n: u32, v: u64) -> bool {
        if !is_device_addr(addr) {
            return false;
        }
        let mut v = v;
        if !self.hit && self.bug == Bug::DeviceValue {
            self.hit = true;
            v += 1;
        }
        if !self.hit && self.bug == Bug::SkipDevice {
            self.hit = true;
            return false;
        }
        self.host
            .bus_write(mem, addr, n, v, self.clk, &mut self.limit)
    }
}

impl NativeCode for FakeNative {
    fn is_entry(&self, pc: u32) -> bool {
        (CODE..self.end).contains(&pc)
    }
    fn run(&mut self, regs: &mut [u64], mem: &mut [u8], host: &mut dyn NativeHost) -> NativeStop {
        // Device bugs stay armed until a run makes a device access.
        if self.runs == self.bug_at {
            self.pending = self.bug;
        }
        let bug = self.pending;
        self.runs += 1;
        self.st.regs.copy_from_slice(regs);
        self.st.mem.copy_from_slice(mem);
        let mut bus = HostBus {
            host,
            clk: 0,
            limit: regs[CLK_LIMIT.0 as usize],
            bug,
            hit: false,
        };
        let mut n = 0;
        let stop = loop {
            if n > 0 && (n >= self.max_run || self.st.regs[CLK.0 as usize] >= bus.limit) {
                break NativeStop::Service;
            }
            bus.clk = self.st.regs[CLK.0 as usize];
            match step_bus(&self.mm, &self.image, &mut self.st, &mut bus) {
                StepResult::Continue => n += 1,
                StepResult::Trap(TRAP_SYSCALL) => break NativeStop::Syscall,
                StepResult::Trap(c) => break NativeStop::Trap(c),
                StepResult::Halt => break NativeStop::Trap(u32::MAX),
            }
        };
        let limit = bus.limit;
        if bus.hit || !matches!(bug, Bug::DeviceValue | Bug::DeviceClock | Bug::SkipDevice) {
            self.pending = Bug::None;
        }
        regs.copy_from_slice(&self.st.regs);
        mem.copy_from_slice(&self.st.mem);
        regs[CLK_LIMIT.0 as usize] = limit;
        match bug {
            Bug::FlipV0 => regs[V0 as usize] ^= 1,
            Bug::PokeRam => mem[(DATA + 0x800) as usize] ^= 0x5A,
            Bug::ExtraClock => regs[CLK.0 as usize] += 1,
            Bug::LimitDrop => regs[CLK_LIMIT.0 as usize] = regs[CLK.0 as usize],
            Bug::FalseSyscall if stop != NativeStop::Syscall => return NativeStop::Syscall,
            _ => {}
        }
        stop
    }
}

fn fake(m: &Machine, bug: Bug, bug_at: u64) -> Box<dyn NativeCode> {
    Box::new(FakeNative {
        image: m.image().clone(),
        mm: *m.mem_model(),
        st: GuestState::new(m.reg_file(), m.mem_model()),
        end: CODE + 0x200,
        max_run: 7,
        runs: 0,
        bug,
        bug_at,
        pending: Bug::None,
    })
}

fn opts(check: CheckConfig) -> DivergeOptions {
    DivergeOptions {
        max_steps: 1_000_000,
        check,
        fast_forward: FastForward::Native,
    }
}

fn run(bug: Bug, bug_at: u64, check: CheckConfig) -> diverge::DivergeReport {
    let mut m = program();
    let mut s = Session::new(&m);
    let n = fake(&m, bug, bug_at);
    diverge::run(&mut m, &mut s, n, &opts(check))
}

/// Plain interpreter run of the same program (reference outcome).
fn interp_outcome() -> (Option<Outcome>, Vec<u8>) {
    let mut m = program();
    let mut s = Session::new(&m);
    s.run(&mut m, 1_000_000);
    (s.outcome(), s.report().stdout)
}

#[test]
fn correct_native_code_never_diverges() {
    let r = run(Bug::None, 0, CheckConfig::default());
    let (o, out) = interp_outcome();
    assert!(matches!(o, Some(Outcome::Exited(_))), "{o:?}");
    assert_eq!(r.outcome, o, "{:?}", r.state.divergence);
    assert!(r.state.divergence.is_none());
    assert_eq!(out, b"ok".repeat(ITER as usize));
    // Every native run was checked and covered real instructions.
    assert_eq!(r.state.checks, r.state.native_runs);
    assert!(r.state.checks > 2 * ITER as u64, "{}", r.state.checks);
    assert!(r.state.checked_steps > 15 * ITER as u64);
}

#[test]
fn clk_limit_changes_are_not_divergences() {
    let r = run(Bug::LimitDrop, 5, CheckConfig::default());
    assert!(r.state.divergence.is_none(), "{:?}", r.state.divergence);
    assert!(matches!(r.outcome, Some(Outcome::Exited(_))));
}

fn expect(bug: Bug, kind: DivergeKind) -> diverge::Divergence {
    let at = 23; // a native run in the middle of the loop
    let r = run(bug, at, CheckConfig::default());
    let d = r
        .state
        .divergence
        .clone()
        .unwrap_or_else(|| panic!("{bug:?} not found"));
    assert_eq!(d.kind, kind, "{bug:?}: {d:?}");
    assert_eq!(d.check, at, "{bug:?} found at the wrong run: {d:?}");
    assert_eq!(r.state.checks, at);
    assert!(
        matches!(
            r.outcome,
            Some(Outcome::Trap {
                code: TRAP_DIVERGED,
                ..
            })
        ),
        "{:?}",
        r.outcome
    );
    d
}

#[test]
fn flipped_register_is_found() {
    let d = expect(Bug::FlipV0, DivergeKind::Registers);
    assert_eq!(d.registers.len(), 1, "{d:?}");
    assert_eq!(d.registers[0].name, "r2");
    assert_eq!(d.registers[0].native ^ d.registers[0].reference, 1);
    assert!(d.memory.is_empty());
    assert_eq!(d.native_steps, d.reference_steps);
    assert!((CODE..CODE + 0x200).contains(&d.entry));
}

#[test]
fn stray_ram_write_is_found() {
    let d = expect(Bug::PokeRam, DivergeKind::Memory);
    assert_eq!(d.memory_diff_bytes, 1);
    assert_eq!(d.memory[0].addr, DATA + 0x800);
    assert_eq!(d.memory[0].native ^ d.memory[0].reference, 0x5A);
    assert!(d.registers.is_empty());
}

#[test]
fn device_value_clock_and_skips_are_found() {
    for bug in [Bug::DeviceValue, Bug::DeviceClock, Bug::SkipDevice] {
        let r = run(bug, 0, CheckConfig::default());
        // The bug hits the first device access of whichever run makes one.
        let d = r.state.divergence.unwrap_or_else(|| panic!("{bug:?}"));
        assert_eq!(d.kind, DivergeKind::Device, "{bug:?}: {d:?}");
        let (_, native, reference) = d.device.unwrap();
        let reference = reference.expect("reference access");
        match bug {
            Bug::DeviceValue => {
                let n = native.unwrap();
                assert!(n.write && reference.write);
                assert_eq!(n.value, reference.value + 1);
                assert_eq!(n.clk, reference.clk);
            }
            Bug::DeviceClock => {
                let n = native.unwrap();
                assert_eq!(n.clk, reference.clk + 1);
                assert_eq!(n.addr, reference.addr);
            }
            // Native used RAM: the recording has the *next* access (or none).
            _ => assert_ne!(native, Some(reference)),
        }
    }
}

#[test]
fn wrong_clock_and_false_stops_are_found() {
    // One instruction more on the reference side: pc/npc differ.
    let d = expect(Bug::ExtraClock, DivergeKind::Registers);
    assert_eq!(d.native_steps, d.reference_steps);
    assert_eq!(d.registers[0].name, "pc");
    assert_eq!(d.reference_pc, d.native_pc + 4, "{d:?}");
    let r = run(Bug::FalseSyscall, 1, CheckConfig::default());
    let d = r.state.divergence.expect("false syscall");
    assert_eq!(d.kind, DivergeKind::Stop, "{d:?}");
    assert_eq!(d.native_stop, "syscall");
}

#[test]
fn check_window_every_and_limits() {
    // Bug before check_from: not seen (run continues to the end).
    let late = CheckConfig {
        check_from: 1_000_000_000,
        ..Default::default()
    };
    let r = run(Bug::FlipV0, 3, late);
    assert_eq!(r.state.checks, 0);
    assert!(r.state.divergence.is_none());
    // every = 2: the bug in an odd run is skipped, in an even run found.
    let every2 = CheckConfig {
        every: 2,
        ..Default::default()
    };
    let odd = run(Bug::PokeRam, 21, every2);
    // A stray RAM byte nobody reads never shows up later either.
    assert!(odd.state.divergence.is_none(), "{:?}", odd.state.divergence);
    assert!(odd.state.checks > 0 && odd.state.checks < odd.state.native_runs);
    let even = run(Bug::FlipV0, 22, every2);
    assert_eq!(even.state.divergence.expect("even run").check, 11);
    // max_checks: stops early, reports exhaustion.
    let few = CheckConfig {
        max_checks: 5,
        ..Default::default()
    };
    let r = run(Bug::FlipV0, 30, few);
    assert_eq!(r.state.checks, 5);
    assert!(r.checks_exhausted && r.state.divergence.is_none());
}

#[test]
fn interpreter_fast_forward_checks_from_reference_states() {
    let mut m = program();
    let mut s = Session::new(&m);
    let n = fake(&m, Bug::None, 0);
    let mut o = opts(CheckConfig {
        check_from: 300,
        ..Default::default()
    });
    o.fast_forward = FastForward::Interp;
    let r = diverge::run(&mut m, &mut s, n, &o);
    assert!(r.state.divergence.is_none());
    assert!(matches!(r.outcome, Some(Outcome::Exited(_))));
    // The first 300 instructions ran in the interpreter.
    let all = run(Bug::None, 0, CheckConfig::default());
    assert!(r.state.native_runs < all.state.native_runs);
    assert!(r.state.checks > 0);
    // A bug in the first native run after the fast-forward is found there.
    let mut m = program();
    let mut s = Session::new(&m);
    let n = fake(&m, Bug::FlipV0, 0);
    let r = diverge::run(&mut m, &mut s, n, &o);
    let d = r.state.divergence.expect("found");
    assert_eq!(d.check, 0);
    assert!(d.clk >= 300, "{}", d.clk);
}
