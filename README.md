# rust-buddhabrot

A Buddhabrot renderer written in Rust, compiled to WebAssembly and run in the
browser across all CPU cores, with a nebula-style colouring: blue head,
teal/magenta shoulders, violet body, orange-to-red base, white-hot cores and
red long-orbit hot spots.

**Live:** https://rydn.github.io/rust-buddhabrot/

## How it works

- **Sampling** (`src/sampler.rs`): Monte-Carlo orbits of z → z² + c, drawn only
  from cells of the c-plane near the Mandelbrot boundary (found by a coarse
  pre-pass), mirrored across the real axis, with cardioid/bulb rejection and
  periodicity checking. Hits go into three histograms by escape time
  (cloud / filaments / core).
- **Parallelism** (`web/worker.js`): the wasm module is compiled once and sent
  to one Web Worker per core; each streams 16-bit histogram deltas to the main
  thread, flushing early if a pixel nears the u16 limit.
- **Rendering** (`src/render.rs`): per-band density curve, a spatial colour
  field, red tint where long orbits dominate, bloom, and a per-channel
  exponential tonemap that burns dense regions through to white.
- No wasm-bindgen: plain `extern "C"` exports (`src/ffi.rs`) and direct access
  to wasm memory from JavaScript.

Presets: portrait 3:4 up to 1500×2000, landscape 1080p, 2K and 4K.

## Run locally

```sh
./build.sh                      # needs rustup; adds the wasm32 target
cd web && python3 -m http.server 8787
```

Then open http://127.0.0.1:8787/.

A native multi-threaded preview is available for tuning:

```sh
cargo run --release --bin preview -- sample 20 600 hist.bin
cargo run --release --bin preview -- grade hist.bin out.ppm exposure=1.1 heat=2
```
