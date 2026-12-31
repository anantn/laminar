// The connection, input and sound. The browser allows these only on the
// page's own thread. Everything about the picture is in worker.js.
import { modifiers, usage } from './keys.js';
import { pads } from './pads.js';
import { voice } from './voice.js';
import { numbers, panel } from './panel.js';
import { lesson, quick } from './ring.js';
import { editor } from './edit.js';
import * as shortcuts from './shortcuts.js';
import * as past from './sessions.js';
import { RING, SSH } from './scicons.js';
import { T, language, page } from './say.js';

const $ = (id) => document.getElementById(id);
const mac = /Mac|iP/.test(navigator.platform);
const LOST = T`Connection lost.`; // As worker.js says it too.
page();
const note = (text, bad = false) => {
  $('note').textContent = text;
  $('note').className = bad ? 'bad' : '';
};

// Credentials and the certificate the host pinned. Its key can't be exported.
const store = await new Promise((done, failed) => {
  const r = indexedDB.open('laminar', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('hosts');
  r.onsuccess = () => done(r.result);
  r.onerror = () => failed(r.error);
});
const saved = (mode, f) => new Promise((done, failed) => {
  const t = store.transaction('hosts', mode);
  const r = f(t.objectStore('hosts'));
  t.oncomplete = () => done(r.result);
  t.onabort = t.onerror = () => failed(t.error);
});

// What someone chose for one computer.
const choices = (name) => JSON.parse(localStorage.getItem(`computer ${name}`) ?? '{}');
const choose = (name, more) => localStorage.setItem(`computer ${name}`, JSON.stringify({ ...choices(name), ...more }));

// The desktop that fills this window, in the screen's own pixels.
function filling() {
  const ratio = devicePixelRatio;
  const [wide, high] = [innerWidth * ratio, innerHeight * ratio];
  // As much as a host sends: 3840 on the long side, and 3840x2160 in all.
  const fit = Math.min(1, 3840 / Math.max(wide, high), Math.sqrt(3840 * 2160 / (wide * high)));
  const even = (n) => Math.max(120, Math.floor(n * ratio * fit / 2) * 2);
  return [even(innerWidth), even(innerHeight), Math.min(3, Math.max(1, Math.round(ratio)))];
}

let session;
// This window shows one more monitor, this one, of the computer another window streams
// from: no sound, clipboard or files, and it closes with that one.
let beside;
// The windows that this one opened for such monitors.
const others = new Map();
const open = (id) => others.has(id) && !others.get(id).closed;
function turn(id) {
  if (open(id)) return others.get(id).close();
  const { name } = session, to = `#${[name, 'beside', id].map(encodeURIComponent).join('/')}`;
  others.set(id, window.open(to, `laminar ${name} ${id}`, 'popup,width=1280,height=800'));
  if (!others.get(id)) {
    others.delete(id);
    controls.say(T`This browser blocked the new window. Allow pop-ups for this page.`);
  }
}
class Session {
  // `person`: someone asked for this, so it may take over from another device.
  constructor(index, name, known, code, person, again) {
    Object.assign(this, { index, name, known, code, person, redial: again });
    this.size = filling();
    this.worker = new Worker('worker.js', { type: 'module' });
    this.worker.onmessage = ({ data }) => this[data.do](data);
    this.worker.postMessage({ do: 'texts', all: language });
    this.worker.onerror = (e) => this.end({ why: e.message });
    this.start().catch((e) => this.end({ why: String(e.message ?? e) }));
    // Pairing waits for someone at the host. A return doesn't.
    if (known) this.slow = setTimeout(() => this.end({ why: T`Couldn’t connect to the computer.` }), 12000);
  }

  async start() {
    const certificate = this.known?.certificate ?? await RTCPeerConnection.generateCertificate(
      { name: 'ECDSA', namedCurve: 'P-256', expires: 365 * 864e5 });
    this.certificate = certificate;
    const pc = this.pc = new RTCPeerConnection({ certificates: [certificate], bundlePolicy: 'max-bundle' });
    const codecs = RTCRtpReceiver.getCapabilities('audio').codecs;
    // The first line is sound. The second carries the picture's own packets,
    // which the worker takes before any audio decoder sees them.
    const [sound, picture] = ['audio/opus', 'audio/PCMU'].map((type) => {
      // Ours stays empty until someone switches the microphone on.
      const line = pc.addTransceiver('audio', { direction: type === 'audio/opus' ? 'sendrecv' : 'recvonly' });
      line.setCodecPreferences(codecs.filter((c) => c.mimeType === type));
      if (type === 'audio/opus') this.sender = line.sender;
      return line.receiver;
    });
    if (speak.track) this.sender.replaceTrack(speak.track);
    picture.transform = new RTCRtpScriptTransform(this.worker, {});
    $('speaker').srcObject = new MediaStream([sound.track]);
    this.control = pc.createDataChannel('control');
    this.media = pc.createDataChannel('media', { ordered: false, maxRetransmits: 0 });
    let answers = false;
    const open = () => {
      if (answers) return;
      // It answers. Its first picture may take longer: Windows needs up to 15 s for one
      // after a change of size. The worker notices from here on when it falls silent.
      answers = true;
      clearTimeout(this.slow);
      this.worker.postMessage({ do: 'open' });
    };
    for (const channel of [this.control, this.media]) {
      channel.binaryType = 'arraybuffer';
      channel.onopen = () => {
        if (this.control.readyState === 'open' && this.media.readyState === 'open') open();
      };
      channel.onclose = () => this.worker.postMessage({ do: 'closed' });
    }
    this.control.onmessage = ({ data }) => {
      open(); // A host that refuses says why and is gone before the second channel opens.
      this.worker.postMessage({ do: 'control', data }, [data]);
    };
    this.control.onbufferedamountlow = () => this.worker.postMessage({ do: 'buffered', n: 0 });
    pc.onconnectionstatechange = () => {
      if (pc.connectionState === 'failed') this.end({ why: LOST, lost: true });
    };
    for (const line of [sound, picture]) line.jitterBufferTarget = 0;
    // Chrome plays one channel unless its own description asks for two.
    const { sdp: own } = await pc.createOffer();
    await pc.setLocalDescription({ type: 'offer', sdp: own.replace(/(a=fmtp:\d+ minptime[^\r]*)/, '$1;stereo=1') });
    // Local addresses are hidden from pages. The host learns ours from the
    // first check, so there is nothing to wait for.
    const sdp = pc.localDescription.sdp.split('\r\n').filter((l) => !l.startsWith('a=candidate')).join('\r\n');
    // A canvas can be handed over only once. The old one keeps its last
    // picture on screen until this session has one to show.
    this.canvas = $('screen').cloneNode();
    listen(this.canvas);
    const surface = this.canvas.transferControlToOffscreen();
    this.worker.postMessage({
      do: 'start', surface, sdp, code: this.code, person: this.person, vault: this.known?.vault,
      again: this.redial, size: this.size, beside,
      screen: beside ? 1 : choices(this.name).screen ?? SCREEN, monitor: beside ?? choices(this.name).monitor ?? '', limit: (choices(this.name).limit ?? 0) * 1e6,
      url: `${location.origin.replace('http', 'ws')}/host/${this.index}`, window: shape(), log: past.logging() ? past.about : undefined,
    }, [surface]);
  }

  // Messages from the worker.
  // The code to type on the computer.
  showing({ code, again }) {
    note('');
    $('shown').hidden = false;
    $('digits').textContent = code;
    remote(!$('remote').hidden); // its commands carry the code
    $('digits').ariaLabel = T`Code ${[...code].join(' ')}`;
    $('told').textContent = again ? T`That code didn’t match. Type this new code.`
      : T`Type this code in Laminar on ${this.name}.`;
    $('told').className = again ? 'bad' : '';
    // Counted down as on every viewer; a new code starts again.
    const until = Date.now() + 180e3;
    clearInterval(this.expiry);
    const tick = () => {
      const left = Math.max(0, Math.ceil((until - Date.now()) / 1000));
      const time = `${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}`;
      $('expires').textContent = left ? T`Code expires in ${time}` : T`Code expired`;
      if (!left || $('shown').hidden) clearInterval(this.expiry);
    };
    tick();
    this.expiry = setInterval(tick, 1000);
  }
  async answer({ sdp, width, height }) {
    Object.assign(this, { width, height });
    await this.pc.setRemoteDescription({ type: 'answer', sdp }).catch((e) => this.end({ why: e.message }));
  }
  send({ control, media }) {
    if (this.control.readyState !== 'open') return;
    for (const m of control) this.control.send(m);
    for (const m of media) this.media.send(m);
    // Optional messages wait until nothing is queued.
    if (control.length) this.worker.postMessage({ do: 'buffered', n: this.control.bufferedAmount });
  }
  async save({ vault }) {
    this.known = { vault, certificate: this.certificate };
    try {
      await saved('readwrite', (s) => s.put(this.known, this.name));
    } catch {
      note(T`This browser can’t save the pairing. You’ll have to pair again next time.`, true);
    }
  }
  // The clipboard and files: docs/clipboard.md.
  copied({ text, image }) {
    this.theirs = { text, image };
    this.newest = true;
    keep();
  }
  saved({ name, file }) {
    const link = Object.assign(document.createElement('a'), { href: URL.createObjectURL(file), download: name });
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60000);
  }
  unsaved({ why }) {
    if (why === 'cancelled') return;
    this.failed = T`Couldn’t save: ${why}`;
    clearTimeout(this.said);
    this.said = setTimeout(() => { this.failed = ''; copies(); }, 5000);
    copies();
  }
  first() {
    $('shown').hidden = true;
    $('start').hidden = true;
    $('view').hidden = false;
    this.shown = true;
    clearTimeout(this.slow);
    const back = !!away;
    settle();
    $('screen').replaceWith(this.canvas);
    layout();
    if (document.activeElement !== typing) $('screen').focus();
    if (!$('speaker').muted) this.worker.postMessage({ do: 'listen', on: true });
    controllers.again();
    fit(); // The window may have changed meanwhile.
    if (back) return;
    const key = mac ? '⌘' : 'Ctrl'; // English
    if (touch()) steps.begin();
    // Until the menu has been opened once here, at each start, long enough to read:
    // it is also the way out of the session.
    else if (!localStorage.getItem(OPENED)) controls.say(T`Press ${key} twice for the menu`, 12000);
  }
  clearAdmin() {
    clearTimeout(this.adminTimer);
    this.adminTimer = undefined;
    this.dismissAdmin?.();
    this.dismissAdmin = undefined;
  }
  status({ status }) {
    if (!status.admin_front || !status.controlling || status.locked) this.clearAdmin();
    else if (this.adminTimer === undefined) {
      this.adminTimer = setTimeout(() => {
        if (session !== this) return;
        const title = T`A window on ${this.name} is running as administrator`;
        const more = touch() ? T`Laminar can’t control it. Tap another window or the taskbar.`
          : T`Laminar can’t control it. Click another window or the taskbar.`;
        this.dismissAdmin = controls.say([title, more].join('\n'));
      }, 1000);
    }
    if (status.asking && !this.state?.asking) controls.say(T`End the session to answer the prompt on ${this.name}.`);
    this.state = status;
    const s = status;
    // Something copied there, that this clipboard can't hold, is still the newest.
    if (s.waiting && s.waiting[0] !== this.offered) [this.offered, this.newest, this.theirs] = [s.waiting[0], true, undefined];
    copies();
    if (beside) document.title = `${s.screens[s.monitors.indexOf(beside) + s.screens.length - s.monitors.length]?.[0] ?? this.name} · Laminar`;
    $('name').textContent = [this.name, s.asking ? T`Asking for permission` : s.locked ? T`Locked` : s.controlling ? '' : T`View only`].filter(Boolean).join(' · ');
    $('state').textContent = numbers(s.rtt, s.fps, s.mbps);
    menu.draw();
    if (!s.mic && speak.mic) speak.set('mic', false);
    this.choose();
    speaking();
    controls.draw();
  }
  view({ place }) {
    this.place = place;
    layout();
  }
  pulse({ button }) {
    const i = Object.assign(document.createElement('i'), { className: button ? 'pulse right' : 'pulse', onanimationend: () => i.remove() });
    Object.assign(i.style, { left: $('ring').style.left, top: $('ring').style.top });
    $('view').append(i);
    hold(0);
  }
  rumble(m) {
    controllers.rumble(m);
  }
  // The choice made when connecting, kept per computer: on from the start. Not for a host that
  // can't tell whether an app listens, where it would open the microphone at once.
  choose() {
    if (this.state?.mic && this.tells && !this.micChosen && (this.micChosen = true) && choices(this.name).mic) speak.set('mic', true).then(speaking);
  }
  // An app there began to listen to the microphone, or the last one stopped.
  used({ used }) {
    this.tells = used !== undefined;
    // The switch was a yes to waiting for an app. This host can't tell.
    if (used === undefined && speak.used !== undefined) speak.set('mic', false);
    speak.used = used;
    this.choose();
    if (used && speak.mic && !this.explained) {
      this.explained = true;
      controls.say(T`${this.name} is using your microphone.`);
    }
    speaking();
  }
  // What the host's recognizer heard and hasn't typed yet, or why it stopped.
  heard({ state, words }) {
    if (state === 3) {
      if (speak.dictating) speak.set('dictation', false).then(speaking);
      if (words) controls.say(words);
    }
    $('caption').hidden = state === 3;
    // 1: the host still loads the recognizer. It keeps the sound until then.
    $('caption').textContent = state === 1 ? T`Getting ready…` : words || T`Listening…`;
    speaking();
  }
  cursor(shape) {
    this.shape = shape;
    layout();
    follow();
  }
  // The worker has said goodbye and written its log.
  closed() {
    this.worker.terminate();
    // What it sent may still be on its way.
    setTimeout(() => this.pc?.close(), 200);
  }
  // Dial again at once with the choices or the size of now. The last picture
  // stays until the new one is there.
  again(resizing) {
    if (session !== this || !this.shown || !this.known) return;
    away ??= { since: Date.now(), tries: 0 };
    Object.assign(away, { index: this.index, name: this.name, known: this.known });
    this.end({ resizing });
    session = new Session(this.index, this.name, this.known, undefined, false, true);
  }
  end({ why, final, lost, resizing, away: gone, asking }) {
    if (session !== this) return;
    this.clearAdmin();
    // Not there at all. While it was shown, or coming back from a drop, keep
    // trying (a host that restarts is away for a moment); else say so and stop.
    if (gone) {
      why = T`Can’t reach ${this.name}`;
      if (away || this.redial) final = false;
    }
    $('shown').hidden = true;
    release();
    session = undefined;
    copies();
    speak.set('dictation', false);
    if (speak.used) speak.used = false; // until the next session says
    $('caption').hidden = true;
    clearTimeout(this.slow);
    // Time to tell the host, so its next viewer needn't wait.
    this.worker.postMessage({ do: 'close', lost, resizing });
    setTimeout(() => this.closed(), 2000);
    document.exitPointerLock?.(); // iPhones and iPads have none.
    // A picture that ran ends by itself only when the host went away, unless
    // someone chose to end it.
    if (why && !final && this.known && (this.shown || away || asking)) return retry(this, why, asking);
    if (resizing === undefined) leave(asking ? permissionNotice(this.name).join('\n') : why);
  }
  input(kind, x = 0, y = 0, phase = 0, key = 0, mods = 0) {
    this.worker.postMessage({ do: 'input', a: [kind, x, y, phase, 0, key, mods] });
  }
}

