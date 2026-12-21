// The made-up desktop, the page server and Chrome, for the page's tests.
// First: npm install --prefix out/node playwright; bash clients/web/build.sh; and
// cargo build --locked --release -p laminar-web -p laminar-live --example desk --bin laminar-web
// They need Chrome. LOG=1 prints more, SHOW=1 opens a window.
// OLD_CODE=1 pairs with the host's code, WRONG_CODE=1 types a wrong one first.
// FIREFOX=PATH uses that Firefox. Another browser may ask macOS for the local
// network, so PATH must be a script that keeps it on loopback (AGENTS.md).
// WEBKIT=1 uses this Mac's own WebKit, Safari's engine, which needs no permission.
// DRIVE=ios:DEVICE or android:SERIAL uses a simulator's or an emulator's (drive.mjs).
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { driven } from './drive.mjs';
import { webkit } from './webkit.mjs';
import { join, resolve } from 'node:path';
const { chromium, firefox } = createRequire(resolve('out/node/package.json'))('playwright');

// PORT=N moves both, so that two worktrees can test at once.
const port = +(process.env.PORT ?? 8791);
export const HOST = `127.0.0.1:${port + 41089}`, PAGE = `127.0.0.1:${port}`, CODE = '24681357';
export const out = resolve('out/desk');
const children = [], browsers = [];
export const run = (name, ...args) => {
  // Never the clipboard of whoever uses this Mac.
  const child = spawn(resolve('target/release', name), args, { env: { ...process.env, PASTEBOARD: 'in.kix.laminar.web-test' } });
  child.name = name;
  child.log = '';
  for (const s of [child.stdout, child.stderr]) s.on('data', (d) => { child.log += d; });
  children.push(child);
  return child;
};
export const pause = (ms) => new Promise((r) => setTimeout(r, ms));
export const wait = async (what, f, ms = 5000) => {
  const until = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > until) throw new Error(`timed out: ${what}`);
    await pause(30);
  }
};
// The letters of the made-up desktop, 95 of 12x24 grey pixels from space on, drawn once by Chrome.
async function letters(file) {
  if (existsSync(file)) return;
  const chrome = await chromium.launch({ channel: 'chrome' });
  const page = await chrome.newPage();
  const grey = await page.evaluate(() => {
    const c = new OffscreenCanvas(12, 24).getContext('2d', { willReadFrequently: true }), all = [];
    c.font = '19px Menlo, Consolas, "DejaVu Sans Mono", monospace';
    for (let n = 32; n < 127; n++) {
      c.fillStyle = '#000';
      c.fillRect(0, 0, 12, 24);
      c.fillStyle = '#fff';
      c.fillText(String.fromCharCode(n), 0, 18, 12);
      const { data } = c.getImageData(0, 0, 12, 24);
      for (let i = 0; i < data.length; i += 4) all.push(data[i]);
    }
    return all;
  });
  await chrome.close();
  await writeFile(file, Buffer.from(grey));
}
// A host nobody has paired with, and the button that connects to it.
export async function desk() {
  await mkdir(out, { recursive: true });
  await letters(join(out, 'font'));
  for (const f of ['vault', 'frame.bgra', 'held', 'watch']) await rm(join(out, f), { force: true });
  return run('examples/desk', HOST, join(out, 'font'), out, CODE);
}
export async function browser(prepare, more = {}) {
  const profile = await mkdtemp(join(out, 'profile-'));
  const common = { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 1, headless: !process.env.SHOW };
  const path = process.env.FIREFOX;
  const context = process.env.DRIVE ? await driven(process.env.DRIVE, PAGE, port + 1) : process.env.WEBKIT ? webkit(more.viewport ?? common.viewport) : path ? await firefox.launchPersistentContext(profile, {
    ...common, executablePath: resolve(path), firefoxUserPrefs: {
      // Addresses other than the one that reached the page need a permission.
      'permissions.default.microphone': 1, 'media.peerconnection.ice.loopback': true,
      'media.peerconnection.ice.force_interface': 'lo0', 'media.peerconnection.ice.obfuscate_host_addresses': false,
      'media.autoplay.default': 0,
      // Firefox 162 keeps HEVC out of WebCodecs unless this is on.
      'dom.media.webcodecs.h265.enabled': !process.env.NO_HEVC,
      // Its own sandbox can't start inside the script's.
      'security.sandbox.content.level': 0,
    }, ...more,
  }) : await chromium.launchPersistentContext(profile, {
    ...common, channel: 'chrome',
    args: ['--disable-features=WebRtcHideLocalIpsWithMdns', '--autoplay-policy=no-user-gesture-required',
      // Then Chrome has H.264 and AV1 in software, and no HEVC.
      ...(process.env.NO_HEVC ? ['--disable-accelerated-video-decode'] : [])], ...more,
  });
  const close = async () => {
    await context.close();
    await rm(profile, { recursive: true, force: true });
  };
  browsers.push(close);
  const page = await context.newPage();
  page.on('console', (m) => { if (process.env.LOG || m.type() === 'error') console.log(`  page: ${m.text()}`); });
  page.on('pageerror', (e) => console.log(`  page error: ${process.env.LOG ? e.stack : e.message}`));
  await prepare?.(page);
  await wait('page server', () => {
    // Another run's server on the same port would show its own page.
    const server = children.find((c) => c.name === 'laminar-web');
    if (server?.exitCode != null) throw new Error(`the page server stopped: ${server.log}`);
    return server?.log.includes('http://') && fetch(`http://${PAGE}/`).then(() => true, () => false);
  });
  // This browser may know the desktop of an earlier test.
  if (process.env.DRIVE) {
    await page.goto(`http://${PAGE}/__blank`);
    await page.evaluate(async () => {
      localStorage.clear();
      for (const name of ['laminar', 'laminar-logs']) await new Promise((r) => { const d = indexedDB.deleteDatabase(name); d.onsuccess = d.onerror = d.onblocked = r; });
    });
  }
  await page.goto(`http://${PAGE}/`);
  return { page, close };
}
export const opened = async (page, ms) => {
  await wait('first picture', async () => {
    if (await page.locator('#view').isVisible()) return true;
    if (await page.locator('#note.bad').count()) throw new Error(await page.locator('#note').textContent());
  }, ms);
};
// `picture`: where to keep one of the page with its code.
export const pair = async (page, ms, picture) => {
  await page.getByRole('button', { name: 'Desk' }).click();
  if (process.env.OLD_CODE) {
    // As for a host that is too old for the page's code.
    await page.locator('#digits:not(:empty)').waitFor();
    await page.evaluate(() => laminar.session.end({ own: true }));
    await page.locator('#code').fill('2468 1357');
    await page.getByRole('button', { name: 'Pair' }).click();
  } else {
    // The page shows a code, and somebody types it at the host.
    const digits = page.locator('#digits');
    const type = async (code) => {
      await writeFile(join(out, 'typing'), code);
      await rename(join(out, 'typing'), join(out, 'type'));
    };
    await wait('a code', async () => /^\d{4}$/.test(await digits.textContent()));
    if (process.env.WRONG_CODE) {
      const code = await digits.textContent();
      await pause(500);
      await type(code === '0000' ? '0001' : '0000');
      await wait('a new code', async () => await digits.textContent() !== code);
    }
    await pause(500);
    if (picture) await page.screenshot({ path: picture });
    await type(await digits.textContent());
  }
  const at = Date.now();
  await opened(page, ms);
  return at;
};
export const stop = (child) => new Promise((done) => {
  if (child.exitCode !== null || child.signalCode) return done();
  child.on('exit', done);
  child.kill('SIGKILL');
});
export async function finish() {
  // One left open keeps this process, and its place in the queue, forever.
  for (const close of browsers) await close().catch(() => {});
  for (const c of children) {
    await stop(c);
    if (process.exitCode || process.env.LOG) console.log(`--- ${c.name}\n${c.log.split('\n').slice(-30).join('\n')}`);
  }
}
