// The shared viewer (laminar.wasm), the hardware decoder and the display.
import { bytes, load, save, speak, start } from './system.js';
import { T, set } from './say.js';

const post = (m, move = []) => postMessage(m, move);
const end = (e) => post({
  do: 'end', why: e.message, final: e.final, away: e.away,
  // web_step returns the translated text of laminar_live::ASKING.
  asking: e.message === T`The computer may be asking for permission. Someone there needs to respond.` && {
    delay: wasm.web_redial_asking_ms(), patience: wasm.web_redial_for_ms(),
  },
});

let wasm, w;
const loaded = start().then((e) => { wasm = e; });

const input = (...parts) => {
  const size = parts.reduce((n, p) => n + p.byteLength, 0);
  let at = wasm.web_input_buffer(w, size);
  for (const p of parts) {
    bytes(at, p.byteLength).set(new Uint8Array(p.buffer ?? p, p.byteOffset ?? 0, p.byteLength));
    at += p.byteLength;
  }
  return size;
};
const output = () => bytes(wasm.web_output(w), wasm.web_output_length(w));
const text = (b) => new TextDecoder().decode(b.slice());
const check = (rc) => {
  if (rc < 0) throw Object.assign(new Error(text(output())), { final: !!wasm.web_final(w) });
  return rc;
};