function permissionNotice(name) {
  return [T`${name} is asking for permission`, T`Someone needs to respond at ${name}.`];
}

// After a drop: keep the last picture, try again at growing intervals, and
// after ten seconds say so, still trying. Prompts use the shared intervals.
let away;
function retry({ index, name, known }, why, asking) {
  away ??= { since: Date.now(), tries: 0 };
  clearTimeout(away.timer);
  if (!asking && away.asking) Object.assign(away, { since: Date.now(), tries: 0 });
  if (asking && !away.asking) {
    // A prompt can refuse even the first session, before first() shows the view.
    if ($('view').hidden) {
      // The old canvas may still hold a different computer's last picture.
      $('screen').replaceWith($('screen').cloneNode());
      $('pointer').hidden = $('ring').hidden = true;
      $('start').hidden = true;
      $('view').hidden = false;
    }
    [$('trying').textContent, $('why').textContent] = permissionNotice(name);
    away.since = Date.now();
  }
  const delay = asking ? asking.delay : 250 * 2 ** Math.min(5, ++away.tries);
  Object.assign(away, { index, name, known, why, asking });
  away.timer = setTimeout(() => { away.timer = undefined; again(); }, delay);
  away.tick ??= setInterval(waiting, 500);
  waiting();
}
function again(person) {
  if (!away || session) return;
  // Coming back to this tab also calls again. Keep the pause after a refusal.
  if (away.asking && person !== true && away.timer) return;
  clearTimeout(away.timer);
  session = new Session(away.index, away.name, away.known, undefined, person === true);
}
function waiting() {
  const lost = Date.now() - away.since >= (away.asking ? away.asking.patience : 10000);
  $('away').hidden = false;
  $('away').className = lost ? 'lost' : '';
  if (away.asking) return;
  $('trying').textContent = lost ? T`Lost connection to ${away.name}` : T`Reconnecting to ${away.name}…`;
  $('why').textContent = lost ? `${away.why === LOST ? '' : `${away.why} `}${T`Trying to reconnect…`}` : '';
}
function settle() {
  clearTimeout(away?.timer);
  clearInterval(away?.tick);
  away = undefined;
  $('away').hidden = true;
}
function leave(why) {
  if (beside) {
    close(); // Nothing happens if the person opened this window.
    beside = undefined;
    $('speaker').muted = false;
  }
  settle();
  speak.stop();
  shut();
  steps.hide();
  if (document.fullscreenElement) document.exitFullscreen();
  history.replaceState(null, '', location.pathname);
  $('view').hidden = true;
  $('start').hidden = false;
  $('hosts').inert = false;
  note(why ?? '', !!why);
  list();
}
$('again').onclick = () => {
  if (away.asking) return again(true);
  Object.assign(away, { since: Date.now(), tries: 0 });
  waiting();
  again(true);
};
$('back').onclick = () => quit();
// The network or the computer came back: don't sit out the interval.
addEventListener('online', again);
document.addEventListener('visibilitychange', () => document.hidden || again());

