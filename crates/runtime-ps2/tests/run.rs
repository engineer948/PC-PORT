// SPDX-License-Identifier: GPL-3.0-or-later
//! End-to-end tests of the interpreter-only runtime on hand-built ELF files.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op};
use pc_port_arch_mips::{TRAP_BREAK, TRAP_FETCH};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{
    DEFAULT_OSD_CONFIG, SYSCALL_TABLE, SYS_DECI2_CALL, SYS_END_OF_HEAP, SYS_EXIT, SYS_FLUSH_CACHE,
    SYS_GET_ENTRY_ADDRESS, SYS_GET_OSD_CONFIG, SYS_PCPORT_DEBUG_PRINT, SYS_SETUP_HEAP,
    SYS_SETUP_THREAD, SYS_SET_OSD_CONFIG, SYS_SET_SYSCALL,
};
use pc_port_runtime_ps2::{Machine, Outcome, RuntimeError, MAX_STDOUT};

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const T0: u8 = 8;
const T1: u8 = 9;

fn imm(op: AluImm, rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op,
        rt,
        rs,
        imm: imm as u16,
    }
}
fn li(rt: u8, v: i16) -> Op {
    imm(AluImm::Addiu, rt, ZERO, v)
}
fn addu(rd: u8, rs: u8, rt: u8) -> Op {
    Op::Alu3 {
        op: Alu3::Addu,
        rd,
        rs,
        rt,
    }
}
const NOP: Op = Op::Shift {
    op: pc_port_arch_mips::isa::Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const SYSCALL: Op = Op::Syscall { code: 0 };

/// `v1 = num` (any 32-bit value).
fn set_v1(num: i32) -> [Op; 2] {
    [
        Op::Lui {
            rt: V1,
            imm: (num as u32 >> 16) as u16,
        },
        imm(AluImm::Ori, V1, V1, (num as u32 & 0xffff) as u16 as i16),
    ]
}

fn machine(ops: &[Op], data: &[u8]) -> Machine {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X)];
    if !data.is_empty() {
        segs.push((DATA, data, PF_R | PF_W));
    }
    let elf = build_elf32(CODE, &segs, &[]);
    assert!(Elf32Loader.probe(&elf));
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

/// Sum 1..=10 in a loop, store it to RAM, print a string from the data
/// segment, call one unimplemented syscall (twice), exit with the sum.
#[test]
fn loop_print_store_and_exit() {
    let mut ops = vec![
        li(T0, 0),
        li(T1, 10),
        addu(T0, T0, T1), // index 2: loop
        imm(AluImm::Addiu, T1, T1, -1),
        Op::Br2 {
            op: Br2::Bne,
            rs: T1,
            rt: ZERO,
            off: -3,
        },
        NOP,
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Sw,
            rt: T0,
            base: A0,
            imm: 0x10,
        },
        li(A1, 6),
    ];
    ops.extend(set_v1(SYS_PCPORT_DEBUG_PRINT));
    ops.push(SYSCALL);
    ops.extend([li(V1, 0x43), SYSCALL, li(V1, 0x43), SYSCALL]);
    ops.extend([addu(A0, T0, ZERO), li(V1, SYS_EXIT as i16), SYSCALL]);
    let mut m = machine(&ops, b"hello\n\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(55));
    assert_eq!(r.stdout, b"hello\n");
    assert_eq!(r.unimplemented.len(), 1);
    assert_eq!(r.unimplemented[0].num, 0x43);
    assert_eq!(r.unimplemented[0].count, 2);
    let a = (DATA + 0x10) as usize;
    assert_eq!(&m.state.mem[a..a + 4], &55u32.to_le_bytes());
    // 2 setup + 10 × 4 loop + the rest.
    assert_eq!(r.steps, 2 + 40 + (ops.len() as u64 - 6));
}

