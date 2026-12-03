// SPDX-License-Identifier: GPL-3.0-or-later
//! GS memory layouts (D47): every format fills one page exactly once, and the
//! computed 8/4-bit column swizzle matches rows of the remembered tables
//! (byte / nibble offsets inside a block). Both are from memory — a hardware
//! capture is still needed to *verify* them (LESSONS).

use pc_port_gpu_ps2::mem::{self, Loc};
use std::collections::HashSet;

/// (format, page width, page height) for buffer width 1 (2 for 8/4-bit).
const FORMATS: [(u8, u32, u32, u32); 13] = [
    (mem::PSMCT32, 64, 32, 1),
    (mem::PSMCT24, 64, 32, 1),
    (mem::PSMZ32, 64, 32, 1),
    (mem::PSMZ24, 64, 32, 1),
    (mem::PSMT8H, 64, 32, 1),
    (mem::PSMT4HL, 64, 32, 1),
    (mem::PSMT4HH, 64, 32, 1),
    (mem::PSMCT16, 64, 64, 1),
    (mem::PSMCT16S, 64, 64, 1),
    (mem::PSMZ16, 64, 64, 1),
    (mem::PSMZ16S, 64, 64, 1),
    (mem::PSMT8, 128, 64, 2),
    (mem::PSMT4, 128, 128, 2),
];

#[test]
fn every_format_fills_one_page_exactly_once() {
    for (psm, w, h, bw) in FORMATS {
        let mut seen = HashSet::new();
        for y in 0..h {
            for x in 0..w {
                let l = mem::locate(psm, 0, bw, x, y).unwrap();
                assert!(l.word < 2048, "psm {psm:#x} ({x},{y}) leaves the page");
                assert!(seen.insert(l), "psm {psm:#x} ({x},{y}) collides");
            }
        }
        // The next page starts right after (horizontally for bw > 1 page).
        let next = mem::locate(psm, 0, 2 * bw, w, 0).unwrap();
        assert_eq!(next.word / 2048, 1, "psm {psm:#x}");
        let words: HashSet<usize> = seen.iter().map(|l| l.word).collect();
        assert_eq!(words.len(), 2048, "psm {psm:#x} leaves holes");
    }
}

/// Byte offset inside a block (word × 4 + byte lane).
fn byte(l: Loc) -> u32 {
    (l.word as u32 % 64) * 4 + l.shift / 8
}

#[test]
fn psmt8_column_rows_match_the_table() {
    let rows: [(u32, [u32; 16]); 4] = [
        (
            0,
            [0, 4, 16, 20, 32, 36, 48, 52, 2, 6, 18, 22, 34, 38, 50, 54],
        ),
        (
            2,
            [33, 37, 49, 53, 1, 5, 17, 21, 35, 39, 51, 55, 3, 7, 19, 23],
        ),
        (
            4,
            [
                96, 100, 112, 116, 64, 68, 80, 84, 98, 102, 114, 118, 66, 70, 82, 86,
            ],
        ),
        (
            7,
            [
                73, 77, 89, 93, 105, 109, 121, 125, 75, 79, 91, 95, 107, 111, 123, 127,
            ],
        ),
    ];
    for (y, want) in rows {
        let got: Vec<u32> = (0..16)
            .map(|x| byte(mem::locate(mem::PSMT8, 0, 2, x, y).unwrap()))
            .collect();
        assert_eq!(got, want, "row {y}");
        // Rows 8-15 repeat rows 0-7 in the second half of the block.
        let lower: Vec<u32> = (0..16)
            .map(|x| byte(mem::locate(mem::PSMT8, 0, 2, x, y + 8).unwrap()))
            .collect();
        assert_eq!(lower, want.map(|b| b + 128), "row {}", y + 8);
    }
}

#[test]
fn psmt4_column_rows_match_the_table() {
    let nib = |l: Loc| (l.word as u32 % 64) * 8 + l.shift / 4;
    let row = |y: u32| -> Vec<u32> {
        (0..32)
            .map(|x| nib(mem::locate(mem::PSMT4, 0, 2, x, y).unwrap()))
            .collect()
    };
    assert_eq!(
        row(0)[..16],
        [0, 8, 32, 40, 64, 72, 96, 104, 2, 10, 34, 42, 66, 74, 98, 106]
    );
    assert_eq!(
        row(2)[..16],
        [65, 73, 97, 105, 1, 9, 33, 41, 67, 75, 99, 107, 3, 11, 35, 43]
    );
    assert_eq!(row(4)[..8], [192, 200, 224, 232, 128, 136, 160, 168]);
    assert_eq!(row(1)[24..], [22, 30, 54, 62, 86, 94, 118, 126]);
}

#[test]
fn psmct16_pairs_x_and_x_plus_8_in_one_word() {
    let a = mem::locate(mem::PSMCT16, 0, 1, 0, 0).unwrap();
    let b = mem::locate(mem::PSMCT16, 0, 1, 8, 0).unwrap();
    assert_eq!((a.word, a.shift, b.word, b.shift), (0, 0, 0, 16));
    // Second block of a row is block 2 (PSMCT16) but block 16 in PSMCT16S
    // for the third block column.
    assert_eq!(mem::locate(mem::PSMCT16, 0, 1, 16, 0).unwrap().word, 2 * 64);
    assert_eq!(
        mem::locate(mem::PSMCT16S, 0, 1, 32, 0).unwrap().word,
        16 * 64
    );
    assert_eq!(mem::locate(mem::PSMZ16, 0, 1, 0, 0).unwrap().word, 24 * 64);
}

#[test]
fn write_keeps_neighbouring_fields() {
    let mut vram = vec![0xFFFF_FFFFu32; 4];
    let l = Loc {
        word: 1,
        shift: 8,
        bits: 4,
    };
    mem::write(&mut vram, l, 0x5, 0);
    assert_eq!(vram[1], 0xFFFF_F5FF);
    assert_eq!(mem::read(&vram, l), 5);
    mem::write(&mut vram, l, 0xA, 0x3); // keep the low two bits (01)
    assert_eq!(mem::read(&vram, l), 0x9);
}

#[test]
fn colour_16_bit_round_trip() {
    assert_eq!(
        mem::pack16([0xFF, 0x08, 0x10, 0x80]),
        0x1F | 1 << 5 | 2 << 10 | 1 << 15
    );
    // TEXA: TA0 0x40, TA1 0x7F, AEM on.
    let texa = 0x40 | 1 << 15 | 0x7F << 32;
    assert_eq!(mem::expand16(0x801F, texa), [0xF8, 0, 0, 0x7F]);
    assert_eq!(mem::expand16(0x001F, texa), [0xF8, 0, 0, 0x40]);
    assert_eq!(mem::expand16(0, texa), [0, 0, 0, 0]); // AEM: black → transparent
    assert_eq!(mem::expand16(0, 0x40), [0, 0, 0, 0x40]);
    assert_eq!(mem::mask16(0xFF00_00F8), 0x1F | 1 << 15);
}