// The worker says where the picture belongs. It knows the zoom.
let covered = 0;
const shape = () => [$('view').clientWidth || innerWidth, $('view').clientHeight || innerHeight, devicePixelRatio, covered];
function layout() {
  if (!session?.place) return;
  const [left, top, across, down, x, y, held] = session.place;
  const [wide, high] = shape(), snap = (v) => `${Math.round(v * devicePixelRatio) / devicePixelRatio}px`;
  Object.assign(session.canvas.style, {
    left: snap(left * wide), top: snap(top * high), width: snap(across * wide), height: snap(down * high),
  });
  // Fingers cover no pointer, so the page draws the host's.
  const at = { left: `${(left + x * across) * wide}px`, top: `${(top + y * down) * high}px` };
  $('pointer').hidden = x < 0 || !session.shape;
  $('ring').hidden = !held;
  Object.assign($('ring').style, at);
  if (!session.shape) return;
  // Draw the host's pointer at the desktop's scale, as the picture is.
  const { url, x: hotX, y: hotY, size, wide: desktop } = session.shape;
  const dense = desktop / (across * wide), unit = Math.max(0.45, 1 / dense);
  session.canvas.style.cursor = `image-set(url(${url}) ${dense}x) ${Math.round(hotX / dense)} ${Math.round(hotY / dense)}, default`;
  if ($('pointer').src !== url) $('pointer').src = url;
  Object.assign($('pointer').style, at, { width: `${size * unit}px`, margin: `${-hotY * unit}px 0 0 ${-hotX * unit}px` });
}
function resized() {
  const seen = visualViewport ?? { height: innerHeight, scale: 1 };
  const hidden = $('view').clientHeight - seen.height * seen.scale;
  covered = document.activeElement === $('typing') && hidden > 80 ? hidden : 0;
  $('keys').style.bottom = `${covered}px`;
  session?.worker.postMessage({ do: 'window', window: shape() });
  layout();
  clearTimeout(fitting);
  fitting = setTimeout(fit, 350); // Once the window rests.
}
// The desktop takes the window's size, as in the native viewers.
let fitting;
function fit() {
  if (!session?.shown || document.hidden || covered || document.activeElement === typing) return;
  if (!beside && choices(session.name).screen !== 1 && `${filling()}` !== `${session.size}`) session.again(true);
}
addEventListener('resize', resized);
visualViewport?.addEventListener('resize', resized);

