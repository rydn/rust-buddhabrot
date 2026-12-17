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
//!
//! Zoomed-in views use Metropolis-Hastings instead (see `Chain`), since
//! uniformly drawn orbits almost never cross a small view.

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
    /// Membership bitmap over the whole grid (for MH proposals).
    kept: Vec<bool>,
    gw: u32,
    gh: u32,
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
        let mut kept = vec![false; gw * gh];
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
                    kept[gy * gw + gx] = true;
                }
            }
        }
        Grid { cells, kept, gw: gw as u32, gh: gh as u32, re0: Self::RE0, im0: Self::IM0, cell: Self::CELL }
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

    /// Whether `c` (with Im c >= 0) lies in a sampled cell.
    #[inline(always)]
    pub fn contains(&self, cr: f64, ci: f64) -> bool {
        let gx = ((cr - self.re0) / self.cell).floor();
        let gy = ((ci - self.im0) / self.cell).floor();
        gx >= 0.0
            && gy >= 0.0
            && (gx as u32) < self.gw
            && (gy as u32) < self.gh
            && self.kept[gy as usize * self.gw as usize + gx as usize]
    }
}

/// Probability that an exploring (MH) step proposes a fresh c from the
/// grid instead of perturbing the current one; keeps the chain ergodic.
const GLOBAL_JUMP: f64 = 0.1;

#[inline(always)]
fn band_of(cfg: &SamplerConfig, escape: u32) -> usize {
    if escape < cfg.band1 {
        0
    } else if escape < cfg.band2 {
        1
    } else {
        2
    }
}

/// Precomputed pixel mapping for the plot rectangle.
#[derive(Clone, Copy)]
struct Mapper {
    re_min: f64,
    im_min: f64,
    scale: f64,
    ox: f64,
    oy: f64,
    wf: f64,
    hf: f64,
    w: usize,
}

impl Mapper {
    fn new(view: &View, rect: &Rect) -> Self {
        Mapper {
            re_min: view.re_min,
            im_min: view.im_min,
            scale: view.scale,
            ox: rect.x0 as f64,
            oy: rect.y0 as f64,
            wf: rect.w as f64,
            hf: rect.h as f64,
            w: rect.w,
        }
    }

    /// Calls `f(index)` for each in-rect pixel the orbit (and its mirror
    /// image across the real axis) touches.
    #[inline(always)]
    fn each(&self, orbit: &[(f64, f64)], mut f: impl FnMut(usize)) {
        for &(x, y) in orbit {
            let fy = (x - self.re_min) * self.scale - self.oy;
            if !(fy >= 0.0 && fy < self.hf) {
                continue;
            }
            let row = fy as usize * self.w;
            let fx = (y - self.im_min) * self.scale - self.ox;
            if fx >= 0.0 && fx < self.wf {
                f(row + fx as usize);
            }
            let fx = (-y - self.im_min) * self.scale - self.ox;
            if fx >= 0.0 && fx < self.wf {
                f(row + fx as usize);
            }
        }
    }
}

/// Metropolis-Hastings state for zoomed views, where almost every uniformly
/// drawn orbit misses the view. The chain samples c with probability
/// proportional to its contribution (orbit points landing in view) and each
/// visit deposits weight 1/contribution, so the image stays an unbiased
/// estimate of the true density, up to a global scale.
struct Chain {
    c: (f64, f64),
    contrib: u32,
    /// Number of steps the chain has stayed at `c`, deposited when it leaves.
    mult: u32,
    band: usize,
    len: usize,
    orbit: Vec<(f64, f64)>,
    sigma: f64,
    tries: u32,
    accepts: u32,
}

pub struct Sampler {
    pub view: View,
    pub rect: Rect,
    pub cfg: SamplerConfig,
    rng: Rng,
    grid: Grid,
    map: Mapper,
    orbit: Vec<(f64, f64)>,
    chain: Option<Chain>,
    /// BANDS consecutive planes of (weighted) hit density over `rect`.
    pub hist: Vec<f32>,
    pub samples: u64,
    pub orbits: u64,
    pub points: u64,
}

impl Sampler {
    /// `explore` switches from uniform sampling to Metropolis-Hastings,
    /// which is what makes zoomed-in views converge.
    pub fn new(view: View, cfg: SamplerConfig, seed: u64, explore: bool) -> Self {
        let mut rng = Rng::new(seed);
        let grid = Grid::build(&cfg, &mut rng);
        let rect = view.plot_rect();
        let n = cfg.max_iter as usize + 1;
        let chain = explore.then(|| Chain {
            c: (0.0, 0.0),
            contrib: 0,
            mult: 0,
            band: 0,
            len: 0,
            orbit: vec![(0.0, 0.0); n],
            // Start with a perturbation a few view-pixels wide in c-space;
            // the step size then adapts towards ~25% acceptance.
            sigma: 4.0 / view.scale,
            tries: 0,
            accepts: 0,
        });
        Sampler {
            view,
            rect,
            cfg,
            rng,
            grid,
            map: Mapper::new(&view, &rect),
            orbit: vec![(0.0, 0.0); n],
            chain,
            hist: vec![0.0; BANDS * rect.area()],
            samples: 0,
            orbits: 0,
            points: 0,
        }
    }

