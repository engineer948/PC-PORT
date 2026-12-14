// SPDX-License-Identifier: GPL-3.0-or-later
//! Lifted code as a shared library for `pc-port run --native` (DECISIONS D84).
//! (Stub in the base commit; implemented next.)

use crate::native_run::NativeCode;
use pc_port_core::CodeImage;
use std::path::Path;

/// Loads the cached library for `image` (the ELF at `elf_path`) from
/// `cache_dir` (default: `pcport-native/` next to the ELF), building it with
/// the C compiler (`cc` override, else as [`crate::native::build_executable`])
/// when missing or when `rebuild` is set. Progress messages go to `log`.
pub fn load_or_build(
    image: &CodeImage,
    elf_path: &Path,
    cache_dir: Option<&Path>,
    cc: Option<&str>,
    rebuild: bool,
    log: &mut dyn FnMut(&str),
) -> Result<Box<dyn NativeCode>, String> {
    let _ = (image, elf_path, cache_dir, cc, rebuild, log);
    Err("native libraries are not implemented yet".into())
}
