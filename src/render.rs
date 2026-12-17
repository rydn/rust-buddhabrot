//! Turns the per-band hit histograms into an RGBA image.
//!
//! Pipeline: density curve per band -> colour from a spatial "colour field"
//! (each band tinted differently) -> bloom (downsampled box-blur pyramid) ->
//! saturation -> per-channel exponential tonemap. The exponential saturates
//! each channel independently, so the brightest regions burn through to white
//! while the fringes keep their hue: the glowing-nebula look.

use crate::sampler::BANDS;
use crate::view::{Rect, View};

#[derive(Clone, Copy, Debug)]
pub struct RenderParams {
    pub exposure: f32,
    /// Density curve exponent (lower = more of the faint cloud visible).
    pub gamma: f32,
    pub glow: f32,
    pub glow_radius: usize,
    /// Weights of the cloud / filament / core bands.
    pub weights: [f32; BANDS],
    pub saturation: f32,
    /// Black point applied to each band's curved density; clips the faint
    /// disc of short escaping orbits so the background stays black.
    pub black: f32,
    /// How strongly long-orbit hot spots are tinted red.
    pub heat: f32,
}

impl Default for RenderParams {
    fn default() -> Self {
        RenderParams {
            exposure: 0.9,
            gamma: 0.7,
            glow: 0.3,
            glow_radius: 4,
            weights: [0.8, 0.9, 0.8],
            saturation: 1.4,
            black: 0.05,
            heat: 1.5,
        }
    }
}

type Rgb = [f32; 3];

/// Colour anchors in the complex plane: (re, im, colour). Negative im is the
/// left side of the image. Blended with gaussian weights into a smooth field.
const ANCHORS: &[(f64, f64, Rgb)] = &[
    (-2.10, 0.00, [0.55, 0.70, 1.00]), // crown: pale blue
    (-1.20, 0.00, [0.18, 0.45, 1.00]), // head: blue
    (-0.72, -0.78, [0.10, 0.85, 0.68]), // left shoulder: teal
    (-0.72, 0.78, [0.88, 0.38, 1.00]), // right shoulder: magenta
    (-0.70, 0.00, [0.28, 0.50, 1.00]), // chest: blue
    (-0.30, 0.00, [0.45, 0.42, 1.00]), // belly: indigo-violet
    (-0.30, -0.62, [0.55, 0.50, 1.00]),
    (-0.30, 0.62, [0.70, 0.42, 1.00]),
    (-0.05, -1.10, [0.95, 0.93, 1.00]), // arm tips: white
    (-0.05, 1.10, [0.95, 0.93, 1.00]),
    (0.22, 0.00, [1.00, 0.62, 0.25]), // lap: orange
    (0.30, -0.68, [1.00, 0.45, 0.55]), // lower sides: rose
    (0.30, 0.68, [1.00, 0.45, 0.55]),
    (0.85, 0.00, [1.00, 0.30, 0.20]), // base: red
    (0.75, -0.75, [0.95, 0.35, 0.30]),
    (0.75, 0.75, [0.95, 0.35, 0.30]),
];

const HOT: Rgb = [1.0, 0.22, 0.18];
const WHITE: Rgb = [1.0, 1.0, 1.0];
const DOWN: usize = 4;
const CURVE_LUT: usize = 1 << 14;
const CURVE_MAX: f32 = 4.0;
const TONE_LUT: usize = 4096;
const TONE_MAX: f32 = 12.0;

fn field_color(re: f64, im: f64) -> Rgb {
    let inv_2s2 = 1.0 / (2.0 * 0.34 * 0.34);
    let (mut acc, mut wsum) = ([0.0f64; 3], 1e-12f64);
    for &(ar, ai, c) in ANCHORS {
        let d2 = (re - ar).powi(2) + (im - ai).powi(2);
        let w = (-d2 * inv_2s2).exp();
        for ch in 0..3 {
            acc[ch] += w * c[ch] as f64;
        }
        wsum += w;
    }
    [(acc[0] / wsum) as f32, (acc[1] / wsum) as f32, (acc[2] / wsum) as f32]
}

#[inline(always)]
fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

pub struct Renderer {
    pub view: View,
    /// Everything below except `rgba` covers only this rectangle; the rest
    /// of the frame is always black.
    pub rect: Rect,
    pub acc: Vec<f32>,
    /// Staging buffer JS writes worker deltas into.
    pub input: Vec<f32>,
    field: Vec<Rgb>,
    lin: Vec<Rgb>,
    small: Vec<Rgb>,
    tmp: Vec<Rgb>,
    pub rgba: Vec<u8>,
    sw: usize,
    sh: usize,
    curve: Vec<f32>,
    tone: Vec<u8>,
    frame: u32,
}

