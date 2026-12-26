/* SPDX-License-Identifier: GPL-3.0-or-later
 * PC-PORT C runtime support for generated code (Phase 0: memory + IR helpers).
 * Everything is computed on uint64_t bit patterns; no signed arithmetic, so
 * the code has no undefined or implementation-defined behaviour. The semantics
 * mirror crates/ir/src/func.rs exactly. */
#ifndef PCPORT_RT_H
#define PCPORT_RT_H

#include <stdint.h>
#include <stddef.h>
#include <string.h>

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
/* Little-endian hosts read and write an access that does not wrap around the
 * end of memory with one host access (D111); n is a constant at every call
 * site, so the memcpy is a single load or store. The byte loops below are the
 * reference and handle wrapping. A naturally aligned access never wraps
 * (memory is a power of two of at least n bytes); testing that first lets
 * the C compiler drop the end check after the lifter's alignment trap
 * check (D121). */
#if defined(__BYTE_ORDER__) && defined(__ORDER_LITTLE_ENDIAN__) && \
    __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#define PCP_HOST_LE 1
#else
#define PCP_HOST_LE 0
#endif
static inline uint64_t pcp_load_le(const uint8_t *mem, uint64_t mask, uint64_t addr, unsigned n) {
    uint64_t v = 0;
    unsigned i;
#if PCP_HOST_LE
    uint64_t o = addr & mask;
    if (((addr & (n - 1u)) == 0 && mask >= n - 1u) || o + (n - 1u) <= mask) {
        switch (n) {
        case 1: return mem[o];
        case 2: { uint16_t x; memcpy(&x, mem + o, 2); return x; }
        case 4: { uint32_t x; memcpy(&x, mem + o, 4); return x; }
        case 8: { uint64_t x; memcpy(&x, mem + o, 8); return x; }
        default: break;
        }
    }
#endif
    for (i = 0; i < n; i++) v |= (uint64_t)mem[(addr + i) & mask] << (8 * i);
    return v;
}
static inline void pcp_store_be(uint8_t *mem, uint64_t mask, uint64_t addr, uint64_t v, unsigned n) {
    unsigned i;
    for (i = 0; i < n; i++) mem[(addr + i) & mask] = (uint8_t)(v >> (8 * (n - 1 - i)));
}
static inline void pcp_store_le(uint8_t *mem, uint64_t mask, uint64_t addr, uint64_t v, unsigned n) {
    unsigned i;
#if PCP_HOST_LE
    uint64_t o = addr & mask;
    if (((addr & (n - 1u)) == 0 && mask >= n - 1u) || o + (n - 1u) <= mask) {
        switch (n) {
        case 1: mem[o] = (uint8_t)v; return;
        case 2: { uint16_t x = (uint16_t)v; memcpy(mem + o, &x, 2); return; }
        case 4: { uint32_t x = (uint32_t)v; memcpy(mem + o, &x, 4); return; }
        case 8: memcpy(mem + o, &v, 8); return;
        default: break;
        }
    }
#endif
    for (i = 0; i < n; i++) mem[(addr + i) & mask] = (uint8_t)(v >> (8 * i));
}

/* PS2-style single precision on raw 32-bit patterns (D49). The same integer
 * algorithms as crates/ir/src/ps2float.rs (the normative reference): no
 * NaN/Inf, denormal inputs are zero, results truncated, overflow saturates
 * to +-max, underflow gives +-0. No host floating point is used; exponents
 * are small ints (|e| < 600, no overflow), everything else is unsigned. */
#define PCP_F_SIGN UINT32_C(0x80000000)

/* Index of the highest set bit of v != 0. */
static inline int pcp_f_top(uint64_t v) {
#if defined(__GNUC__) || defined(__clang__)
    return 63 - __builtin_clzll(v);
#else
    int p = 63;
    while (!((v >> p) & 1u)) p--;
    return p;
#endif
}

/* *fl gets 1 = underflow (packed as +-0), 2 = overflow (saturated), else 0
 * (D54: VU MAC flags). */
static inline uint32_t pcp_f_packf(uint32_t s, int e, uint64_t m, uint32_t *fl) {
    if (e > 255) { *fl = 2; return s | UINT32_C(0x7FFFFFFF); }
    if (e < 1) { *fl = 1; return s; }
    *fl = 0;
    return s | ((uint32_t)e << 23) | ((uint32_t)m & UINT32_C(0x7FFFFF));
}

/* v != 0; bit 23 + k of v has weight 2^(e - 127). */
static inline uint32_t pcp_f_normf(uint32_t s, int e, uint64_t v, int k, uint32_t *fl) {
    int p = pcp_f_top(v);
    uint64_t m = p >= 23 ? v >> (p - 23) : v << (23 - p);
    return pcp_f_packf(s, e + (p - 23 - k), m, fl);
}

static inline uint32_t pcp_f_norm(uint32_t s, int e, uint64_t v, int k) {
    uint32_t fl;
    return pcp_f_normf(s, e, v, k, &fl);
}