// Signalling: a stream of bytes, answered one record at a time.
let ws;
// What the session log says this runs in. Missing: keep no log.
let about, paired;
async function connect({ surface, sdp, code, vault, person, size, screen, monitor, beside, limit, url, window, log, again }) {
  about = log;
  paired = !!vault;
  await loaded;
  const [av1, hevc] = [await decodes('av01.0.13M.08'), await decodes('hvc1.1.6.L153.B0')];
  w = wasm.web_new(...size, screen, av1, false, limit, hevc);
  wasm.web_window(w, ...window);
  input(new TextEncoder().encode(monitor));
  check(wasm.web_monitor(w));
  gl = surface.getContext('webgl2', { alpha: false, antialias: false, depth: false, desynchronized: true });
  if (!gl) throw new Error(T`This browser can’t play the video. Turn on hardware acceleration in its settings, or try another browser.`);
  // A busy host first frees its session, or stores a new pairing, and then
  // asks for another dial.
  const until = performance.now() + 3000;
  const reach = async () => {
    for (;;) {
      try {
        // One more monitor waits on a port of its own, asked anew for every connect.
        if (beside && !/\/\d+\/\d+$/.test(url)) url += `/${await further(url, vault)}`;
        return await dial({ sdp, code, vault, person, url });
      } catch (e) {
        // It may still be closing this page's last session: after a reload, or
        // when the page dials again itself, and then a busy host is busy with us.
        if (!(e.unheard && paired || again) || e.final || performance.now() > until) throw e;
        await new Promise((done) => setTimeout(done, 30));
      }
    }
  };
  // A new pairing: a code of ours, typed on the computer. After a wrong one it
  // gets a new code, three in all.
  const showing = async () => {
    for (let n = 1; ; n++) {
      code = String(Math.floor(crypto.getRandomValues(new Uint32Array(1))[0] / 2 ** 32 * 1e4)).padStart(4, '0');
      post({ do: 'showing', code, again: n > 1 });
      try {
        return await reach();
      } catch (e) {
        if (!e.wrong) throw e;
        if (n === 3) throw Object.assign(new Error(T`The codes didn’t match. If you typed them correctly, someone may be intercepting the connection.`), { final: true });
      }
    }
  };
  const first = code === 'new' ? showing : reach;
  for (let tries = 0; !await (tries ? reach : first)(); tries++) {
    if (tries === 3) throw new Error(T`Couldn’t start the session. Try again in a moment.`);
    vault = output().slice();
    if (code) post({ do: 'save', vault });
    code = undefined;
    person = true;
    await new Promise((done) => setTimeout(done, 50));
  }
  display();
  post({ do: 'answer', sdp: text(output()), width, height });
  look();
}
// `read` takes that many bytes, `first` waits so long for one.
async function line(url, hint = '') {
  ws = new WebSocket(url);
  ws.binaryType = 'arraybuffer';
  let have = new Uint8Array(), wake, closed, heard;
  ws.onmessage = ({ data }) => {
    heard = true;
    have = new Uint8Array([...have, ...new Uint8Array(data)]);
    wake?.();
  };
  ws.onclose = () => { closed = true; wake?.(); };
  const read = async (n) => {
    while (have.length < n) {
      if (closed) throw Object.assign(new Error(`${T`Couldn’t connect to the computer.`}${hint}`), { unheard: !heard });
      await new Promise((done) => { wake = done; });
    }
    const out = have.slice(0, n);
    have = have.slice(n);
    return out;
  };
  const first = async (ms) => {
    have.length || await Promise.race([new Promise((done) => { wake = done; }), new Promise((done) => setTimeout(done, ms))]);
    return have[0];
  };
  await new Promise((done) => { ws.onopen = wake = done; });
  // Closed before it opened: the page's server couldn't reach the computer,
  // so there is no code to ask for (an old computer answers, then closes).
  // A paired one may be starting again, and is tried like any that doesn't answer.
  if (closed) throw Object.assign(new Error('can’t reach'), { final: !paired, unheard: true, away: true });
  return { read, first };
}
// One sealed record. The connection has nothing more to say then.
async function sealed(head, read) {
  const length = new DataView(head.buffer).getUint32(0);
  if (length > 65536) throw new Error(T`The computer sent an unexpected response. Try again.`);
  input(await read(length));
  ws.onclose = null;
  ws.close();
}
async function further(url, vault) {
  const { read } = await line(url);
  input(vault);
  check(wasm.web_beside(w));
  ws.send(output().slice());
  input(await read(33));
  check(wasm.web_offer(w));
  ws.send(output().slice());
  await sealed(await read(4), read);
  return check(wasm.web_port(w));
}
async function dial({ sdp, code, vault, person, url }) {
  const { read, first } = await line(url, code ? ` ${T`Make sure Laminar is open on the computer.`}` : '');
  const encode = (s) => new TextEncoder().encode(s);
  vault ??= new Uint8Array();
  code ??= '';
  check(wasm.web_start(w, input(vault, encode(code)) - code.length, person));
  ws.send(output().slice());
  const shown = code.length === 4;
  if (shown) {
    // One from before this just closes.
    const said = await read(1).catch(() => { throw Object.assign(new Error(T`Couldn’t pair. Laminar on the computer may need an update.`), { final: true }); });
    check(wasm.web_asked(w, said[0]));
    const answer = await first(185000);
    if (answer === undefined) throw Object.assign(new Error(T`No one typed the code on the computer in time. Try again.`), { final: true });
    if (answer === 45) throw Object.assign(new Error(T`Someone at the computer declined.`), { final: true });
  }
  input(await read(33), encode(sdp));
  // From here this code has met its one answer.
  const wrong = () => { throw Object.assign(new Error(T`That code didn’t match.`), { wrong: true }); };
  if (wasm.web_offer(w) < 0) shown ? wrong() : check(-1);
  ws.send(output().slice());
  const head = shown ? await read(4).catch(wrong) : await read(4);
  await sealed(head, read);
  return check(wasm.web_answer(w));
}

// Pictures arrive as audio packets that no audio decoder ever sees.
const arrived = [], rates = [];
let due;
const soon = new MessageChannel();
soon.port1.onmessage = () => { due = false; pump(); };
const wake = () => {
  if (!due) soon.port2.postMessage(due = true);
};
onrtctransform = async ({ transformer }) => {
  const reader = transformer.readable.getReader();
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    counts.packets++;
    counts.bytes += value.data.byteLength;
    arrived.push([false, value.getMetadata().sequenceNumber ?? counts.packets, value.data]);
    wake();
  }
};

