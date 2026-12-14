// Main thread: owns the renderer wasm instance (accumulator + tonemapper),
// coordinates sampling workers and drives the canvas.

const LIGHT = [
  { id: 'exposure', label: 'Exposure', min: 0.1, max: 4, step: 0.01, value: 0.9 },
  { id: 'gamma', label: 'Contrast', min: 0.3, max: 1.2, step: 0.01, value: 0.7 },
  { id: 'black', label: 'Black point', min: 0, max: 0.3, step: 0.005, value: 0.05 },
  { id: 'saturation', label: 'Saturation', min: 0, max: 2.5, step: 0.01, value: 1.4 },
  { id: 'glow', label: 'Glow', min: 0, max: 1.5, step: 0.01, value: 0.3 },
  { id: 'radius', label: 'Glow radius', min: 1, max: 16, step: 1, value: 4 },
  { id: 'heat', label: 'Hot spots', min: 0, max: 4, step: 0.05, value: 1.5 },
  { id: 'w0', label: 'Cloud', min: 0, max: 2, step: 0.01, value: 0.8 },
  { id: 'w1', label: 'Filaments', min: 0, max: 2, step: 0.01, value: 0.9 },
  { id: 'w2', label: 'Core', min: 0, max: 2, step: 0.01, value: 0.8 },
];

const $ = (id) => document.getElementById(id);
const canvas = $('view');
const ctx = canvas.getContext('2d', { alpha: false });

const params = Object.fromEntries(LIGHT.map((p) => [p.id, p.value]));
const state = {
  gen: 0,
  w: 900,
  h: 1200,
  workers: [],
  paused: false,
  orbits: 0,
  points: 0,
  started: 0,
  pausedAt: 0,
  dirty: false,
  forceDraw: false,
  lastDraw: 0,
  drawCost: 20,
  rate: [], // [time, points] samples for a moving rate estimate
};

// ------------------------------------------------------------------ wasm --

async function compile(url) {
  try {
    return await WebAssembly.compileStreaming(fetch(url));
  } catch {
    // servers that don't send application/wasm
    return WebAssembly.compile(await (await fetch(url)).arrayBuffer());
  }
}

const module = await compile('buddhabrot.wasm');
const R = (await WebAssembly.instantiate(module, {})).exports;

// ---------------------------------------------------------------- workers --

function seed() {
  return crypto.getRandomValues(new Uint32Array(2));
}

function setWorkerCount(n) {
  while (state.workers.length > n) state.workers.pop().terminate();
  while (state.workers.length < n) {
    const w = new Worker('worker.js');
    w.onmessage = onWorkerMessage;
    w.onerror = (e) => console.error('worker error', e.message);
    state.workers.push(w);
  }
}

function onWorkerMessage(e) {
  const m = e.data;
  if (m.type !== 'delta' || m.gen !== state.gen) return;
  // Copy the delta into the renderer's staging buffer (views must be made
  // fresh: memory.buffer is replaced whenever wasm memory grows).
  new Uint16Array(R.memory.buffer, R.renderer_input_ptr(), R.renderer_input_len()).set(m.buf);
  R.renderer_accumulate();
  state.orbits += m.orbits;
  state.points += m.points;
  state.dirty = true;
}

function restart() {
  const [w, h] = $('res').value.split('x').map(Number);
  const maxIter = Number($('maxIter').value);
  const minIter = Math.max(1, Math.min(500, Number($('minIter').value) || 16));
  const n = Math.max(1, Math.min(32, Number($('workers').value) || 1));

  state.gen++;
  state.w = w;
  state.h = h;
  canvas.width = w;
  canvas.height = h;
  fitCanvas();
  ctx.fillStyle = '#000';
  ctx.fillRect(0, 0, w, h);
  R.renderer_init(w, h);

  state.orbits = 0;
  state.points = 0;
  state.rate = [];
  state.started = performance.now();
  state.pausedAt = 0;
  setPaused(false);
  $('loading').style.opacity = 1;

  setWorkerCount(n);
  $('threads').textContent = `${n} worker${n > 1 ? 's' : ''}`;
  for (const worker of state.workers) {
    const [seedLo, seedHi] = seed();
    worker.postMessage({ type: 'init', module, gen: state.gen, w, h, maxIter, minIter, seedLo, seedHi });
  }
}

function setPaused(p) {
  if (p === state.paused) return;
  state.paused = p;
  $('pause').textContent = p ? 'Resume' : 'Pause';
  for (const w of state.workers) w.postMessage({ type: p ? 'pause' : 'resume' });
  const now = performance.now();
  if (p) state.pausedAt = now;
  else if (state.pausedAt) {
    state.started += now - state.pausedAt; // don't count paused time
    state.pausedAt = 0;
  }
}