impl Renderer {
    pub fn new(view: View) -> Self {
        let rect = view.plot_rect();
        let (w, h) = (rect.w, rect.h);
        let mut field = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (re, im) = view.pixel_to_c(x + rect.x0, y + rect.y0);
                field.push(field_color(re, im));
            }
        }
        let (sw, sh) = (w.div_ceil(DOWN).max(1), h.div_ceil(DOWN).max(1));
        let mut rgba = vec![0u8; 4 * view.w * view.h];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Renderer {
            view,
            rect,
            acc: vec![0.0; BANDS * w * h],
            input: vec![0.0; BANDS * w * h],
            field,
            lin: vec![[0.0; 3]; w * h],
            small: vec![[0.0; 3]; sw * sh],
            tmp: vec![[0.0; 3]; sw * sh],
            rgba,
            sw,
            sh,
            curve: vec![0.0; CURVE_LUT],
            tone: vec![0; TONE_LUT + 1],
            frame: 0,
        }
    }

    pub fn reset(&mut self) {
        self.acc.fill(0.0);
    }

    /// Adds the staging buffer into the accumulator.
    pub fn accumulate(&mut self) {
        for (a, &d) in self.acc.iter_mut().zip(&self.input) {
            *a += d;
        }
    }

    /// Adds a rect-sized delta (native preview).
    pub fn add(&mut self, delta: &[f32]) {
        for (a, &d) in self.acc.iter_mut().zip(delta) {
            *a += d;
        }
    }

    /// A high percentile of the non-zero counts in band `k`, estimated from a
    /// strided subsample. More robust than the max, which a few hot pixels own.
    fn band_norm(&self, k: usize) -> f32 {
        let plane = self.rect.area();
        let band = &self.acc[k * plane..(k + 1) * plane];
        let stride = (plane / 65_536).max(1);
        let mut vals: Vec<f32> = band.iter().step_by(stride).copied().filter(|&v| v > 0.0).collect();
        if vals.is_empty() {
            return 1.0;
        }
        let idx = ((vals.len() as f64 * 0.995) as usize).min(vals.len() - 1);
        let (_, v, _) = vals.select_nth_unstable_by(idx, f32::total_cmp);
        v.max(f32::MIN_POSITIVE)
    }

    pub fn render(&mut self, p: &RenderParams) -> &[u8] {
        let (w, h) = (self.rect.w, self.rect.h);
        let plane = w * h;
        let (full_w, x0, y0) = (self.view.w, self.rect.x0, self.rect.y0);
        let gamma = p.gamma.max(0.05);

        // Density curve per band: (density / norm)^gamma, via an interpolated
        // LUT over [0, CURVE_MAX] (nearly all pixels) to skip the powf.
        let mut scale = [0.0f32; BANDS];
        for (k, s) in scale.iter_mut().enumerate() {
            *s = 1.0 / self.band_norm(k);
        }
        for (i, c) in self.curve.iter_mut().enumerate() {
            *c = (i as f32 * (CURVE_MAX / (CURVE_LUT - 1) as f32)).powf(gamma);
        }
        let curve = &self.curve;
        let lut_k = (CURVE_LUT - 1) as f32 / CURVE_MAX;
        let dens = |x: f32| -> f32 {
            let pos = x * lut_k;
            if pos < (CURVE_LUT - 1) as f32 {
                let i = pos as usize;
                curve[i] + (curve[i + 1] - curve[i]) * (pos - i as f32)
            } else {
                x.powf(gamma)
            }
        };
        let black = p.black.clamp(0.0, 0.95);
        let lift = 1.0 / (1.0 - black);
        let level = |d: f32, s: f32, wgt: f32| -> f32 { ((d * s - black) * lift).max(0.0) * wgt };

        let (a0, rest) = self.acc.split_at(plane);
        let (a1, a2) = rest.split_at(plane);
        for i in 0..plane {
            let (c0, c1, c2) = (a0[i], a1[i], a2[i]);
            if c0 + c1 + c2 == 0.0 {
                self.lin[i] = [0.0; 3];
                continue;
            }
            let (d0, d1, d2) = (dens(c0 * scale[0]), dens(c1 * scale[1]), dens(c2 * scale[2]));
            let v0 = level(d0, 1.0, p.weights[0]);
            let v1 = level(d1, 1.0, p.weights[1]);
            let v2 = level(d2, 1.0, p.weights[2]);
            let f = self.field[i];
            // Cloud takes the field colour and filaments are lifted towards
            // white. The core turns hot red where long orbits are unusually
            // dominant (minibrot ghosts, the "third eye"), measured as the
            // core density relative to the short-orbit density.
            let ratio = d2 / (d0 + 0.5 * d1 + 0.02);
            let heat = ((ratio - 0.9) * 1.5 * p.heat).clamp(0.0, 1.0);
            let fil = lerp(f, WHITE, 0.35);
            let core = lerp(f, HOT, 0.2 + 0.75 * heat);
            self.lin[i] = [
                f[0] * v0 + fil[0] * v1 + core[0] * v2,
                f[1] * v0 + fil[1] * v1 + core[1] * v2,
                f[2] * v0 + fil[2] * v1 + core[2] * v2,
            ];
        }

        self.bloom(p.glow_radius.max(1));

        // Tonemap LUT: 1 - exp(-x), written as display values (the density curve already lifts the shadows).
        for (i, t) in self.tone.iter_mut().enumerate() {
            let x = i as f32 / TONE_LUT as f32 * TONE_MAX;
            *t = ((1.0 - (-x).exp()) * 255.0 + 0.5) as u8;
        }

        let (sw, sh) = (self.sw, self.sh);
        let lut_scale = TONE_LUT as f32 / TONE_MAX;
        let exposure = p.exposure;
        let sat = p.saturation;
        let glow = p.glow;
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;

        for y in 0..h {
            // Bilinear upsample coordinates of the bloom buffer for this row.
            let syf = ((y as f32 + 0.5) / DOWN as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
            let sy0 = syf as usize;
            let sy1 = (sy0 + 1).min(sh - 1);
            let ty = syf - sy0 as f32;
            for x in 0..w {
                let sxf = ((x as f32 + 0.5) / DOWN as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
                let sx0 = sxf as usize;
                let sx1 = (sx0 + 1).min(sw - 1);
                let tx = sxf - sx0 as f32;
                let s = &self.small;
                let top = lerp(s[sy0 * sw + sx0], s[sy0 * sw + sx1], tx);
                let bot = lerp(s[sy1 * sw + sx0], s[sy1 * sw + sx1], tx);
                let b = lerp(top, bot, ty);

                let i = y * w + x;
                let l = self.lin[i];
                let mut c = [l[0] + glow * b[0], l[1] + glow * b[1], l[2] + glow * b[2]];
                let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
                for ch in c.iter_mut() {
                    *ch = (lum + (*ch - lum) * sat).max(0.0) * exposure;
                }

                // Hash-based dither hides banding in the dark gradients.
                let gi = (y + y0) * full_w + x + x0;
                let mut hsh = (gi as u32).wrapping_mul(0x9E37_79B1) ^ frame.wrapping_mul(0x85EB_CA6B);
                hsh ^= hsh >> 15;
                hsh = hsh.wrapping_mul(0x2C1B_3C6D);
                hsh ^= hsh >> 12;
                let dither = (hsh & 0xFF) as f32 * (1.0 / 256.0);

                let o = gi * 4;
                for ch in 0..3 {
                    let pos = c[ch] * lut_scale;
                    let idx = if pos >= TONE_LUT as f32 { TONE_LUT } else { pos as usize };
                    let next = (idx + 1).min(TONE_LUT);
                    let frac = pos - idx as f32;
                    let v = self.tone[idx] as f32 + (self.tone[next] as f32 - self.tone[idx] as f32) * frac.clamp(0.0, 1.0);
                    self.rgba[o + ch] = (v + dither - 0.5).clamp(0.0, 255.0) as u8;
                }
                self.rgba[o + 3] = 255;
            }
        }
        &self.rgba
    }

    /// Downsample `lin` by DOWN, then 3 passes of separable box blur
    /// (≈ gaussian). Result is left in `small`.
    fn bloom(&mut self, radius: usize) {
        let (w, h, sw, sh) = (self.rect.w, self.rect.h, self.sw, self.sh);
        let inv = 1.0 / (DOWN * DOWN) as f32;
        for sy in 0..sh {
            for sx in 0..sw {
                let mut a = [0.0f32; 3];
                for y in sy * DOWN..((sy + 1) * DOWN).min(h) {
                    for x in sx * DOWN..((sx + 1) * DOWN).min(w) {
                        let l = self.lin[y * w + x];
                        a[0] += l[0];
                        a[1] += l[1];
                        a[2] += l[2];
                    }
                }
                self.small[sy * sw + sx] = [a[0] * inv, a[1] * inv, a[2] * inv];
            }
        }
        for _ in 0..3 {
            box_blur(&self.small, &mut self.tmp, sw, sh, 1, sw, radius);
            box_blur(&self.tmp, &mut self.small, sh, sw, sw, 1, radius);
        }
    }
}

/// 1-D running-sum box blur along `len` elements spaced `step` apart, for
/// `lines` lines spaced `line_step` apart. Zero padding at the edges.
fn box_blur(src: &[Rgb], dst: &mut [Rgb], len: usize, lines: usize, step: usize, line_step: usize, r: usize) {
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..lines {
        let base = line * line_step;
        let at = |i: usize| src[base + i * step];
        let mut acc = [0.0f32; 3];
        for i in 0..r.min(len) {
            let v = at(i);
            acc = [acc[0] + v[0], acc[1] + v[1], acc[2] + v[2]];
        }
        for i in 0..len {
            if i + r < len {
                let v = at(i + r);
                acc = [acc[0] + v[0], acc[1] + v[1], acc[2] + v[2]];
            }
            dst[base + i * step] = [acc[0] * norm, acc[1] * norm, acc[2] * norm];
            if i >= r {
                let v = at(i - r);
                acc = [acc[0] - v[0], acc[1] - v[1], acc[2] - v[2]];
            }
        }
    }
}
