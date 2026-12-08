// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2-compatible vector unit in micro mode (VU1, and VU0 running a
//! microprogram), DECISIONS D59.
//!
//! Oracle first: [`Vu`] holds the full unit state (vf/vi registers, ACC, I,
//! Q, P, R, flags, data and micro memory) and [`Vu::step`] executes one
//! 64-bit instruction pair. The float semantics of the upper operations are
//! shared with VU0 macro mode through [`pc_port_ir::ps2vu`] (D51, D54), so
//! both units compute bit-identical lanes.
//!
//! Timing is simplified (D59): one pair per step, every result (FMAC, Q, P)
//! is visible to the next pair, no stalls.
//!
//! Part 1 (SCHEDULE 3): state, decoder, upper operations, I/E bits, memories.
//! Part 2 (D60, D61): lower moves, integer ALU, loads/stores, branches with
//! MIPS-style delay slots (`pc`/`npc`), the divide unit (Q), EFU (P), R and
//! flag ops, XTOP/XITOP. XGKICK (D63) copies a whole GIF packet from data
//! memory into [`Vu::gif_out`] on VU1; on VU0 it stops with
//! [`Stop::Unimplemented`]. The transcendental EFU ops (ESIN/EATAN*/EEXP)
//! still decode as [`isa::Lower::Unimplemented`]; executing one stops the
//! unit with [`Stop::Unimplemented`].

pub mod disasm;
pub mod interp;
pub mod isa;

pub use interp::{Stop, Vu, VuKind};
