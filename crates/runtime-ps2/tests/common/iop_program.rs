// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared by `run.rs` and `native_lib.rs` (D104): an EE program that loads
//! its own IOP module through LOADFILE (from a buffer, as ps2sdk's
//! `SifExecModuleBuffer` does), binds the module's RPC server and calls it.
//! The module is hand-assembled from encoded MIPS ops.
#![allow(dead_code)] // each test crate uses a part

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op};
use pc_port_platform_ps2::testutil::{build_irx, irx_import_table, IrxSpec};
use pc_port_runtime_ps2::hle::{HLE_IOP_CMD_BUFFER, SYS_EXIT, SYS_SIF_SET_DMA};
use pc_port_runtime_ps2::iop::{HLE_SERVER_BASE, LF_F_MOD_BUF_LOAD, SID_LOADFILE};
use pc_port_runtime_ps2::irx::{R_MIPS_26, R_MIPS_32, R_MIPS_HI16, R_MIPS_LO16};

/// RPC server id of the test module.
pub const MODULE_SID: u32 = 0x0012_3456;
/// What the module prints from `start`.
pub const MODULE_BANNER: &[u8] = b"rpc server up\n";
/// The EE program's data address.
pub const DATA: u32 = 0x0020_0000;

const ZERO: u8 = 0;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const SP: u8 = 29;
const RA: u8 = 31;
/// Module data offset (text padded up to it).
const D: u32 = 0x800;

