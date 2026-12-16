import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { record, trace } from './record.mjs';

const output = fileURLToPath(new URL('../../out/scenes-test/', import.meta.url));
const read = (dir, file) => readFileSync(join(dir, file));
const info = (dir) => JSON.parse(execFileSync(trace, ['info', dir]));

test('two independent editor captures have identical frames, timing and metadata', async (t) => {
  mkdirSync(output, { recursive: true });
  const dir = mkdtempSync(join(output, 'repeat-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const a = join(dir, 'a'),
    b = join(dir, 'b');
  for (const dest of [a, b]) {
    await record(browser, 'typing', '1280x800@1', dest, 2);
    execFileSync(trace, ['verify', dest]);
    assert.equal(info(dest).frame_count, 16);
  }
  assert.deepEqual(info(a), info(b));
  for (const file of ['frames.ltr', 'meta.jsonl', 'manifest.json']) {
    assert.ok(read(a, file).equals(read(b, file)), file);
  }

  // Compare every RGBA byte to an independent Playwright screenshot. The last
  // sample before 1.9 s is input tick 15, on virtual capture tick 113.
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, offline: true });
  await page.goto(new URL('pages/index.html', import.meta.url).href);
  await page.evaluate(() => window.render({ scene: 'typing', tick: 15 }));
  const original = await page.screenshot();
  execFileSync(trace, ['export-png', a, '--at', '1900']);
  const exported = read(a, 'frame-1900.png');
  const equal = await page.evaluate(
    async (images) => {
      const [a, b] = await Promise.all(
        images.map(async (data) => {
          const img = new Image();
          img.src = 'data:image/png;base64,' + data;
          await img.decode();
          const canvas = new OffscreenCanvas(img.width, img.height);
          const ctx = canvas.getContext('2d');
          ctx.drawImage(img, 0, 0);
          return ctx.getImageData(0, 0, img.width, img.height).data;
        }),
      );
      return a.length === b.length && a.every((v, i) => v === b[i]);
    },
    [original, exported].map((b) => b.toString('base64')),
  );
  assert.equal(equal, true);
});
