// The quick menu, as on every viewer: Ctrl or Command twice opens the ring at the
// mouse, a thumb pulls it in from either side edge. Its shape and how a spot is
// chosen are the shared code (core/live/src/ring.rs), which this page runs in a
// small copy of its own; this file draws it. main.js says what each spot does.
import { T } from './say.js';

const $ = (id) => document.getElementById(id);
const make = (tag, set = {}, ...inside) => {
  const e = Object.assign(document.createElement(tag), set);
  e.append(...inside.filter(Boolean));
  return e;
};
const svg = (name, set) => {
  const e = document.createElementNS('http://www.w3.org/2000/svg', name);
  for (const [k, v] of Object.entries(set)) e.setAttribute(k, v);
  return e;
};

// It only counts, so of the system it needs nothing but chance for Rust's tables.
let wasm, at;
const ready = (async () => {
  const chance = (to, n) => (crypto.getRandomValues(new Uint8Array(wasm.memory.buffer, to, n)), 0);
  const system = new Proxy({}, { get: (_, name) => (name === 'random_get' ? chance : () => 52) });
  wasm = (await WebAssembly.instantiateStreaming(fetch('laminar.wasm'), { wasi_snapshot_preview1: system })).instance.exports;
  wasm._initialize();
  at = (wasm.book_input(wasm.book_new(), 20000) + 7) & ~7; // `Ring` first, then room for answers.
})();
const ROOM = 256, MOST = 1024;
const view = () => new DataView(wasm.memory.buffer, at);
const points = (n, from = 0) => {
  const all = new Float32Array(wasm.memory.buffer, at + ROOM + from, n * 2);
  return Array.from({ length: n }, (_, i) => [all[2 * i], all[2 * i + 1]]);
};
// `Ring` as Live.h has it.
const state = () => {
  const v = view();
  return {
    phase: v.getUint8(0), whole: !!v.getUint8(1), left: !!v.getUint8(2), closes: !!v.getUint8(3), count: v.getUint8(4), lit: v.getInt8(5),
    x: v.getFloat32(8, true), y: v.getFloat32(12, true), out: v.getFloat32(16, true), scale: v.getFloat32(20, true),
  };
};
const CLOSED = 0, PULLED = 2, WAITING = 3;
const [OPENED, WAITS, TAKE, SHUT, GIVE_BACK] = [1, 3, 4, 5, 6];
const outline = (i) => points(wasm.live_ring_outline(at, i, at + ROOM, MOST));
const icon = (i) => (wasm.live_ring_icon(at + ROOM, at, i), points(1)[0]);
const borders = () => points(wasm.live_ring_borders(at, at + ROOM, MOST));
function names(widths, high, across) {
  new Float32Array(wasm.memory.buffer, at + ROOM, widths.length).set(widths);
  return points(wasm.live_ring_names(at, at + ROOM, widths.length, high, across, at + ROOM + 512), 512);
}
const path = (all, m) => `M${all.map(([x, y]) => `${(x + m).toFixed(1)} ${(y + m).toFixed(1)}`).join('L')}Z`;
const circle = (r, m) => `M${m - r} ${m}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0Z`;

const pen = document.createElement('canvas').getContext('2d');
const FONT = 'system-ui, -apple-system, "Segoe UI", sans-serif';
const wide = (text, size) => {
  pen.font = `500 ${size}px ${FONT}`;
  return Math.ceil(pen.measureText(text).width);
};

