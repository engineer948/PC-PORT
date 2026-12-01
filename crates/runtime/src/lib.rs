// SPDX-License-Identifier: GPL-3.0-or-later
//! Runtime support for recompiled programs.
//!
//! Phase 0 contains only the C header that generated code includes
//! (`c/pcport_rt.h`). Later phases add the memory map, threads,
//! synchronization and the HLE dispatch layer here.

/// Contents of `pcport_rt.h`, embedded so the single `pc-port` binary can emit it.
pub const RUNTIME_H: &str = include_str!("../c/pcport_rt.h");
/// File name generated code uses in `#include`.
pub const RUNTIME_H_NAME: &str = "pcport_rt.h";