struct Asm {
    w: Vec<u32>,
    relocs: Vec<(u32, u8)>,
    stubs: Vec<(&'static [u8], u16, u32)>,
}

impl Asm {
    fn here(&self) -> u32 {
        4 * self.w.len() as u32
    }
    fn op(&mut self, o: Op) {
        self.w.push(encode(&o));
    }
    fn imm(&mut self, op: AluImm, rt: u8, rs: u8, imm: u16) {
        self.op(Op::AluImm { op, rt, rs, imm });
    }
    fn mov(&mut self, rd: u8, rs: u8) {
        self.op(Op::Alu3 {
            op: Alu3::Addu,
            rd,
            rs,
            rt: ZERO,
        });
    }
    fn mem(&mut self, op: Mem, rt: u8, base: u8, imm: i16) {
        self.op(Op::Mem { op, rt, base, imm });
    }
    fn li(&mut self, r: u8, v: u32) {
        self.op(Op::Lui {
            rt: r,
            imm: (v >> 16) as u16,
        });
        self.imm(AluImm::Ori, r, r, v as u16);
    }
    fn la(&mut self, r: u8, off: u32) {
        self.relocs.push((self.here(), R_MIPS_HI16));
        self.op(Op::Lui {
            rt: r,
            imm: (off.wrapping_add(0x8000) >> 16) as u16,
        });
        self.relocs.push((self.here(), R_MIPS_LO16));
        self.imm(AluImm::Addiu, r, r, off as u16);
    }
    fn call(&mut self, lib: &[u8], fno: u16) {
        let s = self
            .stubs
            .iter()
            .find(|s| s.0 == lib && s.1 == fno)
            .expect("imported")
            .2;
        self.relocs.push((self.here(), R_MIPS_26));
        self.op(Op::J {
            link: true,
            index: s >> 2,
        });
        self.w.push(0);
    }
    fn enter(&mut self) {
        self.imm(AluImm::Addiu, SP, SP, (-32i16) as u16);
        self.mem(Mem::Sw, RA, SP, 28);
    }
    fn leave_zero(&mut self) {
        self.mov(V0, ZERO);
        self.mem(Mem::Lw, RA, SP, 28);
        self.imm(AluImm::Addiu, SP, SP, 32);
        self.op(Op::Jr { rs: RA });
        self.w.push(0);
    }
}

/// The IOP module: `start` prints [`MODULE_BANNER`], creates and starts a
/// thread (priority 0x20) and stays resident; the thread registers server
/// [`MODULE_SID`] and loops in `sceSifRpcLoop`; the server function returns
/// a pointer to `buf[0] + fno`.
pub fn rpc_irx() -> Vec<u8> {
    let mut a = Asm {
        w: Vec::new(),
        relocs: Vec::new(),
        stubs: Vec::new(),
    };
    for (lib, fnos) in [
        (&b"stdio"[..], &[4u16][..]),
        (b"thbase", &[4, 6, 20]),
        (b"sifcmd", &[17, 19, 22]),
    ] {
        let base = a.here();
        for (i, &f) in fnos.iter().enumerate() {
            a.stubs.push((lib, f, base + 20 + 8 * i as u32));
        }
        a.w.extend(irx_import_table(lib, fnos));
    }
    let (thparam, qd, sd, buf, reply, banner) =
        (D, D + 0x20, D + 0x40, D + 0x100, D + 0x180, D + 0x1C0);
    let func = a.here();
    a.mem(Mem::Lw, T0, A1, 0);
    a.op(Op::Alu3 {
        op: Alu3::Addu,
        rd: T0,
        rs: T0,
        rt: A0,
    });
    a.la(V0, reply);
    a.mem(Mem::Sw, T0, V0, 0);
    a.op(Op::Jr { rs: RA });
    a.w.push(0);
    let thread = a.here();
    a.enter();
    a.call(b"thbase", 20);
    a.la(A0, qd);
    a.mov(A1, V0);
    a.call(b"sifcmd", 19);
    a.la(A0, sd);
    a.li(A1, MODULE_SID);
    a.la(A2, func);
    a.la(A3, buf);
    a.mem(Mem::Sw, ZERO, SP, 16);
    a.mem(Mem::Sw, ZERO, SP, 20);
    a.la(T0, qd);
    a.mem(Mem::Sw, T0, SP, 24);
    a.call(b"sifcmd", 17);
    a.la(A0, qd);
    a.call(b"sifcmd", 22);
    a.op(Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off: -1,
    });
    a.w.push(0);
    let start = a.here();
    a.enter();
    a.la(A0, banner);
    a.call(b"stdio", 4);
    a.la(A0, thparam);
    a.call(b"thbase", 4);
    a.mov(A0, V0);
    a.mov(A1, ZERO);
    a.call(b"thbase", 6);
    a.leave_zero();
    assert!(a.here() <= D);
    a.w.resize((D / 4) as usize, 0);
    let mut data = vec![0u8; 0x200];
    let mut put = |off: u32, v: u32| {
        let o = (off - D) as usize;
        data[o..o + 4].copy_from_slice(&v.to_le_bytes());
    };
    // iop_thread_t: attr, option, entry, stacksize, priority.
    put(thparam, 0x0200_0000);
    put(thparam + 8, thread);
    put(thparam + 12, 0x800);
    put(thparam + 16, 0x20);
    a.relocs.push((thparam + 8, R_MIPS_32));
    let b = (banner - D) as usize;
    data[b..b + MODULE_BANNER.len()].copy_from_slice(MODULE_BANNER);
    build_irx(&IrxSpec {
        name: b"rpctest".to_vec(),
        version: 0x0102,
        text: a.w,
        data,
        bss: 0x40,
        entry: start,
        gp: D,
        relocs: a.relocs,
    })
}