// The band with its icons round (0, 0) of what is returned, for the menu and for Edit quick menu.
function band(r, faces) {
  const k = r.scale, half = 104 * k, whole = r.whole;
  const shape = whole ? circle(100 * k, half) + circle(52 * k, half) : path(outline(-1), half);
  const glass = make('i', { className: 'glass' }), lines = svg('svg', { class: 'lines', width: 2 * half, height: 2 * half });
  Object.assign(glass.style, { width: `${2 * half}px`, height: `${2 * half}px`, clipPath: `path(evenodd, "${shape}")` });
  lines.append(svg('path', { d: shape, class: 'rim' }));
  if (r.lit >= 0) lines.append(svg('path', { d: path(outline(r.lit), half), class: 'lit' }));
  // The hairlines beside the lit wedge go, as its own edge shows there.
  const n = r.count, before = whole ? (r.lit + n - 1) % n : r.lit - 1, b = borders();
  for (let i = 0; 2 * i < b.length; i++) {
    if (r.lit >= 0 && (i === r.lit || i === before)) continue;
    const [[x1, y1], [x2, y2]] = [b[2 * i], b[2 * i + 1]];
    lines.append(svg('line', { x1: x1 + half, y1: y1 + half, x2: x2 + half, y2: y2 + half }));
  }
  const icons = faces.map((f, i) => {
    const e = make('button', { className: `spot ${f.ink ?? ''}`, tabIndex: -1, ariaLabel: f.title, innerHTML: f.svg || '<i class="mark"></i>' }), [x, y] = icon(i);
    e.dataset.spot = f.id;
    if (f.mic) e.dataset.mic = true;
    if (f.health) e.classList.add(f.health);
    Object.assign(e.style, { left: `${x}px`, top: `${y}px`, width: `${44 * k}px`, height: `${44 * k}px` });
    e.style.setProperty('--icon', `${22 * k}px`);
    return e;
  });
  return [glass, lines, ...icons];
}
const label = (text, type, high, x, y, more = '') => {
  const e = make('b', { className: `name ${more}`, textContent: text });
  Object.assign(e.style, { left: `${x}px`, top: `${y}px`, height: `${high}px`, fontSize: `${type}px`, padding: `0 ${high * 0.38}px` });
  return e;
};

