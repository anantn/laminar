import { chromium } from 'playwright';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, readFileSync, openSync, closeSync, readSync } from 'node:fs';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const here = dirname(fileURLToPath(import.meta.url));
export const trace = resolve(here, '../../target/release/laminar-trace');
export const workloads = [
  'idle',
  'cursor-only',
  'typing',
  'typing-dark',
  'terminal',
  'scroll-doc',
  'scroll-code',
  'app-switch',
  'window-move',
  'web-video',
  'fullscreen-video-30',
  'fullscreen-video-60',
  'mixed-work',
];
export const sizes = ['1280x800@1', '1280x800@2', '1920x1080@1'];
const apps = ['editor', 'document', 'terminal', 'dashboard', 'photos'];
const mix = [
  [0, 'chat', 0],
  [15, 'scroll-doc'],
  [23, 'dashboard'],
  [26, 'chat', 1],
  [41, 'scroll-code'],
  [48, 'terminal'],
  [51, 'chat', 2],
  [65, 'web-video'],
  [73, 'photos'],
  [76, 'chat', 3],
];
const video = (scene) => scene === 'web-video' || scene === 'fullscreen-video';

export function prepareMedia() {
  if (
    !existsSync(resolve(here, 'media/reel.mjpeg')) ||
    !existsSync(resolve(here, 'media/index.json'))
  ) {
    execFileSync(resolve(here, 'generate-media.sh'), { stdio: 'inherit' });
  }
}
export function openReel() {
  prepareMedia();
  const { packets } = JSON.parse(readFileSync(resolve(here, 'media/index.json')));
  if (packets.length !== 1800) throw Error('invalid media index');
  const fd = openSync(resolve(here, 'media/reel.mjpeg'), 'r');
  return {
    frame(i) {
      const { size, pos } = packets[i % 1800];
      const b = Buffer.alloc(Number(size));
      if (readSync(fd, b, 0, b.length, Number(pos)) !== b.length) throw Error('truncated reel');
      return b.toString('base64');
    },
    close() {
      closeSync(fd);
    },
  };
}

function sample(name, i, hz) {
  const s = i / hz;
  let scene = name,
    start = 0,
    part;
  if (name === 'app-switch') {
    start = Math.floor(s / 2) * 2;
    scene = apps[(start / 2) % apps.length];
  } else if (name === 'mixed-work') {
    [start, scene, part] = mix.findLast(([at]) => s >= at);
  } else if (name.startsWith('fullscreen-video-')) {
    scene = 'fullscreen-video';
  }
  const rate =
    {
      idle: 12,
      'cursor-only': 0,
      typing: 8,
      'typing-dark': 8,
      terminal: 12,
      chat: 12,
      'scroll-doc': hz,
      'scroll-code': hz,
      'window-move': hz,
      'web-video': 30,
      'fullscreen-video': name.endsWith('-60') ? 60 : 30,
    }[scene] ?? 0;
  const tick = Math.floor(((i - start * hz) * rate) / hz);
  const ms = ((i - start * hz) * 1000) / hz;
  const label = scene.startsWith('scroll-')
    ? scene + (Math.floor(ms / 5000) % 2 ? '-inertial' : '-slow')
    : scene;
  return { scene, label, part, tick, rate, ms, start };
}

async function send(pipe, header, png) {
  const bytes = png?.length ?? 0;
  const write = (data) =>
    new Promise((resolve, reject) => pipe.write(data, (err) => (err ? reject(err) : resolve())));
  await write(JSON.stringify({ ...header, bytes }) + '\n');
  if (bytes) await write(png);
}

