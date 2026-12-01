// SPDX-License-Identifier: GPL-3.0-or-later
//! The architecture plug-in trait.

use crate::image::{CodeImage, LoadError};
use pc_port_ir::{Function, GuestState, MemModel, RegFile};
use serde::Serialize;

/// One decoded instruction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Insn {
    pub addr: u64,
    pub size: u32,
    pub bytes: Vec<u8>,
    /// Disassembly text produced by our decoder (trusted: built from decoded fields only).
    pub text: String,
}

/// A discovered function: entry plus the addresses of all instructions that
/// belong to it. Control leaving this set = the function exits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FunctionInfo {
    pub entry: u64,
    /// Sorted instruction addresses.
    pub insn_addrs: Vec<u64>,
}

impl FunctionInfo {
    pub fn contains(&self, addr: u64) -> bool {
        self.insn_addrs.binary_search(&addr).is_ok()
    }
    /// Generated-code name, derived only from the address (never from symbols).
    pub fn c_name(&self) -> String {
        format!("fn_{:08x}", self.entry)
    }
}

/// Result of one reference-interpreter step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepResult {
    Continue,
    Halt,
    Trap(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LiftError {
    #[error("no decodable code at {0:#x}")]
    NoCode(u64),
    #[error("lifter: {0}")]
    Other(String),
}

/// A guest CPU architecture.
///
/// Contract checked by `pc-port-difftest`: for any function `f` and any state
/// `s` with PC = `f.entry`, stepping [`Arch::step`] while the PC is inside `f`
/// must produce exactly the same final state and outcome as evaluating the IR
/// from [`Arch::lift_function`] (and the C generated from it).
pub trait Arch: Send + Sync {
    /// Stable id, e.g. `"toy"`, later `"mips-r5900"`.
    fn name(&self) -> &'static str;
    fn reg_file(&self) -> &RegFile;
    fn mem_model(&self) -> &MemModel;
    /// Decodes the instruction at `addr` (`None` if there are no code bytes).
    fn decode(&self, image: &CodeImage, addr: u64) -> Option<Insn>;
    fn discover_functions(&self, image: &CodeImage) -> Vec<FunctionInfo>;
    fn lift_function(&self, image: &CodeImage, func: &FunctionInfo) -> Result<Function, LiftError>;
    /// Reference interpreter (the oracle): executes one instruction at PC.
    fn step(&self, image: &CodeImage, state: &mut GuestState) -> StepResult;
    /// Adjusts a random state so it is architecturally valid (e.g. hardwired
    /// registers). Default: no change.
    fn sanitize_state(&self, _state: &mut GuestState) {}
}

/// An executable container format.
pub trait Loader: Send + Sync {
    fn name(&self) -> &'static str;
    fn probe(&self, bytes: &[u8]) -> bool;
    fn load(&self, bytes: &[u8]) -> Result<CodeImage, LoadError>;
}
