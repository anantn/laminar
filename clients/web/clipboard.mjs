// The clipboard and files between the page in Chrome and the made-up desktop.
//   node clients/web/clipboard.mjs
// Neither side touches the clipboard of whoever uses this Mac: the desktop has a
// named pasteboard of its own, and the page a made-up `navigator.clipboard`.
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, run, wait } from './desk.mjs';

const results = {};
const same = (what, a, b) => {
  if (Buffer.compare(Buffer.from(a), Buffer.from(b))) throw new Error(`${what} differs`);
  results[what] = 'the same';
};
const noise = (n, seed) => {
  const b = Buffer.alloc(n);
  for (let i = 0; i < n; i += 4) b.writeUInt32LE(seed = Math.imul(seed, 1664525) + 1013904223 >>> 0, i);
  return b;
};
try {
  const desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  const { page } = await browser((p) => p.addInitScript(() => {
    globalThis.kept = [];
    const mine = {
      writeText: async (t) => { if (globalThis.refused) throw new Error('not in front'); kept.push(t); },
      read: async () => {
        const text = globalThis.allowed;
        if (!text) throw new DOMException('no', 'NotAllowedError');
        return [{ types: ['text/plain'], getType: async () => new Blob([text]) }];
      },
      write: async ([item]) => { kept.push([...new Uint8Array(await (await item.getType('image/png')).arrayBuffer())]); },
    };
    // On the prototype: Safari can forget what is put on the object itself.
    Object.defineProperty(Navigator.prototype, 'clipboard', { get: () => mine });
  }));
  const say = (line) => desk.stdin.write(`${line}\n`);
  const state = () => page.evaluate(() => laminar.session?.state);
  const kept = () => page.evaluate(() => kept);
  const typed = () => (desk.log.match(/input 4 \d+ \d+ \d+ 118/g) ?? []).length;
  const pasteboard = () => execFileSync('osascript', ['-l', 'JavaScript', '-e',
    'ObjC.import("AppKit"); ObjC.unwrap($.NSPasteboard.pasteboardWithName("in.kix.laminar.web-test").stringForType("public.utf8-plain-text"))']).toString().trim();
  // As the browser says it after its paste keys.
  const paste = (text, files = []) => page.evaluate(([text, files]) => {
    const data = new DataTransfer();
    if (text) data.setData('text/plain', text);
    for (const [name, type, bytes] of files) data.items.add(new File([new Uint8Array(bytes)], name, { type }));
    document.getElementById('screen').dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  }, [text, files]);
  await pair(page);
  await wait('control', async () => (await state())?.controlling);
  const dir = join(out, 'copies');
  await rm(dir, { recursive: true, force: true });
  await mkdir(join(dir, 'from/album/empty'), { recursive: true });
  await mkdir(join(dir, 'to'));

  // Text, both ways.
  say('text grüße 👋 from the desk');
  await wait('text here', async () => (await kept()).includes('grüße 👋 from the desk'));
  await page.evaluate(() => dispatchEvent(new Event('blur')));
  await paste('grüße 👋 from the page');
  await wait('text there', () => pasteboard() === 'grüße 👋 from the page');
  await wait('the desk to paste it', () => typed() === 1);
  results.text = 'both ways, pasted once';

  // What the page couldn't copy yet doesn't replace what is copied elsewhere since.
  await page.evaluate(() => { globalThis.refused = true; });
  say('text too late');
  await wait('it to arrive', () => page.evaluate(() => laminar.session.theirs?.text === 'too late'));
  await page.evaluate(() => { dispatchEvent(new Event('blur')); globalThis.refused = false; dispatchEvent(new Event('focus')); });
  await page.waitForTimeout(300);
  if ((await kept()).includes('too late')) throw new Error('an old text replaced a newer one');

  // Ctrl+V from a Mac to another system: the page asks the browser for the
  // clipboard. After a no the computer pastes its own, and after a yes the text.
  if (process.platform === 'darwin') {
    await page.evaluate(() => {
      const s = laminar.session;
      let now = s.state;
      Object.defineProperty(s, 'state', { configurable: true, get: () => ({ ...now, mac: false }), set: (n) => { now = n; } });
      localStorage[`computer ${s.name}`] = JSON.stringify({ swap: false });
    });
    const keys = async () => {
      for (const [type, code, key] of [['keydown', 'ControlLeft', 'Control'], ['keydown', 'KeyV', 'v'], ['keyup', 'KeyV', 'v'], ['keyup', 'ControlLeft', 'Control']]) {
        await page.evaluate(([type, code, key]) => document.getElementById('screen').dispatchEvent(
          new KeyboardEvent(type, { code, key, ctrlKey: type === 'keydown' || code === 'KeyV', bubbles: true, cancelable: true })), [type, code, key]);
      }
    };
    const itself = () => (desk.log.match(/input 11 \d+ \d+ \d+ 25 4/g) ?? []).length;
    for (const n of [1, 2]) {
      await keys();
      await wait(`the keys themselves after a no, ${n}`, () => itself() === n);
    }
    if (pasteboard() === 'after a yes') throw new Error('pasted without asking');
    await page.evaluate(() => { globalThis.allowed = 'after a yes'; });
    await keys();
    await wait('text after a yes', () => pasteboard() === 'after a yes');
    await wait('its paste', () => typed() === 2);
    await page.evaluate(() => { const s = laminar.session, now = s.state; delete s.state; s.state = now; localStorage.removeItem(`computer ${s.name}`); });
    results['Ctrl+V'] = 'no, no, yes';
  }
  const before = typed();

  // An image comes at once.
  const png = noise(1_500_000, 5);
  await writeFile(join(dir, 'from/shot.png'), png);
  say(`image ${join(dir, 'from/shot.png')}`);
  await wait('the image', async () => (await kept()).length === 2, 15000);
  same('image to the page', (await kept())[1], png);

  // One file, then a folder and a file as a ZIP.
  const big = noise(20_000_000, 7);
  await writeFile(join(dir, 'from/notes ü.txt'), 'hello');
  await writeFile(join(dir, 'from/album/one.bin'), big);
  const save = async (files, says) => {
    say(`files ${files.map((f) => join(dir, 'from', f)).join('|')}`);
    await wait(says, async () => (await page.locator('#copying').textContent()) === says);
    await page.screenshot({ path: join(out, 'copies.png') });
    const [got] = await Promise.all([page.waitForEvent('download', { timeout: 60000 }), page.locator('#save').click()]);
    return [got.suggestedFilename(), await got.path()];
  };
  let [name, path] = await save(['notes ü.txt'], 'notes ü.txt copied on Made-up desktop');
  if (name !== 'notes ü.txt') throw new Error(`saved as ${name}`);
  same('file to the page', await readFile(path), 'hello');
  const at = Date.now();
  [name, path] = await save(['album', 'notes ü.txt'], '2 files copied on Made-up desktop');
  results['20 MB to the page, Mb/s'] = Math.round(8 * 20_000 / (Date.now() - at));
  if (name !== 'Files.zip') throw new Error(`saved as ${name}`);
  execFileSync('/usr/bin/ditto', ['-x', '-k', path, join(dir, 'unpacked')]);
  same('ZIP to the page', await readFile(join(dir, 'unpacked/album/one.bin')), big);
  same('its small file', await readFile(join(dir, 'unpacked/notes ü.txt')), 'hello');
  if (!await page.locator('#copies').isHidden()) throw new Error('the notice stayed');

  // Files the person chose in More are pasted, and saved over there.
  for (let i = 0; i < 2; i++) await page.keyboard.press(process.platform === 'darwin' ? 'Meta' : 'Control', { delay: 30 });
  await page.waitForTimeout(80);
  for (const key of ['ArrowDown', 'Enter']) await page.keyboard.press(key);
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: 'Send photos or files' }).click()]);
  await chooser.setFiles([join(dir, 'from/album/one.bin'), join(dir, 'from/notes ü.txt')]);
  await page.waitForTimeout(500);
  const sent = Date.now();
  say(`save ${join(dir, 'to')}`);
  await wait('files there', () => /saved /.test(desk.log), 60000);
  results['20 MB from the page, Mb/s'] = Math.round(8 * 20_000 / (Date.now() - sent));
  same('files from the page', await readFile(join(dir, 'to/one.bin')), big);
  await wait('chosen files to be pasted once', () => typed() === before + 1);
  results.ok = true;
} catch (e) {
  results.error = e.message;
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await finish();
}
