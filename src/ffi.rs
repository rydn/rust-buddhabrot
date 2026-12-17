//! Raw WebAssembly exports — no wasm-bindgen. Each wasm instance owns at most
//! one sampler (in a worker) or one renderer (on the main thread). JavaScript
//! reads and writes the big buffers directly through `memory`, so histograms
//! cross the boundary without glue code or extra copies.

use std::cell::UnsafeCell;

use crate::render::{RenderParams, Renderer};
use crate::sampler::{Sampler, SamplerConfig};
use crate::view::View;

/// Single-threaded global slot; sound because a wasm32 instance (without the
/// atomics feature) can only ever run on one thread.
struct Slot<T>(UnsafeCell<Option<T>>);
unsafe impl<T> Sync for Slot<T> {}

impl<T> Slot<T> {
    const fn new() -> Self {
        Slot(UnsafeCell::new(None))
    }
    #[allow(clippy::mut_from_ref)]
    fn get(&self) -> &mut Option<T> {
        unsafe { &mut *self.0.get() }
    }
    fn expect(&self) -> &mut T {
        self.get().as_mut().expect("not initialised")
    }
}

static SAMPLER: Slot<Sampler> = Slot::new();
static RENDERER: Slot<Renderer> = Slot::new();

/// Zoom above which samplers switch from uniform sampling to
/// Metropolis-Hastings exploration.
const EXPLORE_ZOOM: f64 = 1.5;

/// Real-axis span of the home view; JS uses it to map the mouse to c.
#[no_mangle]
pub extern "C" fn view_home_span(w: u32, h: u32) -> f64 {
    View::home_span(w as usize, h as usize)
}

#[no_mangle]
pub extern "C" fn view_home_re() -> f64 {
    View::HOME_RE
}

// ---------------------------------------------------------------- sampler --

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn sampler_init(
    w: u32,
    h: u32,
    max_iter: u32,
    min_iter: u32,
    seed_lo: u32,
    seed_hi: u32,
    center_re: f64,
    center_im: f64,
    zoom: f64,
) -> u32 {
    let view = View::explore(w as usize, h as usize, center_re, center_im, zoom);
    let cfg = SamplerConfig::from_max_iter(max_iter.max(16), min_iter.max(1));
    let seed = (seed_hi as u64) << 32 | seed_lo as u64;
    // Drop the previous sampler first so its memory can be reused.
    *SAMPLER.get() = None;
    let s = Sampler::new(view, cfg, seed, zoom > EXPLORE_ZOOM);
    let cells = s.grid_cells() as u32;
    *SAMPLER.get() = Some(s);
    cells
}

#[no_mangle]
pub extern "C" fn sampler_run(samples: u32) -> u32 {
    SAMPLER.expect().run(samples)
}

#[no_mangle]
pub extern "C" fn sampler_hist_ptr() -> *const f32 {
    SAMPLER.expect().hist.as_ptr()
}

#[no_mangle]
pub extern "C" fn sampler_hist_len() -> u32 {
    SAMPLER.expect().hist.len() as u32
}

#[no_mangle]
pub extern "C" fn sampler_samples() -> f64 {
    SAMPLER.expect().samples as f64
}

#[no_mangle]
pub extern "C" fn sampler_orbits() -> f64 {
    SAMPLER.expect().orbits as f64
}

#[no_mangle]
pub extern "C" fn sampler_points() -> f64 {
    SAMPLER.expect().points as f64
}

#[no_mangle]
pub extern "C" fn sampler_clear() {
    SAMPLER.expect().clear()
}

// --------------------------------------------------------------- renderer --

#[no_mangle]
pub extern "C" fn renderer_init(w: u32, h: u32, center_re: f64, center_im: f64, zoom: f64) {
    *RENDERER.get() = None;
    *RENDERER.get() = Some(Renderer::new(View::explore(w as usize, h as usize, center_re, center_im, zoom)));
}

#[no_mangle]
pub extern "C" fn renderer_input_ptr() -> *mut f32 {
    RENDERER.expect().input.as_mut_ptr()
}
#[no_mangle]
pub extern "C" fn renderer_input_len() -> u32 {
    RENDERER.expect().input.len() as u32
}

#[no_mangle]
pub extern "C" fn renderer_accumulate() {
    RENDERER.expect().accumulate()
}

#[no_mangle]
pub extern "C" fn renderer_reset() {
    RENDERER.expect().reset()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn renderer_render(
    exposure: f32,
    gamma: f32,
    glow: f32,
    glow_radius: u32,
    w0: f32,
    w1: f32,
    w2: f32,
    saturation: f32,
    black: f32,
    heat: f32,
) -> *const u8 {
    let p = RenderParams {
        exposure,
        gamma,
        glow,
        glow_radius: glow_radius as usize,
        weights: [w0, w1, w2],
        saturation,
        black,
        heat,
    };
    RENDERER.expect().render(&p).as_ptr()
}
