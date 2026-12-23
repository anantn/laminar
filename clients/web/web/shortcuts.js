// Shortcuts: spots of the person's own on the quick menu that press keys together
// on the computer (Command Space to start a voice app). The same fields as every
// viewer's (core/live/src/shortcut.rs); this browser remembers a menu for each computer.
import { ICONS, RING } from './scicons.js';

export const MODIFIERS = [[224, '⌃', 'Ctrl'], [226, '⌥', 'Alt'], [225, '⇧', 'Shift'], [227, '⌘', 'Win']]; // English
export const isModifier = (u) => u >= 224 && u <= 231;
export function keyName(u) {
  const named = { 44: 'Space', 40: 'Return', 41: 'Esc', 43: 'Tab', 42: 'Delete', 39: '0', 80: '←', 79: '→', 82: '↑', 81: '↓' }; // English
  if (named[u]) return named[u];
  if (u >= 4 && u <= 29) return String.fromCharCode(65 + u - 4);
  if (u >= 30 && u <= 38) return String(u - 29);
  if (u >= 58 && u <= 69) return `F${u - 57}`;
  return '?';
}
export const capName = (u) => ({ 44: '␣', 40: '↩', 41: 'esc', 43: '⇥', 42: '⌫' })[u] ?? keyName(u);
// "⇧⌘ 4" for a Mac, "Shift+Win+4" for a PC.
export function spell(keys, pc) {
  const mods = MODIFIERS.filter(([u]) => keys.includes(u));
  const rest = keys.filter((u) => !isModifier(u)).map(keyName);
  if (pc) return [...mods.map((m) => m[2]), ...rest].join('+');
  return [mods.map((m) => m[1]).join(''), rest.join(' ')].filter(Boolean).join(' ');
}
export const title = (s, pc) => (s.name?.trim() ? s.name : spell(s.keys, pc));

// The quick menu as arranged in this browser. "laminar", which opens More, always
// stays and is the last, at the bottom of the ring (icons.json "ring").
export const STAYS = 'laminar', MOST = RING.most.pulled;
// The computer in front of the person: its name, whether it is a Mac, whether it
// takes a spot (`has(id)`), and what was kept for it.
let there = () => ({ has: () => true });
export const from = (f) => { there = f; };
// One menu for all, before each computer had its own. It was made for a Mac.
const KEY = 'laminar.bar';
// `menu` is its spots in order, missing until the person changes them. `shown` is
// what stood on the bar before there was a ring: its shortcuts go on the menu.
export function load() {
  const { mac, kept } = there();
  let bar = kept;
  try { if (!bar && mac) bar = JSON.parse(localStorage[KEY] ?? 'null'); } catch {}
  const list = (l) => (Array.isArray(l) ? l.filter((id) => typeof id === 'string') : undefined);
  return { menu: list(bar?.menu), shown: list(bar?.shown), shortcuts: Array.isArray(bar?.shortcuts) ? bar.shortcuts.filter((s) => Array.isArray(s?.keys)) : [] };
}
export const save = (bar) => there().keep(bar);
// What this browser can have on it: with a touch screen as a phone, else as a computer.
export const all = (touch) => RING.spots.filter((s) => s.on.includes(touch ? 'android' : 'web')
  && there().has(s.id) && (s.id !== 'fullScreen' || document.fullscreenEnabled) && (s.id !== 'lockMouse' || document.exitPointerLock)).map((s) => s.id);
export function spots(touch) {
  const { menu, shown = [], shortcuts } = load(), mine = shortcuts.map((s) => s.id), known = new Set([...all(touch), ...mine]);
  const ids = menu ?? [...RING.default[touch ? 'touch' : 'desktop'], ...shown.filter((id) => mine.includes(id))];
  return [...new Set(ids)].filter((id) => known.has(id) && id !== STAYS).slice(0, MOST - 1).concat(STAYS);
}
export function tray(touch) {
  const on = spots(touch);
  return [...all(touch), ...load().shortcuts.map((s) => s.id)].filter((id) => !on.includes(id));
}
// `ids` with one of them in another place, "laminar" still the last.
export function moved(ids, id, to) {
  if (id === STAYS) return ids;
  const rest = ids.filter((x) => x !== id && x !== STAYS);
  rest.splice(Math.max(0, to), 0, id);
  return [...rest, STAYS];
}

// A shortcut's one icon as SVG; the key cap has its last key written in it.
export function icon(s) {
  const body = ICONS[s.icon] ?? ICONS.command;
  const cap = s.icon === 'key' && s.keys.length ? capName(s.keys.at(-1)) : '';
  const text = cap ? `<text x="10" y="10" dominant-baseline="central" text-anchor="middle" font-size="${cap.length > 1 ? 6 : 9}" font-weight="700" fill="currentColor" stroke="none">${cap}</text>` : '';
  return `<svg viewBox="0 0 20 20">${body.replaceAll("'", '"')}${text}</svg>`;
}
