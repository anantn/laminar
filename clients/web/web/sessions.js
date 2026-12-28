// Past and running sessions with one computer, from this browser's own log.
// Every verdict comes from the shared code. The words here are the Mac's (clients/apple/History.swift).
import { A, N, T, decimals, language } from './say.js';

const $ = (id) => document.getElementById(id);
const el = (tag, set = {}, ...inside) => {
  const { style, ...own } = set, e = Object.assign(document.createElement(tag), own);
  for (const [k, v] of Object.entries(style ?? {})) e.style.setProperty(k, v);
  e.append(...inside.flat().filter((c) => c !== undefined && c !== false));
  return e;
};

// The switch covers sessions that start from now on.
export const logging = () => localStorage.logs !== 'off';
// What the log says this viewer ran on: the browser, never who uses it.
export const about = (() => {
  const agent = navigator.userAgent, data = navigator.userAgentData;
  const brand = data?.brands.find((b) => /Chrome|Edge|Opera/.test(b.brand)) ?? data?.brands.find((b) => b.brand === 'Chromium');
  const [, name, version] = agent.match(/(Firefox|FxiOS|CriOS)\/(\d+)/) ?? agent.match(/(Version)\/([\d.]+).*Safari/) ?? [];
  const browser = brand ? `${brand.brand} ${brand.version}` : name ? `${{ Version: 'Safari', FxiOS: 'Firefox', CriOS: 'Chrome' }[name] ?? name} ${version}` : 'Browser'; // English
  const system = data?.platform || (/iPhone|iPad/.exec(agent) ?? /Android|Mac|Windows|Linux/.exec(agent) ?? [''])[0].replace('Mac', 'macOS'); // English
  const clean = (s) => s.replace(/[\s,=]+/g, '_').slice(0, 80);
  return `os=${clean(system ? `${browser} on ${system}` : browser)},cores=${navigator.hardwareConcurrency || 1}`;
})();

// book.js does the reading. One question at a time gets one answer.
let book, asked = 0;
const waiting = new Map();
function ask(q) {
  if (!book) {
    book = new Worker('book.js', { type: 'module' });
    book.postMessage({ all: language });
    book.onmessage = ({ data: { n, reply } }) => {
      const { ok, failed } = waiting.get(n);
      waiting.delete(n);
      if (reply.error) failed(new Error(reply.error));
      else ok(reply);
    };
  }
  return new Promise((ok, failed) => {
    waiting.set(++asked, { ok, failed });
    book.postMessage({ n: asked, q });
  });
}

// ---- Words

const length = (seconds) => {
  const s = Math.round(seconds), m = Math.floor(s / 60), h = Math.floor(s / 3600);
  if (s < 60) return T`${s} s`;
  if (s < 600) return s % 60 ? T`${m} min ${s % 60} s` : T`${m} min`;
  if (s < 3600) return T`${m} min`;
  return m % 60 ? T`${h} h ${m % 60} min` : T`${h} h`;
};
const size = (b) => (b < 1e6 ? T`${(b / 1e3).toFixed()} kB` : b < 1e7 ? T`${decimals(b / 1e6, 1)} MB`
  : b < 1e9 ? T`${(b / 1e6).toFixed()} MB` : T`${decimals(b / 1e9, 1)} GB`);
const rate = (k) => (k < 1000 ? T`${k.toFixed()} kb/s` : T`${decimals(k / 1000, k < 1e4 ? 1 : 0)} Mb/s`);
const clock = (t, seconds) => new Date(t * 1000).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', ...(seconds && { second: '2-digit' }) });
const day = (t) => {
  const date = new Date(t * 1000), ago = new Date();
  if (date.toDateString() === ago.toDateString()) return T`Today`;
  ago.setDate(ago.getDate() - 1);
  if (date.toDateString() === ago.toDateString()) return T`Yesterday`;
  return date.toLocaleDateString([], { weekday: 'short', month: 'short', day: 'numeric' });
};
const device = /iPhone|iPad/.exec(navigator.userAgent)?.[0] ?? (/Android/.test(navigator.userAgent) ? 'phone' : 'computer');

// ---- Drawing

