// SPDX-License-Identifier: GPL-3.0-or-later
//! IPU from a guest program (D125): a hand-built EE ELF installs an IPU
//! interrupt handler, DMAs an encoded IDEC slice to the IPU (channel 4),
//! starts IDEC, drains the pixels with channel 3, polls IPU_CTRL.BUSY and the
//! channel 3 STR bit, and exits with the handler's count. The pixels in RAM
//! must equal the oracle decoder's output.

mod ipu_ref;

use ipu_ref::*;
use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::intc::{SYS_ADD_INTC_HANDLER, SYS_ENABLE_INTC};
use pc_port_runtime_ps2::{Machine, Outcome, Session};

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const STREAM: u32 = DATA + 0x100;
const OUT: u32 = 0x0030_0000;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T4: u8 = 12;
const T5: u8 = 13;
const RA: u8 = 31;
const NOP: Op = Op::Shift {
    op: pc_port_arch_mips::isa::Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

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
    fn sw(&mut self, rt: u8, base: u8, off: i16) -> &mut Self {
        self.0.push(Op::Mem {
            op: Mem::Sw,
            rt,
            base,
            imm: off,
        });
        self
    }
    fn lw(&mut self, rt: u8, base: u8, off: i16) -> &mut Self {
        self.0.push(Op::Mem {
            op: Mem::Lw,
            rt,
            base,
            imm: off,
        });
        self
    }
    fn sys(&mut self, num: i32) -> &mut Self {
        self.li(V1, num as u32);
        self.0.push(Op::Syscall { code: 0 });
        self
    }
    /// Stores 32-bit `v` at `addr` (uses $t0, $t1).
    fn store(&mut self, addr: u32, v: u32) -> &mut Self {
        self.li(T0, addr).li(T1, v).sw(T1, T0, 0)
    }
    /// Spins while (word at `addr`) & `mask` != 0 (uses $t2, $t4, $t5).
    fn wait_clear(&mut self, addr: u32, mask: u32) -> &mut Self {
        self.li(T2, addr).li(T5, mask);
        let top = self.0.len();
        self.lw(T4, T2, 0);
        self.0.push(Op::Alu3 {
            op: Alu3::And,
            rd: T4,
            rs: T4,
            rt: T5,
        });
        let at = self.0.len();
        self.0.push(Op::Br2 {
            op: Br2::Bne,
            rs: T4,
            rt: 0,
            off: top as i16 - at as i16 - 1,
        });
        self.0.push(NOP);
        self
    }
}

/// The program, its ELF and the expected pixels.
fn build() -> (Vec<u8>, Vec<u8>) {
    let cfg = Cfg::default();
    let mut mbs: Vec<Mb> = [(40, 90, 200), (120, 128, 128), (200, 60, 150)]
        .iter()
        .map(|&(y, cb, cr)| Mb::dc(y, cb, cr))
        .collect();
    mbs[0].blocks[0][1] = 3; // a little AC so it is not flat
    mbs[2].incr_after = 0;
    let stream = qword_pad(idec_slice(&cfg, false, &mbs, 0xB3, &[]), 1, 0);
    let o = IdecOpts {
        qsc: 2,
        ..Default::default()
    };
    let want = Oracle::new(cfg).idec(&stream, 0, &o).out;
    let idec = 1 << 28 | 2 << 16;

    // The handler counts IPU interrupts in DATA + 0.
    let mut h = Asm::default();
    h.li(T0, DATA).lw(T1, T0, 0);
    h.0.push(Op::AluImm {
        op: AluImm::Addiu,
        rt: T1,
        rs: T1,
        imm: 1,
    });
    h.sw(T1, T0, 0);
    h.0.extend([Op::Jr { rs: RA }, NOP]);

    let mut a = Asm::default();
    // The handler address is patched in below (its position is known
    // once the main program is assembled).
    a.li(A0, 8).li(A1, 0).li(A2, 0).li(A3, 0);
    let patch = 2; // ops 2..4 load A1
    a.sys(SYS_ADD_INTC_HANDLER).li(A0, 8).sys(SYS_ENABLE_INTC);
    let (ch3, ch4) = (0x1000_B000, 0x1000_B400);
    a.store(ch4 + 0x10, STREAM)
        .store(ch4 + 0x20, (stream.len() / 16) as u32)
        .store(ch4, 0x101)
        .store(ch3 + 0x10, OUT)
        .store(ch3 + 0x20, 64 * mbs.len() as u32)
        .store(ch3, 0x100)
        .store(0x1000_2000, idec)
        .wait_clear(0x1000_2010, 0x8000_0000)
        .wait_clear(ch3, 0x100);
    a.li(T0, DATA).lw(A0, T0, 0).sys(SYS_EXIT);
    let handler = CODE + 4 * a.0.len() as u32;
    a.0[patch] = Op::Lui {
        rt: A1,
        imm: (handler >> 16) as u16,
    };
    a.0[patch + 1] = Op::AluImm {
        op: AluImm::Ori,
        rt: A1,
        rs: A1,
        imm: handler as u16,
    };
    a.0.extend(h.0);

    let code: Vec<u8> = a.0.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut data = vec![0u8; 0x100];
    data.extend_from_slice(&stream);
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &data, PF_R | PF_W)],
        &[],
    );
    (elf, want)
}

fn check(m: &Machine, want: &[u8]) {
    let out = &m.state.mem[OUT as usize..OUT as usize + want.len()];
    // Macroblock 0 has an AC coefficient: the float IDCT of the oracle may
    // differ by 1 per sample (up to 4 per colour channel); the DC-only
    // macroblocks are exact.
    for (i, (&g, &w)) in out.iter().zip(want).enumerate() {
        let tol = if i < 1024 { 4 } else { 0 };
        assert!((g as i32 - w as i32).abs() <= tol, "byte {i}: {g} vs {w}");
    }
    assert!(out[..1024] != [0; 1024][..], "macroblock 0 written");
}

#[test]
fn guest_program_decodes_a_slice_through_dma() {
    let (elf, want) = build();
    let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let r = m.run_interp(1_000_000);
    assert_eq!(r.outcome, Outcome::Exited(1), "one IPU interrupt: {r:?}");
    check(&m, &want);
}

/// The same program as native code (D84): the C runtime reaches the IPU
/// through the same device bus.
#[test]
fn guest_program_decodes_a_slice_natively() {
    if let Err(e) = pc_port_difftest::cc::find_c_compiler(None) {
        eprintln!("skipping native IPU test: {e}");
        return;
    }
    let (elf, want) = build();
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("ipu.elf");
    std::fs::write(&elf_path, &elf).unwrap();
    let mut m = Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap();
    let lib = pc_port_runtime_ps2::nativelib::load_or_build(
        m.image(),
        &elf_path,
        Some(&dir.path().join("cache")),
        None,
        false,
        &mut |_| {},
    )
    .expect("native library");
    let mut s = Session::new(&m);
    s.set_native(Some(lib));
    let out = s.run(&mut m, 10_000_000);
    assert_eq!(out, Some(Outcome::Exited(1)));
    check(&m, &want);
}
