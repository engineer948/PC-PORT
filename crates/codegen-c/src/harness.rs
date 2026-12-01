// SPDX-License-Identifier: GPL-3.0-or-later
//! Test harness generation: a `main()` that runs generated functions on guest
//! states read from a file and writes the resulting states to another file.
//!
//! Protocol (all integers little-endian, independent of host endianness):
//! - input:  `"PCPH"`, `u32 ncases`, then per case `u32 fn_index`,
//!   `u64 regs[nregs]`, `u8 mem[mem_size]`.
//! - output: per case `u32 status`, `u32 trap_code`, `u64 regs[nregs]`, `u8 mem[mem_size]`.
//!
//! Using files (not stdin/stdout) avoids Windows text-mode stream translation.

use crate::{c_type, emit_module, fn_symbol, CodegenError};
use pc_port_ir::{Function, GuestState, MemModel, RegFile};
use std::fmt::Write as _;

pub const MAGIC: &[u8; 4] = b"PCPH";

/// Full C source of a harness executable for `fns`.
pub fn emit_harness(fns: &[Function], rf: &RegFile, mm: &MemModel) -> Result<String, CodegenError> {
    let mut s = String::from("#include <stdio.h>\n#include <stdlib.h>\n");
    s.push_str(&emit_module(fns, rf, mm)?);
    s.push_str("typedef uint32_t (*pcp_fn)(pcp_ctx *);\nstatic const pcp_fn pcp_fns[] = {\n");
    for f in fns {
        let _ = writeln!(s, "    {},", fn_symbol(f)?);
    }
    if fns.is_empty() {
        s.push_str("    0\n");
    }
    let _ = writeln!(s, "}};\n#define PCP_NFNS {}u", fns.len());
    let _ = writeln!(s, "#define PCP_MEM_SIZE UINT64_C({:#x})", mm.size);
    s.push_str(
        r#"
static int rd(FILE *f, uint64_t *out, unsigned n) {
    unsigned char b[8];
    unsigned i;
    if (fread(b, 1, n, f) != n) return 0;
    *out = 0;
    for (i = 0; i < n; i++) *out |= (uint64_t)b[i] << (8 * i);
    return 1;
}
static int wr(FILE *f, uint64_t v, unsigned n) {
    unsigned char b[8];
    unsigned i;
    for (i = 0; i < n; i++) b[i] = (unsigned char)(v >> (8 * i));
    return fwrite(b, 1, n, f) == n;
}

int main(int argc, char **argv) {
    FILE *in, *out;
    uint64_t magic, ncases, c, idx, v;
    pcp_ctx ctx;
    uint8_t *mem;
    if (argc != 3) { fprintf(stderr, "usage: harness <in> <out>\n"); return 2; }
    in = fopen(argv[1], "rb");
    out = fopen(argv[2], "wb");
    if (!in || !out) { fprintf(stderr, "cannot open files\n"); return 2; }
    mem = (uint8_t *)malloc((size_t)PCP_MEM_SIZE);
    if (!mem) return 2;
    if (!rd(in, &magic, 4) || magic != 0x48504350u || !rd(in, &ncases, 4)) {
        fprintf(stderr, "bad input header\n");
        return 2;
    }
    for (c = 0; c < ncases; c++) {
        uint32_t status;
        if (!rd(in, &idx, 4) || idx >= PCP_NFNS) { fprintf(stderr, "bad case\n"); return 2; }
"#,
    );
    s.push_str("        ctx.mem = mem;\n        ctx.mem_mask = PCP_MEM_SIZE - 1;\n        ctx.trap_code = 0;\n");
    for r in &rf.regs {
        let _ = writeln!(
            s,
            "        if (!rd(in, &v, 8)) return 2;\n        ctx.r_{} = ({})v;",
            r.name,
            c_type(r.ty)
        );
    }
    s.push_str(
        "        if (fread(mem, 1, (size_t)PCP_MEM_SIZE, in) != (size_t)PCP_MEM_SIZE) return 2;\n",
    );
    s.push_str("        status = pcp_fns[idx](&ctx);\n");
    s.push_str("        if (!wr(out, status, 4) || !wr(out, ctx.trap_code, 4)) return 2;\n");
    for r in &rf.regs {
        let _ = writeln!(
            s,
            "        if (!wr(out, (uint64_t)ctx.r_{}, 8)) return 2;",
            r.name
        );
    }
    s.push_str(
        "        if (fwrite(mem, 1, (size_t)PCP_MEM_SIZE, out) != (size_t)PCP_MEM_SIZE) return 2;\n    }\n    fclose(out);\n    fclose(in);\n    free(mem);\n    return 0;\n}\n",
    );
    Ok(s)
}

/// Encodes harness input.
pub fn encode_cases(cases: &[(u32, &GuestState)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(cases.len() as u32).to_le_bytes());
    for (idx, st) in cases {
        out.extend_from_slice(&idx.to_le_bytes());
        for r in &st.regs {
            out.extend_from_slice(&r.to_le_bytes());
        }
        out.extend_from_slice(&st.mem);
    }
    out
}

/// One harness result: `(status, trap_code, final state)`.
pub type CaseResult = (u32, u32, GuestState);

/// Decodes harness output for `ncases` cases.
pub fn decode_results(
    data: &[u8],
    ncases: usize,
    rf: &RegFile,
    mm: &MemModel,
) -> Result<Vec<CaseResult>, String> {
    let per = 8 + 8 * rf.len() + mm.size as usize;
    if data.len() != per * ncases {
        return Err(format!(
            "harness output has {} bytes, expected {}",
            data.len(),
            per * ncases
        ));
    }
    let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
    let mut res = Vec::with_capacity(ncases);
    for c in 0..ncases {
        let base = c * per;
        let regs = (0..rf.len())
            .map(|i| {
                let o = base + 8 + 8 * i;
                u64::from_le_bytes(data[o..o + 8].try_into().unwrap())
            })
            .collect();
        let mo = base + 8 + 8 * rf.len();
        let mem = data[mo..mo + mm.size as usize].to_vec();
        res.push((u32_at(base), u32_at(base + 4), GuestState { regs, mem }));
    }
    Ok(res)
}
