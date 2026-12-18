//! Inverse Star-Tetrix multi-component transform (ISO/IEC 21122-1 Annex F lifting steps,
//! with the fixed parameters TicoRAW uses: e1 = e2 = 0, full vertical extent, no chroma
//! gains) and assembly of the RGGB mosaic through the vendor transfer curve.
//!
//! Component roles in codestream order: 0 = Y (green at quad (0,1)), 1 = Cr (red at
//! (0,0)), 2 = Delta (green at (1,0)), 3 = Cb (blue at (1,1)). Neighbour lookups reflect at
//! the CFA grid edges, which in plane coordinates is index clamping.
//!
//! This stage module is public for testing and advanced use; its API may change in minor
//! releases.

use crate::header::TransferCurve;

/// Plane accessor with edge clamping.
#[derive(Clone, Copy)]
struct Plane<'a> {
    data: &'a [i32],
    w: usize,
    h: usize,
}

impl Plane<'_> {
    #[inline]
    fn at(&self, y: isize, x: isize) -> i32 {
        let y = y.clamp(0, self.h as isize - 1) as usize;
        let x = x.clamp(0, self.w as isize - 1) as usize;
        self.data[y * self.w + x]
    }
}

/// Sum of four taps. Arithmetic wraps: valid streams stay far from `i32` limits, and
/// crafted ones must not panic.
#[inline]
fn sum4(a: i32, b: i32, c: i32, d: i32) -> i32 {
    a.wrapping_add(b).wrapping_add(c).wrapping_add(d)
}

/// Runs one lifting step: `target[y][x] += f(y, x)` for every sample.
fn lift(target: &mut [i32], w: usize, f: impl Fn(isize, isize) -> i32 + Sync + Send) {
    crate::par_chunks_mut(target, w, |y, row| {
        for (x, v) in row.iter_mut().enumerate() {
            *v = v.wrapping_add(f(y as isize, x as isize));
        }
    });
}

/// Runs one lifting step with peeled 1-pixel borders so interior rows vectorize cleanly.
fn lift_peeled(
    target: &mut [i32],
    w: usize,
    h: usize,
    border: impl Fn(isize, isize) -> i32 + Sync + Send,
    interior: impl Fn(usize, usize) -> i32 + Sync + Send,
) {
    crate::par_chunks_mut(target, w, |y, row| {
        if y == 0 || y + 1 == h {
            let yi = y as isize;
            for (x, v) in row.iter_mut().enumerate() {
                *v = v.wrapping_add(border(yi, x as isize));
            }
        } else {
            let yi = y as isize;
            row[0] = row[0].wrapping_add(border(yi, 0));
            for x in 1..w - 1 {
                row[x] = row[x].wrapping_add(interior(y, x));
            }
            row[w - 1] = row[w - 1].wrapping_add(border(yi, (w - 1) as isize));
        }
    });
}