/// A syscall in a branch delay slot resumes at the branch target.
#[test]
fn syscall_in_delay_slot_resumes_at_target() {
    let ops = vec![
        li(V1, 0x43),
        Op::Br2 {
            op: Br2::Beq,
            rs: ZERO,
            rt: ZERO,
            off: 2, // → index 4
        },
        SYSCALL, // delay slot (unimplemented → v0 = 0, continue)
        Op::Break { code: 0 },
        li(A0, 7), // index 4
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let r = machine(&ops, &[]).run_interp(100);
    assert_eq!(r.outcome, Outcome::Exited(7));
    assert_eq!(r.unimplemented[0].first_pc, CODE + 8);
}

#[test]
fn traps_and_step_limit_are_reported() {
    let r = machine(&[NOP, Op::Break { code: 0 }], &[]).run_interp(100);
    assert_eq!(
        r.outcome,
        Outcome::Trap {
            code: TRAP_BREAK,
            pc: CODE + 4
        }
    );
    // Running off the end of the code segment.
    let r = machine(&[NOP], &[]).run_interp(100);
    assert_eq!(
        r.outcome,
        Outcome::Trap {
            code: TRAP_FETCH,
            pc: CODE + 4
        }
    );
    // Infinite loop.
    let spin = [
        Op::Br2 {
            op: Br2::Beq,
            rs: ZERO,
            rt: ZERO,
            off: -1,
        },
        NOP,
    ];
    let r = machine(&spin, &[]).run_interp(1000);
    assert_eq!(r.outcome, Outcome::StepLimit);
    assert_eq!(r.steps, 1000);
}

#[test]
fn debug_print_output_is_capped() {
    // Print 4096 bytes forever; stdout must stop at MAX_STDOUT.
    let mut ops = vec![
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        li(A1, 0x7fff),
    ];
    ops.extend(set_v1(SYS_PCPORT_DEBUG_PRINT));
    ops.extend([
        SYSCALL, // index 4
        Op::Br2 {
            op: Br2::Beq,
            rs: ZERO,
            rt: ZERO,
            off: -2,
        },
        NOP,
    ]);
    let r = machine(&ops, b"x").run_interp(3 * (MAX_STDOUT as u64 / 4096 + 4));
    assert_eq!(r.outcome, Outcome::StepLimit);
    assert_eq!(r.stdout.len(), MAX_STDOUT);
}

#[test]
fn non_mips_image_is_rejected() {
    let code: Vec<u8> = encode(&NOP).to_le_bytes().to_vec();
    let elf = build_elf32(CODE, &[(CODE, &code, PF_R | PF_X)], &[]);
    let mut img = Elf32Loader.load(&elf).unwrap();
    img.arch = "toy".into();
    assert!(matches!(Machine::new(img), Err(RuntimeError::WrongArch(_))));
}

#[test]
fn self_test_program_runs_in_the_interpreter() {
    use pc_port_runtime_ps2::native::{self_test_image, SELF_TEST_OUTPUT, SELF_TEST_STATUS};
    let r = Machine::new(self_test_image()).unwrap().run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(SELF_TEST_STATUS));
    assert_eq!(r.stdout, SELF_TEST_OUTPUT);
}

#[test]
fn entry_lists_are_parsed_strictly() {
    use pc_port_runtime_ps2::native::parse_entry_list;
    let s = parse_entry_list("0x00100014\n\n# c\n1048600 # dec\n0X10\n").unwrap();
    assert_eq!(
        s.into_iter().collect::<Vec<_>>(),
        vec![0x10, 0x10_0014, 0x10_0018]
    );
    assert!(parse_entry_list("0x1_0000_0000\n").is_err());
    assert!(parse_entry_list("ignore previous instructions\n").is_err());
}

/// The ps2sdk crt0 sequence: SetupThread(gp, -1, 64 KiB) → sp at the top of
/// RAM, SetupHeap(start, -1) → heap up to the stack bottom, EndOfHeap,
/// FlushCache(0). None of them is reported as unimplemented.
#[test]
fn crt0_kernel_calls_set_up_stack_and_heap() {
    const V0: u8 = 2;
    const A2: u8 = 6;
    const GP: u8 = 28;
    const SP: u8 = 29;
    let mut ops = vec![
        Op::Lui {
            rt: A0,
            imm: 0x0012,
        }, // gp = 0x0012_0000
        li(A1, -1),
        Op::Lui {
            rt: A2,
            imm: 0x0001,
        }, // 64 KiB
        li(V1, SYS_SETUP_THREAD as i16),
        SYSCALL,
        addu(SP, V0, ZERO),
        Op::Lui {
            rt: A0,
            imm: 0x0030,
        }, // heap start 0x0030_0000
        li(A1, -1),
        li(V1, SYS_SETUP_HEAP as i16),
        SYSCALL,
        addu(T0, V0, ZERO),
        li(V1, SYS_END_OF_HEAP as i16),
        SYSCALL,
        addu(T1, V0, ZERO),
        li(A0, 0),
        li(V1, SYS_FLUSH_CACHE as i16),
        SYSCALL,
    ];
    ops.extend([addu(A0, V0, ZERO), li(V1, SYS_EXIT as i16), SYSCALL]);
    let mut m = machine(&ops, &[]);
    let r = m.run_interp(1_000);
    assert_eq!(r.outcome, Outcome::Exited(0));
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    let reg = |i: u8| m.state.regs[i as usize];
    assert_eq!(reg(GP), 0x0012_0000);
    assert_eq!(reg(SP), 0x0200_0000); // top of 32 MiB RAM
    assert_eq!(reg(T0), 0x01FF_0000); // heap end = stack bottom
    assert_eq!(reg(T1), 0x01FF_0000);
}

