// Sampling worker: owns one wasm instance + histogram, streams deltas to the
// main thread. Each message carries a `gen` so stale data after a reset is
// discarded.

const SLICE_MS = 24; // work per scheduler slice before yielding
const FLUSH_MS = 600; // how often a histogram delta is posted

let ex = null;
let gen = 0;
let running = false;
let lastFlush = 0;
let batch = 500;

// Zero-delay yield: setTimeout(0) is clamped to 4 ms when nested.
const channel = new MessageChannel();
channel.port1.onmessage = tick;
const schedule = () => channel.port2.postMessage(0);

self.onmessage = (e) => {
  const m = e.data;
  switch (m.type) {
    case 'init':
      if (!ex) ex = new WebAssembly.Instance(m.module, {}).exports;
      gen = m.gen;
      ex.sampler_init(m.w, m.h, m.maxIter, m.minIter, m.seedLo, m.seedHi);
      start();
      break;
    case 'pause':
      if (running) {
        running = false;
        flush();
      }
      break;
    case 'resume':
      start();
      break;
  }
};

function start() {
  lastFlush = performance.now();
  if (!running) {
    running = true;
    schedule();
  }
}

function tick() {
  if (!running) return;
  const t0 = performance.now();
  let t = t0;
  do {
    const c0 = t;
    ex.sampler_run(batch);
    // A pixel is close to the u16 limit: ship the delta before continuing.
    if (ex.sampler_full()) flush();
    t = performance.now();
    // keep each call around 3 ms so slices end on time
    const dt = t - c0;
    if (dt < 1.5) batch = Math.min(batch * 2, 1 << 20);
    else if (dt > 6) batch = Math.max(batch >> 1, 16);
  } while (t - t0 < SLICE_MS);
  if (t - lastFlush >= FLUSH_MS) flush();
  schedule();
}

function flush() {
  lastFlush = performance.now();
  const orbits = ex.sampler_orbits();
  if (orbits === 0) return;
  const buf = new Uint16Array(ex.memory.buffer, ex.sampler_hist_ptr(), ex.sampler_hist_len()).slice();
  const msg = {
    type: 'delta',
    gen,
    buf,
    orbits,
    points: ex.sampler_points(),
    samples: ex.sampler_samples(),
  };
  ex.sampler_clear();
  self.postMessage(msg, [buf.buffer]);
}
