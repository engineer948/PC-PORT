// SPDX-License-Identifier: GPL-3.0-or-later
//! Rasterisation (D39). Coordinates are 12.4 fixed point; a pixel (i, j) is
//! sampled at (16 i, 16 j). Top-left fill rule: a pixel on a left/top edge is
//! drawn, on a right/bottom edge it is not.

use crate::{bits, mem, reg, Gs, Vertex};

struct Target {
    psm: u8,
    base: u32,
    bw: u32,
    mask: u32,
    sc: (i32, i32, i32, i32), // x0, x1, y0, y1 inclusive
}

fn target(gs: &mut Gs, ctxt: usize) -> Target {
    let f = gs.regs[reg::FRAME_1 as usize + ctxt];
    let s = gs.regs[reg::SCISSOR_1 as usize + ctxt];
    let psm = bits(f, 24, 6) as u8;
    if psm != mem::PSMCT32 && psm != mem::PSMCT24 {
        gs.note_format(psm);
    }
    Target {
        psm,
        base: bits(f, 0, 9) as u32 * 2048,
        bw: bits(f, 16, 6) as u32,
        mask: (f >> 32) as u32,
        sc: (
            bits(s, 0, 11) as i32,
            bits(s, 16, 11) as i32,
            bits(s, 32, 11) as i32,
            bits(s, 48, 11) as i32,
        ),
    }
}

fn plot(gs: &mut Gs, t: &Target, x: i32, y: i32, c: [u8; 4]) {
    if x < t.sc.0 || x > t.sc.1 || y < t.sc.2 || y > t.sc.3 || x < 0 || y < 0 {
        return;
    }
    if let Some(a) = mem::addr(t.psm, t.base, t.bw, x as u32, y as u32) {
        mem::write_px(&mut gs.vram, t.psm, a, u32::from_le_bytes(c), t.mask);
    }
}

/// First pixel index ≥ the 12.4 coordinate `v` (pixels sampled at 16 i).
fn ceil_px(v: i32) -> i32 {
    (v + 15).div_euclid(16)
}

pub fn sprite(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex) {
    let t = target(gs, ctxt);
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    // Clip to the scissor before looping (sprites can be huge).
    let (px0, px1) = (ceil_px(x0).max(t.sc.0), (ceil_px(x1) - 1).min(t.sc.1));
    let (py0, py1) = (ceil_px(y0).max(t.sc.2), (ceil_px(y1) - 1).min(t.sc.3));
    for y in py0..=py1 {
        for x in px0..=px1 {
            plot(gs, &t, x, y, b.rgba);
        }
    }
}

pub fn point(gs: &mut Gs, ctxt: usize, a: Vertex) {
    let t = target(gs, ctxt);
    plot(gs, &t, (a.x + 8) >> 4, (a.y + 8) >> 4, a.rgba);
}

fn lerp(c0: [u8; 4], c1: [u8; 4], num: i64, den: i64) -> [u8; 4] {
    if den == 0 {
        return c1;
    }
    std::array::from_fn(|i| (c0[i] as i64 + (c1[i] as i64 - c0[i] as i64) * num / den) as u8)
}

pub fn line(gs: &mut Gs, ctxt: usize, a: Vertex, b: Vertex, gouraud: bool) {
    let t = target(gs, ctxt);
    let (x0, y0, x1, y1) = (
        (a.x + 8) >> 4,
        (a.y + 8) >> 4,
        (b.x + 8) >> 4,
        (b.y + 8) >> 4,
    );
    let n = (x1 - x0).abs().max((y1 - y0).abs()).min(4096);
    // The last pixel is not drawn (like the hardware's half-open lines).
    for i in 0..n.max(1) {
        let (x, y) = if n == 0 {
            (x0, y0)
        } else {
            (x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n)
        };
        let c = if gouraud {
            lerp(a.rgba, b.rgba, i as i64, n as i64)
        } else {
            b.rgba
        };
        plot(gs, &t, x, y, c);
    }
}

pub fn triangle(gs: &mut Gs, ctxt: usize, v: [Vertex; 3], gouraud: bool) {
    let t = target(gs, ctxt);
    let e = |a: Vertex, b: Vertex, px: i64, py: i64| -> i64 {
        (b.x as i64 - a.x as i64) * (py - a.y as i64)
            - (b.y as i64 - a.y as i64) * (px - a.x as i64)
    };
    let area = e(v[0], v[1], v[2].x as i64, v[2].y as i64);
    if area == 0 {
        return;
    }
    let flat = v[2].rgba; // flat shading uses the last vertex's colour
                          // Orient counter-clockwise in the edge-function sense.
    let v = if area < 0 { [v[0], v[2], v[1]] } else { v };
    let area = area.abs();
    let minx = ceil_px(v.iter().map(|p| p.x).min().unwrap()).max(t.sc.0);
    let maxx = (ceil_px(v.iter().map(|p| p.x).max().unwrap()) - 1).min(t.sc.1);
    let miny = ceil_px(v.iter().map(|p| p.y).min().unwrap()).max(t.sc.2);
    let maxy = (ceil_px(v.iter().map(|p| p.y).max().unwrap()) - 1).min(t.sc.3);
    // Top-left rule: an edge is "inclusive" if it is a top or left edge.
    // With this winding a top edge runs left → right and a left edge upwards.
    let incl = |a: Vertex, b: Vertex| (a.y == b.y && b.x > a.x) || b.y < a.y;
    let edges = [(v[1], v[2]), (v[2], v[0]), (v[0], v[1])];
    for py in miny..=maxy {
        for px in minx..=maxx {
            let (sx, sy) = (16 * px as i64, 16 * py as i64);
            let w: [i64; 3] = std::array::from_fn(|k| e(edges[k].0, edges[k].1, sx, sy));
            let inside = (0..3).all(|k| w[k] > 0 || (w[k] == 0 && incl(edges[k].0, edges[k].1)));
            if !inside {
                continue;
            }
            let c = if gouraud {
                std::array::from_fn(|i| {
                    let s: i64 = (0..3).map(|k| w[k] * v[k].rgba[i] as i64).sum();
                    (s / area).clamp(0, 255) as u8
                })
            } else {
                flat
            };
            plot(gs, &t, px, py, c);
        }
    }
}
