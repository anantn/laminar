// The bar, More and controllers, against the made-up desktop on loopback.
//   node clients/web/panel.mjs
import { readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { browser, desk as start, finish, HOST, opened, out, PAGE, pair, pause, run, wait } from './desk.mjs';

const results = {};
const expect = (what, ok, got) => {
  if (!ok) throw new Error(`${what}: ${JSON.stringify(got)}`);
  results[what] = 'ok';
};
let page;
try {
  process.env.MONITORS = 'a\tDell AW3418DW\t0\t0\t3440\t1440\nc\tASUS VE278\t-1920\t0\t1920\t1080\nb\tASUS VE278\t3440\t0\t1920\t1080\n';
  const desk = await start();
  run('laminar-web', '--listen', PAGE, `Desk=${HOST}`);
  ({ page } = await browser((p) => p.addInitScript(() => {
    // A controller, as Chrome shows one.
    globalThis.rumbles = [];
    globalThis.pads = [];
    Navigator.prototype.getGamepads = () => pads;
    globalThis.plug = () => {
      const buttons = Array.from({ length: 17 }, () => ({ pressed: false, value: 0 }));
      pads = [{ connected: true, mapping: 'standard', id: 'Xbox Wireless Controller (Vendor: 045e Product: 0b13)', axes: [0, 0, 0, 0], buttons,
        vibrationActuator: { effects: ['dual-rumble'], playEffect: async (how, what) => { rumbles.push([how, what]); }, reset() {} } }];
      dispatchEvent(new Event('gamepadconnected'));
    };
  })));
  const state = () => page.evaluate(() => laminar.session?.state);
  const more = () => page.locator('#more').isVisible();
  const openRing = async (key = process.platform === 'darwin' ? 'Meta' : 'Control') => {
    for (let i = 0; i < 2; i++) await page.keyboard.press(key, { delay: 30 });
    await pause(80);
  };
  const taps = async (key) => {
    await openRing(key);
    // The ring's lowest spot is Laminar, which opens More.
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
  };
  const since = (from) => desk.log.slice(from);
  const devtools = await page.context().newCDPSession(page);
  const { installabilityErrors } = await devtools.send('Page.getInstallabilityErrors');
  // Tests run in a profile that Chrome treats as private.
  const errors = installabilityErrors.map((e) => e.errorId).filter((e) => e !== 'in-incognito');
  expect('it installs as an app', !errors.length, errors);
  await pair(page);
  await wait('control', async () => (await state())?.controlling);
  await pause(4200);

  // Same name, same value, and a new choice in the old place.
  const redraw = await page.evaluate(async () => {
    const { panel } = await import('./panel.js');
    const row = { id: 'test', title: 'Test', chosen: 0, options: [['Current', 0], ['A', 1], ['B', 1], ['B', 2]] };
    const rows = [row];
    const menu = panel(() => rows, () => [], () => []);
    menu.show();
    menu.key({ key: 'ArrowDown' });
    menu.key({ key: 'Enter' });
    menu.key({ key: 'ArrowDown' });
    menu.key({ key: 'ArrowDown' });
    row.options.splice(1, 1);
    menu.draw();
    const kept = document.querySelector('#rows .lit') === document.querySelectorAll('#rows button')[2];
    row.options.splice(1, 1, ['C', 1]);
    menu.draw();
    const current = !!document.querySelector('#rows .lit[aria-current="true"]');
    menu.key({ key: 'Escape' });
    rows.pop();
    menu.draw();
    const silent = document.getElementById('more-speech')?.textContent === '';
    menu.show(false);
    return { kept, current, silent };
  });
  expect('redraw keeps the choice or falls back to current', redraw.kept && redraw.current, redraw);
  expect('losing the lit row clears the status', redraw.silent);

  // Two taps open the ring and Laminar More, and their keys stay here.
  const speech = () => page.evaluate(() => document.querySelector('#more-speech[role=status]')?.textContent);
  const end = () => page.locator('#row-end.lit').count();
  for (const key of ['Enter', 'Space']) {
    await openRing();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.down(key);
    await page.keyboard.down(key);
    await page.keyboard.up(key);
    expect(`holding ${key} leaves End session lit`, await more() && await end());
    await page.keyboard.press('ArrowDown');
    expect('status says the lit row', await speech() === (await page.locator('#rows .lit').innerText()).trim().replace(/\s+/g, ' '));
    expect('Down wraps to the first row', await page.locator('#rows button:first-child.lit').count());
    await page.keyboard.press('ArrowUp');
    expect('Up wraps to End session', await end());
    await page.keyboard.press('Escape');
    expect('closing More clears the status', await speech() === '');
  }
  await openRing();
  await page.locator('#menu [data-spot="laminar"]').click({ force: true }); // The ring handles the pointer over its spots.
  expect('mouse opening is silent', await speech() === '');
  expect('a click opens More without focus', await more() && !await page.locator('#rows .lit').count());
  await page.keyboard.press('ArrowUp');
  expect('first Up lights End session', await end());
  await page.screenshot({ path: join(out, 'more.png') });
  const panel = JSON.parse(await readFile('clients/icons/icons.json', 'utf8')).panel;
  const ring = JSON.parse(await readFile('clients/icons/icons.json', 'utf8')).ring;
  const known = panel.items.filter((i) => i.on.includes('web') && !ring.default.desktop.includes(i.id));
  const spare = ring.spots.filter((s) => s.on.includes('web') && !ring.default.desktop.includes(s.id)).map((s) => s.id);
  const shown = await page.locator('#rows button').evaluateAll((all) => all.map((b) => b.id.slice(4)));
  expect('only the Mac app offers a full screen style', !shown.includes('fullScreenStyle'), shown);
  const same = known.map((i) => i.id).filter((id) => shown.includes(id) && id !== 'sound');
  expect('the spots that the ring lacks come first', shown.slice(0, spare.length).join() === spare.join(), shown);
  expect("rows in every viewer's order", shown.slice(spare.length).filter((id) => id !== 'sound').join() === same.join(), shown);
  expect('all but what this desktop lacks', known.filter((i) => !i.when && !shown.includes(i.id)).length === 0, shown);
  const numbers = await page.evaluate(async (s) => (await import('./panel.js')).numbers(s.rtt, s.fps, s.mbps), panel.header_sample);
  expect('its numbers', numbers === panel.header_sample.text && /^\d+ ms · (\d+|–) fps · [\d.]+ Mb\/s$/.test(await page.locator('#state').textContent()), numbers);
  const files = () => page.locator('#row-sendFiles').count();
  await page.keyboard.press('Escape');
  await taps();
  expect('keyboard opens More on End session', await end());
  await writeFile(join(out, 'watch'), '');
  await wait('no Send photos or files for one who only watches', async () => !await files() && await more());
  expect('End session stays lit when a row goes away', await end());
  await rm(join(out, 'watch'));
  await wait('Send photos or files by itself in the open menu, once control is back', async () => await files() && await more());
  expect('End session stays lit when a row returns', await end());
  let from = desk.log.length;
  await page.keyboard.press('Escape');
  expect('Esc closes it, unheard there', !await more() && !since(from).includes('input 11'), since(from));
  await taps();
  await page.keyboard.press('x');
  await wait('the x', () => /input 11 0 0 0 27 /.test(since(from)));
  expect('any other key closes it and goes there', !await more());
  await page.keyboard.press('Control', { delay: 30 });
  await page.keyboard.press('c');
  await page.keyboard.press('Control', { delay: 30 });
  expect('two Ctrl with a key between open nothing', !await more());

  await taps();
  await openRing();
  expect('two more taps return keys to the picture', !await more() && await page.locator('#screen:focus').count());
  await page.evaluate(() => laminar.act('keyboard'));
  await taps();
  expect('More leaves the typing field open', await more() && await end() && await page.locator('#typing:focus').count() && await page.locator('#keys').isVisible());
  await page.keyboard.press('Escape');
  expect('Escape leaves typing in the field', await page.locator('#typing:focus').count());
  await taps();
  await page.mouse.click(10, 10);
  expect('a click outside leaves typing in the field', !await more() && await page.locator('#typing:focus').count());
  await page.locator('#screen').focus();

  // A shortcut and a paste of what the computer copied. Either key can come up first.
  const mod = process.platform === 'darwin' ? 'Meta' : 'Control';
  const [modifier, mask] = (await state()).mac ? [227, 1] : [224, 4];
  for (const [letter, code, empty] of [['x', 27], ['v', 25], ['v', 25, true]]) for (const first of [mod, letter]) {
    await page.evaluate((empty) => { laminar.session.newest = !empty; }, empty);
    await taps();
    from = desk.log.length;
    await page.keyboard.down(mod);
    // No paste event from the browser. It has to send V before releasing the modifier.
    if (empty) await page.evaluate((mod) => document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {
      code: 'KeyV', key: 'v', metaKey: mod === 'Meta', ctrlKey: mod === 'Control', bubbles: true, cancelable: true,
    })), mod);
    else await page.keyboard.down(letter);
    await page.keyboard.up(first);
    await page.keyboard.up(first === mod ? letter : mod);
    const keys = () => [...since(from).matchAll(/^input (11|12) \S+ 0 0 (\d+) (\d+)/gm)];
    await wait('both keys up', () => keys().length >= 4, 1000).catch(() => {});
    const events = keys(), up = events.slice(2).map((m) => +m[2]).sort();
    expect(`${mod}+${letter}, ${first} up first${empty ? ', no paste event' : ''}`, !await more()
      && events.map((m) => m[1]).join() === '11,11,12,12' && +events[0][2] === modifier
      && +events[1][2] === code && +events[1][3] === mask && up.join() === [modifier, code].sort().join(), since(from));
  }

  for (const [id, key] of [['bandwidth', 'Enter'], ['screen', 'ArrowRight']]) {
    await taps();
    for (let i = 0; i <= shown.indexOf(id); i++) await page.keyboard.press('ArrowDown');
    await page.keyboard.press(key);
    const current = () => page.locator('#rows [aria-current="true"].lit').count();
    expect(`${key} lights the current ${id}`, await current());
    await page.keyboard.press('ArrowRight');
    expect(`Right leaves ${id} alone`, await more() && await current());
    await page.keyboard.press('Enter');
    expect(`Enter chooses the current ${id} locally`, !await more() && await page.locator('#screen:focus').count());
  }
  await taps();
  await page.keyboard.press('ArrowRight');
  expect('Right cannot end the session', await more() && await end());
  await page.keyboard.press('Escape');

  // A choice dials again, with the last picture left on screen.
  const choose = async (row, option) => {
    await taps();
    await page.locator(`#row-${row}`).click();
    await page.screenshot({ path: join(out, `more-${row}.png`) });
    const [ends, at] = [desk.log.split('ended').length, Date.now()];
    await page.getByRole('button', { name: option }).click();
    await wait('the session to end', () => desk.log.split('ended').length > ends);
    if (!await page.locator('#view').isVisible()) throw new Error('the picture went away');
    await wait('control again', async () => (await state())?.controlling);
    return Date.now() - at;
  };
  results['another bandwidth, ms'] = await choose('bandwidth', 'Up to 20 Mb/s');
  // Each of the computer's monitors is a choice of its own.
  await choose('screen', 'ASUS VE278, right');
  expect('the monitor picked is shown', desk.log.lastIndexOf('shows "b"') > desk.log.lastIndexOf('shows ""') && (await state()).width === 1920, desk.log.slice(-300));
  await taps();
  expect('and named', /ASUS VE278, right/.test(await page.locator('#row-screen').textContent()));
  await page.keyboard.press('Escape');

  // One more monitor in a window of its own: a second host, let in by the same pairing.
  await taps();
  await page.locator('#row-screen').click();
  expect('the others are offered', (await page.locator('#rows').textContent()).endsWith(`${panel.screen.also}Dell AW3418DWASUS VE278, left`), await page.locator('#rows').textContent());
  const [other] = await Promise.all([page.waitForEvent('popup'), page.locator('#rows button').last().click()]);
  const beside = () => other.evaluate(() => globalThis.laminar?.session?.state);
  await wait('the other window', async () => (await beside())?.controlling && (await beside()).presented > 0, 12000);
  expect('it shows that monitor', /shows "c"/.test(desk.log), desk.log.slice(-400));
  expect('by its name', /VE278, left/.test(await other.title()), await other.title());
  expect('the first one goes on', (await state())?.controlling);
  from = desk.log.length;
  await other.keyboard.press('x');
  await wait('its keys', () => /input 11 0 0 0 27 /.test(since(from)));
  await other.evaluate(() => laminar.act('laminar'));
  await other.screenshot({ path: join(out, 'beside.png') });
  const its = await other.locator('#rows button').evaluateAll((all) => all.map((b) => b.id.slice(4)));
  expect('what belongs to the first window is not in its More', !its.some((id) => ['screen', 'sound', 'microphone', 'sendFiles'].includes(id)) && its.includes('end'), its);
  await taps();
  expect('More counts it', /ASUS VE278, right \+1/.test(await page.locator('#row-screen').textContent()), await page.locator('#row-screen').textContent());
  await page.locator('#row-screen').click();
  expect('and ticks it', await page.locator('#rows [aria-current="true"]').count() === 2);
  await page.screenshot({ path: join(out, 'more-beside.png') });
  await Promise.all([other.waitForEvent('close'), page.locator('#rows button').last().click()]);
  // The first window's end closes it too.
  await taps();
  await page.locator('#row-screen').click();
  const [again] = await Promise.all([page.waitForEvent('popup'), page.locator('#rows button').last().click()]);
  await wait('it once more', () => again.evaluate(() => globalThis.laminar?.session?.state?.presented > 0), 12000);
  await Promise.all([again.waitForEvent('close', { timeout: 8000 }), choose('screen', 'Extended display')]);
  expect('a display of its own again', (await state()).width === 1280, await state());
  await taps();
  expect('it is kept', /Up to 20 Mb\/s/.test(await page.locator('#row-bandwidth').textContent()));
  await page.keyboard.press('Escape');

  // Sound off and on again: the desktop hears about both.
  const played = () => page.evaluate(async () => [...(await laminar.session.pc.getStats()).values()].find((s) => s.type === 'inbound-rtp' && s.mid === '0').packetsReceived);
  const plays = async () => { const n = await played(); await pause(600); return await played() - n; };
  await taps();
  await page.locator('#row-sound').click();
  expect('a click in More leaves keys with the picture', await page.locator('#screen:focus').count());
  await pause(300);
  const [quiet] = [await plays()];
  await taps();
  await page.locator('#row-sound').click();
  await pause(300);
  expect('sound off, then on', quiet < 5 && await plays() > 20, quiet);

  // The desktop follows the window.
  const was = await state();
  const at = Date.now();
  await page.setViewportSize({ width: 1500, height: 900 });
  const now = await wait('the new size', async () => { const s = await state(); return s?.width === 1500 && s.controlling && s; }, 8000);
  results['another size, ms'] = Date.now() - at;
  expect('the desktop takes the size of the window', was.width === 1280 && now.height === 900, now);
  await page.screenshot({ path: join(out, 'resized.png') });

  // Aim with the right button, fire with the left, up in another order, and the
  // two at the side of a mouse. As slowly as a hand: the host keeps each press
  // down for 50 ms (`Presses`, core/live/src/input.rs), so faster ones end in another order.
  from = desk.log.length;
  const cdp = await page.context().newCDPSession(page);
  const bits = { left: 1, right: 2, middle: 4, back: 8, forward: 16 };
  let down = 0;
  const mouse = async (button, on, held = 80) => {
    await cdp.send('Input.dispatchMouseEvent', { type: on ? 'mousePressed' : 'mouseReleased', x: 300, y: 300, button, buttons: down ^= bits[button], clickCount: 1 });
    await pause(held);
  };
  await mouse('right', true);
  for (let i = 0; i < 3; i++) { await mouse('left', true); await mouse('left', false); }
  for (const button of ['back', 'left', 'forward', 'middle']) await mouse(button, true);
  for (const button of ['right', 'forward', 'left', 'middle', 'back']) await mouse(button, false);
  const order = '61 60 70 60 70 60 70 63 60 64 62 71 74 70 72 73';
  const pressed = () => [...since(from).matchAll(/^input ([67]) 0 0 0 (\d)/gm)].map((m) => m[1] + m[2]).join(' ');
  await wait('the buttons', () => pressed().length >= order.length, 3000).catch(() => {});
  expect('several mouse buttons', pressed() === order, pressed());
  expect('the page stays where it is', await page.locator('#view').isVisible(), page.url());
  // Faster than a hand, none stays down.
  from = desk.log.length;
  for (const on of [true, false]) for (const button of Object.keys(bits)) await mouse(button, on, 0);
  await wait('all quick buttons up', () => pressed().split(' ').sort().join(' ') === '60 61 62 63 64 70 71 72 73 74', 3000)
    .catch(() => expect('quick buttons', false, pressed()));
  // Leaving the page lets go of what is down.
  from = desk.log.length;
  await mouse('right', true);
  await mouse('left', true);
  await page.evaluate(() => dispatchEvent(new Event('blur')));
  await wait('all buttons up', () => pressed() === '61 60 70 71', 3000);
  await mouse('left', false);
  await mouse('right', false);

  const mac = (await state()).mac;
  // A controller: its state there, and what a game sends back.
  await page.evaluate(() => plug());
  await wait('the controller', () => /pad 0 15 1 0 \[0, 0, 0, 0\] 0 0/.test(desk.log));
  await page.evaluate(() => { pads[0].axes = [1, -1, -0.5, 0]; pads[0].buttons[7].value = 1; pads[0].buttons[9].pressed = true; });
  await wait('sticks, a trigger and start', () => /pad 0 15 1 1000 \[32767, 32767, -1638\d, 0\] 0 255/.test(desk.log));
  await page.evaluate(() => { pads[0].buttons[0].pressed = true; });
  await wait('the A button', () => /pad 0 15 1 1001 /.test(desk.log));
  const [how, what] = (await wait('rumble', () => page.evaluate(() => rumbles.length && rumbles)))[0];
  expect('it rumbles', how === 'dual-rumble' && Math.abs(what.strongMagnitude - 200 / 255) < 0.01 && what.duration === 50, [how, what]);
  await page.evaluate(() => { pads = []; });
  await wait('it is unplugged', () => /pad 0 0 0 0 /.test(desk.log));
  results.controller = 'sticks, triggers, buttons, rumble, unplugged';

  // A game takes the mouse and gives it back.
  const locked = () => page.evaluate(() => document.pointerLockElement?.id === 'screen');
  await page.mouse.move(600, 400);
  await writeFile(join(out, 'held'), '');
  await page.mouse.move(610, 400);
  await wait('the held cursor', () => page.evaluate(() => laminar.session.shape?.held));
  await page.mouse.click(610, 400);
  await wait('the mouse locks with the game', locked);
  from = desk.log.length;
  for (let x = 620; x <= 700; x += 20) await page.mouse.move(x, 400);
  await wait('steps', () => /input 1 [1-9]/.test(since(from)));
  expect('no places while a game holds it', !/input 8 /.test(since(from)), since(from));
  await page.mouse.click(700, 400);
  await wait('a shot with the mouse locked', () => /input 6 [^]*input 7 /.test(since(from)));
  await rm(join(out, 'held'));
  await page.mouse.move(720, 400);
  await wait('the mouse is back with the menu', async () => !await locked());
  results['a game holds the mouse'] = 'locks, steps, lets go';

  // The end.
  await taps();
  await page.keyboard.press('q');
  await wait('the list', () => page.locator('#start').isVisible());
  await page.getByRole('button', { name: 'Desk' }).click();
  await opened(page);

  // Keys the browser keeps: the modifier goes down first and comes up last.
  from = desk.log.length;
  await taps();
  await page.locator('#row-sendKey').click();
  await page.screenshot({ path: join(out, 'more-sendKey.png') });
  await page.getByRole('button', { name: mac ? 'Command-Tab' : 'Alt+Tab' }).click();
  const m = mac ? [227, 1] : [226, 2];
  await wait('a kept key', () => new RegExp(`input 11 0 0 0 ${m[0]} ${m[1]}[^]*input 11 0 0 0 43 ${m[1]}[^]*input 12 0 0 0 43 ${m[1]}[^]*input 12 0 0 0 ${m[0]} 0`).test(since(from)));
  results['send key'] = 'ok';

  // The same page in a browser on the other system: Ctrl and Command trade places.
  await page.addInitScript((name) => Object.defineProperty(navigator, 'platform', { get: () => name }), mac ? 'Win32' : 'MacIntel');
  await page.reload();
  await opened(page);
  await wait('control again', async () => (await state())?.controlling);
  const [here, there] = mac ? ['Control', 227] : ['Meta', 224];
  const chord = async (what, usage) => {
    from = desk.log.length;
    await page.keyboard.press(`${here}+x`, { delay: 30 });
    await wait(what, () => new RegExp(`input 11 0 0 0 ${usage} [^]*input 11 0 0 0 27 `).test(since(from)));
    results[what] = 'ok';
  };
  await taps(here);
  await chord('the shortcut key of the other system closes More', there);
  await taps(here);
  await page.screenshot({ path: join(out, 'more-other.png') });
  await page.keyboard.press('m');
  await chord('and as itself, once chosen', mac ? 224 : 227);
  results.ok = true;
} catch (e) {
  results.error = e.message;
  await page?.screenshot({ path: join(out, 'panel-failed.png') }).catch(() => {});
  process.exitCode = 1;
} finally {
  console.log(JSON.stringify(results, null, 2));
  await finish();
}
