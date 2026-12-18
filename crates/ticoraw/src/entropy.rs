//! Band/packet layout and precinct entropy decoding (ISO/IEC 21122-1 Annex C) for the
//! TicoRAW profile: GCLI prediction, significance, bit-plane data, separate signs and
//! uniform/deadzone dequantisation.
//!
//! Output coefficients are written into one `i32` plane per component (`Hc x Wc`): row
//! `2p` holds the vertical-low line of precinct `p` (bands laid out left to right in
//! horizontal-synthesis order) and row `2p + 1` the vertical-high line. A component
//! without wavelet decomposition stores its two precinct lines in rows `2p` and `2p + 1`.
//!
//! This stage module is public for testing and advanced use; its API may change in minor
//! releases.

use crate::bitstream::BitReader;
use crate::error::{Result, TicoError};
use crate::header::MainHeader;

/// Coding-mode bit: significance sub-packet present.
const D_SIGNIFICANCE: u8 = 2;
/// Coding-mode bit: GCLIs predicted from the line above.
const D_VERTICAL: u8 = 1;
/// Maximum GTLI / bit-plane count.
const TRUNCATION_MAX: i32 = 15;

/// One wavelet band of one component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Band {
    /// Component (0..4) the band belongs to.
    pub component: usize,
    /// Number of coefficients per line.
    pub width: usize,
    /// Lines of this band in each precinct.
    pub lines: usize,
    /// Row offset inside a precinct's two plane rows (0 = vertical low, 1 = vertical high).
    pub row: usize,
    /// First column of the band inside its plane row.
    pub x: usize,
    /// WGT gain `G`.
    pub gain: u8,
    /// WGT priority `P`.
    pub priority: u8,
}

impl Band {
    fn gcli_width(&self, ng: usize) -> usize {
        self.width.div_ceil(ng)
    }
}

/// Static decoding layout derived once from the main header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Component-plane width `W` (`Wf / 2`).
    pub comp_width: usize,
    /// Component-plane height `H` (`Hf / 2`).
    pub comp_height: usize,
    /// Number of components (always 4).
    pub components: usize,
    /// Horizontal decomposition levels per component (vertical levels are 0 or 1).
    pub nlx: Vec<u8>,
    /// Vertical decomposition levels per component (0 or 1).
    pub nly: Vec<u8>,
    /// Bands in component-major order (the order of the precinct-header mode bits).
    pub bands: Vec<Band>,
    /// Packets: (band index, line within the band's precinct lines).
    pub packets: Vec<Vec<(usize, usize)>>,
    /// Precinct rows in the frame (`H / 2`).
    pub precincts: usize,
    /// Precinct rows per slice (`Hsl`, at least 1).
    pub precincts_per_slice: usize,
    /// Coefficients per code group (`Ng`).
    pub ng: usize,
    /// Code groups per significance group (`Ss`).
    pub ss: usize,
    /// Fractional bits (`Fq`): coefficients are stored shifted left by this much.
    pub fq: u32,
    /// Raw-mode GCLI width in bits.
    pub br: u32,
    /// Largest admissible GCLI (nominal coefficient bit depth).
    pub max_gcli: i32,
    /// Uniform (`Qpih = 1`) rather than deadzone dequantisation.
    pub uniform: bool,
    /// `Rm = 1`: an insignificant code group takes GTLI instead of the predicted GCLI.
    pub run_mode: bool,
}