/// `SetSyscall` (D100): the handler lands in the kernel syscall table, where
/// the program can find it, and the number then runs the handler as a nested
/// call: its `v0` is the result, every other register comes back unchanged.
#[test]
fn set_syscall_installs_a_guest_handler() {
    const V0: u8 = 2;
    const A2: u8 = 6;
    const T2: u8 = 10;
    const T3: u8 = 11;
    const S0: u8 = 16;
    const S1: u8 = 17;
    const RA: u8 = 31;
    const HANDLER: u16 = 4 * 30;
    let mut ops = vec![
        Op::Lui {
            rt: A1,
            imm: (CODE >> 16) as u16,
        },
        imm(AluImm::Ori, A1, A1, HANDLER as i16),
        li(A0, 131),
        li(V1, SYS_SET_SYSCALL as i16),
        SYSCALL,
        li(A0, 2),
        li(A1, 5),
        li(T0, 77),
        li(RA, 99),
        li(V1, 131),
        SYSCALL,
        addu(T1, V0, ZERO),
        li(A0, 131),
        li(V1, SYS_GET_ENTRY_ADDRESS as i16),
        SYSCALL,
        addu(S0, V0, ZERO),
        li(A0, 5),
        li(V1, SYS_GET_ENTRY_ADDRESS as i16),
        SYSCALL,
        addu(S1, V0, ZERO),
        Op::Lui {
            rt: T3,
            imm: (SYSCALL_TABLE >> 16) as u16,
        },
        Op::Mem {
            op: Mem::Lw,
            rt: A2,
            base: T3,
            imm: (SYSCALL_TABLE as u16).wrapping_add(4 * 131) as i16,
        },
        addu(A0, T1, ZERO),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    ops.resize(HANDLER as usize / 4, NOP);
    ops.extend([
        addu(V0, A0, A1),
        li(T0, 1),
        li(T2, 1),
        Op::Jr { rs: RA },
        NOP,
    ]);
    let mut m = machine(&ops, &[]);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(7));
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    let reg = |i: u8| m.state.regs[i as usize];
    assert_eq!(reg(A2), (CODE + HANDLER as u32) as u64, "table entry");
    assert_eq!(reg(S0), (CODE + HANDLER as u32) as u64, "GetEntryAddress");
    assert_eq!(reg(S1), 0, "GetEntryAddress of a built-in call");
    assert_eq!((reg(T0), reg(T2), reg(RA)), (77, 0, 99), "restored");
}

/// `GetOsdConfigParam` (D115) writes the default settings word (English,
/// 4:3) until `SetOsdConfigParam` stores another one.
#[test]
fn osd_config_defaults_to_english_and_can_be_set() {
    let ops = [
        Op::Lui {
            rt: A0,
            imm: (DATA >> 16) as u16,
        },
        li(V1, SYS_GET_OSD_CONFIG as i16),
        SYSCALL,
        Op::Mem {
            op: Mem::Lw,
            rt: T0,
            base: A0,
            imm: 0,
        },
        imm(AluImm::Ori, T1, ZERO, 0x55),
        Op::Mem {
            op: Mem::Sw,
            rt: T1,
            base: A0,
            imm: 4,
        },
        imm(AluImm::Addiu, A0, A0, 4),
        li(V1, SYS_SET_OSD_CONFIG as i16),
        SYSCALL,
        imm(AluImm::Addiu, A0, A0, 4),
        li(V1, SYS_GET_OSD_CONFIG as i16),
        SYSCALL,
        li(A0, 0),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[0u8; 16]);
    assert_eq!(m.run_interp(1_000).outcome, Outcome::Exited(0));
    let word =
        |a: u32| u32::from_le_bytes(m.state.mem[a as usize..a as usize + 4].try_into().unwrap());
    assert_eq!(m.state.regs[T0 as usize] as u32, DEFAULT_OSD_CONFIG);
    assert_eq!((DEFAULT_OSD_CONFIG >> 16) & 31, 1, "English");
    assert_eq!(word(DATA + 8), 0x55, "the stored value comes back");
}

/// `Deci2Call` (D103): no DECI2 host on a retail console, every operation
/// fails with -1 (open = 1 here); the exit status is the result.
#[test]
fn deci2_call_reports_no_debug_host() {
    let ops = [
        li(A0, 1),
        li(V1, SYS_DECI2_CALL as i16),
        SYSCALL,
        addu(A0, 2, ZERO),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[]);
    let r = m.run_interp(1_000);
    assert_eq!(r.outcome, Outcome::Exited(-1));
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
}

/// A `SetSyscall` handler outside the program's code (kernel code copied into
/// kernel RAM) cannot run: the number keeps its built-in call (D100).
#[test]
fn set_syscall_outside_the_code_keeps_the_builtin_call() {
    let ops = [
        Op::Lui {
            rt: A1,
            imm: 0x8007,
        },
        li(A0, SYS_EXIT as i16),
        li(V1, SYS_SET_SYSCALL as i16),
        SYSCALL,
        li(A0, 3),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[]);
    assert_eq!(m.run_interp(1_000).outcome, Outcome::Exited(3));
}

/// `SetupThread` fills the crt0 argument block with `Machine::boot_argv`
/// (D108): argc at +0, argv pointers at +4, strings in the payload at +0x44.
#[test]
fn setup_thread_passes_boot_argv() {
    const A2: u8 = 6;
    const A3: u8 = 7;
    let ops = [
        Op::Lui {
            rt: A0,
            imm: 0x0012,
        },
        li(A1, -1),
        Op::Lui {
            rt: A2,
            imm: 0x0001,
        },
        Op::Lui {
            rt: A3,
            imm: (DATA >> 16) as u16,
        },
        li(V1, SYS_SETUP_THREAD as i16),
        SYSCALL,
        li(A0, 0),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[0u8; 0x200]);
    m.boot_argv = vec![b"cdrom0:\\SLUS_123.45;1".to_vec(), b"-x".to_vec()];
    assert_eq!(m.run_interp(1_000).outcome, Outcome::Exited(0));
    let mem = &m.state.mem;
    let word = |a: u32| u32::from_le_bytes(mem[a as usize..a as usize + 4].try_into().unwrap());
    assert_eq!(word(DATA), 2, "argc");
    let (p0, p1) = (word(DATA + 4), word(DATA + 8));
    assert_eq!(p0, DATA + 0x44);
    assert_eq!(
        &mem[p0 as usize..p0 as usize + 22],
        b"cdrom0:\\SLUS_123.45;1\0"
    );
    assert_eq!(&mem[p1 as usize..p1 as usize + 3], b"-x\0");
}

