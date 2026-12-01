// SPDX-License-Identifier: GPL-3.0-or-later
//! Heuristic prompt-injection detection and sanitizing for untrusted text.
//!
//! PC-PORT feeds text derived from untrusted sources (strings and symbols
//! extracted from game binaries, downloaded files, tool output) into the
//! context of an AI model. This crate offers two things:
//!
//! * [`scan_text`] / [`scan_bytes`]: a **heuristic** detector that flags text
//!   that looks like an attempt to steer an AI agent (directives addressed to
//!   an AI, requests to run commands or hand over secrets, hidden Unicode, HTML
//!   comments, invisible styling, base64-smuggled payloads, odd whitespace).
//! * [`escape_untrusted`] / [`UntrustedText`]: escaping of control, invisible,
//!   bidi and other non-printing characters plus length capping, so untrusted
//!   text can be shown to a model or a human as clearly labeled *data*.
//!
//! Detection is heuristic: it will miss cleverly obfuscated attacks and will
//! occasionally flag benign text. It is a tripwire, not a defense. The real
//! defense is to always treat untrusted text as data and never as
//! instructions, to grant least privilege, and to require human confirmation
//! for risky actions.

pub mod detect;
pub mod sanitize;

pub use detect::{scan_bytes, scan_text, Category, Finding, ScanReport, Severity};
pub use sanitize::{escape_untrusted, UntrustedText, DEFAULT_MAX_CHARS};