const SILENCE = 5000;
let open = false, heard = 0, pumped = 0, timer, shown = false, told = 0, credentials = false, used, mic = false;
function pump() {
  if (!open) return;
  try {
    clearTimeout(timer);
    counts.steps++;
    // Ours are answered at least every two seconds, so silence means the host
    // is gone. A page that was itself suspended first gets time to catch up.
    const at = performance.now();
    if (arrived.length || !heard) heard = at;
    else if (at - pumped > 1000) heard = Math.max(heard, at - SILENCE + 2000);
    else if (at - heard > SILENCE) return stop(new Error(T`Connection lost.`), LOST);
    pumped = at;
    for (const [reliable, sequence, data] of arrived.splice(0)) {
      timed('receive', () => { input(data); check(wasm.web_receive(w, reliable, sequence)); });
    }
    // The engine holds the next picture until this one is taken, so decoded
    // video and the exact pixels around it always belong together.
    for (;;) {
      while (timed('step', () => check(wasm.web_step(w, buffered))) === 2);
      while (wasm.web_unit(w)) timed('submit', () => submit(output()));
      if (decoding.length || !timed('layers', () => check(wasm.web_frame(w)))) break;
      timed('draw', () => draw(output()));
      wasm.web_shown(w);
      if (!shown) post({ do: 'first' });
      shown = true;
    }
    clipboard();
    if (used !== (used = wasm.web_mic_use(w, mic))) post({ do: 'used', used: used < 0 ? undefined : !!used });
    for (let state; (state = wasm.web_heard(w));) post({ do: 'heard', state, words: text(output()) });
    if (check(wasm.web_pads(w))) {
      const b = output();
      for (let i = 0; i < b.length; i += 6) post({ do: 'rumble', index: b[i], strength: [...b.subarray(i + 1, i + 5)], ms: b[i + 5] });
    }
    send();
    if (touching) look();
    if (wasm.web_cursor(w)) cursor(output().slice());
    if (!credentials && check(wasm.web_credentials(w))) {
      credentials = true;
      post({ do: 'save', vault: output().slice() });
      if (!paired) record();
    }
    const now = performance.now();
    if (now > told + 500) {
      check(wasm.web_status(w));
      const status = JSON.parse(text(output())), { presented } = status, { bytes } = counts;
      // Over the last second, so that the numbers can be read.
      rates.push({ now, presented, bytes });
      while (now - rates[0].now > 1300) rates.shift();
      const per = (k) => (rates.length > 1 ? (rates.at(-1)[k] - rates[0][k]) * 1000 / (now - rates[0].now) : 0);
      Object.assign(status, { fps: per('presented'), mbps: per('bytes') * 8 / 1e6 });
      told = now;
      post({ do: 'status', status: { ...status, ...counts } });
    }
    timer = setTimeout(pump, Math.max(1, wasm.web_wait(w)));
  } catch (e) {
    stop(e);
  }
}
// The session's numbers for each second, kept in this browser. The log names
// the computer it is with by its pairing, so it starts once that is saved.
let recording;
const record = () => about && load().then(() => {
  if (!open) return;
  input(new TextEncoder().encode(about));
  check(wasm.web_log(w));
  recording = setInterval(save, 5000);
  save();
}).catch((e) => console.warn(`session log: ${e.message}`));
// Why it ended, as `web_ended` counts.
const [HERE, LOST, THERE] = [0, 1, 2];
function recorded(why) {
  if (!recording) return;
  clearInterval(recording);
  recording = undefined;
  wasm.web_ended(w, why);
  return save();
}
// Where the picture goes in the window. The pointer matters only to fingers.
let touching = false, ticking;
function look() {
  if (wasm.web_view(w)) post({ do: 'view', place: [...new Float32Array(output().slice().buffer)] });
}
const seconds = () => (performance.timeOrigin + performance.now()) / 1000;
function touch({ kind, points, at, direct, modifiers }) {
  if (!open) return;
  touching = true;
  clearTimeout(ticking);
  input(new Float64Array(points));
  check(wasm.web_touch(w, kind, at, direct, modifiers));
  for (const button of output().slice()) post({ do: 'pulse', button });
  const next = wasm.web_touch_next(w, at);
  if (next >= 0) {
    const tick = () => guard(() => touch({ kind: 4, points: [], at: seconds(), direct, modifiers }));
    ticking = setTimeout(tick, Math.max(0, next - seconds()) * 1000);
  }
  look();
  pump();
}
function guard(f) {
  try {
    f();
  } catch (e) {
    stop(e);
  }
}
// The clipboard and files, as `web_clip` numbers its steps. A file is only
// offered: the parts the host asks for are read when it does.
const offers = new Map();
let saving;
function clipboard() {
  for (let kind; (kind = wasm.web_clip(w));) {
    const b = output().slice();
    if (kind === 1) post({ do: 'copied', text: text(b) });
    else if (kind === 2) post({ do: 'copied', image: new Blob([b], { type: 'image/png' }) });
    else if (kind === 3) read(JSON.parse(text(b)));
    else if (kind === 4) saving = { name: text(b), blob: new Blob(), parts: [], size: 0 };
    else if (kind === 5) {
      saving.parts.push(b);
      // The browser can put a Blob on the disk.
      if ((saving.size += b.length) > 16 << 20) gather();
    } else if (kind === 6) {
      gather();
      const words = new Uint32Array(b.buffer), all = [];
      let at = 0;
      for (let i = 0; i < words.length; i += 2) {
        all.push(saving.blob.slice(at, words[i]), words.slice(i + 1, i + 2));
        at = words[i] + 4;
      }
      post({ do: 'saved', name: saving.name, file: new Blob([...all, saving.blob.slice(at)]) });
      saving = undefined;
    } else {
      saving = undefined;
      post({ do: 'unsaved', why: text(b) });
    }
  }
}
function gather() {
  saving.blob = new Blob([saving.blob, ...saving.parts]);
  Object.assign(saving, { parts: [], size: 0 });
}
async function read({ mark, offer, from, length }) {
  const part = await offers.get(offer)?.slice(from, from + length).arrayBuffer().catch(() => {});
  if (!open) return;
  if (part) input(part);
  wasm.web_read(w, mark, !!part);
  wake();
}
function give({ text: words, image, files, paste }) {
  if (words !== undefined) input(new TextEncoder().encode(words));
  else if (image) input(image);
  else input(new TextEncoder().encode(JSON.stringify(files.map(({ file, ...about }) => about))));
  const id = wasm.web_copied(w, words !== undefined ? 1 : image ? 2 : 3, paste);
  if (id) offers.set(id, new Blob(files.flatMap((f) => f.file ?? [])));
  // A few older ones, for pastes that still go on.
  for (const old of [...offers.keys()].slice(0, -3)) offers.delete(old);
  wake();
}
// Bytes still waiting in the ordered channel. Optional messages wait for zero.
let buffered = 0;
function send() {
  const control = [], media = [];
  for (let kind; (kind = wasm.web_send(w));) (kind === 2 ? control : media).push(output().slice().buffer);
  if (!control.length && !media.length) return;
  counts.sent += media.length;
  post({ do: 'send', control, media }, [...control, ...media]);
}
function stop(e, why = HERE) {
  if (!open) return;
  open = false;
  recorded(why);
  clearTimeout(timer);
  console.warn(e.message);
  end(e);
}

