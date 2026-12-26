// The microphone and dictation, against the made-up desktop on loopback. The page
// gets a made-up microphone that hears 1000 Hz, never a real one. With OLD=1 the
// host can't tell whether an app listens, as before 23 December 2026.
//   node clients/web/voice.mjs
import { rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, out, PAGE, pair, pause, run, wait } from './desk.mjs';

const results = {};
const expect = (what, ok, got) => {
  if (!ok) throw new Error(`${what}: ${JSON.stringify(got)}`);
  results[what] = 'ok';
};
let page;
const listens = join(out, 'listens'), app = (on) => (on ? writeFile(listens, '') : rm(listens, { force: true }));
if (!process.env.OLD) process.env.MIC_USE = '1';
try {
  await app(false);
  const desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  ({ page } = await browser((p) => p.addInitScript(() => {
    globalThis.opened = [];
    // Safari forgets what is put on the object itself.
    MediaDevices.prototype.getUserMedia = async () => {
      if (globalThis.refuse) throw new DOMException('No', 'NotAllowedError');
      const context = new AudioContext({ sampleRate: 48000 }), to = context.createMediaStreamDestination();
      const tone = new OscillatorNode(context, { frequency: 1000 });
      tone.connect(new GainNode(context, { gain: 0.3 })).connect(to);
      tone.start();
      opened.push(to.stream.getAudioTracks()[0]);
      return to.stream;
    };
  })));
  const state = () => page.evaluate(() => laminar.session?.state);
  const live = () => page.evaluate(() => opened.filter((t) => t.readyState === 'live').length);
  const press = async (key) => {
    const mod = process.platform === 'darwin' ? 'Meta' : 'Control';
    if (key === 'microphone') {
      await page.evaluate(() => laminar.act('laminar'));
      return page.locator('#row-microphone').click();
    }
    for (let i = 0; i < 2; i++) await page.keyboard.press(mod, { delay: 30 });
    await pause(80);
    if (key === 'd') await page.screenshot({ path: join(out, 'more-voice.png') });
    await page.keyboard.press(key);
  };
  // The pitch of what came after `from`, leaving out the first half second.
  const heard = (what, from) => [...desk.log.slice(from).matchAll(new RegExp(`^${what} (\\d+)$`, 'gm'))].map((m) => +m[1]);
  // What the host knows of the switch.
  const switched = (from) => [...desk.log.slice(from).matchAll(/^microphone switch (\d)$/gm)].at(-1)?.[1];
  const near = (hz) => hz > 900 && hz < 1100;
  await pair(page);
  await wait('control', async () => (await state())?.controlling);
  await pause(1500);
  expect('nothing is heard before', !heard('voice', 0).some(Boolean) && await live() === 0, heard('voice', 0));

  let from = desk.log.length, at = Date.now();
  await press('microphone');
  // Mixed: on, and closed until an app there listens. Laminar's coral dot shows only while it is open.
  const pressed = async () => {
    const { on, used } = await page.evaluate(() => laminar.mic), dot = await page.evaluate(() => String(laminar.face('laminar').mic));
    if (dot !== String(on && used !== false)) return 'dot wrong';
    return on && used === false ? 'mixed' : String(on);
  };
  if (!process.env.OLD) {
    await wait('on, and waiting', async () => await pressed() === 'mixed');
    await wait('the host knows', () => switched(from) === '1');
    await pause(1500);
    expect('closed while no app listens', !heard('voice', from).some(Boolean) && await live() === 0, heard('voice', from));
    await page.screenshot({ path: join(out, 'mic-waits.png') });
    [from, at] = [desk.log.length, Date.now()];
    await app(true);
    await wait('it says so', async () => /using your microphone/.test(await page.locator('#toast').textContent()));
  }
  await wait('the voice there', () => heard('voice', from).some(near));
  results['microphone to host, ms'] = Date.now() - at;
  await page.screenshot({ path: join(out, 'mic-on.png') });
  // A new bandwidth dials again, and the microphone stays on.
  from = desk.log.length;
  await page.evaluate(() => laminar.session.again(false));
  await wait('the voice after dialing again', () => heard('voice', from).some(near));
  expect('the host knows it again', switched(from) === '1', switched(from));
  if (!process.env.OLD) {
    at = Date.now();
    await app(false);
    await wait('closed with the app', async () => await live() === 0 && await pressed() === 'mixed');
    results['closed after the app stopped, ms'] = Date.now() - at;
    await app(true);
    await wait('open again', async () => await live() === 1);
  }
  from = desk.log.length;
  await press('microphone');
  await pause(700);
  expect('the host knows it is off', switched(from) === '0', switched(from));
  from = desk.log.length;
  await pause(1500);
  expect('off is off', !heard('voice', from).some(Boolean) && await live() === 0, heard('voice', from));

  // Dictation types there, with the caption here, and the apps hear none of it.
  from = desk.log.length;
  at = Date.now();
  await press('d');
  await wait('Listening…', async () => await page.locator('#caption').isVisible());
  await wait('the caption', async () => /hello/.test(await page.locator('#caption').textContent()));
  results['first caption after, ms'] = Date.now() - at;
  await page.screenshot({ path: join(out, 'dictating.png') });
  await wait('the words', () => typed(desk.log.slice(from)) === 'hello there', 8000);
  expect('the recognizer hears the voice', heard('speech', from).some(near), heard('speech', from));
  expect('the apps do not', !heard('voice', from).some(Boolean), heard('voice', from));
  // Escape ends it and stays here.
  from = desk.log.length;
  await page.keyboard.press('Escape');
  await wait('it stops', async () => !await page.locator('#caption').isVisible() && await live() === 0);
  const escapes = () => desk.log.slice(from).split('\n').filter((l) => /^input 11 -?\d+ -?\d+ -?\d+ 41 /.test(l)).length;
  await pause(300);
  expect('Escape stays here', escapes() === 0, desk.log.slice(from));
  await page.keyboard.press('Escape');
  await wait('the next one goes to the host', () => escapes() === 1);
  // While the host loads its recognizer the caption says so (state 1), then that it listens (2).
  const says = (state) => page.evaluate((state) => { laminar.session.heard({ state, words: '' }); return document.getElementById('caption').textContent; }, state);
  expect('it says that it loads, then that it listens', await says(1) === 'Getting ready…' && await says(2) === 'Listening…', [await says(1), await says(2)]);
  await says(3);
  results.dictation = 'typed, with its caption, and closed';

  // An encoder that fails ends it, and says so.
  await page.evaluate(() => { globalThis.whole = AudioEncoder.prototype.configure; AudioEncoder.prototype.configure = () => { throw new Error('no Opus'); }; });
  await press('d');
  await wait('the failure', async () => /no Opus/.test(await page.locator('#toast').textContent()));
  await wait('closed after it', async () => await live() === 0 && !await page.locator('#caption').isVisible());
  await page.evaluate(() => { AudioEncoder.prototype.configure = whole; });

  // It stops when nobody looks, and says why there is no microphone.
  await press('d');
  await wait('it listens again', async () => await page.locator('#caption').isVisible() && await live() === 1);
  await pause(500);
  await page.evaluate(() => dispatchEvent(new Event('blur')));
  await wait('it stops unseen', async () => !await page.locator('#caption').isVisible() && await live() === 0);
  await page.evaluate(() => { globalThis.refuse = true; });
  await press('microphone');
  await wait('the reason', async () => /use the microphone/.test(await page.locator('#toast').textContent()));
  results['refused'] = 'says so';
  await page.evaluate(() => { globalThis.refuse = false; });
  await press('microphone');
  await wait('on again', async () => await live() === 1);
  // Switched on before connecting, it is on from the start.
  await press('q');
  await wait('closed at the end', async () => await live() === 0);
  await page.getByRole('switch', { name: 'Use microphone' }).and(page.locator('[aria-checked=true]')).waitFor({ timeout: 5000 });
  await page.getByRole('button', { name: 'Desk' }).first().click();
  if (process.env.OLD) {
    // That host can't tell, so the saved yes doesn't open it.
    await wait('control again', async () => (await state())?.controlling, 8000);
    await pause(1500);
    expect('not on from the start', await live() === 0, await live());
  } else await wait('on from the start', async () => await live() === 1, 8000);
  await page.evaluate(() => { MediaDevices.prototype.enumerateDevices = async () => []; });
  await press('q');
  await wait('closed with the session', async () => await live() === 0);
  // The computer's row says why there is nothing to hear.
  await wait('no microphone', async () => await page.locator('#hosts .why').textContent() === 'No microphone found.');
  await page.screenshot({ path: join(out, 'mic-row.png') });
  await page.evaluate(() => {
    MediaDevices.prototype.enumerateDevices = async () => [{ kind: 'audioinput' }];
    Permissions.prototype.query = async () => ({ state: 'denied' });
    globalThis.refuse = true;
  });
  const row = page.getByRole('switch', { name: 'Use microphone' });
  if (await row.getAttribute('aria-checked') === 'true') await row.click();
  await row.click();
  await wait('no permission', async () => /^Allow microphone access/.test(await page.locator('#hosts .why').textContent()));
  expect('and it stays off', await row.getAttribute('aria-checked') === 'false');
  results.ok = true;
} catch (e) {
  results.error = e.message;
  await page?.screenshot({ path: join(out, 'voice-failed.png') }).catch(() => {});
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await finish();
}
function typed(log) {
  return [...log.matchAll(/^input 4 \d+ \d+ \d+ (\d+) /gm)].map((m) => String.fromCharCode(+m[1])).join('');
}