static inline int pcp_f_exp(uint32_t x) { return (int)((x >> 23) & 0xFFu); }
static inline uint64_t pcp_f_man(uint32_t x) {
    return (uint64_t)((x & UINT32_C(0x7FFFFF)) | UINT32_C(0x800000));
}

static inline uint32_t pcp_f_addf(uint32_t a, uint32_t b, uint32_t *fl) {
    uint32_t sa = a & PCP_F_SIGN, sb = b & PCP_F_SIGN, s1, s2;
    int ea = pcp_f_exp(a), eb = pcp_f_exp(b), e1, e2;
    uint64_t ma, mb, m1, m2, big, wide, small, v;
    unsigned d;
    *fl = 0;
    if (ea == 0 && eb == 0) return sa & sb;
    if (ea == 0) return b;
    if (eb == 0) return a;
    ma = pcp_f_man(a);
    mb = pcp_f_man(b);
    if (ea > eb || (ea == eb && ma >= mb)) {
        s1 = sa; e1 = ea; m1 = ma; s2 = sb; e2 = eb; m2 = mb;
    } else {
        s1 = sb; e1 = eb; m1 = mb; s2 = sa; e2 = ea; m2 = ma;
    }
    d = (unsigned)(e1 - e2);
    /* D93: a far smaller operand is dropped entirely (no sticky bit). */
    if (d >= 25) return s1 | ((uint32_t)e1 << 23) | ((uint32_t)m1 & UINT32_C(0x7FFFFF));
    big = m1 << 32;
    wide = m2 << 32;
    if (d >= 64) {
        small = 1;
    } else {
        small = wide >> d;
        small |= (uint64_t)((small << d) != wide);
    }
    v = s1 == s2 ? big + small : big - small;
    if (v == 0) return 0;
    return pcp_f_normf(s1, e1, v, 32, fl);
}

static inline uint32_t pcp_f_add(uint32_t a, uint32_t b) {
    uint32_t fl;
    return pcp_f_addf(a, b, &fl);
}
static inline uint32_t pcp_f_addou(uint32_t a, uint32_t b) {
    uint32_t fl;
    (void)pcp_f_addf(a, b, &fl);
    return fl;
}

static inline uint32_t pcp_f_sub(uint32_t a, uint32_t b) { return pcp_f_add(a, b ^ PCP_F_SIGN); }

static inline uint32_t pcp_f_mulf(uint32_t a, uint32_t b, uint32_t *fl) {
    uint32_t s = (a ^ b) & PCP_F_SIGN;
    int ea = pcp_f_exp(a), eb = pcp_f_exp(b);
    *fl = 0;
    if (ea == 0 || eb == 0) return s;
    return pcp_f_normf(s, ea + eb - 127, pcp_f_man(a) * pcp_f_man(b), 23, fl);
}
static inline uint32_t pcp_f_mul(uint32_t a, uint32_t b) {
    uint32_t fl;
    return pcp_f_mulf(a, b, &fl);
}
static inline uint32_t pcp_f_mulou(uint32_t a, uint32_t b) {
    uint32_t fl;
    (void)pcp_f_mulf(a, b, &fl);
    return fl;
}

/* FPU multiplier significand product (D94, ps2float::booth_product): radix-4
 * Booth partial products of x in two's complement, column 0 dropped (its
 * carry is lost), for 24-bit significands x, y. Closed form (D121): the
 * digits sum to y, and every row i >= 1 (mag or -mag - 4^i, plus 4^i) has
 * a zero bit 0, so only digit 0 = -2*y1 + y0 loses anything: its bit 0
 * (positive digit: (y0 & x0)), or for a negative digit the row's bit 0 and
 * the +1 (2 - (y0 & x0)). Exhaustive over y in tests (ps2float). */
static inline uint64_t pcp_f_booth(uint64_t x, uint64_t y) {
    uint64_t t = y & x & 1u;
    return x * y - (((y >> 1) & 1u) ? 2u - t : t);
}

static inline uint32_t pcp_f_mulbf(uint32_t a, uint32_t b, uint32_t *fl) {
    uint32_t s = (a ^ b) & PCP_F_SIGN;
    int ea = pcp_f_exp(a), eb = pcp_f_exp(b);
    *fl = 0;
    if (ea == 0 || eb == 0) return s;
    return pcp_f_normf(s, ea + eb - 127, pcp_f_booth(pcp_f_man(a), pcp_f_man(b)), 23, fl);
}
static inline uint32_t pcp_f_mulb(uint32_t a, uint32_t b) {
    uint32_t fl;
    return pcp_f_mulbf(a, b, &fl);
}
static inline uint32_t pcp_f_mulbou(uint32_t a, uint32_t b) {
    uint32_t fl;
    (void)pcp_f_mulbf(a, b, &fl);
    return fl;
}

/* Like pcp_f_norm for v with more than 24 significant bits, rounded to
 * nearest, ties to even; sticky = non-zero bits below v (D93). */
