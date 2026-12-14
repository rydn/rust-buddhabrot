//! Monte-Carlo orbit sampling into per-band density histograms.
//!
//! Speed tricks, in order of impact:
//!  1. Importance grid: a coarse pre-pass finds the cells of the c-plane that
//!     can produce a plotted orbit (cells on the Mandelbrot boundary). Samples
//!     are drawn uniformly from those cells only, so no time is wasted deep in
//!     the set or far outside it.
//!  2. Conjugate symmetry: only Im(c) >= 0 is sampled; each orbit is also
//!     plotted mirrored, doubling the useful work per iteration.
//!  3. Analytic rejection of the main cardioid and period-2 bulb.
//!  4. Brent-style periodicity detection, so orbits that settle into a cycle
//!     bail out long before max_iter.
//!  5. Each orbit is iterated once and stored, then replayed into the
//!     histogram only if it escaped inside the plotted iteration window.

use crate::rng::Rng;
use crate::view::{Rect, View};

pub const BANDS: usize = 3;

#[derive(Clone, Copy, Debug)]
pub struct SamplerConfig {
    pub max_iter: u32,
    /// Orbits escaping in fewer iterations are discarded (removes outer haze).
    pub min_iter: u32,
    /// Escape iteration where band 0 ("cloud") ends and band 1 begins.
    pub band1: u32,
    /// Escape iteration where band 1 ("filaments") ends and band 2 ("core") begins.
    pub band2: u32,
}

impl SamplerConfig {
    pub fn from_max_iter(max_iter: u32, min_iter: u32) -> Self {
        SamplerConfig {
            max_iter,
            min_iter,
            band1: (max_iter / 100).max(min_iter + 1),
            band2: (max_iter / 10).max(min_iter + 2),
        }
    }
}

#[inline(always)]
fn in_main_bulbs(cr: f64, ci: f64) -> bool {
    let ci2 = ci * ci;
    let xr = cr - 0.25;
    let q = xr * xr + ci2;
    if q * (q + xr) <= 0.25 * ci2 {
        return true;
    }
    let xb = cr + 1.0;
    xb * xb + ci2 <= 0.0625
}

/// Iterates z -> z^2 + c. Returns `Some(k)` if the orbit escapes |z| > 2,
/// where k is the number of in-disc points (stored in `orbit[..k]` when
/// `STORE`). Returns `None` if the orbit is bounded or periodic.
#[inline(always)]
fn iterate<const STORE: bool>(
    cr: f64,
    ci: f64,
    max_iter: u32,
    orbit: &mut [(f64, f64)],
) -> Option<u32> {
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let (mut x2, mut y2) = (0.0f64, 0.0f64);
    let (mut px, mut py) = (0.0f64, 0.0f64);
    let mut next_check = 8u32;
    for i in 0..max_iter {
        y = 2.0 * x * y + ci;
        x = x2 - y2 + cr;
        x2 = x * x;
        y2 = y * y;
        if x2 + y2 > 4.0 {
            return Some(i);
        }
        if STORE {
            orbit[i as usize] = (x, y);
        }
        if (x - px).abs() < 1e-13 && (y - py).abs() < 1e-13 {
            return None;
        }
        if i == next_check {
            px = x;
            py = y;
            next_check <<= 1;
        }
    }
    None
}

/// Cells of the c-plane (upper half only) worth sampling.
pub struct Grid {
    cells: Vec<u32>,
    gw: u32,
    re0: f64,
    im0: f64,
    cell: f64,
}

impl Grid {
    const RE0: f64 = -2.0;
    const RE1: f64 = 0.6;
    const IM0: f64 = 0.0;
    const IM1: f64 = 1.25;
    const CELL: f64 = 1.0 / 128.0;
    const SUB: usize = 4;

    pub fn build(cfg: &SamplerConfig, rng: &mut Rng) -> Self {
        let gw = ((Self::RE1 - Self::RE0) / Self::CELL).ceil() as usize;
        let gh = ((Self::IM1 - Self::IM0) / Self::CELL).ceil() as usize;
        let limit = cfg.max_iter.min(4096);
        let mut keep = vec![false; gw * gh];
        let sub = Self::SUB;
        let step = Self::CELL / sub as f64;

        for gy in 0..gh {
            for gx in 0..gw {
                let (mut inside, mut fast, mut contrib) = (0u32, 0u32, 0u32);
                for sy in 0..sub {
                    for sx in 0..sub {
                        let cr = Self::RE0 + gx as f64 * Self::CELL + (sx as f64 + rng.f64()) * step;
                        let ci = Self::IM0 + gy as f64 * Self::CELL + (sy as f64 + rng.f64()) * step;
                        if in_main_bulbs(cr, ci) {
                            inside += 1;
                            continue;
                        }
                        match iterate::<false>(cr, ci, limit, &mut []) {
                            None => inside += 1,
                            Some(k) if k + 1 >= cfg.min_iter => contrib += 1,
                            Some(_) => fast += 1,
                        }
                    }
                }
                keep[gy * gw + gx] = contrib > 0 || (inside > 0 && fast > 0);
            }
        }

        // Dilate by one cell so thin boundary features between samples survive.
        let mut cells = Vec::new();
        for gy in 0..gh {
            for gx in 0..gw {
                let mut any = false;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (nx, ny) = (gx as i32 + dx, gy as i32 + dy);
                        if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                            any |= keep[ny as usize * gw + nx as usize];
                        }
                    }
                }
                if any {
                    cells.push((gy * gw + gx) as u32);
                }
            }
        }
        Grid { cells, gw: gw as u32, re0: Self::RE0, im0: Self::IM0, cell: Self::CELL }
    }

    #[inline(always)]
    pub fn sample(&self, rng: &mut Rng) -> (f64, f64) {
        let idx = self.cells[rng.below(self.cells.len() as u32) as usize];
        let (gx, gy) = (idx % self.gw, idx / self.gw);
        (
            self.re0 + (gx as f64 + rng.f64()) * self.cell,
            self.im0 + (gy as f64 + rng.f64()) * self.cell,
        )
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }
}

