// The part of Playwright's page that the tests use, for Safari's engine (webkit.swift).
import { execFileSync, spawn } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';
import { basename, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const pause = (ms) => new Promise((r) => setTimeout(r, ms));
// The numbers of a Mac's keys, for what the tests type.
const codes = { a: 0, s: 1, d: 2, f: 3, h: 4, g: 5, z: 6, x: 7, c: 8, v: 9, b: 11, q: 12, w: 13, e: 14, r: 15, y: 16, t: 17, o: 31, u: 32, i: 34, p: 35, l: 37, j: 38, k: 40, n: 45, m: 46, ' ': 49,
  1: 18, 2: 19, 3: 20, 4: 21, 6: 22, 5: 23, 9: 25, 7: 26, 8: 28, 0: 29, '.': 47, ',': 43, '/': 44, '-': 27, '=': 24 };
const named = { Enter: [36, '\r'], Tab: [48, '\t'], Backspace: [51, '\x7f'], Escape: [53, '\x1b'], F1: [122, '\uf704'], F2: [120, '\uf705'], F3: [99, '\uf706'], F4: [118, '\uf707'], F5: [96, '\uf708'], ArrowLeft: [123, '\uf702'], ArrowRight: [124, '\uf703'], ArrowDown: [125, '\uf701'], ArrowUp: [126, '\uf700'] };
const held = { Shift: [56, 0x20002], Control: [59, 0x40001], Alt: [58, 0x80020], Meta: [55, 0x100008] };
const numbers = (key) => {
  const [code, text] = named[key] ?? [codes[key.replace(/^(Key|Digit)/, '').toLowerCase()], key.replace(/^(Key|Digit)/, '')];
  if (code === undefined) throw new Error(`webkit.mjs has no number for the key ${key}`);
  return [code, text];
};
const DOWN = 1, UP = 2, RIGHT_DOWN = 3, RIGHT_UP = 4, MOVED = 5, DRAGGED = 6, RIGHT_DRAGGED = 7, KEY = 10, KEY_UP = 11, FLAGS = 12;

export function webkit({ width, height }) {
  const program = resolve('out/webkit');
  execFileSync('xcrun', ['swiftc', '-O', '-swift-version', '5', resolve('clients/web/webkit.swift'), '-o', program], { stdio: ['ignore', 'ignore', 'inherit'] });
  const child = spawn(program, { stdio: ['pipe', 'pipe', 'inherit'] });
  const waits = new Map(), pages = new Map();
  let next = 1;
  createInterface({ input: child.stdout }).on('line', (line) => {
    const m = JSON.parse(line);
    if (m.log) return pages.get(m.page)?.hear(m.log);
    if (m.saved) return pages.get(m.page)?.saved(m.saved);
    const { done, fail } = waits.get(m.id);
    waits.delete(m.id);
    if ('error' in m) fail(new Error(m.error)); else done(m.ok);
  });
  const ask = (page, what, more = {}) => new Promise((done, fail) => {
    const id = next++;
    waits.set(id, { done, fail });
    child.stdin.write(`${JSON.stringify({ id, page, do: what, ...more })}\n`);
  });

  return { newPage: pager(ask, pages, { width, height }), close: () => { child.kill(); } };
}
// Pages like Playwright's. `ask(page, what, more)` does one thing in one of them.
let ids = 1e6;
export function pager(ask, pages, { width, height, fingers }) {
  const newPage = async () => {
    const id = ids++, ears = {};
    let at = [0, 0], button = 0, flags = 0;
    // A press is on its way to the page when WebKit has it, and a script can overtake it.
    const heard = async (sent) => {
      await sent;
      await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => setTimeout(r)))).catch(() => {});
    };
    const page = {
      hear: ([kind, text]) => (kind === 'pageerror' ? ears.pageerror?.({ message: text, stack: text }) : ears.console?.({ type: () => kind, text: () => text })),
      on: (what, f) => { ears[what] = f; },
      evaluate: async (f, ...args) => JSON.parse(await ask(id, 'eval', { js: typeof f === 'string' ? `() => (${f})` : `${f}`, args: JSON.stringify(args) }))[0],
      addInitScript: async (f, ...args) => { await ask(id, 'script', { js: `(${f})(...${JSON.stringify(args)});` }); },
      waitForTimeout: pause,
      // Until the page answers, and answers with the new address.
      ready: async (url, old) => {
        for (const until = Date.now() + 10000; ;) {
          const now = await page.evaluate(() => [location.href, document.readyState, performance.timeOrigin]).catch(() => null);
          if (now?.[1] === 'complete' && now[2] !== old && (!url || new URL(now[0]).pathname === new URL(url).pathname)) return;
          if (Date.now() > until) throw new Error(`the page didn't load: ${now}`);
          await pause(20);
        }
      },
      born: () => page.evaluate(() => performance.timeOrigin).catch(() => 0),
      goto: async (url) => { const old = await page.born(); await ask(id, 'goto', { url }); await page.ready(url, old); },
      reload: async () => { const old = await page.born(); await ask(id, 'reload'); await page.ready('', old); },
      setViewportSize: ({ width: w, height: h }) => ask(id, 'size', { w, h }),
      screenshot: async ({ path, clip } = {}) => {
        const png = Buffer.from(await ask(id, 'shot', clip ? { clip: 1, x: clip.x, y: clip.y, w: clip.width, h: clip.height } : {}), 'base64');
        if (path) await writeFile(path, png);
        return png;
      },
      close: () => { pages.delete(id); return ask(id, 'close'); },
      saved: ([name, path]) => ears.download?.({ suggestedFilename: () => name.normalize(), path: async () => path }),
      waitForEvent: (what, { timeout = 30000 } = {}) => new Promise((done, fail) => {
        setTimeout(() => fail(new Error(`timed out: ${what}`)), timeout).unref();
        ears[what] = done;
      }),
      url: () => page.evaluate(() => location.href),
      // What the tests ask of Chrome's own tools.
      context: () => ({ newPage, newCDPSession: async () => ({ send: async (what, { type, x, y, button, touchPoints } = {}) => {
        if (what === 'Page.getInstallabilityErrors') return { installabilityErrors: [] };
        if (what === 'Input.dispatchTouchEvent') return ask(id, 'touch', { type, points: touchPoints });
        if (what !== 'Input.dispatchMouseEvent') throw new Error(`Safari's engine has no ${what}`);
        const on = type === 'mousePressed', other = { middle: 2, back: 3, forward: 4 }[button];
        if (other) return heard(ask(id, 'other', { button: other, on: +on, x, y }));
        at = [x, y];
        return page.mouse[on ? 'down' : 'up']({ button });
      } }) }),
      mouse: {
        send: (type, clicks = 0) => ask(id, 'mouse', { type, x: at[0], y: at[1], clicks }),
        move: (x, y) => { at = [x, y]; return page.mouse.send(button === 1 ? DRAGGED : button === 2 ? RIGHT_DRAGGED : MOVED); },
        down: ({ button: b = 'left', clickCount = 1 } = {}) => { button = b === 'left' ? 1 : 2; return heard(page.mouse.send(button === 1 ? DOWN : RIGHT_DOWN, clickCount)); },
        up: ({ button: b = 'left', clickCount = 1 } = {}) => { button = 0; return heard(page.mouse.send(b === 'left' ? UP : RIGHT_UP, clickCount)); },
        click: async (x, y) => { await page.mouse.move(x, y); await page.mouse.down(); await page.mouse.up(); },
        wheel: (dx, dy) => ask(id, 'wheel', { x: at[0], y: at[1], dx, dy }),
      },
      keyboard: {
        down: (key) => {
          if (held[key]) { flags |= held[key][1]; return ask(id, 'key', { type: FLAGS, code: held[key][0], flags }); }
          const [code, text] = numbers(key);
          return ask(id, 'key', { type: KEY, code, text, flags });
        },
        up: (key) => {
          if (held[key]) { flags &= ~held[key][1]; return ask(id, 'key', { type: FLAGS, code: held[key][0], flags }); }
          const [code, text] = numbers(key);
          return ask(id, 'key', { type: KEY_UP, code, text, flags });
        },
        // As an on-screen keyboard does it.
        insertText: (text) => page.evaluate((text) => { document.execCommand('insertText', false, text); }, text),
        press: async (keys) => {
          if (fingers) return ask(id, 'press', { key: keys });
          const all = keys.split('+');
          for (const k of all) await page.keyboard.down(k);
          for (const k of all.reverse()) await page.keyboard.up(k);
        },
        type: async (text) => { for (const c of text) await page.keyboard.press(c); },
      },
      locator: (css) => find(`(all) => document.querySelectorAll(${JSON.stringify(css)})`),
      getByRole: (role, { name }) => find(`() => [...document.querySelectorAll(${JSON.stringify(role === 'button' ? 'button, [role=button]' : `[role=${role}]`)})]
        .filter((e) => (e.getAttribute('aria-label') ?? e.textContent).toLowerCase().includes(${JSON.stringify(name.toLowerCase())}) && e.getClientRects().length)`),
    };
    const find = (js) => {
      const on = async (f, ...args) => JSON.parse(await ask(id, 'eval', { js: `(...a) => (${f})([...(${js})()], ...a)`, args: JSON.stringify(args) }))[0];
      const there = async (f, ...args) => {
        for (const until = Date.now() + 10000; ;) {
          if (await on((all) => all.length)) return on(`(all, ...a) => (${f})(all[0], ...a)`, ...args);
          if (Date.now() > until) throw new Error(`nothing there: ${js}`);
          await pause(20);
        }
      };
      const shown = (all) => !!all[0] && all[0].getClientRects().length > 0 && getComputedStyle(all[0]).visibility === 'visible';
      const tap = async () => {
        for (const until = Date.now() + 5000; ;) {
          await there(() => 1);
          const wrong = await ask(id, 'tap', { js }).then(() => {}, (e) => e);
          if (!wrong) return pause(50);
          if (Date.now() > until) throw wrong;
          await pause(50);
        }
      };
      return {
        tap,
        count: () => on((all) => all.length),
        isVisible: () => on(shown),
        isHidden: async () => !await on(shown),
        waitFor: async ({ timeout = 30000 } = {}) => {
          for (const until = Date.now() + timeout; !await on(shown);) {
            if (Date.now() > until) throw new Error(`never shown: ${js}`);
            await pause(30);
          }
        },
        textContent: () => there((e) => e.textContent),
        getAttribute: (k) => there((e, k) => e.getAttribute(k), k),
        evaluate: (f, ...args) => there(f, ...args),
        evaluateAll: (f, ...args) => on(f, ...args),
        setInputFiles: async (paths) => {
          const files = await Promise.all(paths.map(async (p) => [basename(p), (await readFile(p)).toString('base64')]));
          return there(async (e, files) => {
            const all = new DataTransfer();
            for (const [name, data] of files) all.items.add(new File([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], name));
            e.files = all.files;
            e.dispatchEvent(new Event('change', { bubbles: true }));
          }, files);
        },
        fill: (text) => there((e, text) => { e.focus(); e.value = text; e.dispatchEvent(new InputEvent('input', { bubbles: true })); }, text),
        boundingBox: () => there((e) => { const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height }; }),
        click: fingers ? tap : async () => {
          for (const until = Date.now() + 10000; ;) {
            const p = await there((e) => {
              e.scrollIntoView({ block: 'nearest' });
              const r = e.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2;
              return r.width && !e.disabled && e.contains(document.elementFromPoint(x, y)) && [x, y];
            });
            if (p) return page.mouse.click(...p);
            if (Date.now() > until) throw new Error(`can't be clicked: ${js}`);
            await pause(20);
          }
        },
      };
    };
    pages.set(id, page);
    await ask(id, 'new', { w: width, h: height });
    return page;
  };
  return newPage;
}
