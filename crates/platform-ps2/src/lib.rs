// SPDX-License-Identifier: GPL-3.0-or-later
//! PS2-compatible platform layer (phase 1).
//!
//! For now this crate only contains the executable loader: [`Elf32Loader`]
//! reads plain 32-bit little-endian MIPS ELF files into a
//! [`pc_port_core::CodeImage`]. The input is treated as hostile; see
//! [`elf`] for the limits that are enforced.
//!
//! Legal note: this tool never decrypts or unpacks protected content. Inputs
//! must be plain ELF files that the user built themselves or legally dumped.

pub mod elf;
#[cfg(any(test, feature = "testutil"))]
pub mod testutil;

pub use elf::Elf32Loader;