// A name with its letter in brackets, where a keyboard is used.
export const keyed = ({ title, key }) => (key && !document.body.classList.contains('touch') ? `${title} (${key})` : title);
// `spots()` are the ids on it, `face(id)` how one looks now: { id, title, key, svg, ink }.
// `act(id)` does what was chosen, `told` hears that it opened, waits, took or closed.
export function quick({ spots, face, act, told = () => {} }) {
  const box = $('menu');
  let ids = [], boxes = [], drawn, going;
  // Browsers on Android give the first points at each side to the system's own Back.
  const spare = () => (/Android/.test(navigator.userAgent) && !document.fullscreenElement ? 20 : 0);
  let off = 0;
  const now = () => performance.now() / 1000;
  const r = () => (wasm ? state() : { phase: CLOSED });
  function clear() {
    drawn = undefined;
    box.hidden = true;
    box.replaceChildren();
  }
  function draw() {
    const s = r();
    if (s.phase < PULLED) return;
    clearTimeout(going);
    box.classList.remove('going');
    const faces = ids.map(face), k = s.scale, key = JSON.stringify([s.phase, s.lit, s.closes, s.count, k, s.phase === WAITING && [s.x, s.y, innerWidth], faces]);
    if (key !== drawn) {
      drawn = key;
      const type = 13 * Math.min(1.3, Math.max(1, k)), high = Math.round(type * 1.95), all = band(s, faces);
      if (s.closes) {
        const x = make('button', { className: 'close', tabIndex: -1, ariaLabel: T`Close`, innerHTML: '<svg viewBox="0 0 20 20"><path d="M5 5l10 10M15 5L5 15"/></svg>' });
        Object.assign(x.style, { width: `${40 * k}px`, height: `${40 * k}px` });
        all.push(x);
      }
      if (s.phase === WAITING) {
        const widths = faces.map((f) => wide(keyed(f), type) + Math.ceil(high * 0.76) + 1), places = names(widths, high, innerWidth - 2 * off);
        boxes = places.map(([x, y], i) => [s.x + x - widths[i] / 2, s.y + y - high / 2, widths[i], high]);
        all.push(...faces.map((f, i) => label(keyed(f), type, high, ...places[i], i === s.lit ? 'lit' : '')));
      } else if (s.lit >= 0) {
        // Under the thumb only the lit spot has its name, above the ring where no hand is.
        const text = keyed(faces[s.lit]), tall = high + 8, w = wide(text, type + 3) + tall * 0.76, at = s.x + off;
        all.push(label(text, type + 3, tall, Math.min(Math.max(at, w / 2 + 8), innerWidth - w / 2 - 8) - at, -(100 * k + 12 + tall / 2)));
      }
      const ring = make('div', { className: 'round' }, ...all);
      box.replaceChildren(ring);
      box.classList.toggle('waits', s.phase === WAITING);
      box.hidden = false;
    }
    // It comes in from its edge with the thumb, easing in.
    const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
    const away = s.whole || still ? 0 : (s.left ? -1 : 1) * 190 * k * (1 - s.out) ** 2;
    const ring = box.firstChild;
    ring.style.transform = `translate(${s.x + off + away}px, ${s.y}px)`;
    ring.style.opacity = s.whole || still ? 1 : Math.min(1, s.out * 2.5);
  }
  function leave() {
    if (box.hidden) return;
    drawn = undefined; // Opened again before it is gone, it is drawn anew.
    box.classList.add('going');
    box.classList.remove('waits');
    clearTimeout(going);
    going = setTimeout(clear, 140);
  }
  // A spot's name beside the waiting ring counts as the spot.
  function aimed(x, y) {
    const s = r(), i = s.phase === WAITING && Math.hypot(x - off - s.x, y - s.y) > 100 * s.scale ? boxes.findIndex(([a, b, w, h]) => x - off >= a && x - off < a + w && y >= b && y < b + h) : -1;
    if (i < 0) return [x - off, y];
    const [dx, dy] = icon(i);
    return [s.x + dx, s.y + dy];
  }
  // False: this finger was no pull after all.
  function step(did) {
    const { lit } = r();
    if (did === TAKE || did === SHUT) leave();
    else draw();
    if (did === OPENED) told('opened');
    else if (did === WAITS) told('waits');
    else if (did === SHUT) told('closed');
    else if (did === TAKE) {
      told('took');
      if (ids[lit]) act(ids[lit]);
    }
    return did !== GIVE_BACK;
  }
  function shut() {
    if (r().phase === CLOSED) return;
    wasm.live_ring_close(at);
    leave();
  }
  const self = {
    get shown() { return r().phase >= PULLED; },
    get middle() { return [r().x + off, r().y]; },
    get waiting() { return r().phase === WAITING; },
    down(x, y) {
      if (!wasm || self.shown) return false;
      off = spare();
      boxes = [];
      ids = spots();
      wasm.live_ring_new(at, 1);
      return !!wasm.live_ring_down(at, x - off, y, innerWidth - 2 * off, 0, innerHeight, ids.length);
    },
    moved: (x, y) => step(wasm.live_ring_moved(at, ...aimed(x, y), now())),
    up: (x, y) => step(wasm.live_ring_up(at, ...aimed(x, y), now())),
    point(x, y) { if (self.waiting) step(wasm.live_ring_point(at, ...aimed(x, y), now())); },
    // All round, its middle there.
    open(x, y, scale) {
      if (!wasm) return;
      off = 0;
      boxes = [];
      ids = spots();
      wasm.live_ring_new(at, scale);
      wasm.live_ring_open(at, x, y, innerWidth, innerHeight, ids.length);
      draw();
      told('opened');
    },
    close() {
      const was = self.shown;
      shut();
      if (was) told('closed');
    },
    take(id) {
      shut();
      told('took');
      act(id);
    },
    // A key while it waits. False: it isn't the menu's.
    key(e) {
      const way = { ArrowRight: [1, 0], ArrowLeft: [-1, 0], ArrowDown: [0, 1], ArrowUp: [0, -1] }[e.key];
      if (way) step(wasm.live_ring_arrow(at, ...way, now()));
      else if (e.key === 'Tab') step(wasm.live_ring_turn(at, e.shiftKey ? -1 : 1, now())); // English
      else if (e.key === 'Enter' || e.key === ' ') r().lit >= 0 && step(wasm.live_ring_choose(at)); // English
      else if (e.key === 'Escape') { // English
        self.close();
      } else return false;
      return true;
    },
    // The keys for the computer's own overview, search, Return and Escape.
    keys(id, { mac, windows }) {
      new Uint8Array(wasm.memory.buffer, at + ROOM, id.length + 1).set([...new TextEncoder().encode(id), 0]);
      const n = wasm.live_ring_keys(at + ROOM, !!mac, !!windows, at + ROOM + 64, 8);
      return [...new Uint16Array(wasm.memory.buffer, at + ROOM + 64, n)];
    },
    draw,
    // For Edit quick menu: the ring as it will look, its icons and names round the middle.
    example(all, touch) {
      wasm.live_ring_new(at, 1);
      if (touch) wasm.live_ring_open_side(at, true, 500, 1000, 0, 1000, all.length);
      else wasm.live_ring_open(at, 500, 500, 1000, 1000, all.length);
      const s = state(), faces = all.map(face), widths = faces.map((f) => wide(f.title, 12) + 8);
      const places = names(widths, 22, 1000), icons = all.map((_, i) => icon(i));
      const parts = [...band(s, faces), ...faces.map((f, i) => label(f.title, 12, 22, ...places[i], 'plain'))];
      wasm.live_ring_close(at);
      return { parts, icons, half: Math.max(...places.map(([, y]) => Math.abs(y))) + 16 };
    },
  };
  // A mouse or a pen. Fingers come through main.js with the picture's.
  for (const [type, f] of Object.entries({
    pointermove: (e) => self.point(e.clientX, e.clientY),
    pointerdown: (e) => self.point(e.clientX, e.clientY),
    pointerup: (e) => e.button === 0 && self.waiting && self.up(e.clientX, e.clientY),
  })) box.addEventListener(type, (e) => {
    e.preventDefault();
    if (e.pointerType !== 'touch') f(e);
  });
  for (const type of ['mousedown', 'contextmenu', 'wheel']) box.addEventListener(type, (e) => e.preventDefault(), { passive: false });
  // Pressed without a pointer, as by a screen reader.
  box.addEventListener('click', (e) => {
    const spot = e.target.closest('[data-spot]');
    if (!self.waiting) return;
    if (spot) self.take(spot.dataset.spot);
    else if (e.target.closest('.close')) self.close();
    else self.up(e.clientX, e.clientY);
  });
  return Object.assign(self, { ready });
}