// Input.
let carry = [0, 0], wheel, held = new Map(), beat;
const captured = () => document.pointerLockElement === $('screen');
async function lock() {
  try { await $('screen').requestPointerLock({ unadjustedMovement: true }); }
  catch { await $('screen').requestPointerLock(); }
}
// The mouse goes with a game that holds it on the computer (its cursor is one clear
// pixel), and comes back with it. A browser may want a click first.
let byGame = false;
function follow() {
  const holds = Boolean(session?.shape?.held);
  if (holds && !captured() && document.exitPointerLock && document.activeElement === $('screen')) {
    byGame = true;
    lock().catch(() => {});
  } else if (!holds) {
    if (byGame && captured()) document.exitPointerLock();
    byGame = false;
  }
}
function position(e) {
  const r = $('screen').getBoundingClientRect();
  // 0 is the host's first pixel and 65535 its last, as every viewer counts. Without the last one a click lands a pixel too far up and left.
  const axis = (v, n, pixels) => Math.round(Math.min(1, Math.max(0, v / n * pixels / Math.max(1, pixels - 1))) * 65535);
  session?.input(8, axis(e.clientX - r.left, r.width, session.width), axis(e.clientY - r.top, r.height, session.height), 0, 0, mods(e));
}
// Chrome holds `pointermove` back until it draws. This one comes with the mouse,
// which may report 1000 times a second: every 4 ms is enough.
const raw = 'onpointerrawupdate' in globalThis ? 'pointerrawupdate' : 'pointermove';
let motion = [0, 0], where, soon, last = 0;
function moving(e) {
  if (captured()) motion = [motion[0] + e.movementX, motion[1] + e.movementY];
  else where = e;
  const wait = raw === 'pointermove' ? 0 : last + 4 - performance.now();
  if (wait <= 0) moved();
  else soon ??= setTimeout(moved, wait);
}
function moved() {
  clearTimeout(soon);
  [soon, last] = [undefined, performance.now()];
  if (where) position(where);
  const [x, y] = motion.some(Boolean) ? whole(...motion) : [0, 0];
  [where, motion] = [undefined, [0, 0]];
  if (x || y) session?.input(1, x, y);
}
function whole(x, y) {
  carry = [carry[0] + x, carry[1] + y];
  const d = carry.map((v) => Math.trunc(Math.min(8192, Math.max(-8192, v))));
  carry = [carry[0] - d[0], carry[1] - d[1]];
  return d;
}
function endWheel() {
  clearTimeout(wheel);
  if (wheel) session?.input(3, 0, 0, 4);
  wheel = undefined;
}
// The buttons that are down, as the browser's bits: left, right, middle, back
// and forward, which are 0 to 4 for the host. A browser tells of a second one
// in a move, not in an event of its own.
let buttons = 0;
function press(now, mods = 0) {
  for (let button = 0; button < 5; button++) {
    if ((buttons ^ now) >> button & 1) session?.input(now >> button & 1 ? 6 : 7, 0, 0, 0, button, mods);
  }
  buttons = now;
  // The host lets go of buttons whose viewer went silent.
  if (!now) beat = clearInterval(beat);
  else beat ??= setInterval(() => session?.input(1), 500);
}
function release() {
  endWheel();
  lend(false);
  press(0);
  for (const key of [...held.values()].reverse()) session?.input(12, 0, 0, 0, key);
  held.clear();
  resting.clear();
}
// Ctrl does what Command does on a Mac, and the Windows key what Ctrl does. The
// right Ctrl stays Ctrl, for a terminal. From a Mac to another system Command is
// Ctrl. Each can be turned off for a computer.
const swaps = () => session?.state && mac !== session.state.mac && (choices(session.name).swap ?? true);
const other = mac ? { 227: 224, 231: 228, 224: 227, 228: 231 } : { 224: 227, 227: 224, 231: 228 };
const theirs = (e) => (swaps() && other[usage[e.code]]) || usage[e.code];
function mods(e) {
  const m = modifiers(e);
  if (!swaps() || !mac && (held.has('ControlRight') || resting.has('ControlRight') || e.getModifierState('AltGraph'))) return m;
  return m & 10 | (m & 1) << 2 | (m & 4) >> 2;
}
function pressed(e) {
  const key = theirs(e);
  if (!key) return;
  for (const [code, k] of resting) {
    held.set(code, k);
    session.input(11, 0, 0, 0, k, mods(e));
  }
  resting.clear();
  held.set(e.code, key);
  const typed = e.key.length === 1 ? e.key.charCodeAt(0) : 0;
  session.input(11, typed, 0, 0, key, mods(e));
}
function lifted(e) {
  // No paste event arrived. Send V while its modifier is still down.
  if (pasting?.timer && (e.key === 'Meta' || e.key === 'Control')) asKey();
  resting.delete(e.code);
  if (pasting && e.code === pasting.e.code) pasting.up = true;
  const key = held.get(e.code);
  if (!key) return;
  held.delete(e.code);
  session.input(12, 0, 0, 0, key, mods(e));
  // macOS reports no release for a key let go while Command is down.
  if (e.key === 'Meta') release();
}
// What is copied here goes over when the person pastes. The browser then shows it
// without asking, and a password copied for something else stays here. Until they
// were somewhere else, what the host copied last is the newest, and it has that.
const resting = new Map(); // Modifiers that are down here, but not there.
let pasting;
const pastes = (e) => !beside && e.type === 'keydown' && e.code === 'KeyV' && !e.repeat && !e.altKey && !session?.newest
  && (e.metaKey !== e.ctrlKey) && (mac ? e.metaKey || !session.state?.mac && !swaps() : e.ctrlKey);
function awaitPaste(e) {
  clearTimeout(pasting?.timer);
  // For a Mac this isn't a paste, but for the Windows host it is. So the page
  // reads the clipboard itself, and the browser may ask the person, once.
  if (mac && e.ctrlKey) {
    e.preventDefault();
    pasting = { e, at: session };
    return look().catch(asKey);
  }
  // A browser that doesn't say what was pasted: the host pastes what it has.
  pasting = { e, at: session, timer: setTimeout(asKey, 150) };
}
async function look() {
  const at = session;
  const items = await navigator.clipboard.read();
  const get = (type) => items.find((i) => i.types.includes(type))?.getType(type);
  const text = await (await get('text/plain'))?.text(), image = await get('image/png');
  if (session === at) put(text, image, []);
}
function asKey() {
  const { e, at, timer, up } = pasting ?? {};
  clearTimeout(timer);
  pasting = undefined;
  if (session !== at) return;
  if (e) pressed(e);
  if (up) lifted(e);
}
addEventListener('paste', (e) => {
  if (!session?.shown) return;
  e.preventDefault();
  const files = [...e.clipboardData.files];
  // An image that was copied as such has this name in every browser.
  const image = files.length === 1 && files[0].name === 'image.png' && files[0];
  put(e.clipboardData.getData('text/plain'), image, image ? [] : files);
});
function put(text, image, files) {
  const at = session;
  if (!at) return;
  if (!text && !image && !files.length || text && text === at.theirs?.text) return asKey();
  clearTimeout(pasting?.timer);
  pasting = undefined;
  if (files.length) return give(files.map((file) => about(file)), true);
  rest();
  if (text) return at.worker.postMessage({ do: 'copied', text, paste: true });
  image.arrayBuffer().then((image) => at.worker.postMessage({ do: 'copied', image, paste: true }));
}
// The host presses its own paste keys, so none may be down there already.
function rest() {
  const down = [...resting, ...held].filter(([code]) => /^(Meta|Control|Alt|Shift)/.test(code));
  release();
  for (const [code, key] of down) resting.set(code, key);
}
const about = (file, path = file.name) => ({ file, path, size: file.size, folder: false, modified: Math.floor(file.lastModified / 1000) });
function give(files, paste) {
  if (!files.length) return;
  rest();
  session?.worker.postMessage({ do: 'copied', files, paste });
}
// Files and folders dropped on the picture are pasted there, after a click.
const inside = async (entry, below = '') => {
  const path = below + entry.name;
  if (entry.isFile) {
    return [about(await new Promise((done, failed) => entry.file(done, failed)), path)];
  }
  const all = [{ path, size: 0, folder: true, modified: 0 }], reader = entry.createReader();
  for (;;) {
    const some = await new Promise((done, failed) => reader.readEntries(done, failed));
    if (!some.length) return all;
    for (const one of some) all.push(...await inside(one, `${path}/`));
  }
};
$('view').addEventListener('dragover', (e) => e.preventDefault());
$('view').addEventListener('drop', async (e) => {
  e.preventDefault();
  if (!session?.shown || !session.state?.takesCopies) return;
  position(e);
  for (const kind of [6, 7]) session.input(kind);
  const at = session;
  const entries = [...e.dataTransfer.items].map((i) => i.webkitGetAsEntry()).filter(Boolean);
  const files = (await Promise.all(entries.map((one) => inside(one))).catch(() => [])).flat();
  if (session === at) give(files, true);
});
// For the session they were chosen in, never for the next computer's.
let sending;
$('files').onchange = () => {
  if (sending === session) give([...$('files').files].map((file) => about(file)), true);
  $('files').value = '';
};
// Browsers let a page copy only while it is in front, and some only after a click
// or key. What couldn't be copied yet is tried again then.
async function keep() {
  const at = session, now = at?.theirs;
  if (!now || now.kept) return;
  try {
    if (now.text !== undefined) await navigator.clipboard.writeText(now.text);
    else await navigator.clipboard.write([new ClipboardItem({ 'image/png': now.image })]);
    now.kept = true;
  } catch {}
}
for (const type of ['pointerup', 'keyup', 'focus']) addEventListener(type, () => keep());
addEventListener('blur', () => {
  // The keys of a paste are let go, and it is no longer waited for.
  clearTimeout(pasting?.timer);
  pasting = undefined;
  if (!session) return;
  session.newest = false;
  // What the page couldn't copy until now would take the place of what the
  // person copies elsewhere.
  if (session.theirs) session.theirs.kept = true;
});
// What is on its way, or files that wait on the host.
function copies() {
  const { copying, waiting } = session?.state ?? {}, failed = session?.failed;
  const offer = !copying && !failed && waiting && waiting[0] !== session.dismissed;
  $('copies').hidden = !copying && !failed && !offer;
  $('copying').textContent = copying || failed || (offer ? waiting[1] : '');
  $('save').hidden = !offer;
  if (offer) session.noticed = waiting[0];
}
$('save').onclick = () => {
  if (!session) return;
  // The one that is shown, even if another was copied just now.
  session.dismissed = session.noticed;
  session.worker.postMessage({ do: 'files', save: session.noticed });
  copies();
};
$('stop').onclick = () => {
  if (!session) return;
  if (session.state.copying) session.worker.postMessage({ do: 'files' });
  else if (!session.failed) session.dismissed = session.state.waiting?.[0];
  session.failed = '';
  copies();
};
// Where the mouse was last, and whether this press only closed More.
let mouse, spoken = false;
function listen(canvas) {
  const on = (type, f) => canvas.addEventListener(type, (e) => {
    if (session?.shown && pastes(e)) return awaitPaste(e);
    e.preventDefault();
    if (e.pointerType === 'touch') return;
    if (e.pointerType) document.body.classList.remove('touch');
    if (session?.shown) f(e);
  }, { passive: false });
  for (const type of ['contextmenu', 'mousedown', 'mouseup', 'auxclick']) on(type, () => {});
  on('pointermove', (e) => {
    mouse = [e.clientX, e.clientY];
    if (raw === 'pointermove') moving(e);
    if (e.button < 0 || spoken) return;
    moved();
    press(e.buttons, mods(e));
  });
  if (raw !== 'pointermove') on(raw, moving);
  on('pointerdown', (e) => {
    if (controls.open) {
      controls.show(false);
      spoken = true;
      return;
    }
    canvas.focus();
    if (!captured()) canvas.setPointerCapture(e.pointerId); // A locked mouse can't leave, and this would throw.
    follow();
    moved();
    if (!captured()) position(e);
    endWheel();
    press(e.buttons, mods(e));
  });
  on('pointerup', (e) => {
    if (spoken) {
      spoken = e.buttons > 0;
      return;
    }
    moved();
    press(e.buttons, mods(e));
  });
  on('pointercancel', () => press(0));
  on('wheel', (e) => {
    const unit = [1, 40 / 3, innerHeight][e.deltaMode];
    // 40 points are one notch of a wheel. Off a Mac deltaY is what the page here would scroll by for it,
    // 100 points and more. wheelDelta says 120 a notch there, and its share for a trackpad.
    const [x, y] = mac || e.wheelDeltaY === undefined ? whole(-e.deltaX * unit, -e.deltaY * unit) : whole(e.wheelDeltaX / 3, e.wheelDeltaY / 3);
    if (!x && !y) return;
    if (wheel) clearTimeout(wheel);
    else session.input(3, 0, 0, 1);
    session.input(3, x, y, 2, 0, mods(e));
    wheel = setTimeout(endWheel, 95);
  });
  on('keydown', pressed);
  on('keyup', lifted);
  on('blur', release);
}
addEventListener('blur', release);
function chord(key, bits) {
  for (const kind of [11, 12]) session?.input(kind, 0, 0, 0, key, bits);
}