    pub fn grid_cells(&self) -> usize {
        self.grid.len()
    }

    pub fn clear(&mut self) {
        self.hist.fill(0.0);
        self.samples = 0;
        self.orbits = 0;
        self.points = 0;
    }

    /// Runs `n` sampling steps; returns how many orbits were deposited.
    pub fn run(&mut self, n: u32) -> u32 {
        if self.chain.is_some() {
            self.run_chain(n)
        } else {
            self.run_uniform(n)
        }
    }

    /// Iterates c into `orbit`; returns (in-disc length, band) for orbits that
    /// escape within the plotted iteration window.
    #[inline(always)]
    fn trace(cfg: &SamplerConfig, cr: f64, ci: f64, orbit: &mut [(f64, f64)]) -> Option<(usize, usize)> {
        if in_main_bulbs(cr, ci) {
            return None;
        }
        let k = iterate::<true>(cr, ci, cfg.max_iter, orbit)?;
        let escape = k + 1;
        if escape < cfg.min_iter {
            return None;
        }
        Some((k as usize, band_of(cfg, escape)))
    }

    fn run_uniform(&mut self, n: u32) -> u32 {
        let cfg = self.cfg;
        let plane = self.rect.area();
        let mut plotted = 0u32;
        for _ in 0..n {
            let (cr, ci) = self.grid.sample(&mut self.rng);
            let Some((k, band)) = Self::trace(&cfg, cr, ci, &mut self.orbit) else {
                continue;
            };
            let hist = &mut self.hist[band * plane..(band + 1) * plane];
            self.map.each(&self.orbit[..k], |i| hist[i] += 1.0);
            plotted += 1;
            self.points += 2 * k as u64;
        }
        self.samples += n as u64;
        self.orbits += plotted as u64;
        plotted
    }

    fn run_chain(&mut self, n: u32) -> u32 {
        let cfg = self.cfg;
        let plane = self.rect.area();
        let map = self.map;
        let mut chain = self.chain.take().expect("chain");
        let mut deposited = 0u32;

        for _ in 0..n {
            // Propose: a global jump from the grid, or a gaussian step
            // (reflected into the upper half plane, which keeps it symmetric).
            let global = chain.contrib == 0 || self.rng.f64() < GLOBAL_JUMP;
            let (cr, ci) = if global {
                self.grid.sample(&mut self.rng)
            } else {
                let (dr, di) = self.rng.gauss2();
                (chain.c.0 + dr * chain.sigma, (chain.c.1 + di * chain.sigma).abs())
            };
            let mut contrib = 0u32;
            let mut traced = None;
            if global || self.grid.contains(cr, ci) {
                if let Some((k, band)) = Self::trace(&cfg, cr, ci, &mut self.orbit) {
                    map.each(&self.orbit[..k], |_| contrib += 1);
                    traced = Some((k, band));
                }
            }

            let accept = contrib > 0
                && (chain.contrib == 0
                    || contrib >= chain.contrib
                    || self.rng.f64() * (chain.contrib as f64) < contrib as f64);
            if !global {
                chain.tries += 1;
                chain.accepts += accept as u32;
                if chain.tries == 256 {
                    let rate = chain.accepts as f64 / 256.0;
                    if rate > 0.35 {
                        chain.sigma *= 1.5;
                    } else if rate < 0.15 {
                        chain.sigma /= 1.5;
                    }
                    chain.sigma = chain.sigma.clamp(1e-12, 0.05);
                    chain.tries = 0;
                    chain.accepts = 0;
                }
            }

            if accept {
                // Leave the current state: deposit its accumulated visits.
                if chain.contrib > 0 {
                    let wgt = chain.mult as f32 / chain.contrib as f32;
                    let hist = &mut self.hist[chain.band * plane..(chain.band + 1) * plane];
                    map.each(&chain.orbit[..chain.len], |i| hist[i] += wgt);
                    self.points += chain.contrib as u64;
                    deposited += 1;
                }
                let (k, band) = traced.expect("accepted orbit was traced");
                std::mem::swap(&mut chain.orbit, &mut self.orbit);
                chain.c = (cr, ci);
                chain.contrib = contrib;
                chain.band = band;
                chain.len = k;
                chain.mult = 1;
            } else if chain.contrib > 0 {
                chain.mult += 1;
            }
        }

        self.chain = Some(chain);
        self.samples += n as u64;
        self.orbits += deposited as u64;
        deposited
    }
}