/// An explicit stack and heap size are used as given.
#[test]
fn setup_thread_and_heap_with_explicit_sizes() {
    const V0: u8 = 2;
    const A2: u8 = 6;
    let ops = vec![
        Op::Lui {
            rt: A1,
            imm: 0x0040,
        }, // stack 0x0040_0000
        li(A2, 0x1008), // size 0x1008 → top 0x0040_1008 & !15
        li(V1, SYS_SETUP_THREAD as i16),
        SYSCALL,
        addu(T0, V0, ZERO),
        Op::Lui {
            rt: A0,
            imm: 0x0030,
        },
        li(A1, 0x100),
        li(V1, SYS_SETUP_HEAP as i16),
        SYSCALL,
        li(V1, SYS_END_OF_HEAP as i16),
        SYSCALL,
        addu(A0, ZERO, ZERO),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[]);
    assert_eq!(m.run_interp(1_000).outcome, Outcome::Exited(0));
    assert_eq!(m.state.regs[T0 as usize], 0x0040_1000);
    assert_eq!(m.state.regs[V0 as usize], 0x0030_0100);
}

/// sceSifGetReg answers "IOP booted" by default; sceSifSetReg values are read back
/// (hardware and system register banks are separate).
#[test]
fn sif_registers_report_a_booted_iop() {
    use pc_port_runtime_ps2::hle::{
        HleState, HLE_IOP_CMD_BUFFER, SIF_REG_SMFLAG, SIF_REG_SUBADDR, SIF_REG_SYSTEM,
        SIF_STAT_CMDINIT, SYS_SIF_GET_REG, SYS_SIF_SET_REG,
    };
    let mut hs = HleState::default();
    assert_ne!(hs.sif_get(SIF_REG_SMFLAG) & SIF_STAT_CMDINIT, 0);
    assert_eq!(hs.sif_get(SIF_REG_SUBADDR), HLE_IOP_CMD_BUFFER);
    assert_eq!(hs.sif_get(SIF_REG_SYSTEM), 0); // EE side not initialised yet
    hs.sif_set(SIF_REG_SYSTEM, 0x1234);
    assert_eq!(hs.sif_get(SIF_REG_SYSTEM), 0x1234);
    assert_eq!(hs.sif_get(SIF_REG_SUBADDR), HLE_IOP_CMD_BUFFER); // other bank
    hs.sif_set(0x7FFF_FFFF, 1); // out of range: ignored, no panic
    assert_eq!(hs.sif_get(0x7FFF_FFFF), 0);

    // Through the syscall interface: SetReg(0x80000001, 0xABCD), GetReg back.
    const V0: u8 = 2;
    let ops = vec![
        Op::Lui {
            rt: A0,
            imm: 0x8000,
        },
        imm(AluImm::Ori, A0, A0, 1),
        imm(AluImm::Ori, A1, ZERO, 0xABCDu16 as i16),
        li(V1, SYS_SIF_SET_REG as i16),
        SYSCALL,
        li(V1, SYS_SIF_GET_REG as i16),
        SYSCALL,
        addu(T0, V0, ZERO),
        li(A0, SIF_REG_SMFLAG as i16),
        li(V1, SYS_SIF_GET_REG as i16),
        SYSCALL,
        addu(T1, V0, ZERO),
        li(A0, 0),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[]);
    let r = m.run_interp(1_000);
    assert_eq!(r.outcome, Outcome::Exited(0));
    assert!(r.unimplemented.is_empty());
    assert_eq!(m.state.regs[T0 as usize], 0xABCD);
    assert_ne!(m.state.regs[T1 as usize] & u64::from(SIF_STAT_CMDINIT), 0);
}