/// Inverts Star-Tetrix in place on the four component planes `[Y, Cr, Delta, Cb]`.
pub fn inverse_star_tetrix(planes: &mut [Vec<i32>; 4], w: usize, h: usize) {
    let [yp, rp, dp, bp] = planes;
    if w < 2 || h < 2 {
        // 1. Undo the average step on Y sites (diagonal Delta neighbours).
        {
            let d = Plane { data: dp, w, h };
            lift(yp, w, |y, x| {
                -(sum4(
                    d.at(y - 1, x),
                    d.at(y - 1, x + 1),
                    d.at(y, x),
                    d.at(y, x + 1),
                ) >> 3)
            });
        }
        // 2. Undo the delta step on Delta sites (diagonal Y neighbours, already restored).
        {
            let g = Plane { data: yp, w, h };
            lift(dp, w, |y, x| {
                sum4(
                    g.at(y, x - 1),
                    g.at(y, x),
                    g.at(y + 1, x - 1),
                    g.at(y + 1, x),
                ) >> 2
            });
        }
        // 3. Undo the Y update on both green sites (4-neighbour chroma).
        {
            let r = Plane { data: rp, w, h };
            let b = Plane { data: bp, w, h };
            lift(yp, w, |y, x| {
                -(sum4(r.at(y, x), r.at(y, x + 1), b.at(y - 1, x), b.at(y, x)) >> 3)
            });
            lift(dp, w, |y, x| {
                -(sum4(b.at(y, x - 1), b.at(y, x), r.at(y, x), r.at(y + 1, x)) >> 3)
            });
        }
        // 4. Undo the chroma step on R and B sites (4-neighbour greens).
        {
            let g = Plane { data: yp, w, h };
            let d = Plane { data: dp, w, h };
            lift(rp, w, |y, x| {
                sum4(g.at(y, x - 1), g.at(y, x), d.at(y - 1, x), d.at(y, x)) >> 2
            });
            lift(bp, w, |y, x| {
                sum4(d.at(y, x), d.at(y, x + 1), g.at(y, x), g.at(y + 1, x)) >> 2
            });
        }
        return;
    }

    // 1. Undo the average step on Y sites (diagonal Delta neighbours).
    {
        let d = Plane { data: dp, w, h };
        lift_peeled(
            yp,
            w,
            h,
            |y, x| {
                -(sum4(
                    d.at(y - 1, x),
                    d.at(y - 1, x + 1),
                    d.at(y, x),
                    d.at(y, x + 1),
                ) >> 3)
            },
            |y, x| {
                let prev = &dp[(y - 1) * w..y * w];
                let cur = &dp[y * w..(y + 1) * w];
                -(sum4(prev[x], prev[x + 1], cur[x], cur[x + 1]) >> 3)
            },
        );
    }
    // 2. Undo the delta step on Delta sites (diagonal Y neighbours, already restored).
    {
        let g = Plane { data: yp, w, h };
        lift_peeled(
            dp,
            w,
            h,
            |y, x| {
                sum4(
                    g.at(y, x - 1),
                    g.at(y, x),
                    g.at(y + 1, x - 1),
                    g.at(y + 1, x),
                ) >> 2
            },
            |y, x| {
                let cur = &yp[y * w..(y + 1) * w];
                let next = &yp[(y + 1) * w..(y + 2) * w];
                sum4(cur[x - 1], cur[x], next[x - 1], next[x]) >> 2
            },
        );
    }
    // 3. Undo the Y update on both green sites (4-neighbour chroma).
    {
        let r = Plane { data: rp, w, h };
        let b = Plane { data: bp, w, h };
        lift_peeled(
            yp,
            w,
            h,
            |y, x| -(sum4(r.at(y, x), r.at(y, x + 1), b.at(y - 1, x), b.at(y, x)) >> 3),
            |y, x| {
                let r_cur = &rp[y * w..(y + 1) * w];
                let b_prev = &bp[(y - 1) * w..y * w];
                let b_cur = &bp[y * w..(y + 1) * w];
                -(sum4(r_cur[x], r_cur[x + 1], b_prev[x], b_cur[x]) >> 3)
            },
        );
        lift_peeled(
            dp,
            w,
            h,
            |y, x| -(sum4(b.at(y, x - 1), b.at(y, x), r.at(y, x), r.at(y + 1, x)) >> 3),
            |y, x| {
                let b_cur = &bp[y * w..(y + 1) * w];
                let r_cur = &rp[y * w..(y + 1) * w];
                let r_next = &rp[(y + 1) * w..(y + 2) * w];
                -(sum4(b_cur[x - 1], b_cur[x], r_cur[x], r_next[x]) >> 3)
            },
        );
    }
    // 4. Undo the chroma step on R and B sites (4-neighbour greens).
    {
        let g = Plane { data: yp, w, h };
        let d = Plane { data: dp, w, h };
        lift_peeled(
            rp,
            w,
            h,
            |y, x| sum4(g.at(y, x - 1), g.at(y, x), d.at(y - 1, x), d.at(y, x)) >> 2,
            |y, x| {
                let g_cur = &yp[y * w..(y + 1) * w];
                let d_prev = &dp[(y - 1) * w..y * w];
                let d_cur = &dp[y * w..(y + 1) * w];
                sum4(g_cur[x - 1], g_cur[x], d_prev[x], d_cur[x]) >> 2
            },
        );
        lift_peeled(
            bp,
            w,
            h,
            |y, x| sum4(d.at(y, x), d.at(y, x + 1), g.at(y, x), g.at(y + 1, x)) >> 2,
            |y, x| {
                let d_cur = &dp[y * w..(y + 1) * w];
                let g_cur = &yp[y * w..(y + 1) * w];
                let g_next = &yp[(y + 1) * w..(y + 2) * w];
                sum4(d_cur[x], d_cur[x + 1], g_cur[x], g_next[x]) >> 2
            },
        );
    }
}

/// Interleaves the restored planes into an RGGB mosaic of `2w x 2h` through `curve`, writing
/// into `out` (`out.len() == 4 * w * h`).
pub fn assemble_rggb_into(
    planes: &[Vec<i32>; 4],
    w: usize,
    h: usize,
    curve: &TransferCurve,
    out: &mut [u16],
) {
    debug_assert_eq!(out.len(), 4 * w * h);
    let lut = curve.to_lut();
    let [yp, rp, dp, bp] = planes;
    crate::par_chunks_mut(out, 4 * w, |y, pair| {
        let (top, bottom) = pair.split_at_mut(2 * w);
        let at = y * w;
        for x in 0..w {
            top[2 * x] = lut.apply(rp[at + x]);
            top[2 * x + 1] = lut.apply(yp[at + x]);
            bottom[2 * x] = lut.apply(dp[at + x]);
            bottom[2 * x + 1] = lut.apply(bp[at + x]);
        }
    });
}

/// Interleaves the restored planes into an RGGB mosaic of `2w x 2h` through `curve`.
#[must_use]
pub fn assemble_rggb(
    planes: &[Vec<i32>; 4],
    w: usize,
    h: usize,
    curve: &TransferCurve,
) -> Vec<u16> {
    let mut out = vec![0u16; 4 * w * h];
    assemble_rggb_into(planes, w, h, curve, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_field_is_invariant() {
        // With all chroma and delta at zero and Y constant, the inverse leaves greens at Y
        // and restores R/B to the green average.
        let (w, h) = (5, 4);
        let mut planes = [
            vec![100; w * h],
            vec![0; w * h],
            vec![0; w * h],
            vec![0; w * h],
        ];
        inverse_star_tetrix(&mut planes, w, h);
        assert!(planes[0].iter().all(|&v| v == 100));
        assert!(planes[2].iter().all(|&v| v == 100));
        assert!(planes[1].iter().all(|&v| v == 100));
        assert!(planes[3].iter().all(|&v| v == 100));
    }
}