// Modifiers go down as keys of their own: an app switcher waits for their release.
function combination([key, ...held]) {
  release();
  const bit = { 224: 4, 225: 8, 226: 2, 227: 1 };
  let bits = 0;
  for (const k of held) session?.input(11, 0, 0, 0, k, bits |= bit[k]);
  chord(key, bits);
  for (const k of held.toReversed()) session?.input(12, 0, 0, 0, k, bits &= ~bit[k]);
}
// What a browser or this computer keeps for itself: name, key, modifiers.
const CTRL = 224, SHIFT = 225, ALT = 226, META = 227;
const kept = ({ mac, windows }) => (mac ? [
  [T`Escape`, 41], ['Command-Tab', 43, META], ['Command-Space', 44, META], ['Command-W', 26, META], ['Command-Q', 20, META],
  ['Command-N', 17, META], ['Command-T', 23, META], ['F11', 68],
] : [
  [T`Escape`, 41], [windows ? T`Windows key` : T`Super key`, META], ['Alt+Tab', 43, ALT], ['Alt+F4', 61, ALT], ['Ctrl+W', 26, CTRL],
  ['Ctrl+N', 17, CTRL], ['Ctrl+T', 23, CTRL], windows && ['Ctrl+Shift+Esc', 41, CTRL, SHIFT], ['F11', 68],
]).filter(Boolean).map(([title, ...keys]) => [title, keys]);

const controllers = pads((a) => session?.shown && session.worker.postMessage({ do: 'pad', a }));

// Fingers. The first lift ends a gesture, and the rest must lift too before
// another can start.
let direct = localStorage.fingers !== 'pointer', spent = false, sticky = 0;
function fingers(kind, e, list = e.touches) {
  const own = [...list].filter((t) => !t.target.closest('aside, footer'));
  finger(kind, kind < 2 ? own.flatMap((t) => [t.clientX, t.clientY]) : [], e.timeStamp);
}
const finger = (kind, points, at) => session.worker.postMessage({
  do: 'touch', kind, points, at: (performance.timeOrigin + at) / 1000, direct, modifiers: sticky,
});
// A finger that may be pulling the menu in from a side edge. Until that is known the
// picture hears nothing of it; if it was no pull, it gets the finger from its start.
let pull;
function notPull() {
  const { x, y, at, rest } = pull;
  clearTimeout(rest);
  pull = undefined;
  menu.close();
  finger(0, [x, y], at);
}
for (const [type, f] of Object.entries({
  touchstart(e) {
    document.body.classList.add('touch');
    if (menu.waiting || controls.open) {
      // The menu's tap, or one that only closes More.
      controls.show(false);
      spent = true;
      if (menu.waiting) menu.point(...spot(e));
      return;
    }
    if (pull && menu.shown) return;
    if (pull) notPull(); // Two fingers are the picture's.
    else if (!spent && e.touches.length === 1 && menu.down(...spot(e))) {
      const [x, y] = spot(e);
      // One that rests there pulls nothing.
      pull = { id: e.changedTouches[0].identifier, x, y, at: e.timeStamp, rest: setTimeout(() => pull && !menu.shown && notPull(), 250) };
      return;
    }
    if (!spent) fingers(0, e);
  },
  touchmove(e) {
    if (pull) {
      const t = [...e.touches].find((t) => t.identifier === pull.id);
      if (!t || menu.moved(t.clientX, t.clientY)) return;
      notPull();
    } else if (menu.waiting) return menu.point(...spot(e));
    if (!spent) fingers(1, e);
  },
  touchend(e) {
    if (pull) {
      if (e.changedTouches[0].identifier !== pull.id) return;
      if (menu.up(...spot(e))) {
        clearTimeout(pull.rest);
        pull = undefined;
        spent = e.touches.length > 0;
        return;
      }
      notPull();
    } else if (menu.waiting) menu.up(...spot(e));
    if (!spent) {
      // The last movement can arrive only with the lift.
      if (!e.touches.length) fingers(1, e, e.changedTouches);
      fingers(2, e);
    }
    spent = e.touches.length > 0;
  },
  touchcancel(e) {
    clearTimeout(pull?.rest);
    pull = undefined;
    menu.close();
    fingers(3, e);
    spent = e.touches.length > 0;
  },
})) {
  $('view').addEventListener(type, (e) => {
    if (!session?.shown) return;
    if (e.target.closest('aside, footer')) return type === 'touchstart' && fingers(5, e);
    e.preventDefault();
    f(e);
  }, { passive: false });
}
const spot = ({ changedTouches: [t] }) => [t.clientX, t.clientY];
if (matchMedia('(hover: none)').matches) document.body.classList.add('touch');