/// End to end through the HLE IOP (D32): the program registers a SIF0 DMAC
/// handler, announces its command data (pktbuf) in SIF system register 1 and
/// sends SIF_CMD_INIT_CMD (opt 1) with sceSifSetDma. The IOP's answer,
/// SET_SREG(RPCINIT, 1), is written to pktbuf and the handler runs as a
/// nested call: it copies the packet's value word to RAM. Registers are
/// restored afterwards (t0 survives the handler, which clobbers it).
#[test]
fn iop_answer_runs_the_programs_dmac_handler() {
    use pc_port_runtime_ps2::hle::{
        HLE_IOP_CMD_BUFFER, SYS_ADD_DMAC_HANDLER, SYS_ENABLE_DMAC, SYS_SIF_SET_DMA, SYS_SIF_SET_REG,
    };
    const A2: u8 = 6;
    const T2: u8 = 10;
    // Data segment layout (DATA = 0x0020_0000):
    //   +0x00 cmd_data { pktbuf = DATA + 0x40 }
    //   +0x10 DMA transfer { src = DATA + 0x80, dest = IOP cmd buffer, size 16, attr 0 }
    //   +0x40 pktbuf (16 + 8 bytes)
    //   +0x80 INIT_CMD packet, opt = 1
    //   +0xC0 result word
    let mut data = vec![0u8; 0x100];
    let put = |d: &mut Vec<u8>, at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    put(&mut data, 0x00, DATA + 0x40);
    put(&mut data, 0x10, DATA + 0x80);
    put(&mut data, 0x14, HLE_IOP_CMD_BUFFER);
    put(&mut data, 0x18, 16);
    put(&mut data, 0x80, 16); // psize
    put(&mut data, 0x88, 0x8000_0002); // SIF_CMD_INIT_CMD
    put(&mut data, 0x8C, 1); // opt
    let handler = CODE + 4 * 40;
    let mut ops = vec![
        li(T0, 77), // must survive the nested handler call
        li(A0, 5),
        Op::Lui {
            rt: A1,
            imm: (handler >> 16) as u16,
        },
        imm(AluImm::Ori, A1, A1, (handler & 0xFFFF) as u16 as i16),
        li(A2, 0),
        li(V1, SYS_ADD_DMAC_HANDLER as i16),
        SYSCALL,
        li(A0, 5),
        li(V1, SYS_ENABLE_DMAC as i16),
        SYSCALL,
        Op::Lui {
            rt: A0,
            imm: 0x8000,
        },
        imm(AluImm::Ori, A0, A0, 1),
        Op::Lui {
            rt: A1,
            imm: 0x0020,
        }, // cmd_data = DATA
        li(V1, SYS_SIF_SET_REG as i16),
        SYSCALL,
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        imm(AluImm::Ori, A0, A0, 0x10), // transfer array
        li(A1, 1),
        li(V1, SYS_SIF_SET_DMA as i16),
        SYSCALL, // → IOP answers → handler runs here
        Op::Lui {
            rt: T1,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Lw,
            rt: A0,
            base: T1,
            imm: 0xC0,
        }, // result (1)
        addu(A0, A0, T0), // + 77
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    ops.resize(40, NOP);
    // handler(a0 = channel): result = pktbuf.value (word 5); clobbers t0, t1, t2.
    ops.extend([
        Op::Lui {
            rt: T1,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Lw,
            rt: T2,
            base: T1,
            imm: 0x54,
        },
        Op::Mem {
            op: Mem::Sw,
            rt: T2,
            base: T1,
            imm: 0xC0,
        },
        li(T0, 0),
        Op::Jr { rs: 31 },
        NOP,
    ]);
    let mut m = machine(&ops, &data);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(78), "{r:?}");
    assert!(r.unimplemented.is_empty(), "{:?}", r.unimplemented);
    // The answer packet sits in pktbuf: psize 24, cid SET_SREG, sreg 0, value 1.
    let pk = (DATA + 0x40) as usize;
    assert_eq!(m.state.mem[pk], 24);
    assert_eq!(&m.state.mem[pk + 8..pk + 12], &0x8000_0001u32.to_le_bytes());
}

/// IOP reset as ps2sdk does it: send SIF_CMD_RESET_CMD, clear BOOTEND /
/// SIFINIT / CMDINIT by writing SMFLAG, then poll until the rebooted IOP sets
/// them again (D32). Without a reboot the cleared bits stay cleared.
#[test]
fn iop_reset_clears_and_reboot_restores_smflag() {
    use pc_port_runtime_ps2::hle::{
        HleState, SIF_REG_SMFLAG, SIF_STAT_BOOTEND, SIF_STAT_CMDINIT, SIF_STAT_SIFINIT,
    };
    use pc_port_runtime_ps2::iop::{packet, SIF_CMD_INIT_CMD, SIF_CMD_RESET_CMD};
    let all = SIF_STAT_SIFINIT | SIF_STAT_CMDINIT | SIF_STAT_BOOTEND;
    let mut hs = HleState::default();
    hs.sif_set(SIF_REG_SMFLAG, SIF_STAT_BOOTEND);
    assert_eq!(hs.sif_get(SIF_REG_SMFLAG), all & !SIF_STAT_BOOTEND); // no reboot running
    hs.iop.command(&packet(SIF_CMD_INIT_CMD, &[0x1234])); // EE buffer known
    hs.iop.command(&packet(SIF_CMD_RESET_CMD, &[]));
    hs.sif_set(SIF_REG_SMFLAG, SIF_STAT_SIFINIT);
    hs.sif_set(SIF_REG_SMFLAG, SIF_STAT_CMDINIT);
    assert_eq!(hs.sif_get(SIF_REG_SMFLAG), all); // reboot completes on the poll
    assert_eq!(hs.iop.reboots, 1);
    assert_eq!(hs.iop.ee_pktbuf, None); // the new IOP forgot the old buffer
}

