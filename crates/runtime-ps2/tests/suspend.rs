// SPDX-License-Identifier: GPL-3.0-or-later
//! SuspendThread / ResumeThread state machine, WakeupThread / TerminateThread
//! rules and ReferThreadStatus into the scratchpad, on a hand-built guest
//! program. Expected values come from the real-PS2 outputs of ps2autotests
//! `kernel/ee/thread/*`.

use pc_port_arch_mips::isa::{encode, AluImm, Mem, Op};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::threads::*;
use pc_port_runtime_ps2::{Machine, Outcome};

const CODE: u32 = 0x0010_0000;
const WORKER: u32 = CODE + 0x1000;
const DATA: u32 = 0x0020_0000;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const S1: u8 = 17;
const RA: u8 = 31;
const SPR: u32 = 0x7000_0000;
const NOP: Op = Op::Shift {
    op: pc_port_arch_mips::isa::Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

/// Tiny assembler for straight-line test code.
#[derive(Default)]
struct Asm(Vec<Op>);

impl Asm {
    fn li(&mut self, rt: u8, v: u32) -> &mut Self {
        self.0.push(Op::Lui {
            rt,
            imm: (v >> 16) as u16,
        });
        self.0.push(Op::AluImm {
            op: AluImm::Ori,
            rt,
            rs: rt,
            imm: v as u16,
        });
        self
    }
    fn mv(&mut self, rd: u8, rs: u8) -> &mut Self {
        self.0.push(Op::AluImm {
            op: AluImm::Addiu,
            rt: rd,
            rs,
            imm: 0,
        });
        self
    }
    fn sys(&mut self, num: i32) -> &mut Self {
        self.li(V1, num as u32);
        self.0.push(Op::Syscall { code: 0 });
        self
    }
    fn mem(&mut self, op: Mem, rt: u8, off: u32) -> &mut Self {
        self.li(1, DATA);
        self.0.push(Op::Mem {
            op,
            rt,
            base: 1,
            imm: off as i16,
        });
        self
    }
}

fn machine(main: &Asm, worker: &Asm) -> Machine {
    let mut ops = main.0.clone();
    assert!(ops.len() * 4 <= (WORKER - CODE) as usize);
    ops.resize(((WORKER - CODE) / 4) as usize, NOP);
    ops.extend(worker.0.iter().copied());
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut d = vec![0u8; 0x2000];
    // ee_thread_t at +0x40: entry, stack, stack size, gp, priority 5.
    for (at, w) in [
        (0x44, WORKER),
        (0x48, DATA + 0x1000),
        (0x4C, 0x400),
        (0x54, 5),
    ] {
        d[at..at + 4].copy_from_slice(&u32::to_le_bytes(w));
    }
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &d, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

/// Calls `num(tid_reg, 0)` and stores `v0` as result word `slot`.
fn call(a: &mut Asm, num: i32, tid: u8, slot: u32) {
    a.mv(A0, tid)
        .li(A1, 0)
        .sys(num)
        .mem(Mem::Sw, V0, 0x300 + 4 * slot);
}

/// ReferThreadStatus(tid, out); stores v0 in `slot` and the `status`,
/// `current priority` words of the struct in `slot + 1`, `slot + 2`.
fn refer(a: &mut Asm, tid: u8, slot: u32, out: u32) {
    a.mv(A0, tid)
        .li(A1, out)
        .sys(SYS_REFER_THREAD_STATUS)
        .mem(Mem::Sw, V0, 0x300 + 4 * slot);
    a.li(2, out); // v0 = out (also valid for the scratchpad: lw via $2)
    a.0.push(Op::Mem {
        op: Mem::Lw,
        rt: 8,
        base: 2,
        imm: 0,
    });
    a.0.push(Op::Mem {
        op: Mem::Lw,
        rt: 9,
        base: 2,
        imm: 0x18,
    });
    a.mem(Mem::Sw, 8, 0x300 + 4 * (slot + 1));
    a.mem(Mem::Sw, 9, 0x300 + 4 * (slot + 2));
}

#[test]
fn suspend_resume_wakeup_terminate_state_machine() {
    let mut m = Asm::default();
    m.li(A0, DATA + 0x40).sys(SYS_CREATE_THREAD).mv(S1, V0);
    call(&mut m, SYS_SUSPEND_THREAD, S1, 0); // dormant → -1
    call(&mut m, SYS_RESUME_THREAD, S1, 1); // dormant → -1
    call(&mut m, SYS_WAKEUP_THREAD, S1, 2); // dormant → -1
    call(&mut m, SYS_TERMINATE_THREAD, S1, 3); // dormant → -1
    call(&mut m, SYS_START_THREAD, S1, 4); // → id (ready, main has priority 0)
    call(&mut m, SYS_RESUME_THREAD, S1, 5); // not suspended → -1
    call(&mut m, SYS_SUSPEND_THREAD, S1, 6); // → id
    refer(&mut m, S1, 7, DATA + 0x180); // status 0x08
    call(&mut m, SYS_SUSPEND_THREAD, S1, 10); // twice → -1
    call(&mut m, SYS_WAKEUP_THREAD, S1, 11); // suspended: counted, → id
    call(&mut m, SYS_CANCEL_WAKEUP_THREAD, S1, 41); // the counted wakeup → 1
    call(&mut m, SYS_RESUME_THREAD, S1, 12); // → id
    refer(&mut m, S1, 13, DATA + 0x180); // READY 0x02, wakeup count irrelevant
                                         // Lower main's priority: the worker runs and sleeps (WAIT).
    m.li(A0, 0).li(A1, 10).sys(SYS_CHANGE_THREAD_PRIORITY);
    call(&mut m, SYS_SUSPEND_THREAD, S1, 16); // → id
    refer(&mut m, S1, 17, DATA + 0x180); // 0x0C
    call(&mut m, SYS_WAKEUP_THREAD, S1, 20); // wait ends while suspended
    refer(&mut m, S1, 21, DATA + 0x180); // 0x08
    call(&mut m, SYS_RESUME_THREAD, S1, 24);
    // Suspending self: result is the id, SUSPEND is visible, the thread runs on.
    call(&mut m, SYS_SUSPEND_THREAD, 0, 25);
    refer(&mut m, 0, 26, SPR); // ReferThreadStatus into the scratchpad
    call(&mut m, SYS_RESUME_THREAD, 0, 29); // self: -1
    refer(&mut m, 0, 30, SPR + 0x40); // RUN again
                                      // The resumed worker ran to its end (dormant); restart it: it sleeps again.
    call(&mut m, SYS_START_THREAD, S1, 40);
    // Terminate resets the priority to the initial one.
    m.mv(A0, S1).li(A1, 20).sys(SYS_CHANGE_THREAD_PRIORITY);
    call(&mut m, SYS_TERMINATE_THREAD, S1, 33);
    refer(&mut m, S1, 34, DATA + 0x180); // DORMANT, prio 5
    call(&mut m, SYS_TERMINATE_THREAD, S1, 37); // → -1
    m.li(A0, 0).sys(SYS_EXIT);
    let mut w = Asm::default();
    w.sys(SYS_SLEEP_THREAD).0.extend([Op::Jr { rs: RA }, NOP]);
    let mut mach = machine(&m, &w);
    let r = mach.run_interp(1_000_000);
    assert_eq!(r.outcome, Outcome::Exited(0), "{r:?}");
    let word = |o: u32| {
        let a = (DATA + o) as usize;
        u32::from_le_bytes(mach.state.mem[a..a + 4].try_into().unwrap()) as i32
    };
    let w = |slot: u32| word(0x300 + 4 * slot);
    let id = 2; // first created thread (main = 1)
    assert_eq!(
        [w(0), w(1), w(2), w(3)],
        [-1, -1, -1, -1],
        "dormant thread: suspend/resume/wakeup/terminate fail"
    );
    assert_eq!([w(4), w(5), w(6)], [id, -1, id]);
    assert_eq!([w(7), w(8), w(9)], [0x08, 0x08, 5]);
    assert_eq!([w(10), w(11), w(12)], [-1, id, id]);
    assert_eq!(
        [w(13), w(14)],
        [0x02, 0x02],
        "resumed ready thread is READY"
    );
    assert_eq!(
        [w(16), w(17), w(18)],
        [id, 0x0C, 0x0C],
        "sleeping + suspended"
    );
    assert_eq!(
        [w(20), w(21), w(22)],
        [id, 0x08, 0x08],
        "wait ended while suspended"
    );
    assert_eq!(w(24), id);
    assert_eq!(
        [w(25), w(26), w(27)],
        [1, 0x08, 0x08],
        "self suspend returns the id; SPR status is SUSPEND"
    );
    assert_eq!(
        [w(29), w(30), w(31)],
        [-1, 0x01, 0x01],
        "resume self fails, RUN again"
    );
    assert_eq!([w(40), w(41)], [id, 1]);
    assert_eq!(
        [w(33), w(34), w(35), w(36)],
        [id, 0x10, 0x10, 5],
        "terminate resets priority"
    );
    assert_eq!(w(37), -1);
}