const color = (name) => getComputedStyle(document.documentElement).getPropertyValue(`--${name}`);
const HEALTH = ['lost', 'rough', 'well', 'none'];
const dot = (n) => el('i', { className: 'dot', style: { background: `var(--${HEALTH[n] ?? 'none'})` } });
function surface(canvas) {
  const [wide, high, ratio] = [canvas.clientWidth, canvas.clientHeight, devicePixelRatio];
  Object.assign(canvas, { width: Math.round(wide * ratio), height: Math.round(high * ratio) });
  const g = canvas.getContext('2d');
  g.scale(ratio, ratio);
  return { g, wide, high };
}
// How it felt from left to right, with room where nothing was connected. The
// worst comes last: a second in a long day still shows, and a lost connection
// stands out by its height too.
function ribbon(canvas, marks, line) {
  const { g, wide, high } = surface(canvas);
  const step = wide / marks.length, thin = Math.min(high / 5, 3);
  g.save();
  g.beginPath();
  g.roundRect(0, thin, wide, high - 2 * thin, high / 2);
  g.clip();
  g.fillStyle = color('none');
  g.fillRect(0, 0, wide, high);
  for (const kind of [2, 1, 0]) {
    if (!kind) g.restore();
    g.fillStyle = color(HEALTH[kind]);
    for (let i = 0; i < marks.length; i++) {
      if (marks[i] !== kind) continue;
      const from = i;
      while (marks[i + 1] === kind) i++;
      const w = Math.max((i + 1 - from) * step + (kind === 2 ? 0.5 : 0), kind === 2 ? 0 : 2.5);
      const x = Math.max(0, Math.min((from + i + 1) / 2 * step - w / 2, wide - w));
      g.fillRect(x, kind ? thin : 0, w, kind ? high - 2 * thin : high);
    }
  }
  if (line >= 0 && line <= 1) {
    g.fillStyle = color('mist');
    g.fillRect(line * wide, 0, 1, high);
  }
}
// Round numbers of the clock.
function times([a, b], wide) {
  const all = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 14400, 21600];
  const step = all.find((s) => (b - a) / s <= Math.max(wide / 96, 2)) ?? 43200;
  const zone = -new Date(a * 1000).getTimezoneOffset() * 60, out = [];
  for (let t = Math.ceil((a + zone) / step) * step - zone; t <= b; t += step) out.push(t);
  return [step, out];
}

// ---- Pages

let at, sessions, look, timer, turn = 0;
const link = (name, id) => `#${encodeURIComponent(name)}/sessions${id ? `/${id}` : ''}`;
const page = (...inside) => $('past-page').replaceChildren(...inside.filter(Boolean));
const go = (hash) => { location.hash = hash; };
export const open = (name) => go(link(name));
export function close() {
  turn++;
  clearTimeout(timer);
  at = look = sessions = undefined;
  document.body.classList.remove('past');
  $('past').hidden = true;
  page();
}
export async function show(name, vault, id) {
  const same = at?.name === name;
  at = { name, id };
  look = undefined;
  clearTimeout(timer);
  const mine = ++turn;
  document.body.classList.add('past');
  $('past').hidden = false;
  $('past-name').textContent = name;
  $('past-back').onclick = () => go(id ? link(name) : '');
  if (!same) page();
  sessions = undefined; // Draws the page anew below.
  try {
    if (!same) {
      await ask({ op: 'open', vault: [...vault] });
    }
    await read(mine);
  } catch (e) {
    if (mine === turn) page(el('p', { className: 'bad', textContent: T`Couldn’t read this browser’s session logs. ${e.message}` }));
  }
}
// Again while the page is open: a running session grows.
async function read(mine) {
  const reply = await ask({ op: 'list' });
  if (mine !== turn) return;
  const old = JSON.stringify(sessions);
  sessions = reply.sessions;
  const one = at.id && sessions.find((s) => s.id === at.id);
  if (at.id && !one) return go(link(at.name));
  if (one) {
    if (look) look.grow(one);
    else look = session(one);
  } else if (old !== JSON.stringify(sessions) || !$('past-page').firstChild) list();
  clearTimeout(timer);
  timer = setTimeout(() => read(mine).catch(() => {}), sessions.some((s) => s.live) ? 5000 : 30000);
}