static inline uint32_t pcp_f_norm_rn(uint32_t s, int e, uint64_t v, int k, int sticky) {
    uint32_t fl;
    int p = pcp_f_top(v), sh = p - 23;
    uint64_t m = v >> sh, rest = v & ((UINT64_C(1) << sh) - 1), half = UINT64_C(1) << (sh - 1);
    if (rest > half || (rest == half && (sticky || (m & 1)))) m += 1;
    e += p - 23 - k;
    if (m == (UINT64_C(1) << 24)) {
        m >>= 1;
        e += 1;
    }
    return pcp_f_packf(s, e, m, &fl);
}

static inline uint32_t pcp_f_div(uint32_t a, uint32_t b) {
    uint32_t s = (a ^ b) & PCP_F_SIGN;
    int ea = pcp_f_exp(a), eb = pcp_f_exp(b);
    uint64_t n, y;
    if (eb == 0) return s | UINT32_C(0x7FFFFFFF);
    if (ea == 0) return s;
    n = pcp_f_man(a) << 40;
    y = pcp_f_man(b);
    return pcp_f_norm_rn(s, ea - eb + 127, n / y, 17, n % y != 0);
}

/* Floor of the square root, bit by bit. */
static inline uint64_t pcp_isqrt(uint64_t v) {
    uint64_t rem = v, root = 0, bit = UINT64_C(1) << 62;
    while (bit > rem) bit >>= 2;
    while (bit != 0) {
        if (rem >= root + bit) {
            rem -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    return root;
}

static inline uint32_t pcp_f_sqrt(uint32_t a, uint32_t b_unused) {
    int e = pcp_f_exp(a), ue;
    uint64_t m;
    (void)b_unused;
    if (e == 0) return 0;
    m = pcp_f_man(a);
    ue = e - 127;
    if (ue % 2 != 0) { /* odd exponent (ue may be negative) */
        m <<= 1;
        ue -= 1;
    }
    {
        uint64_t v = m << 39, r = pcp_isqrt(v);
        return pcp_f_norm_rn(0, ue / 2 + 127, r, 8, r * r != v);
    }
}

/* RSQRT = a * RN(1 / RN(sqrt(b))), product truncated; zero root -> DIV rule (D95, ps2float::rsqrt). */
static inline uint32_t pcp_f_rsqrt(uint32_t a, uint32_t b) {
    uint32_t r = pcp_f_sqrt(b, b);
    if (r == 0) return pcp_f_div(a, r);
    return pcp_f_mul(a, pcp_f_div(0x3F800000u, r));
}

static inline uint32_t pcp_f_cvtsw(uint32_t a, uint32_t b_unused) {
    uint32_t s = a & PCP_F_SIGN;
    uint64_t mag;
    (void)b_unused;
    if (a == 0) return 0;
    mag = (uint64_t)(s ? (UINT32_C(0) - a) : a);
    return pcp_f_norm(s, 127, mag, -23);
}

static inline uint32_t pcp_f_cvtws(uint32_t a, uint32_t b_unused) {
    uint32_t s = a & PCP_F_SIGN, mag;
    int e = pcp_f_exp(a), ue;
    uint64_t m;
    (void)b_unused;
    if (e == 0) return 0;
    ue = e - 127;
    if (ue < 0) return 0;
    if (ue >= 31) return s ? UINT32_C(0x80000000) : UINT32_C(0x7FFFFFFF);
    m = pcp_f_man(a);
    mag = (uint32_t)(ue <= 23 ? m >> (23 - ue) : m << (ue - 23));
    return s ? UINT32_C(0) - mag : mag;
}

/* Total order key: zeros (incl. denormals) 0, otherwise +-magnitude;
 * returned biased by 2^31 so it compares as unsigned. */
static inline uint64_t pcp_f_key(uint32_t x) {
    uint64_t mag = (uint64_t)(x & UINT32_C(0x7FFFFFFF));
    if (pcp_f_exp(x) == 0) return UINT64_C(0x80000000);
    return (x & PCP_F_SIGN) ? UINT64_C(0x80000000) - mag : UINT64_C(0x80000000) + mag;
}
static inline uint32_t pcp_f_ceq(uint32_t a, uint32_t b) { return pcp_f_key(a) == pcp_f_key(b); }
static inline uint32_t pcp_f_clt(uint32_t a, uint32_t b) { return pcp_f_key(a) < pcp_f_key(b); }
static inline uint32_t pcp_f_cle(uint32_t a, uint32_t b) { return pcp_f_key(a) <= pcp_f_key(b); }
/* MAX.S / MIN.S: sign-magnitude integer order, -0 < +0 (D93). */
static inline uint32_t pcp_f_max(uint32_t a, uint32_t b) {
    int32_t x = (int32_t)a, y = (int32_t)b;
    return (uint32_t)((x < 0 && y < 0) ? (x < y ? x : y) : (x > y ? x : y));
}
static inline uint32_t pcp_f_min(uint32_t a, uint32_t b) {
    int32_t x = (int32_t)a, y = (int32_t)b;
    return (uint32_t)((x < 0 && y < 0) ? (x > y ? x : y) : (x < y ? x : y));
}

#endif /* PCPORT_RT_H */