// The on-screen keyboard types into a field nobody sees. What changed in it
// goes to the host, which also covers keyboards that replace whole words.
const BLANK = ' '.repeat(16);
let before = BLANK;
const typing = $('typing');
function blank() {
  before = typing.value = BLANK;
  typing.setSelectionRange(16, 16);
}
blank(); // Safari can type into it before it says the field has focus.
function hold(bits) {
  sticky = bits;
  for (const b of document.querySelectorAll('[data-hold]')) b.ariaPressed = !!(sticky & b.dataset.hold);
}
typing.oninput = (e) => {
  const now = typing.value;
  let same = 0;
  while (same < before.length && before[same] === now[same]) same++;
  const text = '\b'.repeat(before.length - same) + now.slice(same).replaceAll('\n', '\r');
  for (let i = 0; i < text.length; i++) session?.input(4, 0, 0, 0, text.charCodeAt(i), sticky);
  before = now;
  hold(0);
  if (!e.isComposing) blank();
};
// A real keyboard beside a touch screen: letters come through the field.
const named = (e) => usage[e.code] && !e.isComposing && (e.metaKey || e.ctrlKey || e.altKey
  || e.key.length > 1 && !['Backspace', 'Enter', 'Unidentified', 'Process', 'Dead', 'Shift'].includes(e.key)); // English
typing.onkeydown = (e) => {
  if (!session?.shown || !named(e)) return;
  if (pastes(e)) return awaitPaste(e);
  e.preventDefault();
  pressed(e);
};
typing.onkeyup = (e) => session?.shown && lifted(e);
typing.onfocus = () => {
  blank();
  $('command').textContent = session?.state?.mac ? '⌘' : 'Win'; // English
  $('keys').hidden = false;
  shut();
};
typing.onblur = () => {
  release();
  hold(0);
  $('keys').hidden = true;
  resized();
};
// Its buttons leave the keyboard up.
$('keys').addEventListener('pointerdown', (e) => e.preventDefault());
$('keys').onclick = ({ target: { dataset }, detail }) => {
  if (dataset.hold) return hold(sticky ^ dataset.hold);
  if (!dataset.key || detail) return; // Pressed without a pointer, as by a screen reader.
  for (const on of [true, false]) session?.worker.postMessage({ do: 'lend', key: +dataset.key, on, modifiers: sticky });
  hold(0);
};
// A key is down on the computer while the finger is on it, and repeats.
let drawn;
function lend(on) {
  clearTimeout(drawn?.timer);
  if (!drawn) return;
  session?.worker.postMessage({ do: 'lend', key: drawn.key, on, modifiers: sticky });
  if (on) return drawn.timer = setTimeout(lend, drawn.again, true), drawn.again = 70;
  drawn = undefined;
  hold(0);
}
$('keys').addEventListener('pointerdown', ({ target: { dataset }, pointerId }) => {
  if (!dataset.key) return;
  lend(false);
  drawn = { key: +dataset.key, again: 450, pointerId };
  lend(true);
});
for (const type of ['pointerup', 'pointercancel']) {
  addEventListener(type, (e) => e.pointerId === drawn?.pointerId && lend(false));
}

const quit = () => (session ? session.end({}) : leave());
async function fullScreen() {
  if (document.fullscreenElement) return document.exitFullscreen();
  await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
  // Where the browser offers it, Esc, Tab and system keys reach the host.
  await navigator.keyboard?.lock?.();
  $('screen').focus();
}

// The quick menu: how each spot looks now, and what it does.
const touch = () => document.body.classList.contains('touch');
// Full screen by the browser itself (F11): the page can't leave it, so the menu doesn't offer to.
const fills = () => !document.fullscreenElement && matchMedia('(display-mode: fullscreen)').matches; // English
const onRing = () => shortcuts.spots(touch()).filter((id) => id !== 'fullScreen' || !fills());
// What is on may change while the menu is open, by Esc or the browser's own button.
for (const what of ['fullscreenchange', 'pointerlockchange']) document.addEventListener(what, () => { menu.draw(); controls.draw(); });
function face(id) {
  const { state = {} } = session ?? {}, own = shortcuts.load().shortcuts.find((s) => s.id === id);
  if (own) return { id, title: shortcuts.title(own, !state.mac), svg: shortcuts.icon(own) };
  const s = RING.spots.find((s) => s.id === id);
  const on = { pointer: !direct, keyboard: document.activeElement === typing, dictate: speak.dictating, lockMouse: captured(), fullScreen: !!document.fullscreenElement }[id];
  if (id === shortcuts.STAYS) return { id, title: T(s.title), mic: speak.mic && speak.used !== false, health: ['bad', 'slow'][state.health] };
  return {
    id, title: T(on && s.then || state.mac && s.mac || s.title), key: s.key, svg: `<svg viewBox="0 0 20 20">${on && s.then_svg || s.svg}</svg>`,
    ink: id === 'dictate' && on ? 'coral' : '',
  };
}
function act(id) {
  const own = shortcuts.load().shortcuts.find((s) => s.id === id);
  const press = (keys) => keys.length && combination([keys.at(-1), ...keys.slice(0, -1)]); // The key goes down after its modifiers and up before them.
  if (own) return press(own.keys);
  if (id === shortcuts.STAYS) {
    // Round the ring's middle, whole on the screen.
    if (document.activeElement !== typing) $('screen').focus();
    controls.show();
    const { style, offsetWidth: w, offsetHeight: h } = $('more'), [x, y] = menu.middle;
    const keep = (v, size, all) => `${Math.max(size / 2 + 8, Math.min(all - size / 2 - 8, v))}px`;
    return Object.assign(style, { left: keep(x, w, innerWidth), top: keep(y, h, innerHeight) });
  }
  if (id === 'pointer') {
    direct = !direct;
    localStorage.fingers = direct ? 'touch' : 'pointer';
  } else if (id === 'keyboard') document.activeElement === typing ? typing.blur() : typing.focus({ preventScroll: true });
  else if (id === 'dictate') flip('dictation');
  else if (id === 'fullScreen' || id === 'lockMouse') rows().find((r) => r.id === id)?.act();
  else {
    press(menu.keys(id, session?.state ?? {}));
    // What is searched for has to be typed.
    if (id === 'search' && touch()) {
      session?.worker.postMessage({ do: 'search' });
      typing.focus({ preventScroll: true });
    }
  }
}
// Spots the person took off the ring are in More, before its own rows.
const off = () => shortcuts.all(touch()).filter((id) => !onRing().includes(id) && !['fullScreen', 'lockMouse'].includes(id) && (touch() || id !== 'dictate')) // Without a touch screen that is at the foot.
  .map((id) => ({ id, title: face(id).title, act: () => act(id) }));