impl Layout {
    /// Validates the header against the supported TicoRAW profile and builds the layout.
    ///
    /// # Errors
    ///
    /// [`TicoError::Unsupported`] when the header is outside the profile;
    /// [`TicoError::Header`] when the WGT length differs from the band count.
    pub fn new(h: &MainHeader) -> Result<Self> {
        let p = &h.pih;
        let unsupported = |what: String| Err(TicoError::Unsupported(what));
        if p.nc != 4 || h.components.len() != 4 {
            return unsupported(format!("{} components (TicoRAW Bayer needs 4)", p.nc));
        }
        if p.cpih != 0 || p.ppoc != 1 {
            return unsupported(format!(
                "Cpih {} / Ppoc {} (expected TicoRAW 0 / 1)",
                p.cpih, p.ppoc
            ));
        }
        if p.cw != 0 {
            return unsupported("column-split precincts (Cw != 0)".into());
        }
        if p.ng != 4 || p.ss == 0 {
            return unsupported(format!("Ng {} / Ss {}", p.ng, p.ss));
        }
        // Bound coefficient magnitudes (GCLIs are capped at Bw); the inverse transforms also
        // wrap rather than panic should a crafted stream still reach the i32 limits.
        if p.fq > 8 || p.bw > 20 || !(1..=8).contains(&p.br) {
            return unsupported(format!("Fq {} / Bw {} / Br {}", p.fq, p.bw, p.br));
        }
        if p.fs != 1 {
            return unsupported(format!(
                "Fs {} (only separate sign sub-packets are supported)",
                p.fs
            ));
        }
        if p.qpih > 1 || p.rm > 1 {
            return unsupported(format!("Qpih {} / Rm {}", p.qpih, p.rm));
        }
        let (mut nlx, mut nly) = (Vec::new(), Vec::new());
        for c in &h.components {
            if c.sx != 1 || c.sy != 1 {
                return unsupported(format!("component sampling {}x{}", c.sx, c.sy));
            }
            let (lx, ly) = match c.extension.first() {
                Some(&b) => (b >> 4, b & 15),
                None => (p.nlx, p.nly),
            };
            if ly > 1 || (ly == 0 && lx != 0) || lx > 8 {
                return unsupported(format!("decomposition NLx {lx} NLy {ly}"));
            }
            nlx.push(lx);
            nly.push(ly);
        }
        let comp_width = p.wf as usize / 2;
        let comp_height = p.hf as usize / 2;
        if comp_width < 8 || comp_height < 2 || p.wf % 2 != 0 || p.hf % 4 != 0 {
            return unsupported(format!("frame {}x{}", p.wf, p.hf));
        }

        // Bands in component-major order with their plane placement.
        let mut bands = Vec::new();
        let mut first_band = Vec::new();
        for c in 0..4 {
            first_band.push(bands.len());
            let band = |width, lines, row, x| Band {
                component: c,
                width,
                lines,
                row,
                x,
                gain: 0,
                priority: 0,
            };
            if nlx[c] == 0 {
                bands.push(band(comp_width, 2, 0, 0));
                continue;
            }
            // Widths of the horizontal pyramid of the vertical-low line.
            let mut highs = Vec::new();
            let mut w = comp_width;
            for _ in 0..nlx[c] {
                highs.push(w / 2);
                w -= w / 2;
            }
            let mut x = 0;
            bands.push(band(w, 1, 0, x));
            x += w;
            for &hw in highs.iter().rev() {
                bands.push(band(hw, 1, 0, x));
                x += hw;
            }
            let low1 = comp_width - comp_width / 2;
            bands.push(band(low1, 1, 1, 0));
            bands.push(band(comp_width / 2, 1, 1, low1));
        }
        if bands.len() != h.weights.len() {
            return Err(TicoError::Header(format!(
                "{} WGT entries for {} bands",
                h.weights.len(),
                bands.len()
            )));
        }

        // Ppoc = 1: for each precinct line, one packet per component in index order.
        let mut packets = Vec::new();
        for line in 0..2 {
            for c in 0..4 {
                let start = first_band[c];
                let end = first_band.get(c + 1).copied().unwrap_or(bands.len());
                let members: Vec<(usize, usize)> = if nlx[c] == 0 {
                    vec![(start, line)]
                } else {
                    (start..end)
                        .filter(|&b| bands[b].row == line)
                        .map(|b| (b, 0))
                        .collect()
                };
                packets.push(members);
            }
        }
        // WGT entries are listed in order of first appearance in the packet sequence.
        let mut weighted = vec![false; bands.len()];
        let mut weights = h.weights.iter();
        for &(b, _) in packets.iter().flatten() {
            if !std::mem::replace(&mut weighted[b], true) {
                let Some(&(gain, priority)) = weights.next() else {
                    return Err(TicoError::Header("WGT has fewer entries than bands".into()));
                };
                bands[b].gain = gain;
                bands[b].priority = priority;
            }
        }

        let precincts = comp_height / 2;
        Ok(Self {
            comp_width,
            comp_height,
            components: 4,
            nlx,
            nly,
            bands,
            packets,
            precincts,
            precincts_per_slice: p.hsl.max(1) as usize,
            ng: p.ng as usize,
            ss: p.ss as usize,
            fq: u32::from(p.fq),
            br: u32::from(p.br),
            max_gcli: i32::from(p.bw),
            uniform: p.qpih == 1,
            run_mode: p.rm == 1,
        })
    }

