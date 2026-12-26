// SPDX-License-Identifier: GPL-3.0-or-later
//! EE threads and semaphores (D43) on hand-built guest programs.

use pc_port_arch_mips::isa::{encode, AluImm, Mem, Op};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::threads::*;
use pc_port_runtime_ps2::{Machine, Outcome, TRAP_DEADLOCK};

const CODE: u32 = 0x0010_0000;
const WORKER: u32 = CODE + 0x400;
const DATA: u32 = 0x0020_0000;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const S0: u8 = 16;
const S1: u8 = 17;
const RA: u8 = 31;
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
    /// Prints the 2-byte string at DATA + `off`.
    fn print(&mut self, off: u32) -> &mut Self {
        self.li(A0, DATA + off)
            .li(A1, 2)
            .sys(SYS_PCPORT_DEBUG_PRINT)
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

fn machine(main: &Asm, worker: &Asm, data: &[u8]) -> Machine {
    let mut ops = main.0.clone();
    assert!(ops.len() * 4 <= (WORKER - CODE) as usize);
    ops.resize(((WORKER - CODE) / 4) as usize, NOP);
    ops.extend(worker.0.iter().copied());
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

/// Data: +0x00 ee_sema_t (count 0, max 1, init 0), +0x40 ee_thread_t
/// (WORKER, stack DATA+0x1000, 0x400 bytes, priority 0), +0x200 strings,
/// +0x100 sema id, +0x104 worker's argument, +0x180 ReferThreadStatus out.
fn data() -> Vec<u8> {
    let mut d = vec![0u8; 0x2000];
    let mut put = |at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    put(0x04, 1); // max_count
    put(0x44, WORKER);
    put(0x48, DATA + 0x1000);
    put(0x4C, 0x400);
    put(0x54, 0); // initial priority
    for (i, s) in [b"M1", b"W1", b"M2", b"W2", b"M3"].iter().enumerate() {
        d[0x200 + 4 * i..0x200 + 4 * i + 2].copy_from_slice(&s[..]);
    }
    d
}

/// ps2sdk's startup pattern (`InitThread`): the main thread (priority 0)
/// starts a priority-0 thread (no preemption among equals), then lowers its
/// own priority to 1 → the new thread runs at once. It blocks on a
/// semaphore; SignalSema from main makes it preempt main again; when its
/// function returns it exits. Registers of both threads must survive.
#[test]
fn init_thread_pattern_preempts_blocks_and_exits() {
    let mut main = Asm::default();
    main.li(A0, DATA)
        .sys(SYS_CREATE_SEMA)
        .mv(S0, V0)
        .mem(Mem::Sw, S0, 0x100)
        .li(A0, DATA + 0x40)
        .sys(SYS_CREATE_THREAD)
        .mv(S1, V0)
        .mv(A0, S1)
        .li(A1, 7)
        .sys(SYS_START_THREAD)
        .print(0x200) // M1 (worker is ready but has the same priority)
        .li(A0, 0) // TH_SELF
        .li(A1, 1)
        .sys(SYS_CHANGE_THREAD_PRIORITY) // → worker runs: W1, blocks
        .print(0x208) // M2
        .mv(A0, S0)
        .sys(SYS_SIGNAL_SEMA) // → worker: W2, returns, exits
        .print(0x210) // M3
        .mv(A0, S1)
        .li(A1, DATA + 0x180)
        .sys(SYS_REFER_THREAD_STATUS)
        .mem(Mem::Lw, A1, 0x104) // worker's argument (7)
        .mem(Mem::Lw, A0, 0x198) // current priority of the dead worker (0)
        .0
        .push(Op::Alu3 {
            op: pc_port_arch_mips::isa::Alu3::Addu,
            rd: A0,
            rs: V0,
            rt: A1,
        });
    main.sys(SYS_EXIT); // status = THS_DORMANT (16) + 7

    let mut worker = Asm::default();
    worker
        .mem(Mem::Sw, A0, 0x104)
        .li(S0, 0xBAD)
        .li(S1, 0xBAD) // main's s0/s1 must not see these
        .print(0x204) // W1
        .mem(Mem::Lw, A0, 0x100)
        .sys(SYS_WAIT_SEMA)
        .print(0x20C) // W2
        .0
        .extend([Op::Jr { rs: RA }, NOP]);

    let mut m = machine(&main, &worker, &data());
    let r = m.run_interp(100_000);
    assert_eq!(String::from_utf8_lossy(&r.stdout), "M1W1M2W2M3");
    assert_eq!(r.outcome, Outcome::Exited(16 + 7), "{r:?}");
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    // ReferThreadStatus wrote the worker's ee_thread_status_t.
    let rd = |o: usize| {
        let a = (DATA as usize + o) & (m.state.mem.len() - 1);
        u32::from_le_bytes(m.state.mem[a..a + 4].try_into().unwrap())
    };
    assert_eq!(rd(0x180), THS_DORMANT);
    assert_eq!(rd(0x184), WORKER);
    assert_eq!(rd(0x18C), 0x400);
}

/// Waiting on a semaphore nobody can signal stops the run with a
/// deadlock trap instead of spinning (no interrupts exist yet).
#[test]
fn waiting_with_no_runnable_thread_is_a_deadlock() {
    let mut main = Asm::default();
    main.li(A0, DATA)
        .sys(SYS_CREATE_SEMA)
        .mv(A0, V0)
        .sys(SYS_WAIT_SEMA)
        .sys(SYS_EXIT);
    let mut m = machine(&main, &Asm::default(), &data());
    let r = m.run_interp(10_000);
    assert!(
        matches!(
            r.outcome,
            Outcome::Trap {
                code: TRAP_DEADLOCK,
                ..
            }
        ),
        "{r:?}"
    );
}

/// A program without thread calls never creates the thread tables.
#[test]
fn programs_without_threads_are_unaffected() {
    let mut main = Asm::default();
    main.li(A0, 3).sys(SYS_EXIT);
    let mut m = machine(&main, &Asm::default(), &data());
    assert_eq!(m.run_interp(1000).outcome, Outcome::Exited(3));
}

mod interrupts {
    use super::*;
    use pc_port_runtime_ps2::intc::*;

    const T0: u8 = 8;

    fn addiu(rt: u8, rs: u8, imm: i16) -> Op {
        Op::AluImm {
            op: AluImm::Addiu,
            rt,
            rs,
            imm: imm as u16,
        }
    }

    /// handler(cause): counter (DATA+0x108) += 1; iSignalSema(sema at +0x100).
    fn handler() -> Asm {
        let mut h = Asm::default();
        h.mem(Mem::Lw, T0, 0x108).0.push(addiu(T0, T0, 1));
        h.mem(Mem::Sw, T0, 0x108)
            .mem(Mem::Lw, A0, 0x100)
            .sys(SYS_I_SIGNAL_SEMA)
            .0
            .extend([Op::Jr { rs: RA }, NOP]);
        h
    }

    /// Main thread waits three times for a semaphore that only the VBLANK
    /// handler signals: time skips ahead while it waits (idle), the handler
    /// runs once per VSync, and the program exits with the handler's count.
    #[test]
    fn vblank_handler_wakes_a_waiting_thread() {
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, INTC_VBLANK_S)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_VBLANK_S)
            .sys(SYS_ENABLE_INTC);
        for _ in 0..3 {
            main.mem(Mem::Lw, A0, 0x100).sys(SYS_WAIT_SEMA);
        }
        main.mem(Mem::Lw, A0, 0x108).sys(SYS_EXIT);
        let mut m = machine(&main, &handler(), &data());
        let r = m.run_interp(10_000);
        assert_eq!(r.outcome, Outcome::Exited(3), "{r:?}");
        assert_eq!(r.vblanks, 3);
        assert!(
            r.steps < 1_000,
            "waiting must not burn instructions: {}",
            r.steps
        );
        assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    }

    /// Without `_EnableIntc` the handler never runs: the wait is a deadlock.
    #[test]
    fn disabled_cause_does_not_call_its_handler() {
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, INTC_VBLANK_S)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .mem(Mem::Lw, A0, 0x100)
            .sys(SYS_WAIT_SEMA)
            .sys(SYS_EXIT);
        let mut m = machine(&main, &handler(), &data());
        let r = m.run_interp(10_000);
        assert!(
            matches!(
                r.outcome,
                Outcome::Trap {
                    code: TRAP_DEADLOCK,
                    ..
                }
            ),
            "{r:?}"
        );
        assert_eq!(
            r.vblanks,
            u64::from(pc_port_runtime_ps2::MAX_IDLE_EVENTS / 2 + 1)
        );
    }

    /// Busy-wait on GS CSR VSINT (as gsKit's vsync wait does), clear it by
    /// writing 1, wait again; exit with FIELD (toggled twice → 0) + vsyncs.
    #[test]
    fn polling_gs_csr_sees_vsync_after_one_frame() {
        let csr = pc_port_runtime_ps2::devices::GS_CSR;
        let mut main = Asm::default();
        main.li(18, 0); // s2 = vsyncs seen
        for _ in 0..2 {
            main.li(T0, csr);
            let top = main.0.len() as i16;
            main.0.extend([
                Op::Mem {
                    op: Mem::Lw,
                    rt: 9,
                    base: T0,
                    imm: 0,
                },
                Op::AluImm {
                    op: AluImm::Andi,
                    rt: 10,
                    rs: 9,
                    imm: 8,
                },
            ]);
            let here = main.0.len() as i16;
            main.0.extend([
                Op::Br2 {
                    op: pc_port_arch_mips::isa::Br2::Beq,
                    rs: 10,
                    rt: 0,
                    off: top - here - 1,
                },
                NOP,
                addiu(10, 0, 8),
                Op::Mem {
                    op: Mem::Sw,
                    rt: 10,
                    base: T0,
                    imm: 0,
                }, // clear VSINT
                addiu(18, 18, 1),
            ]);
        }
        main.0.extend([
            Op::Mem {
                op: Mem::Lw,
                rt: 9,
                base: T0,
                imm: 0,
            },
            Op::Shift {
                op: pc_port_arch_mips::isa::Shift::Srl,
                rd: A0,
                rt: 9,
                sa: 13,
            },
            Op::Alu3 {
                op: pc_port_arch_mips::isa::Alu3::Addu,
                rd: A0,
                rs: A0,
                rt: 18,
            },
        ]);
        main.sys(SYS_EXIT);
        let mut m = machine(&main, &Asm::default(), &data());
        let r = m.run_interp(3 * VSYNC_INTERVAL);
        assert_eq!(r.outcome, Outcome::Exited(2), "{r:?}");
        assert_eq!(r.vblanks, 2);
        assert!(r.steps > 2 * VSYNC_INTERVAL - 100 && r.steps < 2 * VSYNC_INTERVAL + 1000);
    }

    /// GS FINISH in a GIF packet (D48) raises the GS cause once GS IMR
    /// unmasks it: the handler runs before any VSync and wakes main.
    #[test]
    fn gs_finish_interrupt_runs_the_gs_handler() {
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, INTC_GS)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_GS)
            .sys(SYS_ENABLE_INTC)
            .li(A0, (GS_IMR_RESET & !GS_IMR_FINISHMSK) as u32)
            .sys(SYS_GS_PUT_IMR);
        // GIF DMA (channel 2, normal mode): MADR, QWC 2, CHCR STR | DIR.
        for (off, v) in [(0x10i16, DATA + 0x400), (0x20, 2), (0, 0x101)] {
            main.li(1, 0x1000_A000).li(T0, v).0.push(Op::Mem {
                op: Mem::Sw,
                rt: T0,
                base: 1,
                imm: off,
            });
        }
        main.mem(Mem::Lw, A0, 0x100)
            .sys(SYS_WAIT_SEMA)
            .mem(Mem::Lw, A0, 0x108)
            .sys(SYS_EXIT);
        let mut d = data();
        // GIFtag: NLOOP 1, EOP, NREG 1, A+D; then FINISH (register 0x61).
        d[0x400..0x408].copy_from_slice(&(1u64 | 1 << 15 | 1 << 60).to_le_bytes());
        d[0x408] = 0xE;
        d[0x418] = 0x61;
        let mut m = machine(&main, &handler(), &d);
        let r = m.run_interp(10_000);
        assert_eq!(r.outcome, Outcome::Exited(1), "{r:?}");
        assert_eq!(r.vblanks, 0);
    }

    /// Starts an empty normal-mode GIF DMA (QWC 0) from the main thread.
    fn start_gif_dma(a: &mut Asm) {
        a.li(1, 0x1000_A000).li(T0, 0x101); // CHCR: STR | DIR
        a.0.push(Op::Mem {
            op: Mem::Sw,
            rt: T0,
            base: 1,
            imm: 0,
        });
    }

    /// The program waits for a semaphore that only its DMAC handler for the
    /// GIF channel signals (D55): the handler runs when the DMA completes,
    /// stores its a0 (the channel) at DATA+0x10C, and the kernel then
    /// acknowledges D_STAT CIS. Without `_EnableDmac` the program does not
    /// wait. Exit code = handler count + (D_STAT & 4).
    fn dma_program(enable: bool) -> Machine {
        use pc_port_runtime_ps2::hle::{SYS_ADD_DMAC_HANDLER, SYS_ENABLE_DMAC};
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, 2)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_DMAC_HANDLER);
        if enable {
            main.li(A0, 2).sys(SYS_ENABLE_DMAC);
        }
        start_gif_dma(&mut main);
        if enable {
            main.mem(Mem::Lw, A0, 0x100).sys(SYS_WAIT_SEMA);
        }
        main.li(1, 0x1000_E010);
        main.0.extend([
            Op::Mem {
                op: Mem::Lw,
                rt: S0,
                base: 1,
                imm: 0,
            },
            Op::AluImm {
                op: AluImm::Andi,
                rt: S0,
                rs: S0,
                imm: 4,
            },
        ]);
        main.mem(Mem::Lw, A0, 0x108);
        main.0.push(Op::Alu3 {
            op: pc_port_arch_mips::isa::Alu3::Addu,
            rd: A0,
            rs: A0,
            rt: S0,
        });
        main.sys(SYS_EXIT);
        let mut h = Asm::default();
        h.mem(Mem::Sw, A0, 0x10C);
        h.0.extend(handler().0);
        machine(&main, &h, &data())
    }

    fn word(m: &Machine, addr: u32) -> u32 {
        let a = addr as usize;
        u32::from_le_bytes(m.state.mem[a..a + 4].try_into().unwrap())
    }

    #[test]
    fn dma_end_runs_the_enabled_dmac_handler() {
        let mut m = dma_program(true);
        let r = m.run_interp(10_000);
        assert_eq!(r.outcome, Outcome::Exited(1), "{r:?}");
        assert_eq!(word(&m, DATA + 0x10C), 2, "handler a0 = channel");
        assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    }

    /// Without `_EnableDmac` the handler never runs and D_STAT CIS stays set
    /// for polling code.
    #[test]
    fn dma_end_without_enable_dmac_calls_nothing() {
        let mut m = dma_program(false);
        let r = m.run_interp(10_000);
        assert_eq!(r.outcome, Outcome::Exited(4), "{r:?}");
        assert_eq!(word(&m, DATA + 0x10C), 0);
    }
    /// Handler printing the 2-byte string at DATA+`str_off`, signalling the
    /// semaphore, and returning `ret`.
    fn print_handler(str_off: u32, ret: u32) -> Asm {
        let mut h = Asm::default();
        h.print(str_off)
            .mem(Mem::Lw, A0, 0x100)
            .sys(SYS_I_SIGNAL_SEMA)
            .li(V0, ret)
            .0
            .extend([Op::Jr { rs: RA }, NOP]);
        h
    }

    /// Two VBLANK_S handlers: A (at WORKER, "M1") and B (at WORKER+0x80,
    /// "W1"). B is added first at the back (`next` = -1), then A with
    /// `a_next`; main waits for `signals` semaphore signals.
    fn run_two_handlers(a_next: u32, a_ret: u32, signals: usize) -> String {
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, INTC_VBLANK_S)
            .li(A1, WORKER + 0x80)
            .li(6, u32::MAX)
            .sys(SYS_ADD_INTC_HANDLER)
            .mv(S0, V0)
            .li(A0, INTC_VBLANK_S)
            .li(A1, WORKER)
            .li(6, a_next)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_VBLANK_S)
            .sys(SYS_ENABLE_INTC);
        for _ in 0..signals {
            main.mem(Mem::Lw, A0, 0x100).sys(SYS_WAIT_SEMA);
        }
        main.li(A0, 0).sys(SYS_EXIT);
        let mut worker = print_handler(0x200, a_ret);
        worker.0.resize(0x80 / 4, NOP);
        worker.0.extend(print_handler(0x204, 0).0);
        let mut m = machine(&main, &worker, &data());
        let r = m.run_interp(100_000);
        assert_eq!(r.outcome, Outcome::Exited(0), "{r:?}");
        String::from_utf8_lossy(&r.stdout).into_owned()
    }

    /// `next` = 0 puts a handler in front of the chain, -1 behind it.
    #[test]
    fn intc_handler_next_selects_the_chain_position() {
        assert_eq!(run_two_handlers(0, 0, 2), "M1W1"); // A in front
        assert_eq!(run_two_handlers(u32::MAX, 0, 2), "W1M1"); // A behind B
    }

    /// A handler returning a negative value ends the chain for that
    /// interrupt; positive values (even with the sign bit clear, e.g.
    /// 0x76543210) do not.
    #[test]
    fn negative_handler_return_cancels_the_rest_of_the_chain() {
        assert_eq!(run_two_handlers(0, 0x7654_3210, 2), "M1W1");
        assert_eq!(run_two_handlers(0, 0x89AB_CDEF, 2), "M1M1");
        assert_eq!(run_two_handlers(0, u32::MAX, 2), "M1M1");
    }

    /// While the program has interrupts disabled (DI, D119) VSyncs still
    /// happen (GS CSR VSINT is polled twice) but the VBLANK handler waits;
    /// EI runs it once — one pending cause, not one call per VSync — and
    /// its iSignalSema lets main through. Exit: count seen under DI × 256
    /// + count after EI.
    #[test]
    fn di_holds_back_handlers_until_ei() {
        let csr = pc_port_runtime_ps2::devices::GS_CSR;
        let mut main = Asm::default();
        main.li(A0, DATA)
            .sys(SYS_CREATE_SEMA)
            .mem(Mem::Sw, V0, 0x100)
            .li(A0, INTC_VBLANK_S)
            .li(A1, WORKER)
            .li(6, 0)
            .sys(SYS_ADD_INTC_HANDLER)
            .li(A0, INTC_VBLANK_S)
            .sys(SYS_ENABLE_INTC);
        main.0.push(Op::Di);
        for _ in 0..2 {
            main.li(T0, csr);
            let top = main.0.len() as i16;
            main.0.extend([
                Op::Mem {
                    op: Mem::Lw,
                    rt: 9,
                    base: T0,
                    imm: 0,
                },
                Op::AluImm {
                    op: AluImm::Andi,
                    rt: 10,
                    rs: 9,
                    imm: 8,
                },
            ]);
            let here = main.0.len() as i16;
            main.0.extend([
                Op::Br2 {
                    op: pc_port_arch_mips::isa::Br2::Beq,
                    rs: 10,
                    rt: 0,
                    off: top - here - 1,
                },
                NOP,
                addiu(10, 0, 8),
                Op::Mem {
                    op: Mem::Sw,
                    rt: 10,
                    base: T0,
                    imm: 0,
                }, // clear VSINT
            ]);
        }
        main.mem(Mem::Lw, S0, 0x108);
        main.0.push(Op::Ei);
        main.mem(Mem::Lw, A0, 0x100).sys(SYS_WAIT_SEMA);
        main.mem(Mem::Lw, A0, 0x108);
        main.0.extend([
            Op::Shift {
                op: pc_port_arch_mips::isa::Shift::Sll,
                rd: S0,
                rt: S0,
                sa: 8,
            },
            Op::Alu3 {
                op: pc_port_arch_mips::isa::Alu3::Addu,
                rd: A0,
                rs: A0,
                rt: S0,
            },
        ]);
        main.sys(SYS_EXIT);
        let mut m = machine(&main, &handler(), &data());
        let r = m.run_interp(4 * VSYNC_INTERVAL);
        assert_eq!(r.outcome, Outcome::Exited(1), "{r:?}");
        assert_eq!(r.vblanks, 2);
    }
}

