// Edit quick menu: the ring itself is what you edit, as in the apps. Drag a spot to move
// it, or out of the ring to take it off; one below goes on with a click. A
// shortcut's name, keys and icon are a page of their own.
import { ICONS, PLUS } from './scicons.js';
import * as own from './shortcuts.js';
import { usage } from './keys.js';
import { T } from './say.js';

const make = (tag, set = {}, ...inside) => {
  const { data = {}, ...rest } = set, e = Object.assign(document.createElement(tag), rest);
  Object.assign(e.dataset, data);
  e.append(...inside.filter(Boolean));
  return e;
};
const NAMED = [44, 40, 41, 43, 42], LETTERS = ['QWERTYUIOP', 'ASDFGHJKL', 'ZXCVBNM']; // English
const OTHERS = [...Array(10).keys()].map((i) => 30 + i).concat([...Array(12).keys()].map((i) => 58 + i), [80, 79, 82, 81]);

// `menu` draws the ring, `face(id)` is how a spot looks, `pc()` whether the computer is no Mac.
export function editor({ menu, face, touch, steps, pc, closed }) {
  const page = document.getElementById('edit');
  let shortcut; // The one on its own page.
  const change = (bar) => { own.save(bar); draw(); };
  const head = (title, left, right) => make('header', {},
    make('button', { className: 'plain', textContent: left[0], onclick: left[1] }), make('b', { textContent: title }),
    make('button', { className: 'plain', textContent: right?.[0] ?? '', onclick: right?.[1], disabled: !right }));

  function draw() {
    if (shortcut) return keysPage();
    const bar = own.load(), on = own.spots(touch()), full = on.length >= own.MOST;
    const set = (ids) => change({ ...bar, menu: ids });
    const off = (id) => set(on.filter((x) => x !== id));
    const { parts, icons, half } = menu.example(on, touch());
    const round = make('div', { className: 'round' }, ...parts), example = make('div', { className: 'example' }, round);
    example.style.height = `${2 * half}px`;
    round.style.left = touch() ? 'calc(50% - 70px)' : '50%';
    for (const spot of round.querySelectorAll('.spot')) {
      const id = spot.dataset.spot, i = on.indexOf(id), at = icons[i];
      spot.tabIndex = 0;
      // Arrow keys move it, Delete takes it off, a click opens a shortcut.
      spot.onkeydown = (e) => {
        const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
        if (by) set(own.moved(on, id, i + by));
        else if (['Delete', 'Backspace'].includes(e.key) && id !== own.STAYS) off(id); // English
        else return;
        e.preventDefault();
        page.querySelector(`.round [data-spot="${CSS.escape(id)}"]`)?.focus();
      };
      let from;
      spot.onpointerdown = (e) => {
        from = [e.clientX, e.clientY, false];
        spot.setPointerCapture(e.pointerId);
      };
      const by = (e) => [e.clientX - from[0], e.clientY - from[1]];
      spot.onpointermove = (e) => {
        if (!from) return;
        const [x, y] = by(e);
        if (Math.hypot(x, y) > 5) from[2] = true;
        if (from[2]) (spot.style.translate = [x, y].map((v) => v + 'px').join(' ')), spot.classList.add('held');
      };
      spot.onpointercancel = () => { from = undefined; draw(); };
      spot.onpointerup = (e) => {
        if (!from) return;
        const [[x, y], dragged] = [by(e), from[2]], to = [at[0] + x, at[1] + y], far = Math.hypot(...to);
        from = undefined;
        if (!dragged) return open(id);
        if ((far > 130 || touch() && to[0] < -20) && id !== own.STAYS) return off(id);
        const near = icons.map(([a, b]) => Math.hypot(a - to[0], b - to[1])), best = near.indexOf(Math.min(...near));
        if (far > 130 || best === i) return draw();
        set(own.moved(on, id, best));
      };
      spot.onclick = (e) => { if (!e.detail) open(id); };
    }
    const open = (id) => {
      const s = bar.shortcuts.find((x) => x.id === id);
      if (s) edit(s);
    };
    const tile = (id) => {
      const s = bar.shortcuts.find((x) => x.id === id), f = face(id);
      return make('button', { className: 'tile', innerHTML: f.svg, data: { spot: id }, onclick: () => (full ? s && edit(s) : set([...on.slice(0, -1), id, own.STAYS])) },
        make('span', { textContent: f.title }), s && make('small', { textContent: own.spell(s.keys, pc()) }));
    };
    page.replaceChildren(
      head(T`Edit quick menu`, [T`Reset`, () => change({ ...bar, menu: undefined, shown: undefined })], [T`Done`, self.close]),
      example, make('small', { textContent: T`Drag to change the order. Drag a spot off the menu to remove it.` }),
      make('p', { textContent: full ? T`The menu is full. Remove a spot to add another.` : T`Add to the menu` }),
      make('div', { className: 'tiles' }, ...own.tray(touch()).map(tile),
        make('button', { className: 'tile new', innerHTML: `<svg viewBox="0 0 20 20">${PLUS}</svg>`, onclick: () => edit({ id: crypto.randomUUID(), name: '', keys: [], icon: 'command' }) }, make('span', { textContent: T`New shortcut` }))),
      bar.shortcuts.length > 0 && make('small', { textContent: T`Choose a shortcut on the menu to change it.` }) || '',
      touch() && make('button', { className: 'plain', textContent: T`Show tutorial again`, onclick: () => { self.close(); steps(); } }) || '');
  }

  function edit(s) {
    shortcut = { ...s, keys: [...s.keys] };
    draw();
    if (!touch()) page.querySelector('input').focus();
  }
  const back = () => { shortcut = undefined; draw(); };
  function keysPage() {
    const s = shortcut, bar = own.load(), known = bar.shortcuts.some((x) => x.id === s.id);
    const mods = s.keys.filter(own.isModifier), key = s.keys.find((u) => !own.isModifier(u));
    const put = (m, k) => {
      s.keys = [...own.MODIFIERS.map(([u]) => u).filter((u) => m.includes(u)), ...(k === undefined ? [] : [k])];
      const last = document.activeElement?.dataset.u;
      draw();
      page.querySelector(`[data-u="${last}"]`)?.focus();
    };
    const cap = (u, text = own.keyName(u), wide = 1) => {
      const mod = own.isModifier(u), on = s.keys.includes(u);
      const e = make('button', { className: 'cap', textContent: text, ariaPressed: on, data: { u }, onclick: () => (mod ? put(on ? mods.filter((m) => m !== u) : [...mods, u], key) : put(mods, u)) });
      e.style.flexGrow = wide;
      return e;
    };
    const done = () => {
      const kept = { ...s, name: s.name.trim() || own.spell(s.keys, pc()) };
      const on = own.spots(touch());
      const shortcuts = known ? bar.shortcuts.map((x) => (x.id === s.id ? kept : x)) : [...bar.shortcuts, kept];
      const menu = !known && on.length < own.MOST ? [...on.slice(0, -1), s.id, own.STAYS] : bar.menu;
      shortcut = undefined;
      change({ ...bar, shortcuts, menu });
    };
    const name = make('input', { value: s.name, placeholder: own.spell(s.keys, pc()) || T`Name`, ariaLabel: T`Name`, autocomplete: 'off', maxLength: 40, oninput: () => { s.name = name.value; } });
    const row = (...all) => make('div', { className: 'caps' }, ...all);
    page.replaceChildren(
      head(known ? own.title(s, pc()) : T`New shortcut`, [T`Cancel`, back], s.keys.length ? [known ? T`Done` : T`Add`, done] : undefined),
      make('div', { className: 'look', innerHTML: own.icon(s) }), name,
      make('p', { textContent: T`Keys` }),
      row(...own.MODIFIERS.map(([u, onMac, onPC]) => cap(u, pc() ? onPC : onMac))),
      row(...NAMED.map((u) => cap(u, undefined, u === 44 ? 1.5 : 1.1))),
      ...LETTERS.map((all) => row(...[...all].map((c) => cap(4 + c.charCodeAt(0) - 65)))),
      make('details', { open: s.more ?? OTHERS.includes(key), ontoggle: (e) => { s.more = e.target.open; } }, make('summary', { textContent: T`Numbers, function keys, and arrows` }),
        ...[0, 10, 22].map((a, i) => row(...OTHERS.slice(a, [10, 22, 26][i]).map((u) => cap(u))))),
      make('p', { textContent: T`Icon` }),
      make('div', { className: 'icons' }, ...Object.keys(ICONS).map((icon) => make('button', { ariaLabel: icon, ariaPressed: s.icon === icon, innerHTML: own.icon({ ...s, icon }), data: { u: icon }, onclick: () => { s.icon = icon; put(mods, key); } }))),
      known && make('button', { className: 'plain bad', textContent: T`Delete shortcut`, onclick: () => {
        shortcut = undefined;
        change({ ...bar, shortcuts: bar.shortcuts.filter((x) => x.id !== s.id), menu: bar.menu?.filter((x) => x !== s.id) });
      } }) || '');
  }
  const self = {
    get open() { return !page.hidden; },
    show() {
      shortcut = undefined;
      page.hidden = false;
      draw();
      page.querySelector('header button:last-child').focus();
    },
    close() {
      if (page.hidden) return;
      page.hidden = true;
      closed();
    },
    // A key while it is open. On a shortcut's page keys pressed together are the shortcut's.
    key(e) {
      if (e.key === 'Escape') { // English
        if (shortcut) back();
        else self.close();
        return true;
      }
      if (!shortcut || e.target.tagName === 'INPUT' || ['Tab', 'Enter', ' '].includes(e.key) && !(e.ctrlKey || e.altKey || e.metaKey)) return false; // English
      const u = usage[e.code];
      if (!u || own.isModifier(u) || ![...NAMED, ...OTHERS].includes(u) && !(u >= 4 && u <= 29)) return false;
      shortcut.keys = [e.ctrlKey && 224, e.altKey && 226, e.shiftKey && 225, e.metaKey && 227, u].filter(Boolean);
      draw();
      return true;
    },
  };
  return self;
}