    /// Number of slices in the frame.
    #[must_use]
    pub fn slices(&self) -> usize {
        self.precincts.div_ceil(self.precincts_per_slice)
    }
}

/// Per-band GCLI state carried from one precinct to the next within a slice.
#[derive(Debug, Clone)]
struct BandState {
    gtli: i32,
    /// Stride (GCLIs per line) for this band.
    gw: usize,
    /// Flattened GCLIs of every line of this band in the current precinct (`lines * gw`).
    gclis: Vec<i32>,
}

impl BandState {
    fn line(&self, line: usize) -> &[i32] {
        &self.gclis[line * self.gw..(line + 1) * self.gw]
    }

    fn line_mut(&mut self, line: usize) -> &mut [i32] {
        &mut self.gclis[line * self.gw..(line + 1) * self.gw]
    }
}

struct SliceWorkspace {
    modes: Vec<u8>,
    top: Vec<BandState>,
    cur: Vec<BandState>,
    has_top: bool,
    sig_flags: Vec<Vec<bool>>,
    leftovers: Vec<usize>,
    coeffs: Vec<Vec<i32>>,
}

impl SliceWorkspace {
    fn new(layout: &Layout) -> Self {
        let nb = layout.bands.len();
        let make_states = || {
            layout
                .bands
                .iter()
                .map(|b| {
                    let gw = b.gcli_width(layout.ng);
                    BandState {
                        gtli: 0,
                        gw,
                        gclis: vec![0; b.lines * gw],
                    }
                })
                .collect::<Vec<_>>()
        };
        let max_pkt = layout.packets.iter().map(Vec::len).max().unwrap_or(0);
        let max_band_w = layout.bands.iter().map(|b| b.width).max().unwrap_or(0);
        Self {
            modes: vec![0u8; nb],
            top: make_states(),
            cur: make_states(),
            has_top: false,
            sig_flags: (0..max_pkt).map(|_| Vec::new()).collect(),
            leftovers: vec![0usize; max_pkt],
            coeffs: (0..max_pkt)
                .map(|_| Vec::with_capacity(max_band_w))
                .collect(),
        }
    }
}

/// Decodes every precinct of one slice into its rows of the component planes.
///
/// `data` starts right after the slice's SLH marker; `planes[c]` covers exactly the rows of
/// this slice. Returns the number of bytes consumed.
///
/// # Errors
///
/// [`TicoError::Truncated`] or [`TicoError::Entropy`] when the precinct data is shorter
/// than declared or inconsistent with it.
pub fn decode_slice(
    layout: &Layout,
    data: &[u8],
    first_precinct: usize,
    planes: &mut [&mut [i32]],
) -> Result<usize> {
    let n_prec = layout
        .precincts_per_slice
        .min(layout.precincts - first_precinct);
    let mut pos = 0;
    let mut ws = SliceWorkspace::new(layout);
    for p in 0..n_prec {
        let used = decode_precinct(layout, &data[pos..], &mut ws, p, planes)?;
        pos += used;
        std::mem::swap(&mut ws.top, &mut ws.cur);
        ws.has_top = true;
    }
    Ok(pos)
}

