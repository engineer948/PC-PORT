// SPDX-License-Identifier: GPL-3.0-or-later
//! Architecture-independent intermediate representation (IR) of PC-PORT.
//!
//! Every CPU lifter translates guest machine code into this IR; the C code
//! generator and the IR evaluator consume it. The IR is deliberately small and
//! has **total, fully specified semantics** (no undefined behaviour: division by
//! zero, over-wide shifts and signed overflow all have defined results), so that
//! the reference interpreter of an architecture, the IR evaluator and the
//! compiled C can be compared bit for bit.
//!
//! Design summary (see `docs/ARCHITECTURE.md`):
//! - Guest state = a register file ([`RegFile`]) + a flat byte memory ([`MemModel`]).
//! - A [`Function`] is a list of basic [`Block`]s; block 0 is the entry.
//! - [`Value`]s are SSA temporaries that are **block-local**: guest state flows
//!   between blocks only through registers and memory (no phi nodes).
//! - Every block ends in a [`Terminator`]; leaving the function sets the PC
//!   register (`Exit`) or stops execution (`Halt`/`Trap`).

pub mod builder;
pub mod eval;
pub mod func;
pub mod ps2float;
pub mod ps2vu;
pub mod state;
pub mod validate;

pub use builder::FunctionBuilder;
pub use eval::{eval_function, Outcome};
pub use func::{
    BinOp, Block, BlockId, CastOp, Cond, FpOp, Function, Inst, Terminator, UnOp, Value,
};
pub use state::{Endian, GuestState, MemModel, RegDesc, RegFile, RegId, Ty};
pub use validate::{validate, ValidationError};
