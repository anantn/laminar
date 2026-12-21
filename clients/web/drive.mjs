// A page in a browser that no program can drive: Safari in a simulator, Chrome in
// an emulator. It gets the page through a small server here, which adds a script
// that does what the test says. Fingers and keys are made up by that script, so
// this shows what the page and the browser's engine do, not the system's gestures.
//   DRIVE=ios:DEVICE or DRIVE=android:SERIAL
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer, request } from 'node:http';
import { connect } from 'node:net';
import { resolve } from 'node:path';
import { pager } from './webkit.mjs';

const pause = (ms) => new Promise((r) => setTimeout(r, ms));
// Runs in the page, before its own scripts.
function shim(born) {
  const say = (o) => fetch('/__say', { method: 'POST', body: JSON.stringify(o) });
  for (const k of ['error', 'warn', 'log']) { const old = console[k]; console[k] = (...a) => { old(...a); say({ log: [k, a.map(String).join(' ')] }); }; }
  addEventListener('error', (e) => say({ log: ['pageerror', `${e.message} ${e.filename}:${e.lineno}`] }));
  addEventListener('unhandledrejection', (e) => say({ log: ['pageerror', `${e.reason?.stack ?? e.reason}`] }));
  const AsyncFunction = (async () => {}).constructor;
  let down = new Map();
  const finger = (type, points) => {
    const was = down;
    down = new Map(points.map(({ x, y, id }) => {
      const target = was.get(id)?.target ?? document.elementFromPoint(x, y);
      return [id, new Touch({ identifier: id, target, clientX: x, clientY: y })];
    }));
    const changed = type === 'touchend' ? [...was.values()] : [...down.values()];
    if (!changed.length) return true;
    return changed[0].target.dispatchEvent(new TouchEvent(type, { bubbles: true, cancelable: true, touches: [...down.values()], targetTouches: [...down.values()], changedTouches: changed }));
  };
  const act = {
    leave() { location.replace('about:blank'); },
    eval: ({ js, args }) => new AsyncFunction('args', `const v = await (${js})(...JSON.parse(args)); return JSON.stringify([v]);`)(args),
    // What an on-screen keyboard's own keys do to the field.
    press({ key }) {
      const command = { Backspace: ['delete'], Enter: ['insertText', false, '\n'] }[key];
      if (!command) throw new Error(`no such key on screen: ${key}`);
      document.execCommand(...command);
    },
    touch: ({ type, points }) => finger(type.toLowerCase(), points),
    async tap({ js }) {
      const [e] = new Function(`return (${js})()`)(), r = e.getBoundingClientRect();
      const at = { x: r.x + r.width / 2, y: r.y + r.height / 2, id: 9 };
      const over = document.elementFromPoint(at.x, at.y);
      if (!e.contains(over)) throw new Error(`${e.id || e.tagName} is covered by ${over?.id || over?.tagName}`);
      const pointer = (type) => over.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerType: 'touch', pointerId: 9, isPrimary: true, clientX: at.x, clientY: at.y }));
      pointer('pointerdown');
      finger('touchstart', [at]);
      pointer('pointerup');
      if (finger('touchend', [])) over.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: at.x, clientY: at.y }));
    },
  };
  (async () => {
    for (;;) {
      const next = await fetch(`/__next?${born}`, { cache: 'no-store' }).then((r) => r.json()).catch(() => null);
      if (!next) { await new Promise((r) => setTimeout(r, 200)); continue; }
      Promise.resolve().then(() => act[next.do](next)).then((ok) => say({ id: next.id, ok: ok ?? true }), (e) => say({ id: next.id, error: `${e.message}` }));
    }
  })();
}

