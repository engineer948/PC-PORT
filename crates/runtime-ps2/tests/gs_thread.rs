// SPDX-License-Identifier: GPL-3.0-or-later
//! The GS on its own thread (D110) gives exactly the single-threaded run:
//! guest state, reports and every frame. The guest polls CSR FINISH, reads
//! SIGLBLID after SIGNAL/LABEL, starts local→host transfers and changes its
//! GIF packet in RAM between kicks, while a lot of drawing keeps the GS
//! thread behind the EE.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::{Machine, Session};

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
/// Sprites per frame (64×64 each: enough work to keep the GS thread busy).
const SPRITES: u64 = 150;
const FRAMES: u16 = 8;
const PKT_B: u32 = 0x4000;
const OUT: u32 = 0x6000;
const V1: u8 = 3;
const A0: u8 = 4;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const S0: u8 = 16;
const S1: u8 = 17;
const S2: u8 = 18;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

#[derive(Default)]
struct Asm(Vec<Op>);

impl Asm {
    fn li(&mut self, rt: u8, v: u32) {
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
    }
    fn mem(&mut self, op: Mem, rt: u8, addr: u32) {
        self.li(T1, addr);
        self.0.push(Op::Mem {
            op,
            rt,
            base: T1,
            imm: 0,
        });
    }
    fn store(&mut self, addr: u32, v: u32) {
        self.li(T2, v);
        self.mem(Mem::Sw, T2, addr);
    }
    fn imm(&mut self, op: AluImm, rt: u8, rs: u8, imm: u16) {
        self.0.push(Op::AluImm { op, rt, rs, imm });
    }
    /// Branch back to op index `to` when `rs op rt`.
    fn br(&mut self, op: Br2, rs: u8, rt: u8, to: usize) {
        let off = to as i32 - (self.0.len() as i32 + 1);
        self.0.push(Op::Br2 {
            op,
            rs,
            rt,
            off: off as i16,
        });
        self.0.push(NOP);
    }
    fn gif_dma(&mut self, addr: u32, qwc: u32) {
        self.store(0x1000_A010, addr);
        self.store(0x1000_A020, qwc);
        self.store(0x1000_A000, 0x101);
    }
}

fn q(d: &mut [u8], at: &mut usize, lo: u64, hi: u64) {
    d[*at..*at + 8].copy_from_slice(&lo.to_le_bytes());
    d[*at + 8..*at + 16].copy_from_slice(&hi.to_le_bytes());
    *at += 16;
}

/// Packet A (at DATA): frame setup, the sprites, SIGNAL / LABEL / FINISH.
/// Returns (qwords, offset of the first RGBAQ, offset of SIGNAL).
fn packet_a(d: &mut [u8]) -> (u32, u32, u32) {
    let mut at = 0;
    let n = 3 + 3 * SPRITES + 3;
    q(d, &mut at, n | 1 << 15 | 1 << 60, 0xE);
    q(d, &mut at, 10 << 16, 0x4C); // FRAME_1: FBW 10 (640 px), PSMCT32
    q(d, &mut at, 639 << 16 | 447 << 48, 0x40); // SCISSOR_1
    q(d, &mut at, 6, 0x00); // PRIM: sprite
    let rgbaq0 = at as u32;
    let xy = |x: u64, y: u64| (x << 4) | (y << 4) << 16;
    for i in 0..SPRITES {
        let (x, y) = ((i * 37) % 576, (i * 53) % 384);
        q(
            d,
            &mut at,
            0x8000_0000 | (i * 0x0001_0307) & 0xFF_FFFF,
            0x01,
        );
        q(d, &mut at, xy(x, y), 0x05);
        q(d, &mut at, xy(x + 64, y + 64), 0x05);
    }
    let signal = at as u32;
    q(d, &mut at, 0xFFFF_FFFF << 32, 0x60); // SIGNAL: id patched by the guest
    q(d, &mut at, 0xFF << 32 | 0x5A5A, 0x62); // LABEL: id 0x5A5A, mask 0xFF
    q(d, &mut at, 0, 0x61); // FINISH
    (n as u32 + 1, rgbaq0, signal)
}

/// Packet B (at DATA + PKT_B): a local→host transfer request (TRXDIR 1).
fn packet_b(d: &mut [u8]) -> u32 {
    let mut at = PKT_B as usize;
    q(d, &mut at, 4 | 1 << 15 | 1 << 60, 0xE);
    q(d, &mut at, 10 << 16, 0x50); // BITBLTBUF: SBW 10
    q(d, &mut at, 0, 0x51); // TRXPOS
    q(d, &mut at, 8 | 8 << 32, 0x52); // TRXREG 8×8
    q(d, &mut at, 1, 0x53); // TRXDIR: local→host
    5
}