// The first session on this device with a touch screen: three steps that show the
// menu, each done by doing it, however it is done. Only the last one or Skip ends
// them. The same as `Lesson` in clients/apple/Ring.swift, with its words.
export function lesson() {
  const card = $('lesson'), pulls = $('pulls'), KEY = 'laminar.taught';
  let at = 0, waited = false, out = false; // 4: all done, and where to find them again.
  const words = () => [
    [T`Open the quick menu`, T`Slide in from the left or right edge, then let go.`],
    [T`Tap a spot`, out ? T`Tap Laminar for more controls. Tap the center or outside to close.` : T`Slide in again and let go, then tap a spot.`],
    [T`Or do it in one motion`, T`Slide in, keep sliding to a spot, and let go.`],
    [T`That’s the quick menu`, T`To see these steps again, tap Laminar, then Edit quick menu.`],
  ][at - 1];
  function show(step) {
    at = step;
    card.hidden = !at;
    pulls.hidden = !at || at > 3 || out;
    if (!at) return;
    const [title, text] = words();
    card.replaceChildren(make('b', { textContent: title }), make('p', { textContent: text }),
      make('div', {}, ...[1, 2, 3].map((i) => make('i', { className: i === at || at > 3 ? 'now' : '' })), make('button', { textContent: at > 3 ? T`Done` : T`Skip`, onclick: end })));
  }
  function end() {
    localStorage[KEY] = 1;
    show(0);
  }
  return {
    begin(again) { if (again || !localStorage[KEY] && !at) show(1); },
    hide() { show(0); },
    told(what) {
      out = what === 'opened' || what === 'waits';
      if (out) waited = what === 'waits';
      if (!at) return;
      if (at === 1 && what !== 'opened') at = 2;
      else if (at === 2 && what === 'took') at = 3;
      else if (at === 3 && what === 'took' && !waited) {
        localStorage[KEY] = 1;
        at = 4;
      }
      show(at);
    },
  };
}
