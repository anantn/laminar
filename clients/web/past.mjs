// The browser's own session log and its Sessions pages, against the made-up desktop.
//   node clients/web/past.mjs [FOLDER]
// FOLDER holds another viewer's logs. They are shown as if this browser had
// made them, to see the pages with a full day.
import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, opened, out, PAGE, pair, pause, run, stop, wait } from './desk.mjs';

const results = {};
const check = (what, ok, seen = '') => {
  if (!ok) throw new Error(`${what} ${JSON.stringify(seen)}`);
  results[what] = seen === '' ? 'ok' : seen;
};
try {
  const desk = await start();
  run('laminar-web', '--listen', PAGE, '--page', 'clients/web/web', `Desk=${HOST}`);
  const { page, close } = await browser(undefined, { acceptDownloads: true });
  const shot = (name) => page.screenshot({ path: join(out, `past-${name}.png`) });
  // What IndexedDB holds: {name: {size, time, bytes}}.
  const kept = () => page.evaluate(() => new Promise((done, failed) => {
    const r = indexedDB.open('laminar-logs');
    r.onerror = () => failed(r.error);
    r.onsuccess = () => {
      const t = r.result.transaction(['files', 'blocks']), files = {}, blocks = {};
      t.objectStore('files').openCursor().onsuccess = ({ target: { result: c } }) => { if (c) { files[c.key] = c.value; c.continue(); } };
      t.objectStore('blocks').openCursor().onsuccess = ({ target: { result: c } }) => {
        if (c) { (blocks[c.key[0]] ??= []).push(...c.value); c.continue(); }
      };
      t.oncomplete = () => {
        r.result.close();
        for (const [name, f] of Object.entries(files)) f.bytes = (blocks[name] ?? []).slice(0, f.size);
        done(files);
      };
    };
  }));
  const seconds = (f) => Buffer.from(Object.entries(f).find(([n]) => n.endsWith('.seconds'))[1].bytes);
  const leave = async () => {
    await page.evaluate(() => laminar.act('laminar'));
    await page.locator('#row-end').click();
    await page.locator('#start').waitFor();
    await pause(500);
  };

  await pair(page);
  await page.locator('#screen').click({ position: { x: 600, y: 300 } });
  await page.keyboard.press('F2'); // A movie, so that there is something to draw.
  await pause(13000);
  const during = await kept();
  check('files while it runs', Object.keys(during).length === 2, Object.entries(during).map(([n, f]) => `${n} ${f.size}`));
  const running = await page.context().newPage();
  await running.goto(`http://${PAGE}/#Desk/sessions`);
  await running.locator('.session').waitFor();
  check('a running session in another tab', /Running now/.test(await running.locator('.session').innerText()));
  await running.close();
  await pause(8000);
  await leave();
  const after = await kept(), rows = (seconds(after).length - 64) / 96;
  check('rows', Number.isInteger(rows) && rows >= 19 && rows < 30, rows);
  check('closed as ended here', seconds(after).readUInt32LE(52) === 1);
  const events = Buffer.from(Object.entries(after).find(([n]) => n.endsWith('.events'))[1].bytes).toString();
  check('names the browser', /hardware,.*os=[^,]*on_macOS/.test(events), events.split('\n').filter(Boolean));

  await page.getByRole('button', { name: 'Sessions' }).click();
  await page.locator('.session').waitFor();
  results.row = await page.locator('.session').innerText();
  await shot('list');
  await page.locator('.session').click();
  await page.locator('.verdict').getByText('typical delay').waitFor();
  results.verdict = await page.locator('.verdict').innerText();
  await shot('one');

  await page.goBack();
  await page.goBack();
  await page.locator('#start').waitFor();
  check('Back leads to the computers', !await page.locator('#past').isVisible() && !await page.locator('#view').isVisible());

  // Off means nothing is kept.
  await page.getByRole('button', { name: 'Sessions' }).click();
  await page.getByLabel('Keep session logs').click();
  await shot('off');
  await page.locator('#past-back').click();
  await page.getByRole('button', { name: 'Desk' }).click();
  await opened(page);
  await pause(3000);
  await leave();
  check('nothing kept when off', Object.keys(await kept()).length === 2);
  await page.getByRole('button', { name: 'Sessions' }).click();
  await page.getByLabel('Keep session logs').click();
  await page.locator('#past-back').click();
  await page.getByRole('button', { name: 'Desk' }).click();
  await opened(page);
  await pause(3000);
  await leave();
  check('kept again when on', Object.keys(await kept()).length === 4);
  await page.getByRole('button', { name: 'Sessions' }).click();

  await page.locator('.session').click();
  await shot('session');

  // The host goes away without a word: a lost connection in the same session.
  await page.evaluate(() => { location.hash = ''; });
  await page.locator('#start').waitFor();
  await page.getByRole('button', { name: 'Desk' }).click();
  await opened(page);
  await pause(3000);
  await stop(desk);
  await wait('the page to notice', () => page.locator('#away').isVisible(), 15000);
  await leave();
  const ends = Object.entries(await kept()).filter(([n]) => n.endsWith('.seconds')).sort().map(([, f]) => Buffer.from(f.bytes).readUInt32LE(52));
  check('says that it was lost', `${ends}` === '1,1,4', ends);
  await page.getByRole('button', { name: 'Sessions' }).click();
  await page.locator('.session').waitFor();
  check('one session, dropped once', /Dropped once/.test(await page.locator('.session').innerText()) && !/false/.test(await page.locator('#past').innerText()));

  if (process.argv[2]) {
    // The computer's number in the header of a log made here.
    const peer = seconds(after).subarray(56, 64), files = [];
    for (const name of await readdir(process.argv[2])) {
      const b = await readFile(join(process.argv[2], name));
      if (name.endsWith('.seconds')) peer.copy(b, 56);
      if (/\.(seconds|events)$/.test(name)) files.push([name, b.toString('base64')]);
    }
    await page.evaluate(async (files) => {
      const { files: all, load } = await import('./system.js');
      await load();
      const db = await new Promise((done) => { indexedDB.open('laminar-logs').onsuccess = (e) => done(e.target.result); });
      const t = db.transaction(['files', 'blocks'], 'readwrite');
      for (const [name, text] of files) {
        const b = Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
        t.objectStore('files').put({ size: b.length, time: Date.now() - 864e5 }, name);
        for (let n = 0; n * 8192 < b.length; n++) {
          const block = new Uint8Array(8192);
          block.set(b.subarray(n * 8192, n * 8192 + 8192));
          t.objectStore('blocks').put(block, [name, n]);
        }
      }
      await new Promise((done) => { t.oncomplete = done; });
      return all.size;
    }, files);
    await page.goto(`http://${PAGE}/#Desk/sessions`);
    await page.reload();
    await page.locator('.session').nth(1).waitFor();
    results.sessions = await page.locator('.session').count();
    await shot('day-list');
    // The longest one.
    const longest = await page.locator('.session small').evaluateAll((all) => {
      const h = all.map((e) => +(/· (\d+) h/.exec(e.textContent)?.[1] ?? 0));
      return all[h.indexOf(Math.max(...h))].closest('a').getAttribute('href');
    });
    const from = Date.now();
    await page.evaluate((to) => { location.hash = to; }, longest);
    await page.locator('.verdict').getByText('typical delay').waitFor();
    results['long session opens in, ms'] = Date.now() - from;
    await page.mouse.move(700, 600);
    await pause(300);
    await shot('day');
    const box = await page.locator('.lanes').boundingBox();
    await page.mouse.move(box.x + 300, box.y + 100);
    await page.mouse.down();
    await page.mouse.move(box.x + 420, box.y + 110, { steps: 4 });
    await shot('pick');
    await page.mouse.up();
    await page.getByText('Show all of it').waitFor();
    await pause(300);
    await page.mouse.move(box.x + box.width - 60, box.y + 100);
    await pause(300);
    await shot('part');
    await page.mouse.wheel(0, -200);
    await pause(300);
    results['after a scroll'] = await page.locator('.top').innerText();
    await page.mouse.dblclick(box.x + 200, box.y + 100);
    await page.getByText('Show all of it').waitFor({ state: 'detached' });
    check('a double click shows all of it', true);
    await page.setViewportSize({ width: 390, height: 844 });
    await pause(500);
    await page.screenshot({ path: join(out, 'past-phone.png') });
    // Fingers.
    await page.locator('.lanes').scrollIntoViewIfNeeded();
    const cdp = await page.context().newCDPSession(page), lanes = await page.locator('.lanes').boundingBox();
    const touch = (type, ...xs) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: xs.map((x, id) => ({ x: lanes.x + x, y: lanes.y + 60, id })) });
    const values = page.locator('.values'), whole = () => page.getByText('Show all of it').count().then((n) => !n);
    await touch('touchStart', 100);
    await pause(350);
    check('a hold shows the values', await values.isVisible());
    const [one] = [await values.innerText(), await touch('touchMove', 180)];
    check('they follow the finger', await values.innerText() !== one);
    await touch('touchEnd');
    check('they stay after it lifts', await values.isVisible());
    await page.screenshot({ path: join(out, 'past-phone-hold.png') });
    await pause(400);
    await touch('touchStart', 100);
    await touch('touchEnd');
    check('a tap hides them', !await values.isVisible());
    await pause(400);
    await touch('touchStart', 100, 200);
    for (const n of [10, 20, 30, 40]) await touch('touchMove', 100 - n, 200 + n);
    await touch('touchEnd');
    check('a pinch zooms', !await whole(), await page.locator('.top').innerText());
    await pause(400);
    for (let i = 0; i < 2; i++) {
      await touch('touchStart', 150);
      await touch('touchEnd');
    }
    check('two taps show all of it', await whole());
    await touch('touchStart', 100);
    for (const x of [120, 160, 200]) await touch('touchMove', x);
    await touch('touchEnd');
    check('a drag picks a part', !await whole(), await page.locator('.top').innerText());
    await page.locator('#past').evaluate((e) => e.scrollTo(0, 1e5));
    await page.screenshot({ path: join(out, 'past-phone-end.png') });
    await page.locator('#past-back').click();
    await page.locator('.session').nth(1).waitFor();
    await page.screenshot({ path: join(out, 'past-phone-list.png') });
  }
  await close();
  if (process.env.LOG) console.log(desk.log.split('\n').slice(-5));
} catch (e) {
  console.log(e);
  process.exitCode = 1;
}
console.log(results);
await finish();
