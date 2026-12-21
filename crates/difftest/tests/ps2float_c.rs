// SPDX-License-Identifier: GPL-3.0-or-later
//! Cross-check of every `pcp_f_*` C helper (crates/runtime/c/pcport_rt.h)
//! against the normative Rust reference `pc_port_ir::ps2float` / `FpOp::eval`.
//! Inputs are passed through binary files (opened "rb"/"wb": Windows lesson).

use pc_port_codegen_c::RUNTIME_H;
use pc_port_core::SplitMix64;
use pc_port_difftest::cc;
use pc_port_ir::FpOp;

const EDGES: [u32; 33] = [
    0x0000_0000,
    0x8000_0000,
    0x0000_0001,
    0x807F_FFFF,
    0x007F_FFFF,
    0x8000_0001,
    0x0080_0000,
    0x8080_0000,
    0x3F80_0000,
    0xBF80_0000,
    0x3F80_0001,
    0x3F7F_FFFF,
    0x7F7F_FFFF,
    0xFF7F_FFFF,
    0x7F80_0000,
    0x7FFF_FFFF,
    0xFF80_0000,
    0xFFFF_FFFF,
    0x4000_0000,
    0x4080_0000,
    0x3F00_0000,
    0x4B80_0000,
    0x4B7F_FFFF,
    0x4F00_0000,
    0xCF00_0000,
    0x0000_0002,
    0xFFFF_FFFE,
    0x0100_0000,
    0x0100_0001,
    0x0000_0010,
    0x0001_0000,
    0x8100_0000,
    0x7F00_0000,
];
// Integers that matter for cvtsw (also used as generic bit patterns).
const INTS: [u32; 10] = [
    1,
    (-1i32) as u32,
    16_777_217,
    0x7FFF_FFFF,
    0x8000_0000,
    16_777_216,
    (-16_777_217i32) as u32,
    0x00FF_FFFF,
    0x7FFF_FF80,
    0x7FFF_FFC0,
];

fn inputs() -> Vec<(u32, u32)> {
    let mut all: Vec<u32> = EDGES.to_vec();
    all.extend_from_slice(&INTS);
    let mut v = vec![];
    for &a in &all {
        for &b in &all {
            v.push((a, b));
        }
    }
    let mut r = SplitMix64::new(0x5032_464C);
    for i in 0..240_000u32 {
        let x = r.next_u64();
        let y = r.next_u64();
        let (a, b) = match i % 6 {
            // fully random bits
            0 | 1 => (x as u32, y as u32),
            // same exponent, random mantissas/signs (add/sub cancellation)
            2 => {
                let e = (x as u32) & 0x7F80_0000;
                (
                    e | ((x >> 32) as u32 & 0x807F_FFFF),
                    e | (y as u32 & 0x807F_FFFF),
                )
            }
            // nearby exponents
            3 | 4 => {
                let e = ((x as u32) >> 23) & 0xFF;
                let d = (y >> 40) as u32 % 5;
                let e2 = (e + d).min(0xFF);
                (
                    (e << 23) | ((x >> 32) as u32 & 0x807F_FFFF),
                    (e2 << 23) | (y as u32 & 0x807F_FFFF),
                )
            }
            // near-equal values: b = a with a few low bits / the sign changed
            _ => {
                let a = x as u32;
                let s = if y >> 63 == 1 { 0x8000_0000 } else { 0 };
                (a, a ^ ((y as u32) & 0x7) ^ s)
            }
        };
        v.push((a, b));
        // unary ops use the convention b == a
        if i % 8 == 0 {
            v.push((a, a));
        }
    }
    v
}

fn c_source() -> String {
    let mut s = String::from("#include <stdio.h>\n#include <stdlib.h>\n");
    s.push_str(&format!("#define N_OPS {}\n", FpOp::ALL.len()));
    s.push_str(RUNTIME_H);
    s.push_str(
        "\nint main(int argc, char **argv) {\n\
         if (argc < 3) return 2;\n\
         FILE *fi = fopen(argv[1], \"rb\"); if (!fi) return 3;\n\
         FILE *fo = fopen(argv[2], \"wb\"); if (!fo) return 4;\n\
         uint32_t ab[2];\n\
         while (fread(ab, 4, 2, fi) == 2) {\n\
         uint32_t a = ab[0], b = ab[1], r[N_OPS];\n",
    );
    for (i, op) in FpOp::ALL.iter().enumerate() {
        s.push_str(&format!("r[{i}] = (uint32_t)pcp_f_{}(a, b);\n", op.name()));
    }
    s.push_str("fwrite(r, 4, N_OPS, fo);\n}\nfclose(fi); if (fclose(fo)) return 5; return 0;\n}\n");
    s
}

#[test]
fn c_fp_helpers_match_rust_reference() {
    let ins = inputs();
    assert!(ins.len() >= 200_000);
    let compiler = cc::find_c_compiler(None).expect("C compiler required (set PCPORT_CC)");
    let dir = tempfile::tempdir().unwrap();
    let exe = cc::compile_executable(&compiler, &c_source(), dir.path(), "fpx").unwrap();
    let mut inb = Vec::with_capacity(ins.len() * 8);
    for &(a, b) in &ins {
        inb.extend_from_slice(&a.to_le_bytes());
        inb.extend_from_slice(&b.to_le_bytes());
    }
    let (inp, outp) = (dir.path().join("in.bin"), dir.path().join("out.bin"));
    std::fs::write(&inp, inb).unwrap();
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg(&inp).arg(&outp);
    let o = cc::output_with_timeout(cmd, cc::RUN_TIMEOUT, "fp harness").unwrap();
    assert!(o.status.success(), "harness failed: {:?}", o.status);
    let out = std::fs::read(&outp).unwrap();
    assert_eq!(out.len(), ins.len() * FpOp::ALL.len() * 4, "short output");
    let mut mism = [0usize; FpOp::ALL.len()];
    let mut first: Vec<String> = vec![];
    for (k, &(a, b)) in ins.iter().enumerate() {
        for (i, op) in FpOp::ALL.iter().enumerate() {
            let o = (k * FpOp::ALL.len() + i) * 4;
            let c = u32::from_le_bytes(out[o..o + 4].try_into().unwrap());
            let rs = op.eval(a, b);
            if c != rs {
                mism[i] += 1;
                if first.len() < 10 {
                    first.push(format!(
                        "{} a={a:#010x} b={b:#010x} rust={rs:#010x} c={c:#010x}",
                        op.name()
                    ));
                }
            }
        }
    }
    let total: usize = mism.iter().sum();
    let per_op: Vec<_> = FpOp::ALL
        .iter()
        .zip(mism)
        .map(|(o, m)| (o.name(), m))
        .collect();
    assert!(
        total == 0,
        "{total} mismatches of {} cases; per-op {per_op:?}\n{}",
        ins.len(),
        first.join("\n")
    );
}
