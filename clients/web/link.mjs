// What a lossy or slow link does to the page, against the made-up desktop.
//   node clients/web/link.mjs [NAME...]
// The link is the gate's own model, 20 ms there and back, with a 50 ms queue.
// Loss falls on both directions, from the first packet on.
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, pause, run, stop, wait } from './desk.mjs';

const conditions = {
  clean: [100, 0], 'loss 1%': [100, 1], 'loss 5%': [100, 5], '20 Mb/s': [20, 0], '10 Mb/s': [10, 0], '2 Mb/s': [2, 0],
};
const [VIEWER, BEHIND] = [49881, 49882];
const middle = (v, at = 0.5) => [...v].sort((a, b) => a - b)[Math.min(v.length - 1, Math.floor(v.length * at))];
const times = (v) => `${Math.round(middle(v))} (worst ${Math.round(Math.max(...v))})`;

// Runs in the page's worker: when the display changed, when a picture of the
// movie went in, and a sum of the text after each change.
const watch = () => {
  Object.assign(globalThis, { draws: [], movies: [], sums: [] });
  const gl = WebGL2RenderingContext.prototype;
  const { bindFramebuffer, drawArrays, texImage2D } = gl;
  const now = () => performance.timeOrigin + performance.now();
  let screen;
  gl.bindFramebuffer = function (at, to) { screen = !to; bindFramebuffer.call(this, at, to); };
  gl.texImage2D = function (...a) { movies.push(now()); texImage2D.apply(this, a); };
  gl.drawArrays = function (...a) {
    drawArrays.apply(this, a);
    if (!screen) return;
    draws.push(now());
    const [w, h] = [768, 640], pixels = new Uint32Array(w * h);
    this.readPixels(40, this.canvas.height - 40 - h, w, h, this.RGBA, this.UNSIGNED_BYTE, new Uint8Array(pixels.buffer));
    let sum = 0;
    for (let y = h - 1; y >= 0; y--)
      for (let x = 0; x < w; x++) sum = Math.imul(sum ^ (pixels[y * w + x] & 0xffffff), 16777619);
    sum >>>= 0;
    if (sums.at(-1)?.[1] !== sum) sums.push([now(), sum]);
  };
};

