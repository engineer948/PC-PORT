/* SPDX-License-Identifier: GPL-3.0-or-later
 * PC-PORT C runtime support for generated code (Phase 0: memory + IR helpers).
 * Everything is computed on uint64_t bit patterns; no signed arithmetic, so
 * the code has no undefined or implementation-defined behaviour. The semantics
 * mirror crates/ir/src/func.rs exactly. */
#ifndef PCPORT_RT_H
#define PCPORT_RT_H

#include <stdint.h>
#include <stddef.h>

#define PCP_STATUS_EXIT 0u
#define PCP_STATUS_HALT 1u
#define PCP_STATUS_TRAP 2u

static inline uint64_t pcp_mask(unsigned w) {
    return w >= 64 ? ~UINT64_C(0) : ((UINT64_C(1) << w) - 1);
}

/* Sign-extends the low w bits of x to 64 bits. */
static inline uint64_t pcp_sext(uint64_t x, unsigned w) {
    uint64_t s = UINT64_C(1) << (w - 1);
    return ((x & pcp_mask(w)) ^ s) - s;
}

static inline int pcp_neg(uint64_t x, unsigned w) { return (int)(pcp_sext(x, w) >> 63); }

static inline uint64_t pcp_abs(uint64_t x, unsigned w) {
    uint64_t s = pcp_sext(x, w);
    return (s >> 63) ? (UINT64_C(0) - s) : s;
}

static inline uint64_t pcp_ashr(uint64_t a, uint64_t b, unsigned w) {
    int n = pcp_neg(a, w);
    uint64_t r;
    if (b >= w) {
        r = n ? ~UINT64_C(0) : 0;
    } else {
        r = (pcp_sext(a, w) >> b) | (n ? ~(~UINT64_C(0) >> b) : 0);
    }
    return r & pcp_mask(w);
}

static inline uint64_t pcp_sdiv(uint64_t a, uint64_t b, unsigned w) {
    uint64_t q;
    if ((b & pcp_mask(w)) == 0) return pcp_mask(w);
    q = pcp_abs(a, w) / pcp_abs(b, w);
    if (pcp_neg(a, w) != pcp_neg(b, w)) q = UINT64_C(0) - q;
    return q & pcp_mask(w);
}

static inline uint64_t pcp_srem(uint64_t a, uint64_t b, unsigned w) {
    uint64_t r;
    if ((b & pcp_mask(w)) == 0) return a & pcp_mask(w);
    r = pcp_abs(a, w) % pcp_abs(b, w);
    if (pcp_neg(a, w)) r = UINT64_C(0) - r;
    return r & pcp_mask(w);
}

/* Memory: byte i of an access at addr lives at (addr + i) & mask. */
static inline uint64_t pcp_load_be(const uint8_t *mem, uint64_t mask, uint64_t addr, unsigned n) {
    uint64_t v = 0;
    unsigned i;
    for (i = 0; i < n; i++) v = (v << 8) | mem[(addr + i) & mask];
    return v;
}
static inline uint64_t pcp_load_le(const uint8_t *mem, uint64_t mask, uint64_t addr, unsigned n) {
    uint64_t v = 0;
    unsigned i;
    for (i = 0; i < n; i++) v |= (uint64_t)mem[(addr + i) & mask] << (8 * i);
    return v;
}
static inline void pcp_store_be(uint8_t *mem, uint64_t mask, uint64_t addr, uint64_t v, unsigned n) {
    unsigned i;
    for (i = 0; i < n; i++) mem[(addr + i) & mask] = (uint8_t)(v >> (8 * (n - 1 - i)));
}
static inline void pcp_store_le(uint8_t *mem, uint64_t mask, uint64_t addr, uint64_t v, unsigned n) {
    unsigned i;
    for (i = 0; i < n; i++) mem[(addr + i) & mask] = (uint8_t)(v >> (8 * i));
}

#endif /* PCPORT_RT_H */