// Decoding.
const decodes = async (codec, more = {}) => {
  try {
    return (await VideoDecoder.isConfigSupported({ codec, hardwareAcceleration: 'prefer-hardware', ...more })).supported;
  } catch {
    return false;
  }
};
const hex = (n) => n.toString(16).padStart(2, '0').toUpperCase();
function name(tag, c) {
  if (tag === 1) return `avc1.${hex(c[1])}${hex(c[2])}${hex(c[3])}`;
  if (tag === 3) return `av01.${c[1] >> 5}.${String(c[1] & 31).padStart(2, '0')}${c[2] >> 7 ? 'H' : 'M'}.${c[2] >> 6 & 1 ? 10 : '08'}`;
  let flags = new DataView(c.buffer, c.byteOffset).getUint32(2), compatible = 0;
  for (let i = 0; i < 32; i++) compatible = (compatible << 1 | flags >>> i & 1) >>> 0;
  const limits = [...c.subarray(6, 12)];
  while (limits.at(-1) === 0) limits.pop();
  return ['hvc1', `${['', 'A', 'B', 'C'][c[1] >> 6]}${c[1] & 31}`, compatible.toString(16).toUpperCase(),
    `${c[1] & 32 ? 'H' : 'L'}${c[12]}`, ...limits.map((n) => n.toString(16).toUpperCase())].join('.');
}
const refused = (e) => tagged === 2 && !counts.decoded
  ? `${T`This browser can’t play the video from this computer.`} ${/Firefox/.test(navigator.userAgent)
    ? T`Try Chrome, Edge, or Safari instead.` : T`Try another browser or device.`}`
  : `${T`Couldn’t play the video.`} ${e.message}`;