/// The EE program (code ops, data at [`DATA`]): announce the packet buffer
/// (SIF_CMD_INIT_CMD), bind LOADFILE, load the module from a buffer, bind
/// [`MODULE_SID`], take the server data and buffer from the RPC_END in the
/// packet buffer, send `20` and call function 3, exit with the reply word
/// (`20 + 3 = 23`).
pub fn ee_program() -> (Vec<Op>, Vec<u8>) {
    const IRX_IOP: u32 = 0x0010_0000;
    let irx = rpc_irx();
    let mut d = vec![0u8; 0x1000 + irx.len()];
    let mut put = |at: usize, w: u32| d[at..at + 4].copy_from_slice(&w.to_le_bytes());
    let xfer = |put: &mut dyn FnMut(usize, u32), at: usize, src: u32, dest: u32, size: u32| {
        put(at, src);
        put(at + 4, dest);
        put(at + 8, size);
    };
    xfer(&mut put, 0x000, DATA + 0x100, HLE_IOP_CMD_BUFFER, 20);
    xfer(&mut put, 0x010, DATA + 0x120, HLE_IOP_CMD_BUFFER, 36);
    xfer(&mut put, 0x020, DATA + 0x1000, IRX_IOP, irx.len() as u32);
    xfer(&mut put, 0x030, DATA + 0x200, HLE_SERVER_BASE + 0x100, 8);
    xfer(&mut put, 0x040, DATA + 0x150, HLE_IOP_CMD_BUFFER, 56);
    xfer(&mut put, 0x050, DATA + 0x190, HLE_IOP_CMD_BUFFER, 36);
    xfer(&mut put, 0x060, DATA + 0x220, 0, 8); // dest = the module's buffer
    xfer(&mut put, 0x070, DATA + 0x1C0, HLE_IOP_CMD_BUFFER, 56);
    // Packets: psize, dest, cid, opt, then the payload words.
    // SIF_CMD_INIT_CMD (opt 0): the EE packet buffer.
    put(0x100, 20);
    put(0x108, 0x8000_0002);
    put(0x110, DATA + 0x300);
    // Bind LOADFILE (+0x120): rec, pkt, rpc, cd, sid.
    put(0x120, 36);
    put(0x128, 0x8000_0009);
    put(0x140, SID_LOADFILE);
    // Call LOADFILE 6 (+0x150): rpc_number, send_size, recvbuf, recv_size,
    // rmode, sd.
    put(0x150, 56);
    put(0x158, 0x8000_000A);
    put(0x170, LF_F_MOD_BUF_LOAD);
    put(0x174, 8);
    put(0x178, DATA + 0x2F0);
    put(0x17C, 8);
    put(0x180, 1);
    put(0x184, HLE_SERVER_BASE);
    // Bind the module's server (+0x190).
    put(0x190, 36);
    put(0x198, 0x8000_0009);
    put(0x1B0, MODULE_SID);
    // Call the module (+0x1C0): function 3, 8 bytes, reply 4 bytes to +0x2E0.
    put(0x1C0, 56);
    put(0x1C8, 0x8000_000A);
    put(0x1E0, 3);
    put(0x1E4, 8);
    put(0x1E8, DATA + 0x2E0);
    put(0x1EC, 4);
    put(0x1F0, 1);
    // LOADFILE arguments: p.ptr = the IRX in IOP RAM, q.arg_len = 0.
    put(0x200, IRX_IOP);
    put(0x220, 20);
    put(0x2E0, 0xDEAD);
    d[0x1000..].copy_from_slice(&irx);
    let li = |rt: u8, v: i16| Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: ZERO,
        imm: v as u16,
    };
    let lui = |rt: u8, imm: u16| Op::Lui { rt, imm };
    let ori = |rt: u8, rs: u8, imm: u16| Op::AluImm {
        op: AluImm::Ori,
        rt,
        rs,
        imm,
    };
    let mem = |op: Mem, rt: u8, base: u8, imm: i16| Op::Mem { op, rt, base, imm };
    let mut ops = Vec::new();
    for (list, count) in [(0x00u16, 1i16), (0x10, 1), (0x20, 3), (0x50, 1)] {
        ops.extend([
            lui(A0, 0x0020),
            ori(A0, A0, list),
            li(A1, count),
            li(V1, SYS_SIF_SET_DMA as i16),
            Op::Syscall { code: 0 },
        ]);
    }
    // RPC_END of the bind (in the packet buffer): sd = word 9, buf = word 10.
    ops.extend([
        lui(T1, 0x0020),
        mem(Mem::Lw, T0, T1, 0x300 + 36),
        mem(Mem::Lw, T2, T1, 0x300 + 40),
        mem(Mem::Sw, T0, T1, 0x1C0 + 52),
        mem(Mem::Sw, T2, T1, 0x060 + 4),
        lui(A0, 0x0020),
        ori(A0, A0, 0x60),
        li(A1, 2),
        li(V1, SYS_SIF_SET_DMA as i16),
        Op::Syscall { code: 0 },
        lui(T1, 0x0020),
        mem(Mem::Lw, A0, T1, 0x2E0),
        li(V1, SYS_EXIT as i16),
        Op::Syscall { code: 0 },
    ]);
    (ops, d)
}
