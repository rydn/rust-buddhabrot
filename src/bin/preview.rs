//! Native, multi-threaded preview — handy for tuning the look without a browser.
//!
//!   preview sample <seconds> <width> <hist.bin> [max_iter] [min_iter] [height]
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
    let secs: f64 = args[0].parse().unwrap();
    let w: usize = args[1].parse().unwrap();
    let out = &args[2];
    let max_iter: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(5000);
    let min_iter: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(16);
    let h: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(w * 4 / 3);
    let view = View::buddha(w, h);
    let cfg = SamplerConfig::from_max_iter(max_iter, min_iter);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs_f64(secs);
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            std::thread::spawn(move || {
                let mut s = Sampler::new(view, cfg, 0xB0DD_7A + t as u64 * 7919);
                if t == 0 {
                    eprintln!("grid: {} cells, built in {:?}", s.grid_cells(), t0.elapsed());
                }
                let mut total = vec![0u32; s.hist.len()];
                let (mut samples, mut orbits, mut points) = (0, 0, 0);
                while Instant::now() < deadline {
                    s.run(20_000);
                    if s.full || Instant::now() >= deadline {
                        for (a, b) in total.iter_mut().zip(&s.hist) {
                            *a += *b as u32;
                        }
                        samples += s.samples;
                        orbits += s.orbits;
                        points += s.points;
                        s.clear();
                    }
                }
                (total, samples, orbits, points)
            })
        })
        .collect();

    let mut total = vec![0u32; 3 * view.plot_rect().area()];
    let (mut samples, mut orbits, mut points) = (0u64, 0u64, 0u64);
    for h in handles {
        let (hist, s, o, p) = h.join().unwrap();
        for (a, b) in total.iter_mut().zip(&hist) {
            *a += b;
        }
        samples += s;
        orbits += o;
        points += p;
    }
    let el = t0.elapsed().as_secs_f64();
    eprintln!(
        "{threads} threads, {el:.1}s: {samples} samples, {orbits} orbits ({:.0}% useful), {:.1}M pts/s",
        100.0 * orbits as f64 / samples as f64,
        points as f64 / el / 1e6
    );
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).unwrap());
    f.write_all(&(w as u32).to_le_bytes()).unwrap();
    f.write_all(&(h as u32).to_le_bytes()).unwrap();
    for v in total {
        f.write_all(&v.to_le_bytes()).unwrap();
    }
}

fn grade(args: &[String]) {
    let mut bytes = Vec::new();
    std::fs::File::open(&args[0]).unwrap().read_to_end(&mut bytes).unwrap();
    let w = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let h = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let hist: Vec<u32> = bytes[8..].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();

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

    let mut r = Renderer::new(View::buddha(w, h));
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