let decoder, tagged, config = '';
const spent = { receive: 0, step: 0, submit: 0, layers: 0, draw: 0, movie: 0 };
const timed = (k, f) => { const t = performance.now(); try { return f(); } finally { spent[k] += performance.now() - t; } };
const decoding = [], counts = { spent, decoded: 0, decodeMs: 0, codec: '', packets: 0, bytes: 0, sent: 0, steps: 0 };
function submit(b) {
  const word = (i) => new DataView(b.buffer, b.byteOffset).getUint32(i * 4, true);
  let at = 36;
  const take = (n) => b.slice(at, at += n);
  const picture = { coded: [word(0), word(1)], to: [2, 3, 4, 5].map(word), at: performance.now(), patches: [] };
  picture.map = take(word(6));
  for (let i = 0; i < word(7); i++) {
    const r = new DataView(b.buffer, b.byteOffset + at);
    const [x, y, wide, high] = [0, 4, 8, 12].map((o) => r.getUint32(o, true));
    at += 16;
    picture.patches.push([x, y, wide, high, swizzle(take(wide * high * 4))]);
  }
  const unit = take(word(8)), tag = unit[0];
  const n = tag ? unit[1] << 8 | unit[2] : 0, head = tag ? 3 : 1;
  if (tag) {
    const description = unit.slice(head, head + n), key = `${tag},${picture.coded},${description}`;
    if (key !== config) {
      [config, tagged] = [key, tag];
      counts.codec = name(tag, description);
      decoder ??= new VideoDecoder({ output: decoded, error: (e) => stop(new Error(refused(e))) });
      decoder.configure({
        codec: counts.codec, description, codedWidth: picture.coded[0], codedHeight: picture.coded[1],
        // What every host codes. Unnamed, a browser takes a small picture for BT.601.
        colorSpace: { primaries: 'bt709', transfer: 'bt709', matrix: 'bt709', fullRange: false },
        // H.264 is for browsers without the rest, some of which have it in software only.
        optimizeForLatency: true, hardwareAcceleration: tag === 1 ? 'no-preference' : 'prefer-hardware',
      });
    }
  }
  if (!decoder) throw new Error(T`Couldn’t start the video.`);
  decoding.push(picture);
  decoder.decode(new EncodedVideoChunk({
    type: tag ? 'key' : 'delta', timestamp: counts.decoded + decoding.length, data: unit.subarray(head + n),
  }));
}
function decoded(frame) {
  const picture = decoding.shift();
  counts.decoded++;
  counts.decodeMs = performance.now() - picture.at;
  timed('movie', () => movie(frame, picture));
  frame.close();
  wake();
}