function list() {
  const old = sessions.filter((s) => !s.live);
  const keep = el('input', {
    type: 'checkbox', checked: logging(),
    onchange: () => {
      localStorage.logs = keep.checked ? 'on' : 'off';
      list();
    },
  });
  const rows = sessions.map((s) => {
    const marks = el('canvas');
    const row = el('a', { className: 'session', href: link(at.name, s.id) },
      el('span', { className: 'when' },
        el('b', { textContent: s.live ? T`Running now` : day(s.from), className: s.live ? 'live' : '' }),
        el('small', { textContent: `${clock(s.from)} · ${length(s.to - s.from)}` })),
      el('span', { className: 'how' }, el('span', {}, dot(s.verdict.colour), s.verdict.word), marks),
      el('span', { className: 'much' }, el('small', { textContent: size(s.bytes) })));
    return { row, draw: () => ribbon(marks, s.marks) };
  });
  page(
    el('h2', { textContent: T`Sessions with ${at.name}` }),
    el('div', { className: 'line' }, el('label', {}, keep, T`Keep session logs`),
      old.length > 0 && el('button', { textContent: T`Delete all…`, className: 'plain', onclick: () => remove(old) })),
    el('div', { className: 'all' }, rows.map((r) => r.row)),
    !rows.length && el('div', { className: 'empty' }, el('b', { textContent: T`No sessions yet` }),
      el('p', { textContent: T`Connect to ${at.name} to see your sessions here.` })));
  rows.forEach((r) => r.draw());
}
async function remove(gone) {
  const sure = await sheet(N(gone.length, A`Delete this session?`, A`Delete all ${gone.length} sessions?`),
    [el('p', { textContent: T`This can’t be undone.` })], T`Delete`, true);
  if (!sure) return;
  const mine = turn;
  let failed = 0;
  for (const { id } of gone) await ask({ op: 'delete', id }).catch(() => failed++);
  if (mine !== turn) return;
  if (at.id && !failed) return go(link(at.name));
  await read(mine);
  if (failed) $('past-page').prepend(el('p', { className: 'bad', textContent: N(failed, A`Couldn’t delete that session. Try again later.`, A`Couldn’t delete ${failed} sessions. Try again later.`) }));
}
// Resolves true for the button named `yes`.
const sheet = (title, inside, yes, danger) => new Promise((done) => {
  const box = el('dialog', { onclose: () => { box.remove(); done(box.returnValue === 'yes'); } },
    el('form', { method: 'dialog' }, el('h3', { textContent: title }), inside, el('footer', {},
      el('button', { value: 'no', textContent: T`Cancel`, formNoValidate: true }),
      el('button', { value: 'yes', textContent: yes, className: danger ? 'danger' : 'main' }))));
  document.body.append(box);
  box.showModal();
});

