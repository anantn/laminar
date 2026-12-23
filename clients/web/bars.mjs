// Flat bars that move over the whole desktop, 60 and then 30 times a second: how
// many of them the page really shows. The engine sends some of these pictures as
// video and some as exact pages, in turn. On 23 Dec 2026 a Linux viewer counted 55
// pictures a second, and 5 to 14 new ones were on its screen.
//   node clients/web/bars.mjs [WIDTHxHEIGHT]
import { browser, desk as start, finish, HOST, PAGE, pair, pause, run, stop, wait } from './desk.mjs';
const [width, height] = (process.argv[2] ?? '2560x1440').split('x').map(Number);

// Runs in the page's worker: which picture is on the canvas after each change of it.
const watch = () => {
  globalThis.seen = [];
  const gl = WebGL2RenderingContext.prototype;
  const { bindFramebuffer, drawArrays } = gl;
  let screen;
  gl.bindFramebuffer = function (at, to) { screen = !to; bindFramebuffer.call(this, at, to); };
  gl.drawArrays = function (...a) {
    drawArrays.apply(this, a);
    if (!screen) return;
    const row = new Uint8Array(1024);
    this.readPixels(0, this.canvas.height >> 1, 256, 1, this.RGBA, this.UNSIGNED_BYTE, row);
    let [x, y] = [0, 0];
    for (let i = 0; i < 256; i++) {
      x += row[i * 4] * Math.cos(i * Math.PI / 128);
      y += row[i * 4] * Math.sin(i * Math.PI / 128);
    }
    const edge = Math.atan2(y, x) * 128 / Math.PI - 63.5, at = Math.round(edge);
    // 173 * 37 is 1 more than a multiple of 256.
    seen.push([performance.now(), Math.hypot(x, y) < 3000 || Math.abs(edge - at) > 0.3 ? -1 : ((at % 256 + 256) * 173) % 256]);
  };
};
run('laminar-web', '--listen', PAGE, '--page', 'clients/web/web', `Desk=${HOST}`);
try {
  for (const hz of [60, 30]) {
    Object.assign(process.env, { BARS: 1, MOVIE_HZ: hz });
    const desk = await start();
    let worker;
    const { page, close } = await browser((page) => page.on('worker', (w) => { worker = w; w.evaluate(watch); }), { viewport: { width, height } });
    await pair(page, 20000);
    const state = () => page.evaluate(() => laminar.session.state);
    await wait('control', async () => (await state()).controlling);
    await pause(3000);
    const [a, from] = [await state(), await worker.evaluate(() => (seen = [], performance.now()))];
    await pause(8000);
    const [b, to, rows] = [await state(), ...await worker.evaluate(() => [performance.now(), seen])];
    const s = (to - from) / 1000, good = rows.filter(([, k]) => k >= 0);
    const fresh = good.filter(([, k], i) => i && k !== good[i - 1][1]).map(([t, k], i, all) => [t, i ? (k - all[i - 1][1] + 256) % 256 : 1]);
    const gaps = fresh.map(([t], i) => t - (fresh[i - 1]?.[0] ?? from));
    console.log(`${hz} a second drawn, ${b.width}x${b.height}: ${(fresh.length / s).toFixed(1)} new ones on the canvas, ${((b.presented - a.presented) / s).toFixed(1)} counted by the page, ${fresh.filter(([, j]) => j > 128).length} times an older one again, longest pause ${Math.round(Math.max(...gaps))} ms, unreadable ${rows.length - good.length}`);
    await close();
    await stop(desk);
  }
} catch (e) { process.exitCode = 1; console.log(e); } finally { await finish(); }