// The display. Video goes into one persistent plane, as in the Windows
// viewer. The exact pixels are laid over it in the same draw, at the host's
// own resolution, so there is no seam to see.
let gl, width, height, exact, plane, target, video, paste, compose;
const swizzle = (p) => {
  for (let i = 0; i < p.length; i += 4) [p[i], p[i + 2]] = [p[i + 2], p[i]];
  return p;
};
function program(fragment) {
  const p = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, 'void main() { gl_Position = vec4(vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4. - 1., 0, 1); }'],
    [gl.FRAGMENT_SHADER, `precision highp float; precision highp int; precision highp sampler2D; out vec4 color; ${fragment}`],
  ]) {
    const s = gl.createShader(type);
    gl.shaderSource(s, `#version 300 es\n${source}`);
    gl.compileShader(s);
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(T`This browser can’t play video from Laminar. Try another browser or device.`);
  return p;
}
function texture(filter, sized = true) {
  const t = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, t);
  for (const k of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, k, filter);
  for (const k of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, k, gl.CLAMP_TO_EDGE);
  if (sized) gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, width, height);
  return t;
}
function display() {
  width = wasm.web_width(w);
  height = wasm.web_height(w);
  Object.assign(gl.canvas, { width, height });
  exact = texture(gl.NEAREST);
  plane = texture(gl.NEAREST);
  video = texture(gl.LINEAR, false);
  target = gl.createFramebuffer();
  gl.bindFramebuffer(gl.FRAMEBUFFER, target);
  gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, plane, 0);
  paste = program('uniform sampler2D from; uniform vec4 to; void main() { color = texture(from, (gl_FragCoord.xy - to.xy) / to.zw); }');
  // Exact pixels are BGRA. They are transparent where video shows.
  compose = program(`uniform sampler2D exact, plane; uniform int height;
    void main() {
      ivec2 p = ivec2(gl_FragCoord.x, height - 1 - int(gl_FragCoord.y));
      vec4 e = texelFetch(exact, p, 0).bgra;
      color = vec4(e.a == 0. ? texelFetch(plane, p, 0).rgb : e.rgb, 1);
    }`);
}
function movie(frame, { to, map, patches }) {
  gl.bindFramebuffer(gl.FRAMEBUFFER, target);
  gl.viewport(0, 0, width, height);
  gl.bindTexture(gl.TEXTURE_2D, video);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, frame);
  gl.useProgram(paste);
  gl.uniform4f(gl.getUniformLocation(paste, 'to'), ...to);
  gl.enable(gl.SCISSOR_TEST);
  const columns = Math.ceil(width / 64), rows = Math.ceil(height / 64);
  const selected = (i) => map[i >> 3] >> (i & 7) & 1;
  for (let y = 0; y < rows; y++) {
    for (let x = 0, from; x < columns; x++) {
      if (!selected(y * columns + x)) continue;
      for (from = x; x < columns && selected(y * columns + x); x++);
      gl.scissor(from * 64, y * 64, (x - from) * 64, 64);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
  }
  gl.disable(gl.SCISSOR_TEST);
  gl.bindTexture(gl.TEXTURE_2D, plane);
  for (const [x, y, wide, high, pixels] of patches)
    gl.texSubImage2D(gl.TEXTURE_2D, 0, x, y, wide, high, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
}
function draw(changes) {
  const base = bytes(wasm.web_base(w), width * height * 4);
  const list = new DataView(changes.buffer, changes.byteOffset, changes.byteLength);
  gl.activeTexture(gl.TEXTURE1);
  gl.bindTexture(gl.TEXTURE_2D, plane);
  gl.activeTexture(gl.TEXTURE0);
  gl.bindTexture(gl.TEXTURE_2D, exact);
  gl.pixelStorei(gl.UNPACK_ROW_LENGTH, width);
  for (let i = 0; i < changes.length; i += 16) {
    const [x, y, wide, high] = [0, 4, 8, 12].map((o) => list.getUint32(i + o, true));
    gl.texSubImage2D(gl.TEXTURE_2D, 0, x, y, wide, high, gl.RGBA, gl.UNSIGNED_BYTE, base, (y * width + x) * 4);
  }
  gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 0);
  present();
}
function present() {
  gl.bindFramebuffer(gl.FRAMEBUFFER, null);
  gl.viewport(0, 0, width, height);
  gl.useProgram(compose);
  gl.uniform1i(gl.getUniformLocation(compose, 'plane'), 1);
  gl.uniform1i(gl.getUniformLocation(compose, 'height'), height);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
}
async function cursor(b) {
  const [wide, high, x, y, desktop] = new Uint32Array(b.buffer, 0, 6);
  const pixels = swizzle(b.subarray(24));
  // The host sends premultiplied color. ImageData holds plain color.
  for (let i = 0; i < pixels.length; i += 4)
    for (let k = i; pixels[i + 3] && k < i + 3; k++) pixels[k] = Math.min(255, pixels[k] * 255 / pixels[i + 3]);
  const canvas = new OffscreenCanvas(wide, high);
  canvas.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(pixels), wide, high), 0, 0);
  const png = new Uint8Array(await (await canvas.convertToBlob()).arrayBuffer());
  post({ do: 'cursor', url: `data:image/png;base64,${btoa(String.fromCharCode(...png))}`, x, y, size: wide, wide: desktop, held: wide * high === 1 && !pixels[3] });
}

