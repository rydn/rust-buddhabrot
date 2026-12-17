//! Mapping between histogram pixels and the complex plane.
//!
//! The Buddhabrot is drawn "seated": the real axis runs vertically (negative
//! real numbers — the head — at the top) and the imaginary axis horizontally.

/// A sub-rectangle of the image, in pixels.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    pub fn area(&self) -> usize {
        self.w * self.h
    }
}

#[derive(Clone, Copy, Debug)]
pub struct View {
    pub w: usize,
    pub h: usize,
    /// Real part at the top edge of the image.
    pub re_min: f64,
    /// Imaginary part at the left edge of the image.
    pub im_min: f64,
    /// Pixels per unit in the complex plane.
    pub scale: f64,
}

impl View {
    /// `span_re` is the extent of the real axis covered by the image height.
    pub fn new(w: usize, h: usize, center_re: f64, center_im: f64, span_re: f64) -> Self {
        let scale = h as f64 / span_re;
        View {
            w,
            h,
            re_min: center_re - span_re * 0.5,
            im_min: center_im - (w as f64 / scale) * 0.5,
            scale,
        }
    }

    /// Centre of the home view.
    pub const HOME_RE: f64 = -0.36;
    pub const HOME_IM: f64 = 0.0;

    /// Real-axis span of the home view for any aspect ratio: the seated
    /// figure (a box 3.85 units tall on the real axis by 2.89 wide on the
    /// imaginary axis) fits inside the canvas, so portrait crops tight and
    /// landscape leaves dark space either side.
    pub fn home_span(w: usize, h: usize) -> f64 {
        const BODY_RE: f64 = 3.85;
        const BODY_IM: f64 = BODY_RE * 0.75;
        BODY_RE.max(BODY_IM * h as f64 / w as f64)
    }

    /// The home framing.
    pub fn buddha(w: usize, h: usize) -> Self {
        View::new(w, h, Self::HOME_RE, Self::HOME_IM, Self::home_span(w, h))
    }

    /// A zoomed/panned view: `zoom` is relative to the home framing.
    pub fn explore(w: usize, h: usize, center_re: f64, center_im: f64, zoom: f64) -> Self {
        View::new(w, h, center_re, center_im, Self::home_span(w, h) / zoom)
    }

    /// The pixels that orbit points can actually land on. Plotted points
    /// satisfy |z| <= 2, so only the [-2, 2]^2 box (clipped to the view)
    /// needs histogram storage: about 40% less memory for a landscape frame.
    pub fn plot_rect(&self) -> Rect {
        let span = |lo: f64, n: usize| -> (usize, usize) {
            let a = (((-2.0 - lo) * self.scale).floor().max(0.0) as usize).min(n);
            let b = (((2.0 - lo) * self.scale).ceil().max(0.0) as usize).min(n);
            (a, b.max(a))
        };
        let (x0, x1) = span(self.im_min, self.w);
        let (y0, y1) = span(self.re_min, self.h);
        Rect { x0, y0, w: x1 - x0, h: y1 - y0 }
    }

    /// Complex coordinate at the centre of pixel (x, y).
    #[inline]
    pub fn pixel_to_c(&self, x: usize, y: usize) -> (f64, f64) {
        (
            self.re_min + (y as f64 + 0.5) / self.scale,
            self.im_min + (x as f64 + 0.5) / self.scale,
        )
    }
}
