// SPDX-License-Identifier: GPL-3.0-or-later
//! Regression tests for the denial-of-service findings of the 2026-12-01
//! security review: hostile binaries must not make one tool call blow up.

use pc_port_arch_toy::format::write_toy;
use pc_port_arch_toy::isa::{encode, Cc, Op};
use pc_port_mcp::tools::{self, TestOptions, Workspace, MAX_TEST_FUNCTIONS, MAX_TEXT_BYTES};
use std::time::Instant;

fn ws_with(name: &str, bytes: &[u8]) -> (tempfile::TempDir, Workspace) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(name), bytes).unwrap();
    let w = Workspace::confined(d.path()).unwrap();
    (d, w)
}

/// Many entries that all branch into one large shared body (was quadratic).
#[test]
fn discovery_is_bounded() {
    let entries = 2000u32;
    let body = 50_000u32;
    let mut code = vec![];
    for i in 0..entries {
        // entry i: branch to the body start
        let off = (entries - i - 1) as i16;
        code.push(encode(&Op::B { cc: Cc::Al, off }));
    }
    for _ in 0..body {
        code.push(encode(&Op::Add {
            rd: 1,
            ra: 1,
            rb: 2,
        }));
    }
    code.push(0); // halt
    let names: Vec<Vec<u8>> = (0..entries).map(|i| format!("e{i}").into_bytes()).collect();
    let syms: Vec<(u32, &[u8])> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (4 * i as u32, n.as_slice()))
        .collect();
    let (_d, w) = ws_with("blowup.toy", &write_toy(0, 0, &code, &syms, &[]));
    let t = Instant::now();
    let r = tools::analyze(&w, "blowup.toy").unwrap();
    assert!(t.elapsed().as_secs() < 60, "analyze took {:?}", t.elapsed());
    let total: usize = r.functions.iter().map(|f| f.instructions).sum();
    assert!(
        total <= 4 * code.len() + 4096,
        "discovery budget exceeded: {total}"
    );
}

/// Tens of thousands of tiny functions: per-call function/case limits.
#[test]
fn run_tests_limits_functions_and_cases() {
    let n = 5000u32;
    let code = vec![0u32; n as usize]; // all halt
    let names: Vec<Vec<u8>> = (0..n).map(|i| format!("h{i}").into_bytes()).collect();
    let syms: Vec<(u32, &[u8])> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (4 * i as u32, s.as_slice()))
        .collect();
    let (_d, w) = ws_with("many.toy", &write_toy(0, 0, &code, &syms, &[]));
    let r = tools::run_tests(
        &w,
        "many.toy",
        &TestOptions {
            cases: 5000,
            check_c: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.functions.len(), MAX_TEST_FUNCTIONS);
    assert_eq!(r.functions_omitted, n as usize - MAX_TEST_FUNCTIONS);
    assert!(r.cases_per_function * r.functions.len() <= tools::MAX_TOTAL_CASES);
}

/// One huge function: show_function output is capped, C check is skipped.
#[test]
fn huge_function_output_is_capped() {
    let mut code = vec![
        encode(&Op::Add {
            rd: 1,
            ra: 1,
            rb: 2
        });
        60_000
    ];
    code.push(0);
    let (_d, w) = ws_with("big.toy", &write_toy(0, 0, &code, &[], &[]));
    let r = tools::show_function(&w, "big.toy", "0x0").unwrap();
    assert!(r.text_truncated);
    assert!(r.ir.len() <= MAX_TEXT_BYTES + 32 && r.c.len() <= MAX_TEXT_BYTES + 32);
    assert!(r.disassembly.len() <= tools::MAX_LIST);
    assert!(r.instructions_total > tools::MAX_LIST);
    let t = tools::run_tests(
        &w,
        "big.toy",
        &TestOptions {
            cases: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let f = &t.functions[0];
    assert!(!f.c_checked, "huge function must not be compiled");
    assert!(
        f.error.as_deref().unwrap_or("").contains("too large"),
        "{f:?}"
    );
}
