// SPDX-License-Identifier: GPL-3.0-or-later
//! Core plug-in interfaces of PC-PORT.
//!
//! Every CPU architecture implements [`Arch`] (decoder, reference interpreter,
//! function discovery, lifter); every executable format implements [`Loader`]
//! (bytes → [`CodeImage`]). Everything above this layer (difftest, MCP, CLI)
//! is architecture independent.

pub mod arch;
pub mod image;
pub mod rng;

pub use arch::{Arch, FunctionInfo, Insn, LiftError, Loader, StepResult};
pub use image::{CodeImage, LoadError, RawString, Segment, Symbol};
pub use rng::SplitMix64;
