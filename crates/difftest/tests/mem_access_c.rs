// SPDX-License-Identifier: GPL-3.0-or-later
//! The memory helpers of `crates/runtime/c/pcport_rt.h` (`pcp_load_le`,
//! `pcp_store_le`, and the big-endian pair) against the byte-loop reference
//! "byte i of an access at addr lives at (addr + i) & mask", at every offset
//! around the end of a small memory (wrapping accesses) and with guard bytes
//! on both sides (D111: the one-access fast path must never touch memory
//! outside the mask).

use pc_port_codegen_c::RUNTIME_H;
use pc_port_difftest::cc;

const PROGRAM: &str = r#"
#include <stdio.h>
#define SIZE 16u
#define GUARD 16u
static uint8_t buf[GUARD + SIZE + GUARD];
static uint8_t want[GUARD + SIZE + GUARD];
static uint64_t ref_load(const uint8_t *m, uint64_t a, unsigned n, int be) {
    uint64_t v = 0;
    unsigned i;
    for (i = 0; i < n; i++) {
        uint64_t b = m[(a + i) & (SIZE - 1u)];
        v |= be ? b << (8 * (n - 1 - i)) : b << (8 * i);
    }
    return v;
}
static void ref_store(uint8_t *m, uint64_t a, uint64_t v, unsigned n, int be) {
    unsigned i;
    for (i = 0; i < n; i++)
        m[(a + i) & (SIZE - 1u)] = (uint8_t)(be ? v >> (8 * (n - 1 - i)) : v >> (8 * i));
}
static void fill(uint32_t seed) {
    unsigned i;
    for (i = 0; i < sizeof buf; i++) {
        seed = seed * 1103515245u + 12345u;
        buf[i] = want[i] = (uint8_t)(seed >> 16);
    }
}
int main(void) {
    static const unsigned ns[4] = {1, 2, 4, 8};
    unsigned bad = 0, checks = 0, k, be;
    uint64_t a;
    uint8_t *mem = buf + GUARD, *wmem = want + GUARD;
    for (be = 0; be < 2; be++)
        for (k = 0; k < 4; k++)
            for (a = 0; a < 3 * SIZE; a++) {
                unsigned n = ns[k];
                uint64_t v = UINT64_C(0x8877665544332211) ^ (a * UINT64_C(0x0101010101010101));
                uint64_t got, exp;
                fill((uint32_t)(a * 8 + k + be * 1000));
                exp = ref_load(mem, a | UINT64_C(0x70000000), n, (int)be);
                got = be ? pcp_load_be(mem, SIZE - 1u, a | UINT64_C(0x70000000), n)
                         : pcp_load_le(mem, SIZE - 1u, a | UINT64_C(0x70000000), n);
                checks++;
                if (got != exp) {
                    if (bad < 8) printf("load be=%u n=%u a=%u\n", be, n, (unsigned)a);
                    bad++;
                }
                ref_store(wmem, a, v, n, (int)be);
                if (be) pcp_store_be(mem, SIZE - 1u, a, v, n);
                else pcp_store_le(mem, SIZE - 1u, a, v, n);
                checks++;
                if (memcmp(buf, want, sizeof buf) != 0) {
                    if (bad < 8) printf("store be=%u n=%u a=%u\n", be, n, (unsigned)a);
                    bad++;
                }
            }
    printf("checks %u bad %u\n", checks, bad);
    return bad != 0;
}
"#;

#[test]
fn memory_helpers_match_byte_reference_at_wrap_edges() {
    let compiler = cc::find_c_compiler(None).expect("C compiler required (set PCPORT_CC)");
    let dir = tempfile::tempdir().unwrap();
    let src = format!("{RUNTIME_H}\n{PROGRAM}");
    let exe = cc::compile_executable(&compiler, &src, dir.path(), "memx").unwrap();
    let o = cc::output_with_timeout(
        std::process::Command::new(&exe),
        cc::RUN_TIMEOUT,
        "memory harness",
    )
    .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("checks 768 bad 0"), "{out}");
}
