// SPDX-License-Identifier: GPL-3.0-or-later
//! Interrupt-handler chain order (`Add*Handler` `next`), removal and the
//! enable flag. Expected orders are the real-PS2 outputs of ps2autotests
//! `kernel/ee/interrupt/{intc,dmac}_order`.

use pc_port_runtime_ps2::intc::Chain;

/// Handler addresses (0x100 * n) in chain order for cause 2.
fn order(c: &Chain) -> Vec<u32> {
    c.enabled(2).iter().map(|h| h.0 / 0x100).collect()
}

fn add(c: &mut Chain, n: u32, next: u32) -> u32 {
    c.add(2, 0x100 * n, 0, next, true)
}

const BACK: u32 = u32::MAX; // -1

#[test]
fn push_back_push_front_and_mixed() {
    let mut c = Chain::default();
    for n in 1..=3 {
        add(&mut c, n, BACK);
    }
    assert_eq!(order(&c), [1, 2, 3]);
    let mut c = Chain::default();
    for n in 1..=3 {
        add(&mut c, n, 0);
    }
    assert_eq!(order(&c), [3, 2, 1]);
    let mut c = Chain::default();
    add(&mut c, 1, BACK);
    add(&mut c, 2, 0);
    add(&mut c, 3, BACK);
    add(&mut c, 4, 0);
    assert_eq!(order(&c), [4, 2, 1, 3]);
}

#[test]
fn relative_insert_goes_before_the_named_handler() {
    let mut c = Chain::default();
    add(&mut c, 1, BACK);
    let two = add(&mut c, 2, BACK);
    add(&mut c, 3, BACK);
    add(&mut c, 4, two);
    assert_eq!(order(&c), [1, 4, 2, 3]);
    // An id that is not on this cause's chain appends.
    add(&mut c, 5, 999);
    assert_eq!(order(&c), [1, 4, 2, 3, 5]);
}

#[test]
fn remove_unknown_ids_and_other_causes() {
    let mut c = Chain::default();
    let a = add(&mut c, 1, BACK);
    let b = add(&mut c, 2, BACK);
    let other = c.add(3, 0x900, 0, BACK, true);
    assert!(a > 0 && a != b && b != other);
    assert!(!c.remove(2, other), "id of another cause");
    assert!(c.remove(2, b));
    assert!(!c.remove(2, b), "already removed");
    assert_eq!(order(&c), [1]);
    assert_eq!(c.enabled(3), [(0x900, 0)]);
    // Ids are never reused.
    assert!(add(&mut c, 7, BACK) > other);
}

#[test]
fn disabled_handlers_are_skipped_and_causes_toggle_together() {
    let mut c = Chain::default();
    let a = c.add(9, 0x100, 0, BACK, false);
    c.add(9, 0x200, 0, BACK, false);
    assert!(c.enabled(9).is_empty());
    c.set_cause_enabled(9, true);
    assert_eq!(c.enabled(9).len(), 2);
    assert!(c.set_enabled(9, a, false));
    assert_eq!(c.enabled(9), [(0x200, 0)]);
    assert!(!c.set_enabled(9, 999, true));
}