// One session: the verdict, how it went over time, and the charts under it.
const HEAD = 20, WIDTH = 176, STUTTER = 250;
function session(s) {
  let part, data, hover, every = false, reading = 0;
  const whole = () => [s.kept, Math.max(s.kept + 1, s.to)];
  const shown = () => part ?? whole();
  const span = () => shown()[1] - shown()[0];
  const top = el('div', { className: 'top' }), card = el('div', { className: 'verdict' }), worth = el('div', { className: 'worth' });
  const strip = el('canvas', { className: 'strip' }), ticks = el('div', { className: 'ticks' });
  const lanes = el('canvas', { className: 'lanes', tabIndex: 0 }), facts = el('div', { className: 'line foot' }), ran = el('details');
  const values = el('div', { className: 'values', hidden: true });
  page(top, card, el('div', { className: 'time' }, strip, ticks), worth, lanes, facts, ran, values);
  new ResizeObserver(() => lanes.isConnected && update()).observe(lanes);

  // Show a part, no closer than 20 seconds.
  function zoom(from, to) {
    const [a, b] = whole(), n = Math.min(Math.max(to - from, 20), b - a), start = Math.min(Math.max(from, a), b - n);
    part = n >= b - a ? undefined : [start, start + n];
    update();
  }
  function reset() {
    part = undefined;
    update();
  }
  const near = (from, to, room) => zoom(from - room, to + room);

  async function update() {
    draw();
    heading();
    const mine = ++reading, [from, to] = shown(), wide = lanes.clientWidth;
    if (!wide) return;
    const reply = await ask({ op: 'part', id: s.id, from, to, columns: Math.max(20, Math.floor(wide / 2)) }).catch(() => {});
    // Mid-drag, only the last view matters.
    if (!reply || mine !== reading || !lanes.isConnected) return;
    data = reply;
    draw();
    summary();
  }
  function heading() {
    const [a, b] = shown(), close = span() < 120, time = length(b - a), when = s.live ? T`Running now` : day(s.from);
    top.replaceChildren(...(part ? [
      el('h2', { textContent: T`${clock(a, close)} to ${clock(b, close)}` }),
      el('p', {}, s.live ? T`${time} of the current session` : when === T`Today` ? T`${time} of today’s session` : when === T`Yesterday` ? T`${time} of yesterday’s session` : T`${time} of ${when}`, ' ',
        el('button', { className: 'plain', textContent: T`Reset zoom`, onclick: reset })),
    ] : [
      el('h2', { textContent: when }),
      el('p', { textContent: [s.live ? T`Since ${clock(s.from)}` : T`${clock(s.from)} to ${clock(s.to)}`, length(s.to - s.from), T`${size(s.bytes)} used`].join(' · ') }),
      s.kept > s.from && el('p', { textContent: T`Earlier data was deleted to save space. The chart starts ${day(s.kept)} at ${clock(s.kept)}.` }),
    ]).filter(Boolean));
    facts.replaceChildren(...(s.live ? [] : [el('button', { className: 'plain', textContent: T`Delete…`, onclick: () => remove([s]) })]));
  }
  function summary() {
    const v = data.verdict, figure = (value, name) => el('div', {}, el('b', { textContent: value }), el('small', { textContent: name }));
    card.replaceChildren(
      el('div', { className: 'said' }, el('b', {}, dot(v.colour), v.word), el('p', { textContent: v.line })),
      el('div', { className: 'figures' }, ...v.figures.map(([value, name]) => figure(value, name))));
    const [a, b] = shown(), inside = (t) => t >= a && t <= b, fine = span() < 1200;
    const row = (time, what, onclick) => el('button', { onclick }, el('b', { textContent: time }), el('span', { textContent: what }));
    const rough = v.rough.filter((r) => every || r.rank < 3).sort((x, y) => x.from - y.from);
    const changes = s.changes.filter((c) => inside(c.at)).sort((x, y) => x.at - y.at);
    const rows = rough.map((r) => row(clock(r.from, fine), r.why, () => near(r.from, r.to, Math.max(30, (r.to - r.from) * 0.15))));
    if (changes.length) {
      const last = changes.at(-1);
      const what = N(changes.length, A`Video mode changed once. ${last.text}`, A`Video mode changed ${changes.length} times. ${last.text}`);
      rows.push(row(clock(changes[0].at, fine), what, () => near(changes[0].at, last.at, 60)));
    }
    worth.replaceChildren(...(rows.length ? [el('div', { className: 'line' }, el('b', { textContent: T`Worth a look` }),
      v.rough.length > 3 && el('button', {
        className: 'plain', textContent: every ? T`Show the worst 3` : T`Show all ${v.rough.length}`,
        onclick: () => { every = !every; summary(); },
      })), ...rows] : []));
    const [cpu, gpu, app, own] = data.load, used = (n, name, one) => (n >= 0 ? [[name, one ? T`${n.toFixed()}% of one core` : T`${n.toFixed()}% on average`]] : []);
    const side = (name, all) => el('div', {}, el('b', { textContent: name }), el('dl', {}, all.length
      ? all.flatMap(([k, t]) => [el('dt', { textContent: k }), el('dd', { textContent: t })]) : el('dt', { textContent: T`Not recorded for this session` })));
    ran.replaceChildren(el('summary', { textContent: T`Devices and video` }), el('div', { className: 'sides' },
      side(T`${at.name} (sending)`, [...s.host, ...used(cpu, T`Processor use`), ...used(gpu, T`Graphics use`), ...used(app, 'Laminar', true)]),
      side(T`This browser (receiving)`, [...s.viewer, ...used(own, 'Laminar', true)])));
  }

  // The three charts on one canvas, on the same times.
  const x = (t, wide) => (t - shown()[0]) / span() * wide;
  function scales() {
    const some = data.marks.map((m, i) => i).filter((i) => data.pictures[i] > 0 || data.kbps[i] > 0);
    const most = (list, share) => {
      const all = some.map((i) => list[i]).filter((v) => v > 0).sort((p, q) => p - q);
      return all[Math.min(all.length - 1, Math.floor(all.length * share))] ?? 0;
    };
    const slow = most(data.delay, 0.98), fast = most(data.pictures, 1), usual = most(data.kbps, 0.98) / 1000;
    const delay = [25, 50, 100, 200, 400, 800].find((v) => v >= slow * 1.1) ?? 1600, frames = [30, 60, 120, 240].find((v) => v >= fast) ?? 480;
    const step = 10 ** Math.floor(Math.log10(Math.max(usual * 1.1, 0.01)));
    const mbps = +(([1, 2, 3, 5, 10].find((v) => v * step >= usual * 1.1) ?? 10) * step).toPrecision(2);
    return [
      [T`Delay`, T`0 to ${delay} ms`, delay, (i) => data.delay[i] || -1],
      [T`Frame rate`, T`0 to ${frames} fps`, frames, (i) => data.pictures[i]],
      [T`Data rate`, most(data.kbps, 1) / 1000 > mbps ? T`0 to ${mbps} Mb/s, peaks cut off` : T`0 to ${mbps} Mb/s`, mbps, (i) => data.kbps[i] / 1000],
    ];
  }
  const connected = (i) => data.marks[i] !== undefined && data.marks[i] !== 3 && (data.pictures[i] > 0 || data.kbps[i] > 0 || data.delay[i] > 0);
  function draw() {
    const [a, b] = shown(), [step, all] = times(shown(), lanes.clientWidth), wide = lanes.clientWidth;
    ticks.replaceChildren(...all.filter((t) => x(t, wide) > 26 && x(t, wide) < wide - 26)
      .map((t) => el('span', { textContent: clock(t, step < 60), style: { left: `${x(t, wide)}px` } })));
    ribbon(strip, data?.marks ?? s.marks, hover ? (hover.t - a) / (b - a) : -1);
    const { g, high } = surface(lanes);
    if (!data) return;
    const n = data.marks.length, room = (high - 3 * HEAD - 2 * 10) / 3, body = getComputedStyle(document.body).fontFamily;
    // The columns may be from a moment ago, so their own time places them.
    const middle = (i) => x(data.from + (i + 0.5) / n * (data.to - data.from), wide);
    scales().forEach(([name, note, full, value], lane) => {
      const y = lane * (HEAD + room + 10) + HEAD, place = (v) => y + room - Math.min(v / full, 1) * room;
      g.fillStyle = color('mist');
      g.font = `600 13px ${body}`;
      g.fillText(name, 0, y - 7);
      const after = g.measureText(name).width + 8;
      g.fillStyle = color('haze');
      g.font = `12px ${body}`;
      g.fillText(note, after, y - 7);
      g.save();
      g.beginPath();
      g.rect(0, y - 2, wide, room + 4);
      g.clip();
      g.fillStyle = color('line');
      g.globalAlpha = 0.5;
      for (const t of all) g.fillRect(x(t, wide), y, 1, room);
      g.globalAlpha = 1;
      g.fillRect(0, y + room, wide, 1);
      g.fillStyle = g.strokeStyle = color('mist');
      g.lineWidth = 1.3;
      g.lineJoin = 'round';
      for (let i = 0; i < n; i++) {
        if (!connected(i) || value(i) < 0) continue;
        const from = i, path = new Path2D();
        path.moveTo(middle(i), place(value(i)));
        while (i + 1 < n && connected(i + 1) && value(i + 1) >= 0) path.lineTo(middle(++i), place(value(i)));
        // A single moment is a point, wide enough to see.
        const last = middle(i) + (i === from ? 2 : 0);
        if (i === from) path.lineTo(last, place(value(i)));
        const area = new Path2D(path);
        area.lineTo(last, y + room);
        area.lineTo(middle(from), y + room);
        g.globalAlpha = 0.07;
        g.fill(area);
        g.globalAlpha = 0.75;
        g.stroke(path);
      }
      g.restore();
      if (lane === 0) {
        g.fillStyle = color('rough');
        for (let i = 0; i < n; i++) if (data.wait[i] >= STUTTER) g.fillRect(middle(i) - 1, y + room - 10, 2, 10);
      }
      const i = hover ? column(hover.t) : -1;
      if (i >= 0 && connected(i) && value(i) >= 0) {
        g.fillStyle = color('mist');
        g.beginPath();
        g.arc(x(hover.t, wide), place(value(i)), 4, 0, 7);
        g.fill();
      }
    });
    if (hover) {
      g.fillStyle = color('mist');
      g.globalAlpha = 0.55;
      g.fillRect(x(hover.t, wide), HEAD - 4, 1, high);
    }
  }
  const column = (t) => {
    const i = Math.floor((t - data.from) / (data.to - data.from) * data.marks.length);
    return i >= 0 && i < data.marks.length ? i : -1;
  };

  // Every value of one moment, beside the pointer and never under it.
  function point(e, chart) {
    if (!e || !data) {
      hover = undefined;
      values.hidden = true;
      return draw();
    }
    const box = chart.getBoundingClientRect(), left = Math.min(Math.max(e.clientX - box.left, 0), box.width);
    const t = shown()[0] + left / box.width * span(), i = column(t);
    hover = { t };
    const line = (name, value) => el('div', {}, el('span', { textContent: name }), value);
    const ms = (v) => (v > 0 ? T`${v.toFixed()} ms` : '–');
    const gap = s.breaks.find((b) => b.from - 1 <= t && t <= b.to);
    values.replaceChildren(el('b', { textContent: clock(t, span() < 7200) }), ...(i >= 0 && connected(i) ? [
      line(T`Delay`, ms(data.delay[i])), line(T`Frame rate`, T`${data.pictures[i].toFixed()} fps`), line(T`Data rate`, rate(data.kbps[i])),
      line(T`Longest wait`, data.delay[i] > 0 || data.wait[i] > 0 ? T`${data.wait[i].toFixed()} ms` : '–'), line(T`Lost`, T`${decimals(data.loss[i], 1)}%`),
    ] : [el('div', { textContent: gap?.why ?? T`Not connected` }),
      ...(gap && gap.to > gap.from ? [el('div', {}, el('span', { textContent: T`Back after ${length(gap.to - gap.from)}` }))] : [])]));
    values.hidden = false;
    const outer = $('past-page').getBoundingClientRect(), high = values.offsetHeight, flip = left + 12 + WIDTH > box.width && left > WIDTH + 12;
    const middle = e.clientY - high / 2, y = box.height > high ? Math.min(Math.max(middle, box.top), box.bottom - high) : middle;
    values.style.left = `${box.left - outer.left + (flip ? left - 12 - WIDTH : left + 12)}px`;
    values.style.top = `${y - outer.top}px`;
    draw();
  }

  // Scroll, pinch, drag and hold, on the charts and the ribbon alike.
  for (const chart of [strip, lanes]) {
    const time = (e, [a, b] = shown()) => {
      const box = chart.getBoundingClientRect();
      return a + Math.min(Math.max((e.clientX - box.left) / box.width, 0), 1) * (b - a);
    };
    const fingers = new Map();
    let grab, hold, pinch, wheeled = 0, mine = false, tapped;
    const drop = () => {
      clearTimeout(hold);
      grab = hold = undefined;
    };
    const holding = () => hold === true;
    chart.addEventListener('wheel', (e) => {
      const across = Math.abs(e.deltaX) > Math.abs(e.deltaY), unit = e.deltaMode ? 16 : 1;
      // What began elsewhere, or has nothing to do here, scrolls the page.
      if (e.timeStamp - wheeled > 150) mine = part !== undefined || !across && e.deltaY < 0;
      wheeled = e.timeStamp;
      if (!mine) return;
      e.preventDefault();
      const [a, b] = shown();
      if (across) {
        if (part) zoom(a + e.deltaX * unit / chart.clientWidth * (b - a), b + e.deltaX * unit / chart.clientWidth * (b - a));
      } else {
        const t = time(e), by = Math.exp(e.deltaY * unit * (e.ctrlKey ? 0.012 : 0.006));
        zoom(t - (t - a) * by, t + (b - t) * by);
      }
      point(e, chart);
    }, { passive: false });
    chart.addEventListener('pointerdown', (e) => {
      if (e.button) return;
      fingers.set(e.pointerId, e);
      if (fingers.size === 2) {
        drop();
        const [p, q] = [...fingers.values()];
        pinch = { shown: shown(), apart: Math.max(20, Math.abs(p.clientX - q.clientX)), t: (time(p) + time(q)) / 2 };
        return point();
      }
      grab = { x: e.clientX, y: e.clientY, t: time(e) };
      if (e.pointerType === 'mouse') return chart.setPointerCapture(e.pointerId);
      hold = setTimeout(() => { hold = true; point(e, chart); }, 200);
    });
    chart.addEventListener('pointermove', (e) => {
      if (fingers.has(e.pointerId)) fingers.set(e.pointerId, e);
      if (pinch) {
        const [p, q] = [...fingers.values()], by = pinch.apart / Math.max(20, Math.abs(p.clientX - q.clientX)), [a, b] = pinch.shown;
        return zoom(pinch.t - (pinch.t - a) * by, pinch.t + (b - pinch.t) * by);
      }
      if (holding()) return point(e, chart);
      if (!grab) return e.pointerType === 'mouse' && point(e, chart);
      if (!grab.slid && Math.abs(e.clientX - grab.x) < 6) return;
      clearTimeout(hold);
      // Across, a finger or a mouse slides a zoomed chart.
      const [a, b] = shown(), by = (grab.x - e.clientX) / chart.clientWidth * (b - a);
      grab.x = e.clientX;
      grab.slid = true;
      if (part) zoom(a + by, b + by);
    });
    const up = (e, chosen) => {
      fingers.delete(e.pointerId);
      if (pinch) {
        if (!fingers.size) pinch = undefined;
        return drop();
      }
      const held = holding(), moved = grab && (grab.slid || Math.hypot(e.clientX - grab.x, e.clientY - grab.y) > 6);
      drop();
      if (!chosen || held || moved || e.pointerType === 'mouse') return;
      if (e.timeStamp - tapped < 300) {
        tapped = undefined;
        point();
        return reset();
      }
      tapped = e.timeStamp;
      point(hover ? undefined : e, chart);
    };
    chart.addEventListener('pointerup', (e) => up(e, true));
    chart.addEventListener('pointercancel', (e) => up(e, false));
    chart.addEventListener('pointerleave', (e) => e.pointerType === 'mouse' && !grab && point());
    chart.addEventListener('dblclick', (e) => e.pointerType !== 'touch' && reset());
    chart.addEventListener('contextmenu', (e) => e.pointerType === 'touch' && e.preventDefault());
    // A finger that rests reads the values. It doesn't scroll the page too.
    chart.addEventListener('touchmove', (e) => (holding() || e.touches.length > 1) && e.preventDefault(), { passive: false });
  }
  lanes.addEventListener('keydown', (e) => {
    const box = lanes.getBoundingClientRect(), [a] = shown(), t = hover?.t ?? a + span() / 2;
    const to = (v) => point({ clientX: box.left + (v - a) / span() * box.width, clientY: box.top + box.height / 2 }, lanes);
    const step = data && (data.to - data.from) / data.marks.length;
    const act = { ArrowLeft: () => to(t - step), ArrowRight: () => to(t + step), Enter: () => zoom(t - span() / 8, t + span() / 8), Escape: reset }[e.key];
    if (!act || !data) return;
    e.preventDefault();
    act();
  });
  lanes.addEventListener('blur', () => point());

  return {
    grow(now) {
      const by = now.to - s.to, follows = part && part[1] >= whole()[1] - 1, change = JSON.stringify(now) !== JSON.stringify(s);
      s = now;
      if (follows) part = part.map((t) => t + by);
      if (change) update();
    },
  };
}