fn machine() -> Machine {
    let mut d = vec![0u8; 0x8000];
    let (qa, rgbaq0, signal) = packet_a(&mut d);
    let qb = packet_b(&mut d);
    let mut a = Asm::default();
    a.store(0x1200_0000, 1); // PMODE: EN1
    a.store(0x1200_0070, 10 << 9); // DISPFB1: FBW 10
    a.store(0x1200_0084, 639 | 447 << 12); // DISPLAY1 high: DW, DH
    a.li(S0, 0); // frame
    a.li(S1, 0); // CSR polls
    a.li(S2, 0); // sum of SIGLBLID reads
    let top = a.0.len();
    // The guest changes the packet in RAM before every kick.
    a.mem(Mem::Sw, S0, DATA + signal);
    a.mem(Mem::Sb, S0, DATA + rgbaq0);
    a.gif_dma(DATA, qa);
    let poll = a.0.len();
    a.mem(Mem::Lw, T0, 0x1200_1000); // CSR
    a.imm(AluImm::Addiu, S1, S1, 1);
    a.imm(AluImm::Andi, T0, T0, 2); // FINISH
    a.br(Br2::Beq, T0, 0, poll);
    a.mem(Mem::Lw, T0, 0x1200_1080); // SIGLBLID (SIGID)
    a.0.push(Op::Alu3 {
        op: Alu3::Addu,
        rd: S2,
        rs: S2,
        rt: T0,
    });
    a.mem(Mem::Lw, T0, 0x1200_1084); // LBLID
    a.mem(Mem::Sw, T0, DATA + OUT);
    a.store(0x1200_1000, 3); // clear SIGNAL + FINISH
    a.gif_dma(DATA + PKT_B, qb);
    // Busy loop so the GS thread has EE time to overlap with.
    a.li(T0, 3000);
    let spin = a.0.len();
    a.imm(AluImm::Addiu, T0, T0, 0xFFFF);
    a.br(Br2::Bne, T0, 0, spin);
    a.imm(AluImm::Addiu, S0, S0, 1);
    a.li(T0, FRAMES as u32);
    a.br(Br2::Bne, S0, T0, top);
    a.mem(Mem::Sw, S1, DATA + OUT + 4);
    a.mem(Mem::Sw, S2, DATA + OUT + 8);
    a.li(A0, 0);
    a.li(V1, SYS_EXIT as u32);
    a.0.push(Op::Syscall { code: 0 });
    let code: Vec<u8> = a.0.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &d, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

/// Runs in chunks of `chunk` steps; `ticket`: frames are requested at each
/// chunk end and collected one chunk later (the window's pipelining).
fn run(threaded: bool, chunk: u64, ticket: bool) -> (Machine, String, Vec<Option<Vec<u8>>>) {
    let mut m = machine();
    let mut s = Session::new(&m);
    s.set_gs_thread(threaded);
    assert_eq!(s.gs_thread(), threaded);
    let mut frames = Vec::new();
    let mut pending = None;
    let mut n = 0;
    loop {
        let end = s.run(&mut m, chunk);
        if ticket {
            if let Some(t) = pending.replace(s.request_frame()) {
                let t: pc_port_runtime_ps2::devices::FrameTicket = t;
                frames.push(t.wait().map(|f| f.rgba));
            }
        } else {
            frames.push(s.frame().map(|f| f.rgba));
        }
        n += 1;
        if end.is_some() || n > 10_000 {
            break;
        }
    }
    if let Some(t) = pending {
        frames.push(t.wait().map(|f| f.rgba));
    }
    let r = s.report();
    let rep = format!(
        "{:?} steps {} prims {} unsupported {:?} dma {:?} {:?} vblanks {} stdout {:?}",
        r.outcome,
        r.steps,
        r.gs_prims,
        r.gs_unsupported,
        r.dma_qwords,
        r.dma_transfers,
        r.vblanks,
        r.stdout
    );
    (m, rep, frames)
}

fn word(m: &Machine, addr: u32) -> u32 {
    let a = addr as usize;
    u32::from_le_bytes(m.state.mem[a..a + 4].try_into().unwrap())
}

#[test]
fn gs_thread_run_equals_single_threaded_run() {
    for (chunk, ticket) in [(2_000, false), (7_000, true), (u64::MAX / 2, false)] {
        let (ma, ra, fa) = run(false, chunk, ticket);
        let (mb, rb, fb) = run(true, chunk, ticket);
        assert!(ra.starts_with("Exited(0)"), "{ra}");
        assert!(
            ra.contains(&format!("prims {}", SPRITES * FRAMES as u64)),
            "{ra}"
        );
        assert!(ra.contains("local_to_host: 8"), "{ra}");
        // The guest saw FINISH once per frame and the SIGNAL ids 0..FRAMES.
        assert_eq!(word(&ma, DATA + OUT + 4), FRAMES as u32);
        assert_eq!(word(&ma, DATA + OUT + 8), (0..FRAMES as u32).sum::<u32>());
        assert_eq!(word(&ma, DATA + OUT), 0x5A);
        assert_eq!(ra, rb, "report, chunk {chunk}");
        assert!(ma.state == mb.state, "guest state, chunk {chunk}");
        assert_eq!(fa.len(), fb.len());
        let drawn = fa
            .iter()
            .flatten()
            .filter(|f| f.iter().any(|&b| b != 0))
            .count();
        assert!(drawn > 0, "chunk {chunk}: nothing drawn");
        for (i, (a, b)) in fa.iter().zip(&fb).enumerate() {
            assert!(a == b, "chunk {chunk}: frame {i} of {} differs", fa.len());
        }
    }
}

#[test]
fn gs_thread_can_be_switched_between_chunks() {
    let (ma, ra, fa) = run(false, 5_000, false);
    let mut m = machine();
    let mut s = Session::new(&m);
    let mut frames = Vec::new();
    let mut k = 0;
    while s.run(&mut m, 5_000).is_none() {
        s.set_gs_thread(k % 3 != 0);
        frames.push(s.frame().map(|f| f.rgba));
        k += 1;
    }
    frames.push(s.frame().map(|f| f.rgba));
    assert!(ma.state == m.state);
    assert_eq!(fa.len(), frames.len());
    assert!(fa == frames, "frames differ");
    let r = s.report();
    assert!(ra.contains(&format!("steps {} ", r.steps)), "{ra}");
}