export async function record(
  browser,
  name,
  size,
  dir,
  seconds = name === 'mixed-work' ? 90 : 30,
  hz = 60,
) {
  if (
    !workloads.includes(name) ||
    !sizes.includes(size) ||
    !(seconds > 0 && seconds <= 3600) ||
    !Number.isInteger(hz) ||
    hz < 1 ||
    hz > 240
  )
    throw Error('invalid workload, size, duration or cadence');
  const [width, height, scale] = size.split(/[x@]/).map(Number);
  const page = await browser.newPage({
    viewport: { width, height },
    deviceScaleFactor: scale,
    offline: true,
  });
  let writer, done, reel;
  try {
    await page.goto(new URL('pages/index.html', import.meta.url).href);
    const cdp = await page.context().newCDPSession(page);
    // The screenshot session has its own device metrics override in Chromium.
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width,
      height,
      mobile: false,
      deviceScaleFactor: scale,
    });
    writer = spawn(
      trace,
      [
        'write',
        dir,
        '--width',
        String(width * scale),
        '--height',
        String(height * scale),
        '--scale',
        String(scale),
      ],
      { stdio: ['pipe', 'inherit', 'inherit'] },
    );
    done = once(writer, 'close');
    writer.stdin.on('error', (err) => {
      if (err.code !== 'EPIPE') console.error(err);
    });
    const duration_ns = Math.round(seconds * 1e9);
    let last;
    for (let i = 0; i < seconds * hz; i++) {
      const t = Math.floor((i * 1e9) / hz);
      const next = sample(name, i, hz);
      const { scene, tick, label, rate } = next;
      const events = [];
      const marker = (kind, label) => events.push({ t, kind, label });
      if (!last) {
        events.push({ t, kind: 'full-screen', enabled: scene === 'fullscreen-video' });
        events.push({
          t,
          kind: 'cursor',
          x: Math.round((width * scale) / 2),
          y: Math.round((height * scale) / 2),
          visible: !video(scene),
          shape_id: 1,
        });
      }
      if (last?.label !== label) {
        if (last) marker('motion-end', last.label);
        marker('segment', label);
        marker('input', last?.scene !== scene && last ? 'switch to ' + scene : label);
        marker('motion-start', label);
      }
      // A repeated render state has exactly the previous pixels. Still sample cursor
      // motion and marker transitions on every tick of the virtual capture clock.
      let png, cursor;
      if (last?.scene !== scene || last.tick !== tick) {
        if (video(scene)) reel ??= openReel();
        const jpeg = video(scene) ? reel.frame((tick * 60) / rate) : undefined;
        cursor = await page.evaluate((args) => window.render(args), { ...next, jpeg });
        const shot = await cdp.send('Page.captureScreenshot', {
          format: 'png',
          optimizeForSpeed: true,
        });
        png = Buffer.from(shot.data, 'base64');
        if (png.readUInt32BE(16) !== width * scale || png.readUInt32BE(20) !== height * scale)
          throw Error(
            'unexpected screenshot size ' + png.readUInt32BE(16) + 'x' + png.readUInt32BE(20),
          );
        if (scene.startsWith('typing') && tick) marker('input', 'key');
      }
      if (scene === 'cursor-only')
        cursor = [
          width * (0.5 + 0.39 * Math.sin((i / hz) * 2)),
          height * (0.5 + 0.38 * Math.cos((i / hz) * 3)),
        ];
      if (cursor)
        events.push({
          t,
          kind: 'cursor',
          x: Math.round(cursor[0] * scale),
          y: Math.round(cursor[1] * scale),
          visible: true,
          shape_id: scene === 'window-move' ? 2 : 1,
        });
      if (png || events.length) await send(writer.stdin, { t, events }, png);
      last = next;
    }
    await send(writer.stdin, {
      t: duration_ns,
      events: [{ t: duration_ns, kind: 'motion-end', label: last.label }],
    });
    writer.stdin.end(JSON.stringify({ duration_ns }) + '\n');
    const [code] = await done;
    if (code !== 0) throw Error('trace writer failed for ' + dir);
  } finally {
    writer?.stdin.destroy();
    await done;
    reel?.close();
    await page.close();
  }
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const {
    values,
    positionals: [name],
  } = parseArgs({
    allowPositionals: true,
    options: {
      size: { type: 'string', default: sizes[0] },
      seconds: { type: 'string' },
      hz: { type: 'string', default: '60' },
      out: { type: 'string' },
    },
  });
  const out = values.out ?? resolve(here, '../../corpus', name + '-' + values.size);
  if (existsSync(out)) {
    console.error(`${out} is there already. Delete it, or name another folder with --out.`);
    process.exit(1);
  }
  const browser = await chromium.launch();
  try {
    await record(
      browser,
      name,
      values.size,
      out,
      values.seconds === undefined ? undefined : Number(values.seconds),
      Number(values.hz),
    );
  } finally {
    await browser.close();
  }
}