fn decode_precinct(
    layout: &Layout,
    data: &[u8],
    ws: &mut SliceWorkspace,
    p: usize,
    planes: &mut [&mut [i32]],
) -> Result<usize> {
    let nb = layout.bands.len();
    let header_len = 5 + (2 * nb).div_ceil(8);
    if data.len() < header_len {
        return Err(TicoError::Truncated {
            what: "precinct header",
            offset: 0,
        });
    }
    let mut r = BitReader::new(&data[..header_len]);
    let lprc = r.read(24)? as usize;
    let q = r.read(8)? as i32;
    let rf = r.read(8)? as i32;
    for m in &mut ws.modes {
        *m = r.read(2)? as u8;
    }
    let body = data
        .get(header_len..header_len + lprc)
        .ok_or(TicoError::Truncated {
            what: "precinct body",
            offset: header_len,
        })?;

    for (b, st) in layout.bands.iter().zip(&mut ws.cur) {
        let pump = i32::from(i32::from(b.priority) < rf);
        let g = i32::from(b.gain) + pump;
        st.gtli = if q < g {
            0
        } else {
            (q - g).min(TRUNCATION_MAX)
        };
    }

    let mut r = BitReader::new(body);
    for packet in &layout.packets {
        // TicoRAW always writes long 7-byte packet headers: Dr 1, Ldat 20, Lcnt 20, Lsgn 15.
        let ph = r.read(8)? as u64;
        let rest = u64::from(r.read(24)?) << 24 | u64::from(r.read(24)?);
        let hdr = ph << 48 | rest;
        let raw = hdr >> 55 & 1 == 1;
        let ldat = (hdr >> 35 & 0xF_FFFF) as usize;
        let lcnt = (hdr >> 15 & 0xF_FFFF) as usize;
        let lsgn = (hdr & 0x7FFF) as usize;

        // Significance sub-packet.
        if raw {
            for s in &mut ws.sig_flags[..packet.len()] {
                s.clear();
            }
        } else {
            for (i, &(b, _)) in packet.iter().enumerate() {
                ws.sig_flags[i].clear();
                if ws.modes[b] & D_SIGNIFICANCE != 0 {
                    let n = layout.bands[b].gcli_width(layout.ng).div_ceil(layout.ss);
                    for _ in 0..n {
                        ws.sig_flags[i].push(r.bit()?);
                    }
                }
            }
            r.align();
        }

        // GCLI sub-packet.
        let start = r.byte_pos();
        for (i, &(b, line)) in packet.iter().enumerate() {
            let band = &layout.bands[b];
            let gw = ws.cur[b].gw;
            let gtli = ws.cur[b].gtli;
            if raw {
                let dst = ws.cur[b].line_mut(line);
                for v in dst.iter_mut().take(gw) {
                    *v = r.read(layout.br)? as i32;
                }
            } else {
                // Reference line: previous line of this precinct, else last line of the
                // previous precinct in the slice; none at a slice start (zero prediction).
                let vertical = ws.modes[b] & D_VERTICAL != 0;
                let flags = if ws.modes[b] & D_SIGNIFICANCE != 0 {
                    Some(&ws.sig_flags[i][..])
                } else {
                    None
                };
                if line > 0 {
                    // Split within `ws.cur[b].gclis` to satisfy the borrow checker.
                    let (prev_slice, cur_slice) = ws.cur[b].gclis.split_at_mut(line * gw);
                    let ref_line = &prev_slice[(line - 1) * gw..line * gw];
                    let dst = &mut cur_slice[..gw];
                    decode_gclis(
                        &mut r,
                        gw,
                        gtli,
                        layout,
                        flags,
                        if vertical {
                            Some((ref_line, gtli))
                        } else {
                            None
                        },
                        dst,
                    )?;
                } else {
                    let reference = if vertical && ws.has_top {
                        Some((ws.top[b].line(band.lines - 1), ws.top[b].gtli))
                    } else {
                        None
                    };
                    let dst = ws.cur[b].line_mut(0);
                    decode_gclis(&mut r, gw, gtli, layout, flags, reference, dst)?;
                }
            }
        }
        r.align();
        skip_to(&mut r, start, lcnt, "GCLI")?;

        // Data sub-packet: magnitudes, dequantised in place.
        let start = r.byte_pos();
        for (i, &(b, line)) in packet.iter().enumerate() {
            let band = &layout.bands[b];
            let gtli = ws.cur[b].gtli;
            let out = &mut ws.coeffs[i];
            out.clear();
            out.resize(band.width, 0);
            ws.leftovers[i] = decode_data(&mut r, ws.cur[b].line(line), gtli, layout, out)?;
        }
        r.align();
        skip_to(&mut r, start, ldat, "data")?;

        // Sign sub-packet (Fs = 1).
        let start = r.byte_pos();
        for (i, out) in ws.coeffs[..packet.len()].iter_mut().enumerate() {
            for v in out.iter_mut().filter(|v| **v != 0) {
                if r.bit()? {
                    *v = -*v;
                }
            }
            r.skip(ws.leftovers[i])?;
        }
        r.align();
        skip_to(&mut r, start, lsgn, "sign")?;

        for (&(b, line), out) in packet.iter().zip(&ws.coeffs[..packet.len()]) {
            let band = &layout.bands[b];
            let row = 2 * p + band.row + line;
            let plane = &mut planes[band.component];
            let dst = &mut plane[row * layout.comp_width + band.x..][..band.width];
            for (d, &v) in dst.iter_mut().zip(out) {
                *d = v << layout.fq;
            }
        }
    }
    Ok(header_len + lprc)
}