export async function driven(where, page, listen) {
  const [system, device] = where.split(':');
  const adb = (...a) => execFileSync(process.env.ADB ?? 'adb', ['-s', device, ...a], { maxBuffer: 1 << 26 });
  const simctl = (...a) => execFileSync('xcrun', ['simctl', ...a], { maxBuffer: 1 << 26 });
  const [host, port] = page.split(':'), waits = new Map(), pages = new Map(), todo = [], scripts = [];
  const born = Date.now();
  let next = 1, asking, only, opened;
  const hand = () => {
    if (!asking || !todo.length) return;
    asking.end(JSON.stringify(todo.shift()));
    asking = undefined;
  };
  const ours = (headers) => ({ ...headers, host: page, ...(headers.origin && { origin: `http://${page}` }) });
  const script = () => `<script>(${shim})(${born});${scripts.join('')}</script>`;
  const server = createServer(async (q, a) => {
    q.on('error', () => {});
    // Where a test starts, without anything of the page's.
    if (q.url === '/__blank') return a.end(`<!doctype html><meta charset="utf-8">${script()}`);
    if (q.url.startsWith('/__next')) {
      // A tab that an earlier test left open.
      if (!q.url.endsWith(born)) return a.end('{"do":"leave"}');
      asking?.end('null');
      asking = a;
      q.on('close', () => { if (asking === a) asking = undefined; });
      return hand();
    }
    if (q.url === '/__say') {
      let all = '';
      try { for await (const part of q) all += part; } catch { return; }  // The page went away.
      a.end();
      const m = JSON.parse(all);
      if (m.log) return pages.get(only)?.hear(m.log);
      const w = waits.get(m.id);
      waits.delete(m.id);
      return 'error' in m ? w?.fail(new Error(m.error)) : w?.done(m.ok);
    }
    request({ host, port, path: q.url, method: q.method, headers: ours(q.headers) }, async (got) => {
      const { 'content-security-policy': _, 'content-length': __, ...headers } = got.headers;
      const parts = [];
      for await (const part of got) parts.push(part);
      let body = Buffer.concat(parts);
      if (/html/.test(headers['content-type'])) body = body.toString().replace(/<meta charset[^>]*>/i, (m) => m + script());
      a.writeHead(got.statusCode, headers);
      a.end(body);
    }).on('error', () => { a.writeHead(502); a.end(); }).end();
  });
  server.on('upgrade', (q, socket, head) => {
    const to = connect(+port, host, () => {
      to.write(`GET ${q.url} HTTP/1.1\r\n${Object.entries(ours(q.headers)).map(([k, v]) => `${k}: ${v}\r\n`).join('')}\r\n`);
      to.write(head);
      socket.pipe(to).pipe(socket);
    });
    for (const s of [to, socket]) s.on('error', () => { to.destroy(); socket.destroy(); });
  });
  await new Promise((r) => server.listen(listen, '127.0.0.1', r));
  const base = `http://localhost:${listen}`;
  if (system === 'android') {
    adb('reverse', `tcp:${listen}`, `tcp:${listen}`);
    // The emulator's name for this Mac's loopback, where the made-up desktop is.
    scripts.push(`{ const f = RTCPeerConnection.prototype.setRemoteDescription; RTCPeerConnection.prototype.setRemoteDescription = function (d) { return f.call(this, { type: d.type, sdp: d.sdp.replaceAll('127.0.0.1', '10.0.2.2') }); }; }`);
  }
  const picture = () => {
    if (system === 'android') return adb('exec-out', 'screencap', '-p');
    const file = resolve('out/desk/simulator.png');
    execFileSync('xcrun', ['simctl', 'io', device, 'screenshot', '--type=png', file], { stdio: 'ignore' });
    return readFileSync(file);
  };
  const open = (url) => (system === 'ios' ? simctl('openurl', device, url)
    : adb('shell', 'am', 'start', '-a', 'android.intent.action.VIEW', '-d', `'${url}'`, ...(process.env.ACTIVITY ? ['-n', process.env.ACTIVITY] : [])));
  const ask = (id, what, more = {}) => {
    if (what === 'new') { only = id; return true; }
    if (what === 'script') { scripts.push(more.js); return true; }
    if (what === 'goto') {
      const url = more.url.replace(`http://${page}`, base);
      // Each address from outside opens another tab, so the first tab goes on by itself.
      if (!opened) { opened = true; open(url); return true; }
      return ask(id, 'eval', { js: '(url) => { setTimeout(() => location.replace(url), 50); }', args: JSON.stringify([url]) });
    }
    if (what === 'close') return true;
    if (what === 'shot') return picture().toString('base64');
    if (what === 'reload') Object.assign(more, { js: '() => { setTimeout(() => location.reload(), 50); }', args: '[]' });
    return new Promise((done, fail) => {
      const m = { id: next++, do: what === 'reload' ? 'eval' : what, ...more };
      const late = setTimeout(() => { waits.delete(m.id); const i = todo.indexOf(m); if (i >= 0) todo.splice(i, 1); fail(new Error(`no answer from the page to ${what}`)); }, 8000);
      waits.set(m.id, { done: (v) => { clearTimeout(late); done(v); }, fail: (e) => { clearTimeout(late); fail(e); } });
      todo.push(m);
      hand();
    });
  };
  return {
    newPage: pager(ask, pages, { fingers: true }),
    close: async () => {
      await ask(only, 'eval', { js: "() => { setTimeout(() => location.replace('about:blank'), 50); }", args: '[]' }).catch(() => {});
      await pause(300);
      server.closeAllConnections(); server.close();
    },
  };
}