/// A started thread runs with the boot COP0 Status, interrupts enabled
/// (D119), not with an all-zero register file; a DI in one thread does not
/// leak into another (Status is part of the thread context).
#[test]
fn started_thread_has_user_status_with_interrupts_enabled() {
    let mut main = Asm::default();
    main.0.push(Op::Di); // main's own critical section
    main.li(A0, DATA + 0x40)
        .sys(SYS_CREATE_THREAD)
        .mv(A0, V0)
        .li(A1, 0)
        .sys(SYS_START_THREAD)
        .li(A0, 0)
        .li(A1, 1)
        .sys(SYS_CHANGE_THREAD_PRIORITY) // → the worker runs and returns
        .mem(Mem::Lw, A0, 0x104);
    main.0.push(Op::Mfc0 { rt: S0, rd: 12 });
    main.mem(Mem::Sw, S0, 0x108).sys(SYS_EXIT);

    let mut worker = Asm::default();
    worker.0.push(Op::Mfc0 { rt: S0, rd: 12 });
    worker
        .mem(Mem::Sw, S0, 0x104)
        .0
        .extend([Op::Jr { rs: RA }, NOP]);

    let mut m = machine(&main, &worker, &data());
    let r = m.run_interp(100_000);
    let status = pc_port_runtime_ps2::INITIAL_STATUS;
    assert_eq!(r.outcome, Outcome::Exited(status as i32), "{r:?}");
    let a = DATA as usize + 0x108;
    let main_status = u32::from_le_bytes(m.state.mem[a..a + 4].try_into().unwrap());
    assert_eq!(main_status, status & !pc_port_arch_mips::STATUS_EIE);
}