const steps = lesson();
const menu = quick({ spots: onRing, face, act, told: steps.told });
// The menu is the computer's: its own arrangement and shortcuts, without what does nothing there.
shortcuts.from(() => {
  const { state, name } = session ?? {};
  return {
    mac: state?.mac, kept: choices(name).bar, keep: (bar) => choose(name, { bar }),
    has: (id) => (id === 'dictate' ? !!state?.dictation : !['windows', 'search'].includes(id) || menu.keys(id, state ?? {}).length > 0),
  };
});
const edit = editor({ menu, face, touch, steps: () => steps.begin(true), pc: () => !session?.state?.mac, closed: () => $('screen').focus() });
function shut() {
  menu.close();
  controls.show(false);
  edit.close();
}
// Of a computer nobody chose for, as on every viewer (laminar_live::DEFAULT_SCREEN).
const SCREEN = 2;
function rows() {
  const { state = {}, name } = session ?? {}, { screen: wanted = SCREEN, monitor, limit = 0 } = choices(name);
  // Several monitors are choices of their own, 16 and up, the main one first.
  const { screens = [], monitors = [], further = [] } = state;
  // What the computer doesn't offer gives way to the first that it does.
  const screen = screens.length && !screens.some(([, v]) => v === wanted || (wanted === 1 && v > 15)) ? screens[0][1] : wanted;
  const shown = screen === 1 && monitors.length > 1 ? 16 + Math.max(0, monitors.indexOf(monitor)) : screen;
  const touch = document.body.classList.contains('touch'), set = (what) => (value) => {
    choose(name, { [what]: value });
    session?.again(false);
  };
  return [
    !touch && document.fullscreenEnabled && !fills() && { id: 'fullScreen', title: document.fullscreenElement ? T`Exit full screen` : T`Full screen`, key: 'F', act: fullScreen },
    !touch && document.exitPointerLock && {
      id: 'lockMouse', title: captured() ? T`Release mouse` : T`Lock mouse`, key: 'R',
      act: () => (captured() ? document.exitPointerLock() : lock().then(() => $('screen').focus())),
    },
    !touch && mac !== state.mac && {
      id: 'ctrlCommand', key: 'M', act: () => { release(); choose(name, { swap: !swaps() }); },
      title: mac ? swaps() ? T`Command as Windows key` : T`Command as Ctrl` : swaps() ? T`Ctrl as Control` : T`Ctrl as Command`,
    },
    {
      id: 'bandwidth', title: T`Bandwidth`, chosen: limit, act: set('limit'),
      options: [0, 50, 30, 20, 10, 5, 2].map((m) => [m ? T`Up to ${m} Mb/s` : T`Automatic`, m]),
    },
    !beside && screens.length > 1 && {
      id: 'screen', title: T`Screen`, chosen: shown, more: further.filter(([id]) => open(id)).length,
      // Then those that another window can show beside this one, each switched on and off.
      // Monitor values are positions. Keep the host's ID across a reorder.
      options: [...screens.map((s) => s[1] > 15 ? [...s, , monitors[s[1] - 16]] : s), ...(touch ? [] : further).map(([id, title]) => [title, id, , T`Also show in another window`, open(id)])], act: (value) => {
        if (typeof value === 'string') return turn(value);
        if (value > 15) choose(name, { monitor: monitors[value - 16] });
        set('screen')(value > 15 ? 1 : value);
      },
    },
    // The microphone for the apps there, chosen when connecting and kept.
    !beside && navigator.mediaDevices && {
      id: 'microphone', title: T`Microphone`, value: speak.mic ? T`On` : T`Off`, off: !state.mic, act: async () => {
        await flip('mic');
        choose(name, { mic: speak.mic });
      },
    },
    !beside && state.takesCopies && { id: 'sendFiles', title: T`Send photos or files`, act: () => { sending = session; $('files').click(); } },
    !touch && state.controlling && { id: 'sendKey', title: T`Send key`, options: kept(state), act: combination },
    !beside && {
      id: 'sound', title: T`Sound`, value: $('speaker').muted ? T`Off` : T`On`, act: () => {
        const on = $('speaker').muted;
        $('speaker').muted = !on;
        session?.worker.postMessage({ do: 'listen', on });
      },
    },
    { id: 'editBar', title: T`Edit quick menu`, act: () => edit.show() },
    { id: 'end', title: T`End session`, key: 'Q', act: quit },
  ].filter(Boolean);
}
// The microphone, for the host's apps and for its dictation, each while it is on.
const speak = voice({
  talk: (track) => session?.sender?.replaceTrack(track ?? null).catch(() => {}),
  // One session's words never reach the next: what is still being packed goes to the one it began in.
  to: () => session?.worker,
  say: (to, packet, voiced) => to?.postMessage({ do: 'say', packet, voiced }, [packet.buffer]),
  dictate: (to, on) => to?.postMessage({ do: 'dictate', on }),
  failed: (why) => { controls.say(why); speaking(); },
});
async function flip(what) {
  const { state = {}, name } = session ?? {}, on = !(what === 'mic' ? speak.mic : speak.dictating);
  if (!state[what]) return controls.say(what === 'mic' ? T`Virtual microphone isn’t available on ${name}` : T`Dictation isn’t available on ${name}.`);
  if (on && what === 'dictation' && (state.locked || !state.controlling)) return controls.say(T`Can’t dictate to ${name} right now.`);
  const done = speak.set(what, on);
  speaking();
  await done;
  speaking();
  // The browser's question about the microphone takes the focus. If it doesn't come back, nobody looks.
  if (speak.dictating) setTimeout(() => document.hasFocus() || unseen(), 1000);
}
const feet = () => [
  session?.state?.dictation && { key: 'D', title: speak.dictating ? T`Stop dictation` : T`Dictate`, act: () => flip('dictation') },
].filter(Boolean);
function speaking() {
  menu.draw();
  session?.worker?.postMessage({ do: 'mic', on: speak.mic });
  controls.draw?.();
  $('speaker').volume = speak.dictating ? 0 : 1; // Or the microphone hears the host.
}
// Never type unseen.
const unseen = () => { if (speak.listening) speak.set('dictation', false).then(speaking); };
addEventListener('blur', unseen);
const controls = panel(() => [...off(), ...rows()], feet, onRing);
// Two quick taps of Ctrl, or of Command on a Mac, with nothing in between. Each
// still reaches the host. While More is open its keys are the page's.
let tapped = -1, tapping = -1, escaped = false;
const OPENED = 'laminar.menu-opened'; // English
addEventListener('keydown', (e) => {
  if (!session?.shown) return;
  if (e.key === (mac ? 'Meta' : 'Control')) { // English
    if (!e.repeat) tapping = e.timeStamp;
    return;
  }
  tapping = tapped = -1;
  if (e.key === 'Escape' && !edit.open && !menu.waiting && !controls.open) { // English
    // It ends dictation. That press stays here, also while it is held down.
    if (!e.repeat) escaped = speak.dictating && !mods(e);
    if (!escaped) return;
    if (!e.repeat) speak.set('dictation', false).then(speaking);
    e.preventDefault();
    return e.stopPropagation();
  }
  if (!edit.open && !menu.waiting && !controls.open || e.key === 'Meta' || e.key === 'Control') return;
  if (edit.open) {
    // Nothing typed here is for the computer.
    if (edit.key(e)) e.preventDefault();
    return e.stopPropagation();
  }
  if (e.repeat && (e.key === 'Enter' || e.key === ' ')) { // English
    e.preventDefault();
    return e.stopPropagation();
  }
  if (menu.waiting && menu.key(e)) {
    if (controls.open) controls.light($('row-end'));
  } else {
    if (menu.waiting) menu.close();
    if (!controls.key(e)) return;
  }
  e.preventDefault();
  e.stopPropagation();
  if (!controls.open && !edit.open && document.activeElement !== typing) $('screen').focus();
}, true);
addEventListener('keyup', (e) => {
  if (!session?.shown || e.key !== (mac ? 'Meta' : 'Control') || tapping < 0) return; // English
  const quick = e.timeStamp - tapping < 300, twice = quick && tapped >= 0 && e.timeStamp - tapped < 300;
  [tapped, tapping] = [quick && !twice ? e.timeStamp : -1, -1];
  if (twice && !edit.open) setTimeout(() => { // Its own release goes first.
    release();
    if (menu.shown || controls.open) return shut();
    try { localStorage.setItem(OPENED, '1'); } catch {}
    controls.say('', 0);
    // A locked mouse would leave no pointer to choose with: the menu frees it.
    const locked = captured();
    if (locked) document.exitPointerLock();
    const [x, y] = !locked && mouse || [innerWidth / 2, innerHeight / 2];
    menu.open(x, y, Math.min(44, Math.max(32, Math.min(innerWidth, innerHeight) * 0.036)) / 40);
  });
}, true);
addEventListener('pointerdown', () => { tapping = tapped = -1; }, true);

