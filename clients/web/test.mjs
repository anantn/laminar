// Drive the page in a real browser against the made-up desktop on loopback.
//   node clients/web/test.mjs
import { existsSync } from 'node:fs';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { inflateSync } from 'node:zlib';
import { browser, desk as start, finish, HOST, opened, out, PAGE, pair, run, wait } from './desk.mjs';

let close;
const results = {};
try {
  const desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  let page;
  ({ page, close } = await browser());
  const state = () => page.evaluate(() => globalThis.laminar.session?.state);
  // What the page shows, against the exact frame the host last captured.
  const compare = async (area) => {
    const got = await page.evaluate(() => new Promise((done) => {
      const s = globalThis.laminar.session;
      s.pixels = async ({ pixels }) => {
        const packed = new Response(new Blob([pixels]).stream().pipeThrough(new CompressionStream('deflate')));
        const reader = new FileReader();
        reader.onload = () => done(reader.result.split(',')[1]);
        reader.readAsDataURL(await packed.blob());
      };
      s.worker.postMessage({ do: 'pixels' });
    }));
    const mine = inflateSync(Buffer.from(got, 'base64'));
    const host = await readFile(join(out, 'frame.bgra'));
    const [w, h] = [host.readUInt32LE(0), host.readUInt32LE(4)];
    let wrong = 0, worst = 0, left = w, top = h, right = 0, bottom = 0;
    const bias = [0, 0, 0];
    const [x0, y0, x1, y1] = area ?? [0, 0, w, h];
    for (let y = y0; y < y1; y++) for (let x = x0; x < x1; x++) {
      const a = ((h - 1 - y) * w + x) * 4, b = 8 + (y * w + x) * 4;
      const d = Math.max(Math.abs(mine[a] - host[b + 2]), Math.abs(mine[a + 1] - host[b + 1]), Math.abs(mine[a + 2] - host[b]));
      if (d) [wrong, left, top, right, bottom] = [wrong + 1, Math.min(left, x), Math.min(top, y), Math.max(right, x), Math.max(bottom, y)];
      if (d) for (const c of [0, 1, 2]) bias[c] += mine[a + c] - host[b + 2 - c];
      worst = Math.max(worst, d);
    }
    return { pixels: (x1 - x0) * (y1 - y0), wrong, worst, bias: bias.map((v) => (v / (wrong || 1)).toFixed(1)), ...(wrong && { box: [left, top, right, bottom], state: await state() }) };
  };
  // Text comes as exact pixels. The engine may leave a smooth background to
  // video, on native viewers too, but close enough not to see.
  const settled = async (what) => {
    let text, all;
    const [w, h] = [1280, 800];
    await wait(what, async () => {
      // The host writes its frame once the desktop has been still.
      if (!existsSync(join(out, 'frame.bgra'))) return false;
      text = await compare([40, 40, 40 + w * 0.6, h - 120]);
      const field = await compare([40, h - 90, w - 40, h - 42]);
      all = await compare();
      return !text.wrong && !field.wrong && all.worst <= 12;
    }).catch((e) => { throw new Error(`${e.message} ${JSON.stringify([text, all])}`); });
    return `text exact, ${(100 * all.wrong / all.pixels).toFixed(1)}% of pixels off by at most ${all.worst} of 255 (mean ${all.bias})`;
  };

  results['pair to first picture, ms'] = -await pair(page) + Date.now();
  results['still desktop'] = await settled('start');

  await wait('control', async () => (await state())?.controlling);
  const admin = join(out, 'admin_front'), watch = join(out, 'watch'), asks = join(out, 'asks');
  const visible = () => page.evaluate(() => {
    const toast = document.getElementById('toast');
    return !toast.hidden && toast.textContent.includes('is running as administrator');
  });
  try {
    await writeFile(watch, '');
    await wait('watch only', async () => !(await state()).controlling);
    await writeFile(admin, '');
    await wait('administrator while watching', async () => (await state()).admin_front);
    await page.waitForTimeout(1200);
    if (await visible()) throw new Error('administrator notice while watching');
    await rm(watch);
    await wait('control again', async () => (await state()).controlling);
    for (let i = 0; i < 2; ++i) {
      if (i) await writeFile(admin, '');
      await wait('administrator in front', async () => (await state()).admin_front);
      if (await visible()) throw new Error('administrator notice too soon');
      await wait('administrator notice', visible);
      if (i) {
        await writeFile(asks, '');
        await wait('permission prompt replaces administrator notice', async () => {
          const s = await state();
          return s.asking && !s.admin_front && !(await visible());
        });
      }
      await rm(admin);
      await wait('administrator gone', async () => !(await state()).admin_front && !(await visible()));
    }
  } finally {
    await rm(admin, { force: true });
    await rm(watch, { force: true });
    await rm(asks, { force: true });
  }
  await wait('permission prompt gone', async () => !(await state()).locked);
  // Input. The host prints what it was asked to do.
  const box = await page.locator('#screen').boundingBox();
  await page.mouse.move(box.x + 640, box.y + 400);
  // Playwright's Firefox moves one pixel lower than asked.
  await wait('pointer', () => /input 8 327\d\d (327|328)\d\d/.test(desk.log));
  await page.mouse.down();
  await wait('button', () => desk.log.includes('input 6 0 0 0 0 0'));
  await page.mouse.up();
  await wait('button up', () => desk.log.includes('input 7 0 0 0 0 0'));
  await page.keyboard.type('hello laminar');
  await wait('typing', () => (desk.log.match(/input 11 /g) ?? []).length >= 13);
  await page.mouse.wheel(0, 280);
  await wait('wheel', () => /input 3 0 -280 2/.test(desk.log) && /input 3 0 0 4/.test(desk.log));
  results['after typing, clicking and scrolling'] = await settled('input');
  results.cursor = await page.evaluate(() => document.getElementById('screen').style.cursor.slice(0, 40));

  // Movement, then stillness again.
  await page.keyboard.press('F2');
  const before = await state();
  const cpu = async () => (await page.evaluate(() => performance.now()));
  const t = await cpu();
  await page.waitForTimeout(4000);
  const during = await state();
  if (process.env.LOG) console.log(before, during);
  const seconds = (await cpu() - t) / 1000;
  results.movie = {
    codec: during.codec,
    'pictures/s': +((during.presented - before.presented) / seconds).toFixed(1),
    'decoded/s': +((during.decoded - (before.decoded || 0)) / seconds).toFixed(1),
    'decode ms': +during.decodeMs.toFixed(1),
    'age ms': +during.age.toFixed(1),
  };
  await page.screenshot({ path: join(out, 'movie.png') });
  await page.keyboard.press('F2');
  await wait('movie off', () => (desk.log.match(/input 11 0 0 0 59/g) ?? []).length >= 2);
  results['after a movie'] = await settled('movie');

  // Sound, as the browser played it.
  results.sound = await page.evaluate(async () => {
    const stats = [...(await laminar.session.pc.getStats()).values()].filter((s) => s.type === 'inbound-rtp');
    const context = new AudioContext();
    const source = context.createMediaStreamSource(document.getElementById('speaker').srcObject);
    const split = context.createChannelSplitter(2);
    source.connect(split);
    const peak = async (channel) => {
      const a = context.createAnalyser();
      a.fftSize = 16384;
      split.connect(a, channel);
      await new Promise((r) => setTimeout(r, 700));
      const bins = new Float32Array(a.frequencyBinCount);
      a.getFloatFrequencyData(bins);
      const best = bins.indexOf(Math.max(...bins));
      return Math.round(best * context.sampleRate / a.fftSize);
    };
    return {
      'left Hz': await peak(0), 'right Hz': await peak(1),
      lines: stats.map((s) => `${s.mid} ${s.packetsReceived} packets, ${s.packetsLost} lost, buffer ${(1000 * s.jitterBufferDelay / (s.jitterBufferEmittedCount || 1)).toFixed(0)} ms`),
    };
  });

  const plays = (when) => wait(`sound ${when}`, () => page.evaluate(() => !document.getElementById('speaker').paused));
  await plays('after a click and keys');

  // The saved pairing works after a reload.
  await page.evaluate(() => laminar.act('laminar'));
  await page.locator('#row-end').click();
  await wait('host saw the viewer leave', () => desk.log.includes('ended'));
  await page.reload();
  const again = Date.now();
  await opened(page); // The page of one computer needs no click.
  results['reconnect to first picture, ms'] = Date.now() - again;
  results['after reconnecting'] = await settled('reconnect');

  // A reload in the middle comes back by itself, and so does a link in a new
  // tab, but the link takes nothing over.
  await page.reload();
  await opened(page);
  await wait('control after a reload', async () => (await state())?.controlling);
  results['sound after a reload'] = await page.evaluate(() => (document.getElementById('speaker').paused ? 'waits for a key' : 'plays'));
  await page.keyboard.press('Shift');
  await plays('after a reload and a key');
  const link = await page.context().newPage();
  await link.goto(`http://${PAGE}/#desk`);
  await wait('the link to find it busy', async () => /The computer is in use/.test(await link.locator('#note').textContent()));
  await link.close();
  if (!(await state())?.controlling) throw new Error('a link took the session over');
  results['reload and link'] = await settled('link');

  // The same page in another tab takes the session over. This one says so and
  // doesn't fight for it, then takes it back when asked.
  const other = await page.context().newPage();
  await other.goto(`http://${PAGE}/`);
  await wait('the other tab to find it busy', async () => /The computer is in use/.test(await other.locator('#note').textContent()));
  await other.getByRole('button', { name: 'Desk' }).click();
  await opened(other);
  await wait('the takeover notice', async () => /took over/.test(await page.locator('#note').textContent()));
  await page.waitForTimeout(3000);
  if (await page.locator('#view').isVisible()) throw new Error('the first tab came back by itself');
  if (!await other.evaluate(() => laminar.session?.state?.controlling)) throw new Error('the second tab lost its session');
  await page.getByRole('button', { name: 'Desk' }).click();
  await opened(page);
  await wait('the other tab to stop', () => other.locator('#start').isVisible());
  await other.close();
  await wait('control again', async () => (await state())?.controlling);
  results['taken over and back'] = await settled('takeover');

  // A host that falls silent, then one that restarts. Neither needs a click.
  const text = { clip: { x: 100, y: 100, width: 400, height: 300 } };
  const still = await page.screenshot(text);
  const shown = (what) => page.locator('#trying').textContent().then((t) => t.startsWith(what));
  const back = async () => {
    await wait('coming back', async () => await page.locator('#away').isHidden() && (await state())?.controlling, 20000);
  };
  let at = Date.now();
  desk.kill('SIGSTOP');
  await wait('the drop', () => shown('Reconnecting'), 10000); // It takes 5 s.
  results['silence noticed after, ms'] = Date.now() - at;
  if (!still.equals(await page.screenshot(text))) throw new Error('the last picture went away');
  await page.screenshot({ path: join(out, 'reconnecting.png') });
  at = Date.now();
  desk.kill('SIGCONT');
  await back();
  results['back after silence, ms'] = Date.now() - at;
  results['picture after silence'] = await settled('silence');
  desk.kill('SIGKILL');
  await wait('the lost notice', () => shown('Lost connection to '), 20000);
  await page.screenshot({ path: join(out, 'lost.png') });
  at = Date.now();
  const next = run('examples/desk', HOST, join(out, 'font'), out);
  await back();
  results['back after a restart, ms'] = Date.now() - at;
  results['picture after a restart'] = await settled('restart');
  await page.keyboard.press('b');
  await wait('typing after a restart', () => next.log.includes('input 11 0 0 0 5 0'));
  results.ok = true;
} catch (e) {
  results.error = e.message;
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await close?.();
  await finish();
}