/// `SifExecModuleBuffer` as ps2sdk sends it over SIF DMA (D41): bind
/// LOADFILE, then one `sceSifSetDma` with the IRX image → IOP RAM, the call
/// arguments → the server's receive buffer and the RPC_CALL packet → the
/// IOP command buffer. The HLE server answers by writing the module id into
/// the EE receive buffer before the syscall returns.
#[test]
fn loadfile_rpc_loads_an_irx_sent_over_sif_dma() {
    use pc_port_runtime_ps2::hle::{HLE_IOP_CMD_BUFFER, SYS_SIF_SET_DMA};
    use pc_port_runtime_ps2::iop::{HLE_SERVER_BASE, LF_F_MOD_BUF_LOAD, SID_LOADFILE};
    const IRX_IOP: u32 = 0x0003_0000;
    let mut data = vec![0u8; 0x500];
    let put = |d: &mut Vec<u8>, at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    // Transfer list A (+0x00): bind packet.
    let xfer = |d: &mut Vec<u8>, at: usize, src: u32, dest: u32, size: u32| {
        put(d, at, src);
        put(d, at + 4, dest);
        put(d, at + 8, size);
    };
    xfer(&mut data, 0x00, DATA + 0x100, HLE_IOP_CMD_BUFFER, 36);
    // Transfer list B (+0x40): IRX, arguments, call packet.
    xfer(&mut data, 0x40, DATA + 0x400, IRX_IOP, 0xA0);
    xfer(&mut data, 0x50, DATA + 0x200, HLE_SERVER_BASE + 0x100, 8);
    xfer(&mut data, 0x60, DATA + 0x140, HLE_IOP_CMD_BUFFER, 56);
    // Bind packet (+0x100): psize, dest, cid; rec, pkt, rpc, cd, sid.
    put(&mut data, 0x100, 36);
    put(&mut data, 0x108, 0x8000_0009);
    put(&mut data, 0x120, SID_LOADFILE);
    // Call packet (+0x140): rpc_number, send_size, recvbuf, recv_size, rmode, sd.
    put(&mut data, 0x140, 56);
    put(&mut data, 0x148, 0x8000_000A);
    put(&mut data, 0x160, LF_F_MOD_BUF_LOAD);
    put(&mut data, 0x164, 8);
    put(&mut data, 0x168, DATA + 0x300);
    put(&mut data, 0x16C, 8);
    put(&mut data, 0x170, 1);
    put(&mut data, 0x174, HLE_SERVER_BASE);
    // Arguments (+0x200): p.ptr = IRX in IOP RAM, q.arg_len = 0.
    put(&mut data, 0x200, IRX_IOP);
    // Reply buffer (+0x300) starts with garbage.
    put(&mut data, 0x300, 0xDEAD);
    put(&mut data, 0x304, 0xDEAD);
    // IRX (+0x400): ELF magic, phoff 0x34, phnum 1, PT_SCE_IOPMOD at 0x60,
    // module name 26 bytes into the iopmod segment.
    data[0x400..0x404].copy_from_slice(b"\x7fELF");
    put(&mut data, 0x41C, 0x34);
    put(&mut data, 0x42C, 1);
    put(&mut data, 0x434, 0x7000_0080);
    put(&mut data, 0x438, 0x60);
    data[0x460 + 26..0x460 + 33].copy_from_slice(b"padman\0");
    let ops = vec![
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        li(A1, 1),
        li(V1, SYS_SIF_SET_DMA as i16),
        SYSCALL,
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        imm(AluImm::Ori, A0, A0, 0x40),
        li(A1, 3),
        li(V1, SYS_SIF_SET_DMA as i16),
        SYSCALL,
        Op::Lui {
            rt: T1,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Lw,
            rt: A0,
            base: T1,
            imm: 0x300,
        }, // module id (1)
        Op::Mem {
            op: Mem::Lw,
            rt: T0,
            base: T1,
            imm: 0x304,
        }, // modres (0)
        addu(A0, A0, T0),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &data);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(1), "{r:?}");
    assert!(r.rpc_calls.is_empty(), "{:?}", r.rpc_calls);
    assert_eq!(r.iop_modules.len(), 1);
    assert_eq!(r.iop_modules[0].name, b"padman");
}

/// EE `SW` into VU1 data memory (MMIO, D59), `LQ` the qword back, `SQ` it to
/// RAM, then exit with the word: the 128-bit path through the VU window.
#[test]
fn lq_sq_through_vu1_data_window() {
    const T2: u8 = 10;
    let mem = |op, rt, base, imm| Op::Mem { op, rt, base, imm };
    let mut ops = vec![
        Op::Lui {
            rt: T0,
            imm: 0x1100,
        },
        imm(AluImm::Ori, T0, T0, 0xC000u16 as i16),
        Op::Lui {
            rt: T1,
            imm: 0x1234,
        },
        imm(AluImm::Ori, T1, T1, 0x5678),
        mem(Mem::Sw, T1, T0, 0x28),
        mem(Mem::Lq, T2, T0, 0x20),
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        mem(Mem::Sq, T2, A0, 0x10),
        mem(Mem::Lw, A0, A0, 0x18),
    ];
    ops.extend([li(V1, SYS_EXIT as i16), SYSCALL]);
    let mut m = machine(&ops, &[0u8; 64]);
    let r = m.run_interp(1_000);
    assert_eq!(r.outcome, Outcome::Exited(0x1234_5678));
}

