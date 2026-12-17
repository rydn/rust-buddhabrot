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

// Total histogram memory the workers may hold; each holds 3 f32 planes.
const WORKER_MEMORY_BUDGET = 1.2e9;
const MIN_ZOOM = 0.5;
const MAX_ZOOM = 1e5; // beyond this, f64 precision and MH mixing degrade
const HOME = { re: R.view_home_re(), im: 0, zoom: 1 };
state.view = { ...HOME };
state.pending = null; // view being previewed during a gesture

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
  new Float32Array(R.memory.buffer, R.renderer_input_ptr(), R.renderer_input_len()).set(m.buf);
  R.renderer_accumulate();
  state.orbits += m.orbits;
  state.points += m.points;
  state.dirty = true;
}

// Full restart: re-reads every sampling setting and resizes the canvas.
function restart() {
  const [w, h] = $('res').value.split('x').map(Number);
  state.w = w;
  state.h = h;
  canvas.width = w;
  canvas.height = h;
  canvas.style.transform = '';
  state.pending = null;
  fitCanvas();
  ctx.fillStyle = '#000';
  ctx.fillRect(0, 0, w, h);
  $('loading').style.opacity = 1;
  restartSampling();
}

// Restarts sampling for the current view, keeping whatever is on the canvas
// until the first new frame replaces it.
function restartSampling() {
  const { w, h } = state;
  const { re, im, zoom } = state.view;
  const maxIter = Number($('maxIter').value);
  const minIter = Math.max(1, Math.min(500, Number($('minIter').value) || 16));
  const wanted = Math.max(1, Math.min(32, Number($('workers').value) || 1));
  const cap = Math.max(2, Math.floor(WORKER_MEMORY_BUDGET / (3 * 4 * w * h)));
  const n = Math.min(wanted, cap);

  state.gen++;
  R.renderer_init(w, h, re, im, zoom);
  state.orbits = 0;
  state.points = 0;
  state.rate = [];
  state.started = performance.now();
  state.pausedAt = 0;
  state.lastDraw = performance.now(); // give the preview a moment on screen
  setPaused(false);

  setWorkerCount(n);
  $('threads').textContent = `${n} worker${n > 1 ? 's' : ''}${n < wanted ? ' (memory cap)' : ''}`;
  for (const worker of state.workers) {
    const [seedLo, seedHi] = seed();
    worker.postMessage({ type: 'init', module, gen: state.gen, w, h, maxIter, minIter, seedLo, seedHi, re, im, zoom });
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
  frameEl.style.width = `${Math.floor(state.w * s)}px`;
  frameEl.style.height = `${Math.floor(state.h * s)}px`;
}
addEventListener('resize', () => {
  fitCanvas();
  if (state.pending) preview();
});

// ------------------------------------------------------------- navigation --
//
// Gestures edit `state.pending`; the current image is shown moved/scaled with
// a CSS transform so feedback is instant. When the gesture ends the preview is
// baked into the canvas and sampling restarts for the new view.

const frameEl = $('frame');

function geometry(v) {
  const span = R.view_home_span(state.w, state.h) / v.zoom;
  const scale = state.h / span; // canvas pixels per unit
  return { scale, reMin: v.re - span / 2, imMin: v.im - state.w / scale / 2 };
}

// Canvas pixel under a pointer event (the frame itself is never transformed).
function eventPixel(e) {
  const r = frameEl.getBoundingClientRect();
  return [((e.clientX - r.left) * state.w) / r.width, ((e.clientY - r.top) * state.h) / r.height];
}

// The image is drawn seated: x is the imaginary axis, y the real axis.
function pixelToC([px, py], v) {
  const g = geometry(v);
  return { re: g.reMin + py / g.scale, im: g.imMin + px / g.scale };
}

// Affine map (canvas pixels) taking the committed view onto `to`.
function transformTo(to) {
  const g0 = geometry(state.view);
  const g1 = geometry(to);
  return { k: g1.scale / g0.scale, tx: (g0.imMin - g1.imMin) * g1.scale, ty: (g0.reMin - g1.reMin) * g1.scale };
}

function preview() {
  const { k, tx, ty } = transformTo(state.pending);
  const d = frameEl.getBoundingClientRect().width / state.w;
  canvas.style.transform = `translate(${tx * d}px, ${ty * d}px) scale(${k})`;
}

function setPending(v) {
  v.zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, v.zoom));
  state.pending = v;
  preview();
}