/// Largest max_iter accepted: one orbit adds at most 2 * max_iter hits to a
/// pixel, which must stay below the u16 range (see `Sampler::full`).
pub const MAX_ITER_LIMIT: u32 = 30_000;

pub struct Sampler {
    pub view: View,
    pub rect: Rect,
    pub cfg: SamplerConfig,
    rng: Rng,
    grid: Grid,
    orbit: Vec<(f64, f64)>,
    /// BANDS consecutive planes of hit counts over `rect`. u16 halves the
    /// memory and transfer size of each delta; see `full`.
    pub hist: Vec<u16>,
    /// Set once some pixel passes `65535 - 2 * max_iter`. `run` stops right
    /// after the orbit that crossed it, so nothing can wrap: the caller must
    /// flush (copy out + `clear`) before running again.
    pub full: bool,
    pub samples: u64,
    pub orbits: u64,
    pub points: u64,
}

impl Sampler {
    pub fn new(view: View, mut cfg: SamplerConfig, seed: u64) -> Self {
        cfg.max_iter = cfg.max_iter.min(MAX_ITER_LIMIT);
        let mut rng = Rng::new(seed);
        let grid = Grid::build(&cfg, &mut rng);
        let rect = view.plot_rect();
        Sampler {
            view,
            rect,
            cfg,
            rng,
            grid,
            orbit: vec![(0.0, 0.0); cfg.max_iter as usize + 1],
            hist: vec![0; BANDS * rect.area()],
            full: false,
            samples: 0,
            orbits: 0,
            points: 0,
        }
    }

    pub fn grid_cells(&self) -> usize {
        self.grid.len()
    }

    pub fn clear(&mut self) {
        self.hist.fill(0);
        self.full = false;
        self.samples = 0;
        self.orbits = 0;
        self.points = 0;
    }

    /// Draws up to `n` candidate c values; returns how many produced plotted
    /// orbits. Returns early when `full` becomes set.
    pub fn run(&mut self, n: u32) -> u32 {
        if self.full {
            return 0;
        }
        let cfg = self.cfg;
        let View { re_min, im_min, scale, .. } = self.view;
        let Rect { x0, y0, w, h } = self.rect;
        let (wf, hf) = (w as f64, h as f64);
        // Pixel offsets of the rect, folded into the origin.
        let (ox, oy) = (x0 as f64, y0 as f64);
        let plane = w * h;
        let limit = (u16::MAX as u32 - 2 * cfg.max_iter) as u16;
        let mut plotted = 0u32;
        let mut drawn = 0u32;

        while drawn < n {
            drawn += 1;
            let (cr, ci) = self.grid.sample(&mut self.rng);
            if in_main_bulbs(cr, ci) {
                continue;
            }
            let Some(k) = iterate::<true>(cr, ci, cfg.max_iter, &mut self.orbit) else {
                continue;
            };
            let escape = k + 1;
            if escape < cfg.min_iter {
                continue;
            }
            let band = if escape < cfg.band1 {
                0
            } else if escape < cfg.band2 {
                1
            } else {
                2
            };
            let hist = &mut self.hist[band * plane..(band + 1) * plane];
            let mut peak = 0u16;
            for &(x, y) in &self.orbit[..k as usize] {
                let fy = (x - re_min) * scale - oy;
                if !(fy >= 0.0 && fy < hf) {
                    continue;
                }
                let row = fy as usize * w;
                let fx = (y - im_min) * scale - ox;
                if fx >= 0.0 && fx < wf {
                    let p = &mut hist[row + fx as usize];
                    *p += 1;
                    peak = peak.max(*p);
                }
                let fx = (-y - im_min) * scale - ox;
                if fx >= 0.0 && fx < wf {
                    let p = &mut hist[row + fx as usize];
                    *p += 1;
                    peak = peak.max(*p);
                }
            }
            plotted += 1;
            self.points += 2 * k as u64;
            if peak > limit {
                self.full = true;
                break;
            }
        }
        self.samples += drawn as u64;
        self.orbits += plotted as u64;
        plotted
    }
}