async function measure(rate, loss) {
  const file = join(out, 'link.toml');
  const way = `rate_bps = ${rate}000000
delay_ms = 10
jitter_ms = 0
queue_ms = 50
loss = {ppm=${loss * 10000}, mean_burst_ms=0}
steps = []
outage_mode = "hold"
outages = []
reorder_ppm = 0
reorder_ms = 0
duplicate_ppm = 0
burst = false
trace = false
policer = false
path_change = false
cross = false
`;
  await writeFile(file, `inject_p0 = false
strict_priority = false\n[down]\n${way}\n[up]\n${way}`);
  const desk = await start();
  const link = run('examples/link', file, VIEWER, BEHIND);
  const result = {};
  let close, page, worker, sampling;
  try {
    ({ page, close } = await browser(async (page) => {
      page.on('worker', (w) => { worker = w; w.evaluate(watch); });
      await page.exposeFunction('hostPort', (port) => link.stdin.write(`${port}\n`));
      // The page meets the link where the host's address was.
      await page.addInitScript((viewer) => {
        const set = RTCPeerConnection.prototype.setRemoteDescription;
        RTCPeerConnection.prototype.setRemoteDescription = async function ({ type, sdp }) {
          const lines = sdp.split('\r\n'), hosts = lines.filter((l) => l.startsWith('a=candidate'));
          await hostPort(+hosts[0].split(' ')[5]);
          const near = hosts[0].split(' ').with(4, '127.0.0.1').with(5, viewer).join(' ');
          return set.call(this, { type, sdp: lines.filter((l) => !hosts.includes(l) || l === hosts[0]).join('\r\n').replaceAll(hosts[0], near) });
        };
        for (const type of ['wheel', 'keydown'])
          addEventListener(type, (e) => { globalThis[type] = performance.timeOrigin + e.timeStamp; }, true);
      }, VIEWER);
    }));
    const sum = () => +[...desk.log.matchAll(/page (\d+)\n/g)].at(-1)[1];
    const exact = async (since) => {
      const got = await wait('exact text', () => worker.evaluate(
        ([sum, since]) => sums.find(([t, s]) => s === sum && t >= since)?.[0], [sum(), since]), 30000);
      return got - since;
    };
    const paired = await pair(page, 20000);
    result['first picture, ms'] = Math.round(await worker.evaluate(() => draws[0]) - paired);
    result['text exact, ms'] = Math.round(await exact(paired));
    await wait('control', () => page.evaluate(() => laminar.session.state?.controlling));
    const box = await page.locator('#screen').boundingBox();
    await page.mouse.move(box.x + 600, box.y + 400);
    await pause(500);
    // A new page of text: when it first shows, and when every pixel is right.
    const turn = async () => {
      const before = sum();
      await page.mouse.wheel(0, 644);
      await wait('the wheel', () => sum() !== before);
      const at = await page.evaluate(() => wheel);
      const shown = () => worker.evaluate((at) => sums.find(([t]) => t > at + 10)?.[0], at);
      return [at, await wait('a new page', shown, 20000) - at];
    };
    const still = [], moving = [], ages = [];
    for (let i = 0; i < 4; i++) {
      still.push(await exact((await turn())[0]));
      await pause(400);
    }
    result['new page exact, ms'] = times(still);
    const wire = () => link.log.trimEnd().split('\n').findLast((l) => l.includes('down')).match(/\d+/g).map(Number);
    await page.keyboard.press('F2');
    await wait('the movie', () => worker.evaluate(() => movies.length > 0), 10000);
    const [from, bytes] = [await worker.evaluate(() => (movies.length = 0, performance.timeOrigin + performance.now())), wire()];
    // The status still describes the desktop from before the movie at first.
    await pause(1000);
    sampling = setInterval(async () => ages.push(await page.evaluate(() => laminar.session?.state.age ?? 0).catch(() => 0)), 250);
    await pause(3000);
    for (let i = 0; i < 4; i++) {
      moving.push((await turn())[1]);
      await pause(700);
    }
    clearInterval(sampling);
    const [to, at] = await worker.evaluate(() => [performance.timeOrigin + performance.now(), movies]);
    const gaps = at.map((t, i) => t - (at[i - 1] ?? from)).concat(to - at.at(-1));
    const after = wire();
    result['pictures/s'] = +(at.length / (to - from) * 1000).toFixed(1);
    result['longest stall, ms'] = Math.round(Math.max(...gaps));
    result['stalls over 100 ms'] = gaps.filter((g) => g > 100).length;
    result['picture age, ms'] = times(ages);
    result['new page shown beside a movie, ms'] = times(moving);
    // The engine sharpens text only once the whole desktop is still.
    result['exact beside a movie'] = await worker.evaluate((sum) => sums.at(-1)[1] === sum, sum());
    result['Mb/s used'] = +((after[4] - bytes[4]) * 8 / (after[0] - bytes[0]) / 1000).toFixed(2);
    result['packets lost'] = `${after[2]} on the way, ${after[3]} in the queue, of ${after[1]}`;
    await page.keyboard.press('F2');
    // Text that was exact beside the movie changes no more: that is 0 ms.
    const ended = await page.evaluate(() => keydown);
    await pause(1000);
    const last = await wait('exact text', () => worker.evaluate(
      (sum) => sums.at(-1)[1] === sum && sums.at(-1)[0], sum()), 30000);
    result['exact after the movie, ms'] = Math.round(Math.max(0, last - ended));
    return result;
  } catch (e) {
    console.log(result);
    if (process.env.LOG) console.log(await worker.evaluate(() => sums.slice(-20)), desk.log.slice(-600), link.log.slice(-200));
    throw e;
  } finally {
    clearInterval(sampling);
    await close?.();
    for (const c of [desk, link]) await stop(c);
  }
}
try {
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  const only = process.argv.slice(2);
  for (const [name, condition] of Object.entries(conditions)) {
    if (only.length && !only.includes(name)) continue;
    console.log(name, await measure(...condition).catch((e) => { process.exitCode = 1; return e; }));
  }
} finally {
  await finish();
}