let commitTimer = 0;
function commit() {
  clearTimeout(commitTimer);
  if (!state.pending) return;
  // Bake the previewed transform into the canvas pixels.
  const { k, tx, ty } = transformTo(state.pending);
  const snap = document.createElement('canvas');
  snap.width = state.w;
  snap.height = state.h;
  snap.getContext('2d').drawImage(canvas, 0, 0);
  ctx.fillStyle = '#000';
  ctx.fillRect(0, 0, state.w, state.h);
  ctx.setTransform(k, 0, 0, k, tx, ty);
  ctx.drawImage(snap, 0, 0);
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  canvas.style.transform = '';
  state.view = state.pending;
  state.pending = null;
  restartSampling();
}

// Zoom by `factor` keeping the point under canvas pixel `px` fixed.
function zoomAt(px, factor) {
  const base = state.pending || state.view;
  const zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, base.zoom * factor));
  const f = zoom / base.zoom;
  const p = pixelToC(px, base);
  setPending({ re: p.re + (base.re - p.re) / f, im: p.im + (base.im - p.im) / f, zoom });
}

frameEl.addEventListener(
  'wheel',
  (e) => {
    e.preventDefault();
    const dy = e.deltaY * (e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 800 : 1);
    zoomAt(eventPixel(e), Math.exp(-dy * 0.0015));
    clearTimeout(commitTimer);
    commitTimer = setTimeout(commit, 350);
  },
  { passive: false },
);

let drag = null;
frameEl.addEventListener('pointerdown', (e) => {
  if (e.button !== 0) return;
  frameEl.setPointerCapture(e.pointerId);
  frameEl.classList.add('dragging');
  drag = { start: eventPixel(e), base: state.pending || state.view, moved: false };
});
frameEl.addEventListener('pointermove', (e) => {
  if (!drag) return;
  const [x, y] = eventPixel(e);
  const dx = x - drag.start[0];
  const dy = y - drag.start[1];
  if (!drag.moved && Math.hypot(dx, dy) < 3) return;
  drag.moved = true;
  const { scale } = geometry(drag.base);
  setPending({ re: drag.base.re - dy / scale, im: drag.base.im - dx / scale, zoom: drag.base.zoom });
});
const endDrag = () => {
  if (!drag) return;
  frameEl.classList.remove('dragging');
  const moved = drag.moved;
  drag = null;
  if (moved) commit();
};
frameEl.addEventListener('pointerup', endDrag);
frameEl.addEventListener('pointercancel', endDrag);
frameEl.addEventListener('dblclick', (e) => {
  zoomAt(eventPixel(e), e.shiftKey ? 0.5 : 2);
  commit();
});

function goHome() {
  setPending({ ...HOME });
  commit();
}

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
  const z = (state.pending || state.view).zoom;
  $('status').textContent =
    `${z < 10 ? z.toFixed(2) : fmt(z)}× ${z > 1.5 ? '(exploring) ' : ''}· ` +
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
    const v = state.view;
    const where = v.zoom > 1.001 ? `-${v.re.toFixed(6)}_${v.im.toFixed(6)}_x${fmt(v.zoom)}` : '';
    a.download = `buddhabrot-${state.w}x${state.h}${where}-${fmt(state.points)}.png`;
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
$('home').addEventListener('click', goHome);
window.addEventListener('keydown', (e) => {
  if (e.target.matches?.('input[type=number], select')) return;
  if (e.key === 'h' || e.key === 'H') $('panel').classList.toggle('hidden');
  else if (e.key === ' ') {
    e.preventDefault();
    setPaused(!state.paused);
  } else if (e.key === 's' || e.key === 'S') save();
  else if (e.key === '0' || e.key === 'Home') goHome();
  else if (e.key === '+' || e.key === '=' || e.key === '-' || e.key === '_') {
    zoomAt([state.w / 2, state.h / 2], e.key === '+' || e.key === '=' ? 2 : 0.5);
    commit();
  }
});

restart();
requestAnimationFrame(frame);