// ---------------------------------------------------------------- drawing --

// Scale the canvas to fit the window at its own aspect ratio.
function fitCanvas() {
  const s = Math.min(innerWidth / state.w, innerHeight / state.h);
  canvas.style.width = `${Math.floor(state.w * s)}px`;
  canvas.style.height = `${Math.floor(state.h * s)}px`;
}
addEventListener('resize', fitCanvas);

function draw() {
  const t0 = performance.now();
  const p = params;
  const ptr = R.renderer_render(p.exposure, p.gamma, p.glow, p.radius, p.w0, p.w1, p.w2, p.saturation, p.black, p.heat);
  const pixels = new Uint8ClampedArray(R.memory.buffer, ptr, state.w * state.h * 4);
  ctx.putImageData(new ImageData(pixels, state.w, state.h), 0, 0);
  const t1 = performance.now();
  state.drawCost = state.drawCost * 0.8 + (t1 - t0) * 0.2;
  state.lastDraw = t1;
  state.dirty = false;
  state.forceDraw = false;
  if (state.orbits > 0) $('loading').style.opacity = 0;
}

function frame(now) {
  // While sampling, redraw at most every ~8× the draw cost (≥150 ms) so the
  // main thread mostly stays free to ingest worker deltas.
  const interval = Math.min(1000, Math.max(150, state.drawCost * 8));
  if (state.forceDraw || (state.dirty && now - state.lastDraw >= interval)) draw();
  updateStatus(now);
  requestAnimationFrame(frame);
}

function fmt(n) {
  if (n >= 1e12) return (n / 1e12).toFixed(2) + 'T';
  if (n >= 1e9) return (n / 1e9).toFixed(2) + 'G';
  if (n >= 1e6) return (n / 1e6).toFixed(1) + 'M';
  if (n >= 1e3) return (n / 1e3).toFixed(1) + 'k';
  return String(Math.round(n));
}

let lastStatus = 0;
function updateStatus(now) {
  if (now - lastStatus < 250) return;
  lastStatus = now;
  const r = state.rate;
  r.push([now, state.points]);
  while (r.length > 2 && now - r[0][0] > 3000) r.shift();
  const rate = r.length > 1 ? (r[r.length - 1][1] - r[0][1]) / ((r[r.length - 1][0] - r[0][0]) / 1000) : 0;
  const elapsed = ((state.pausedAt || now) - state.started) / 1000;
  $('status').textContent =
    `${fmt(state.orbits)} orbits · ${fmt(state.points)} points · ` +
    (state.paused ? 'paused' : `${fmt(rate)} pts/s`) +
    ` · ${elapsed.toFixed(0)} s`;
}

// --------------------------------------------------------------------- UI --

function buildControls() {
  const host = $('render-controls');
  for (const p of LIGHT) {
    const row = document.createElement('div');
    row.className = 'row';
    row.innerHTML =
      `<label for="${p.id}">${p.label}</label>` +
      `<input type="range" id="${p.id}" min="${p.min}" max="${p.max}" step="${p.step}" value="${p.value}">` +
      `<output id="${p.id}-out">${p.value}</output>`;
    host.appendChild(row);
    const input = row.querySelector('input');
    const out = row.querySelector('output');
    input.addEventListener('input', () => {
      params[p.id] = Number(input.value);
      out.textContent = input.value;
      state.forceDraw = true; // tone changes are instant: no resampling
    });
    input.addEventListener('dblclick', () => {
      input.value = p.value;
      input.dispatchEvent(new Event('input'));
    });
  }
}

function save() {
  canvas.toBlob((blob) => {
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = `buddhabrot-${state.w}x${state.h}-${fmt(state.points)}.png`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }, 'image/png');
}

buildControls();
$('workers').value = Math.max(1, Math.min(16, (navigator.hardwareConcurrency || 4) - 1));
for (const id of ['res', 'maxIter', 'minIter', 'workers']) $(id).addEventListener('change', restart);
$('reset').addEventListener('click', restart);
$('pause').addEventListener('click', () => setPaused(!state.paused));
$('save').addEventListener('click', save);
window.addEventListener('keydown', (e) => {
  if (e.target.matches?.('input[type=number], select')) return;
  if (e.key === 'h' || e.key === 'H') $('panel').classList.toggle('hidden');
  else if (e.key === ' ') {
    e.preventDefault();
    setPaused(!state.paused);
  } else if (e.key === 's' || e.key === 'S') save();
});

restart();
requestAnimationFrame(frame);