// The list of hosts.
const names = (await (await fetch('/hosts')).text()).split('\n');
note(''); // It runs, so what the page says without this script is wrong.
const missing = ['RTCRtpScriptTransform', 'VideoDecoder', 'OffscreenCanvas'].filter((k) => !(k in globalThis));
const unable = !isSecureContext ? T`Open this page over HTTPS to see the computer’s screen.`
  : missing.length && T`This browser can’t play video from Laminar. Update your browser, or use the latest Chrome, Edge, Safari, or Firefox.`;
async function connect(index, person = true) {
  note(''); // Whatever ended the last session is old news.
  past.close();
  session?.end({});
  const name = names[index];
  // A second click, or one beside a link's own connect, would find the host
  // still busy with the first. `leave` gives the list back.
  $('hosts').inert = true;
  const known = await saved('readonly', (s) => s.get(name));
  // A first time: this page shows a code, and it is typed on the computer.
  // Only when someone asked: a tab the browser reopens must not bring a card
  // up there.
  if (!known && !person) return leave();
  $('shown').hidden = true;
  note(T`Connecting to ${name}…`);
  session = new Session(index, name, known, known ? undefined : 'new', person);
  // The address opens this computer again: after a reload, from a bookmark, on another device.
  if (!beside) history.replaceState(null, '', `#${encodeURIComponent(name)}`);
}
// A link such as https://…/#studio. A browser reopens its tabs by itself, so
// this alone never takes over from another device.
// The Sessions pages are links too, so the browser's own Back leads out of them.
async function linked() {
  const [computer, page, id] = location.hash.slice(1).split('/').map(decodeURIComponent);
  const name = computer.toLowerCase(), was = !$('past').hidden, here = location.hash;
  // A computer's own page lists only itself, and needs no name in the link.
  const i = !name && names.length === 1 ? 0 : names.findIndex((n) => n.toLowerCase() === name);
  if ((page || !name) && !$('view').hidden) {
    quit();
    history.replaceState(null, '', here || location.pathname);
    if (!page) return;
  }
  if (page === 'sessions' && i >= 0) {
    const known = await saved('readonly', (s) => s.get(names[i]));
    if (location.hash !== here) return;
    if (known) {
      list(names[i]);
      return past.show(names[i], known.vault, id);
    }
  }
  past.close();
  if (was) list();
  beside = page === 'beside' && i >= 0 ? id : undefined;
  if (beside) $('speaker').muted = true;
  if (i >= 0 && (!page || beside) && !(was && !name)) connect(i, false);
}
$('unpair').onclick = () => session?.end({});
$('ssh').textContent = T(SSH.title);
$('ssh').onclick = () => remote($('remote').hidden);
// The code typed over SSH, for a computer that nobody sits at.
function remote(open) {
  $('remote').hidden = !open;
  $('ssh').ariaExpanded = open;
  $('remote').replaceChildren(T(SSH.note), ...SSH.commands.map(([on, run]) => {
    const line = run.replace('{code}', $('digits').textContent);
    const row = Object.assign(document.createElement('p'), { textContent: on });
    const copy = Object.assign(document.createElement('button'), { textContent: T`Copy`, className: 'plain', ariaLabel: T`Copy the command for ${on}` });
    copy.onclick = () => navigator.clipboard.writeText(line).then(() => { copy.textContent = T`Copied`; }, () => getSelection().selectAllChildren(row.lastChild));
    const code = document.createElement('code');
    const at = line.indexOf('--');
    code.append(line.slice(0, at), Object.assign(document.createElement('span'), { textContent: line.slice(at) }));
    row.append(' ', copy, code);
    return row;
  }));
}
// Why there is nothing to hear, in the words every viewer has for it. Only
// looks: no microphone opens, and the browser asks nobody.
async function lacking() {
  const all = await navigator.mediaDevices?.enumerateDevices().catch(() => []);
  if (!all?.some((d) => d.kind === 'audioinput')) return T`No microphone found.`;
  const may = await navigator.permissions?.query({ name: 'microphone' }).catch(() => null);
  return may?.state === 'denied' ? T`Allow microphone access in the browser’s settings.` : '';
}
async function list(current) {
  const known = await saved('readonly', (s) => s.getAllKeys()), why = await lacking();
  $('hosts').replaceChildren(...names.map((name, i) => {
    const row = document.createElement('li');
    const open = Object.assign(document.createElement('button'), { onclick: () => connect(i) });
    // A computer, as on every viewer: its icon, with a green dot once paired.
    open.innerHTML = '<svg class="device" viewBox="0 0 20 20" aria-hidden="true"><rect x="2.5" y="3.5" width="15" height="10" rx="1.5"/><path d="M7 16.5h6M10 13.5v3"/></svg>';
    open.append(name);
    row.append(open);
    row.className = name === current ? 'current' : '';
    if (known.includes(name)) {
      open.classList.add('paired');
      // Its apps may hear this browser's microphone, only while one listens.
      // The browser asks at this click, not in the middle of a session.
      row.append(Object.assign(document.createElement('button'), {
        textContent: T`Use microphone`, role: 'switch', ariaChecked: !!choices(name).mic,
        onclick: async (e) => {
          const b = e.currentTarget, on = !choices(name).mic;
          if (on) {
            try {
              (await navigator.mediaDevices.getUserMedia({ audio: true })).getTracks().forEach((t) => t.stop());
            } catch {
              return list(current); // the line under it says why
            }
          }
          choose(name, { mic: on });
          b.ariaChecked = on;
        },
      }));
      row.append(Object.assign(document.createElement('button'), { textContent: T`Sessions`, onclick: () => past.open(name) }));
      row.append(Object.assign(document.createElement('button'), {
        textContent: T`Remove`,
        onclick: async () => {
          await saved('readwrite', (s) => s.delete(name));
          localStorage.removeItem(`computer ${name}`);
          list();
        },
      }));
      if (why) row.append(Object.assign(document.createElement('small'), { className: 'why', textContent: why }));
    } else {
      row.append(Object.assign(document.createElement('small'), { textContent: T`Not paired` }));
    }
    return row;
  }));
  if (!known.length && !$('note').textContent) note(T`The first time you connect, you’ll type a code on the computer.`);
}
if (unable) note(unable, true);
else list().then(() => $('hosts').inert || linked()); // A click can come first.
// Safari plays sound only from a tap or a key on, and so does Chrome after a reload.
const sounds = () => $('speaker').paused && $('speaker').srcObject && $('speaker').play().catch(() => {});
for (const type of ['touchend', 'pointerup', 'keydown']) addEventListener(type, sounds, true);
addEventListener('hashchange', linked);
// For the page's own tests.
globalThis.laminar = { act, face, get session() { return session; }, get mic() { return { on: speak.mic, used: speak.used }; } };