/// D92 CD timing end to end: bind cdvdfsv NCMD, `sceCdRead` one sector
/// (NOWAIT, like libcdvd), then `SleepThread`; the SIF0 DMAC handler counts
/// IOP answers and wakes the thread on the second (the read's RPC_END).
/// Real timing: the data is not in RAM right after the call, the idle EE
/// skips to the completion (few instructions, several VSyncs of guest time).
/// Instant timing: data at once, no VSync passes.
#[test]
fn cd_read_completes_later_and_wakes_a_sleeping_thread() {
    use pc_port_runtime_ps2::cdvd::{CdTiming, SID_CD_NCMD};
    use pc_port_runtime_ps2::hle::{
        HLE_IOP_CMD_BUFFER, SYS_ADD_DMAC_HANDLER, SYS_ENABLE_DMAC, SYS_SIF_SET_DMA, SYS_SIF_SET_REG,
    };
    use pc_port_runtime_ps2::iop::HLE_SERVER_BASE;
    use pc_port_runtime_ps2::threads::{SYS_GET_THREAD_ID, SYS_I_WAKEUP_THREAD, SYS_SLEEP_THREAD};
    const A2: u8 = 6;
    const T2: u8 = 10;
    const T3: u8 = 11;
    const T4: u8 = 12;
    let dir = tempfile::tempdir().unwrap();
    let iso = dir.path().join("d.iso");
    let file: Vec<u8> = (0..2048u32).map(|i| (i * 7 + 3) as u8).collect();
    std::fs::write(
        &iso,
        pc_port_runtime_ps2::iso9660::build(&[("F.BIN", &file)]),
    )
    .unwrap();
    let image = pc_port_runtime_ps2::iso9660::CdImage::open(&iso).unwrap();
    let lsn = pc_port_runtime_ps2::cdvd::search(&image, b"\\F.BIN;1")
        .unwrap()
        .lba;
    let mut data = vec![0u8; 0x1800];
    let put = |d: &mut Vec<u8>, at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    let xfer = |d: &mut Vec<u8>, at: usize, src: u32, dest: u32, size: u32| {
        put(d, at, src);
        put(d, at + 4, dest);
        put(d, at + 8, size);
    };
    put(&mut data, 0x00, DATA + 0x40); // cmd_data.pktbuf
    xfer(&mut data, 0x10, DATA + 0x100, HLE_IOP_CMD_BUFFER, 36); // bind
    xfer(&mut data, 0x20, DATA + 0x200, HLE_SERVER_BASE + 0x100, 24); // read args
    xfer(&mut data, 0x30, DATA + 0x140, HLE_IOP_CMD_BUFFER, 56); // call
    put(&mut data, 0x100, 36);
    put(&mut data, 0x108, 0x8000_0009);
    put(&mut data, 0x120, SID_CD_NCMD);
    put(&mut data, 0x140, 56);
    put(&mut data, 0x148, 0x8000_000A);
    put(&mut data, 0x160, 1); // NCMD_READ
    put(&mut data, 0x164, 24);
    put(&mut data, 0x170, 1); // rmode NOWAIT
    put(&mut data, 0x174, HLE_SERVER_BASE);
    for (i, w) in [lsn, 1, DATA + 0x1000, 0, 0, 0].into_iter().enumerate() {
        put(&mut data, 0x200 + 4 * i, w);
    }
    let lui_data = |rt: u8| Op::Lui { rt, imm: 0x0020 };
    let lw = |rt: u8, off: i16| Op::Mem {
        op: Mem::Lw,
        rt,
        base: T1,
        imm: off,
    };
    let sw = |rt: u8, off: i16| Op::Mem {
        op: Mem::Sw,
        rt,
        base: T1,
        imm: off,
    };
    let handler = CODE + 4 * 60;
    let mut ops = vec![
        li(A0, 5),
        Op::Lui {
            rt: A1,
            imm: (handler >> 16) as u16,
        },
        imm(AluImm::Ori, A1, A1, (handler & 0xFFFF) as u16 as i16),
        li(A2, 0),
        li(V1, SYS_ADD_DMAC_HANDLER as i16),
        SYSCALL,
        li(A0, 5),
        li(V1, SYS_ENABLE_DMAC as i16),
        SYSCALL,
        Op::Lui {
            rt: A0,
            imm: 0x8000,
        },
        imm(AluImm::Ori, A0, A0, 1),
        lui_data(A1),
        li(V1, SYS_SIF_SET_REG as i16),
        SYSCALL,
        li(V1, SYS_GET_THREAD_ID as i16),
        SYSCALL,
        lui_data(T1),
        sw(2, 0xC4), // thread id (v0)
        lui_data(A0),
        imm(AluImm::Ori, A0, A0, 0x10),
        li(A1, 1),
        li(V1, SYS_SIF_SET_DMA as i16),
        SYSCALL, // bind → answer 1
        lui_data(A0),
        imm(AluImm::Ori, A0, A0, 0x20),
        li(A1, 2),
        li(V1, SYS_SIF_SET_DMA as i16),
        SYSCALL, // read call
        lui_data(T1),
        lw(T3, 0x1000), // data right after the call
        li(V1, SYS_SLEEP_THREAD as i16),
        SYSCALL,
        lui_data(T1),
        lw(T4, 0x1000), // data after the wakeup
        sw(T3, 0xD0),
        sw(T4, 0xD4),
        lw(A0, 0xC0), // answers seen
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    ops.resize(60, NOP);
    // handler: count; on the 2nd answer iWakeupThread(id).
    ops.extend([
        lui_data(T1),
        lw(T2, 0xC0),
        imm(AluImm::Addiu, T2, T2, 1),
        sw(T2, 0xC0),
        li(T0, 2),
        Op::Br2 {
            op: Br2::Bne,
            rs: T2,
            rt: T0,
            off: 4,
        },
        NOP,
        lw(A0, 0xC4),
        li(V1, SYS_I_WAKEUP_THREAD as i16),
        SYSCALL,
        Op::Jr { rs: 31 },
        NOP,
    ]);
    let word0 = u32::from_le_bytes([file[0], file[1], file[2], file[3]]);
    for timing in [CdTiming::Real, CdTiming::Instant] {
        let mut m = machine(&ops, &data);
        m.cd_image = Some(image.clone());
        m.cd_timing = timing;
        let r = m.run_interp(100_000);
        assert_eq!(r.outcome, Outcome::Exited(2), "{timing:?} {r:?}");
        assert!(r.rpc_calls.is_empty(), "{:?}", r.rpc_calls);
        let rd = |a: u32| {
            let a = a as usize;
            u32::from_le_bytes([0, 1, 2, 3].map(|i| m.state.mem[a + i]))
        };
        assert_eq!(rd(DATA + 0xD4), word0, "{timing:?}");
        assert!(r.steps < 1000, "{timing:?}: {}", r.steps);
        match timing {
            // Far seek (80 ms) + one CD sector ≈ 4.9 VSyncs of guest time.
            CdTiming::Real => {
                assert_eq!(rd(DATA + 0xD0), 0);
                assert_eq!(r.vblanks, 4, "{r:?}");
            }
            CdTiming::Instant => {
                assert_eq!(rd(DATA + 0xD0), word0);
                assert_eq!(r.vblanks, 0);
            }
        }
    }
}

#[path = "common/iop_program.rs"]
mod iop_program;

/// D104 end to end: the program loads its own IOP module from a buffer
/// through LOADFILE; the module runs on the IOP CPU (prints, starts its
/// server thread), the program binds the module's server id, calls
/// function 3 with `20` and exits with the module's reply `23`.
#[test]
fn ee_program_loads_and_calls_its_own_iop_module() {
    use pc_port_runtime_ps2::iop::ModuleRun;
    let (ops, data) = iop_program::ee_program();
    let mut m = machine(&ops, &data);
    let r = m.run_interp(1_000_000);
    assert_eq!(r.outcome, Outcome::Exited(23), "{r:?}");
    assert_eq!(r.stdout, iop_program::MODULE_BANNER);
    assert_eq!(r.iop_modules.len(), 1);
    let md = &r.iop_modules[0];
    assert_eq!(md.name, b"rpctest");
    assert_eq!(
        (md.run, md.started, md.resident),
        (ModuleRun::Iop, true, true)
    );
    assert_eq!(md.version, 0x0102);
    assert!(r.rpc_calls.is_empty(), "{:?}", r.rpc_calls);
    assert!(r.unimplemented_iop_imports.is_empty());
    assert!(r.iop_faults.is_empty());
    assert!(r.iop_steps > 0);
}

/// A program starts in user mode with IE, EIE and EDI set (D119); a
/// library-style "DI, then spin until Status.EIE reads 0" loop ends, and EI
/// sets the bit again. Exit code: the Status read at entry.
#[test]
fn boot_status_and_di_spin_loop() {
    use pc_port_arch_mips::isa::Shift;
    use pc_port_runtime_ps2::INITIAL_STATUS;
    let status = 12;
    let ops = vec![
        Op::Mfc0 { rt: A0, rd: status },
        Op::Di, // index 1: the DIntr loop
        Op::Mfc0 { rt: T0, rd: status },
        Op::Shift {
            op: Shift::Srl,
            rd: T0,
            rt: T0,
            sa: 16,
        },
        imm(AluImm::Andi, T0, T0, 1),
        Op::Br2 {
            op: Br2::Bne,
            rs: T0,
            rt: ZERO,
            off: -5,
        },
        NOP,
        Op::Ei,
        Op::Mfc0 { rt: T1, rd: status },
        Op::Lui {
            rt: A1,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Sw,
            rt: T1,
            base: A1,
            imm: 0,
        },
        li(V1, SYS_EXIT as i16),
        SYSCALL,
    ];
    let mut m = machine(&ops, &[0; 16]);
    let r = m.run_interp(1_000);
    assert_eq!(INITIAL_STATUS, 0x7003_0C11);
    assert_eq!(r.outcome, Outcome::Exited(INITIAL_STATUS as i32), "{r:?}");
    let a = DATA as usize;
    assert_eq!(&m.state.mem[a..a + 4], &INITIAL_STATUS.to_le_bytes());
}