fn skip_to(r: &mut BitReader<'_>, start: usize, len: usize, what: &str) -> Result<()> {
    let used = r.byte_pos() - start;
    if used > len {
        return Err(TicoError::Entropy(format!(
            "{what} sub-packet overran its {len} bytes (read {used})"
        )));
    }
    r.skip((len - used) * 8)
}

/// Decodes one band line of GCLIs (non-raw mode) into `out` (`out.len() >= gw`).
fn decode_gclis(
    r: &mut BitReader<'_>,
    gw: usize,
    gtli: i32,
    layout: &Layout,
    significance: Option<&[bool]>,
    reference: Option<(&[i32], i32)>,
    out: &mut [i32],
) -> Result<()> {
    for (g, slot) in out.iter_mut().enumerate().take(gw) {
        let insignificant = significance.is_some_and(|s| s[g / layout.ss]);
        let v = match reference {
            None => {
                if insignificant {
                    gtli
                } else {
                    gtli + r.unary(64)? as i32
                }
            }
            Some((top, gtli_top)) => {
                let t = gtli_top.max(gtli);
                let m_top = top[g].max(t);
                if insignificant {
                    if layout.run_mode { gtli } else { m_top }
                } else {
                    let x = r.unary(64)? as i32;
                    let thr = (m_top - gtli).max(0);
                    let delta = if x > 2 * thr {
                        x - thr
                    } else if x & 1 == 1 {
                        -(x + 1) / 2
                    } else {
                        x / 2
                    };
                    m_top + delta
                }
            }
        };
        *slot = v;
    }
    Ok(())
}

/// Decodes one band line of bit-plane data into dequantised magnitudes; returns the number
/// of non-zero coefficients that fall past the band end (their signs must be skipped).
fn decode_data(
    r: &mut BitReader<'_>,
    gclis: &[i32],
    gtli: i32,
    layout: &Layout,
    out: &mut [i32],
) -> Result<usize> {
    let ng = layout.ng;
    let mut leftover = 0;
    for (g, &gcli) in gclis.iter().enumerate() {
        let planes = gcli - gtli;
        if planes <= 0 {
            continue;
        }
        if planes > TRUNCATION_MAX || gcli > layout.max_gcli {
            return Err(TicoError::Entropy(format!(
                "{planes} bit planes in a code group"
            )));
        }
        let mut mag = [0i32; 4];
        for _ in 0..planes {
            let nib = r.read(4)? as i32;
            for (k, m) in mag.iter_mut().enumerate() {
                *m = (*m << 1) | (nib >> (3 - k) & 1);
            }
        }
        for (k, &m) in mag.iter().enumerate() {
            let idx = g * ng + k;
            let v = dequantise(m << gtli, gcli, gtli, layout.uniform);
            if idx < out.len() {
                out[idx] = v;
            } else if v != 0 {
                leftover += 1;
            }
        }
    }
    Ok(leftover)
}

#[inline]
fn dequantise(v: i32, gcli: i32, gtli: i32, uniform: bool) -> i32 {
    if gtli == 0 || v == 0 {
        return v;
    }
    if uniform {
        let s = gcli - gtli + 1;
        let (mut acc, mut x) = (0, v);
        while x > 0 {
            acc += x;
            x >>= s;
        }
        acc
    } else {
        v | 1 << (gtli - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_dequantisation_matches_reference() {
        // 1 plane above GTLI 3: v = 1 << 3 = 8, s = 2 -> 8 + 2 = 10
        assert_eq!(dequantise(8, 4, 3, true), 10);
        assert_eq!(dequantise(8, 4, 0, true), 8);
        assert_eq!(dequantise(0, 4, 3, true), 0);
        // deadzone sets the half-step bit
        assert_eq!(dequantise(8, 4, 3, false), 12);
    }
}