onmessage = ({ data: m }) => {
  switch (m.do) {
    case 'texts':
      set(m.all);
      return loaded.then(() => speak(m.all));
    case 'start': return connect(m).catch(end);
    case 'open':
      open = true;
      check(wasm.web_open(w));
      if (paired) record();
      return pump();
    case 'control':
      counts.bytes += m.data.byteLength;
      arrived.push([true, 0, m.data]);
      return wake();
    case 'closed':
      // The host's reason may still be waiting in `arrived`.
      pump();
      recorded(THERE);
      return end(new Error(T`The connection closed.`));
    case 'buffered': buffered = m.n; return wake();
    case 'input':
      if (!open) return;
      return guard(() => {
        check(wasm.web_input(w, ...m.a));
        pump();
      });
    case 'pad':
      if (!open) return;
      return guard(() => {
        wasm.web_pad(w, ...m.a);
        pump();
      });
    case 'touch': return guard(() => touch(m));
    case 'lend': return open && guard(() => { check(wasm.web_lend(w, m.key, m.on, m.modifiers)); pump(); });
    case 'window':
      if (!wasm || !w) return;
      wasm.web_window(w, ...m.window);
      if (width) look();
      return;
    case 'search':
      if (!open) return;
      wasm.web_look_at_search(w);
      if (width) look();
      return;
    case 'copied': return open && give(m);
    case 'files':
      if (open && !m.save) wasm.web_cancel(w);
      // Refused if others were copied since: the session goes on.
      else if (open && wasm.web_save(w, m.save) < 0) post({ do: 'unsaved', why: text(output()) });
      return wake();
    case 'dictate': return open && guard(() => { check(wasm.web_dictate(w, m.on)); pump(); });
    case 'say':
      return open && guard(() => {
        input(m.packet);
        check(wasm.web_say(w, m.voiced));
        wake();
      });
    case 'mic': return void (mic = m.on);
    case 'listen': return open && guard(() => { check(wasm.web_listen(w, m.on)); wake(); });
    case 'close':
      if (open) {
        open = false;
        wasm.web_close(w, !!m.resizing);
        send();
      }
      ws?.close();
      return Promise.resolve(recorded(m.lost ? LOST : HERE)).then(save).then(() => post({ do: 'closed' }));
    case 'pixels': {
      // For the page's tests: what the display holds right now.
      const pixels = new Uint8Array(width * height * 4);
      present();
      gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
      return post({ do: 'pixels', pixels, width, height });
    }
  }
};
