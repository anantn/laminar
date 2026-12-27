// More, as on every viewer: the ring's Laminar spot opens it. clients/icons/icons.json "panel" has the
// rows' names, order and keys. main.js says what each one does.
import { keyed } from './ring.js';
import { T, decimals } from './say.js';

const $ = (id) => document.getElementById(id);
const make = (tag, set = {}, ...inside) => {
  const e = Object.assign(document.createElement(tag), set);
  e.append(...inside.filter(Boolean));
  return e;
};

// The link as the last status had it. "–" while unknown.
export const numbers = (rtt, fps, mbps) => {
  const n = (v) => (v > 0 ? v.toFixed() : '–');
  return T`${n(rtt)} ms · ${n(fps)} fps · ${decimals(mbps, 1)} Mb/s`;
};

// `rows()` lists what this session can do now: { id, title, key, value, act },
// or `options`, [name, value, short name, what it does, whether it is on] each, for `act`
// to take one of. What can be on doesn't replace what is `chosen`; `more` counts it. `feet()` is what
// else has a key, at the foot; `off` is dimmed, as the computer can't.
// What `onRing()` has is not in the list too, but its key works.
export function panel(rows, feet, onRing) {
  let inside, drawn, said;
  const self = {
    get open() { return !$('more').hidden; },
    show(on = true) {
      inside = drawn = undefined;
      $('more').hidden = !on;
      if (on) {
        $('toast').hidden = true;
        self.draw();
      }
    },
    draw() {
      if (!self.open) return;
      const ring = onRing(), all = rows().filter((r) => !ring.includes(r.id)), foot = feet(), one = all.find((r) => r.id === inside);
      const now = JSON.stringify([inside, all, foot]);
      if (now === drawn) return; // Nothing under the pointer or the focus changes.
      drawn = now;
      const list = one ? [
        make('button', { className: 'title', onclick: () => self.enter() }, one.title),
        ...one.options.flatMap(([name, value, , line, on], i, list) => {
          // A line that several share (a computer's monitors) stands once above them,
          // and so does that of what is switched on and off (`on`), also for one.
          const same = (o) => line && o?.[3] === line, shared = on !== undefined || same(list[i - 1]) || same(list[i + 1]);
          return [shared && !same(list[i - 1]) && make('small', { textContent: line }), make('button', {
            ariaCurrent: on ?? value === one.chosen,
            onclick: () => {
              self.show(false);
              if (on !== undefined || value !== one.chosen) one.act(value);
            },
          }, line && !shared ? make('div', {}, name, make('small', { textContent: line })) : name)];
        }).filter(Boolean),
      ] : all.map((r) => make('button', { id: `row-${r.id}`, onclick: () => pick(r) }, keyed(r),
        r.options ? make('span', { textContent: ((o) => o?.[2] || o?.[0] || T`Choose`)(r.options.find(([, v]) => v === r.chosen)) + (r.more ? ` +${r.more}` : '') })
          : make('span', { textContent: r.value ?? '' })));
      $('rows').replaceChildren(...list);
      $('keyed').replaceChildren(...[...foot, { key: 'Esc', title: T`Close`, act() {} }].map((f) => make('button', {
        ariaDisabled: !!f.off, onclick: () => pick(f),
      }, make('kbd', { textContent: f.key }), f.title)));
    },
    enter(id) {
      inside = id;
      self.draw();
      if ($('more').contains(document.activeElement) || id === undefined) $('rows').querySelector('[aria-current="true"], button')?.focus();
    },
    // A key while More is open. False: it is the computer's, and More closes.
    key(e) {
      const buttons = [...$('rows').querySelectorAll('button')], at = buttons.indexOf(document.activeElement);
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      if (step) buttons.at((at + step + (at < 0 && step < 0 ? 1 : 0)) % buttons.length).focus();
      else if (e.key === 'Escape') {
        if (inside) self.enter();
        else self.show(false);
      } else if (['Enter', ' ', 'ArrowRight'].includes(e.key) && at >= 0) buttons[at].click(); // English
      else if (e.key === 'ArrowLeft' && inside) self.enter();
      else {
        const row = !inside && !e.metaKey && !e.ctrlKey && !e.altKey && [...rows(), ...feet()].find((r) => r.key && e.code === `Key${r.key}`);
        if (!row) {
          self.show(false);
          return false;
        }
        pick(row);
      }
      return true;
    },
    say(text, ms = 4000) {
      clearTimeout(said);
      $('toast').textContent = text;
      $('toast').hidden = false;
      const timer = said = setTimeout(() => { $('toast').hidden = true; }, ms);
      return () => {
        if (said === timer) {
          clearTimeout(timer);
          $('toast').hidden = true;
        }
      };
    },
  };
  const pick = (r) => {
    if (r.options) return self.enter(r.id);
    self.show(false);
    r.act();
  };
  return self;
}
