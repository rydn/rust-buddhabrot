//! Native, multi-threaded preview — handy for tuning the look without a browser.
//!
//!   preview sample <seconds> <width> <hist.bin> [max_iter] [min_iter] [height] [re] [im] [zoom]
//!   preview grade  <hist.bin> <out.ppm> [key=value ...]
//!
//! `grade` keys: exposure gamma glow radius w0 w1 w2 sat black heat

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use buddhabrot::render::{RenderParams, Renderer};
use buddhabrot::sampler::{Sampler, SamplerConfig};
use buddhabrot::view::View;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sample") => sample(&args[2..]),
        Some("grade") => grade(&args[2..]),
        _ => eprintln!("usage: preview sample|grade ..."),
    }
}

fn sample(args: &[String]) {
    let num = |i: usize, d: f64| args.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(d);
    let secs = num(0, 10.0);
    let w = num(1, 600.0) as usize;
    let out = &args[2];
    let max_iter = num(3, 5000.0) as u32;
    let min_iter = num(4, 16.0) as u32;
    let h = num(5, (w * 4 / 3) as f64) as usize;
    let (cre, cim, zoom) = (num(6, View::HOME_RE), num(7, View::HOME_IM), num(8, 1.0));
    // UNIFORM=1 forces uniform sampling even when zoomed (bias check for MH).
    let explore = zoom > 1.5 && std::env::var("UNIFORM").is_err();
    let view = View::explore(w, h, cre, cim, zoom);
    let cfg = SamplerConfig::from_max_iter(max_iter, min_iter);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs_f64(secs);
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            std::thread::spawn(move || {
                let mut s = Sampler::new(view, cfg, 0xB0DD_7A + t as u64 * 7919, explore);
                while Instant::now() < deadline {
                    s.run(20_000);
                }
                s
            })
        })
        .collect();

    let mut total = vec![0f32; 3 * view.plot_rect().area()];
    let (mut samples, mut orbits, mut points) = (0u64, 0u64, 0u64);
    for h in handles {
        let s = h.join().unwrap();
        for (a, b) in total.iter_mut().zip(&s.hist) {
            *a += b;
        }
        samples += s.samples;
        orbits += s.orbits;
        points += s.points;
    }
    let el = t0.elapsed().as_secs_f64();
    eprintln!(
        "{threads} threads, {el:.1}s, {}: {samples} samples, {orbits} orbits, {:.1}M pts/s",
        if explore { "MH" } else { "uniform" },
        points as f64 / el / 1e6
    );
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap());
    f.write_all(&(w as u32).to_le_bytes()).unwrap();
    f.write_all(&(h as u32).to_le_bytes()).unwrap();
    for v in [cre, cim, zoom] {
        f.write_all(&v.to_le_bytes()).unwrap();
    }
    for v in total {
        f.write_all(&v.to_le_bytes()).unwrap();
    }
}

fn grade(args: &[String]) {
    let mut bytes = Vec::new();
    std::fs::File::open(&args[0]).unwrap().read_to_end(&mut bytes).unwrap();
    let w = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let h = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let f64_at = |o: usize| f64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
    let (cre, cim, zoom) = (f64_at(8), f64_at(16), f64_at(24));
    let hist: Vec<f32> = bytes[32..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();

    let mut p = RenderParams::default();
    for kv in &args[2..] {
        let (k, v) = kv.split_once('=').expect("key=value");
        let v: f32 = v.parse().unwrap();
        match k {
            "exposure" => p.exposure = v,
            "gamma" => p.gamma = v,
            "glow" => p.glow = v,
            "radius" => p.glow_radius = v as usize,
            "w0" => p.weights[0] = v,
            "w1" => p.weights[1] = v,
            "w2" => p.weights[2] = v,
            "sat" => p.saturation = v,
            "black" => p.black = v,
            "heat" => p.heat = v,
            _ => panic!("unknown key {k}"),
        }
    }

    let mut r = Renderer::new(View::explore(w, h, cre, cim, zoom));
    r.add(&hist);
    let t = Instant::now();
    let rgba = r.render(&p).to_vec();
    eprintln!("render {w}x{h}: {:?}", t.elapsed());

    let mut f = std::io::BufWriter::new(std::fs::File::create(&args[1]).unwrap());
    write!(f, "P6\n{w} {h}\n255\n").unwrap();
    for px in rgba.chunks_exact(4) {
        f.write_all(&px[..3]).unwrap();
    }
}
