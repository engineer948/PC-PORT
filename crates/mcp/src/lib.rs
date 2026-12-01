// SPDX-License-Identifier: GPL-3.0-or-later
//! PC-PORT's AI-facing surface.
//!
//! - [`tools`]: the tool implementations (pure, synchronous, JSON-serializable
//!   results). The CLI calls these directly (`--json`), the MCP server wraps them.
//! - [`server`]: the MCP server (stdio, official Rust MCP SDK `rmcp`).
//!
//! Security model (see CLAUDE.md "Product requirement"):
//! - binary-derived text is only returned inside `UntrustedText` values
//!   (`"untrusted": true`, escaped, length-capped, injection-flagged);
//! - there is no shell tool and no file-write tool; every path is resolved
//!   inside the workspace root ([`tools::Workspace`]);
//! - generated IR/C never contains binary-derived text.

pub mod server;
pub mod tools;

pub use server::serve_stdio;
pub use tools::Workspace;
