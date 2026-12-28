// The microphone: for the host's apps (docs/microphone.md) and for its dictation
// (docs/dictation.md), each with its own switch. For the apps it is open only
// while the switch is on and one of them listens, for dictation while that is on.
import { T } from './say.js';
const SOUND = { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true };

// `talk(track)` sends this track to the host's apps, or nothing. `say(packet,
// voiced)` gets 20 ms of speech in Opus. `dictate(on)` is the host's to know.
// Both get `to()` first, as it was when that dictation began.
export function voice({ talk, to, say, dictate, failed }) {
  const on = new Set();
  let used; // Whether an app there listens. Undefined: that host can't tell.
  const heard = () => on.has('mic') && used !== false, needed = () => heard() || on.has('dictation');
  let opening, stream, tap;
  const self = {
    get mic() { return on.has('mic'); },
    get dictating() { return on.has('dictation'); },
    get listening() { return !!tap; },
    // What the host's apps hear now.
    get track() { return heard() ? stream?.getAudioTracks()[0] : undefined; },
    get used() { return used; },
    set used(now) {
      if (now === used) return;
      used = now;
      settle();
    },
    async set(what, wanted) {
      if (wanted === on.has(what)) return;
      on[wanted ? 'add' : 'delete'](what);
      // The browser asks its person now, at the click, not in the middle of
      // whatever they do when an app there begins to listen.
      const ask = wanted && !needed() && !await allowed();
      await settle(ask && on.has(what));
    },
    stop() {
      on.clear();
      used = opening = undefined;
      apply();
    },
  };
  // Open it, or close it. With `ask` it opens for a moment though nobody listens.
  async function settle(ask) {
    if (!needed() && !ask) opening = undefined;
    else if (!opening) {
      const mine = opening = navigator.mediaDevices.getUserMedia({ audio: SOUND });
      try {
        const got = await mine;
        // Switched off while the browser still asked.
        if (opening !== mine) return got.getTracks().forEach((t) => t.stop());
        stream = got;
        stream.getAudioTracks()[0].onended = () => { self.stop(); failed(T`The microphone was disconnected.`); };
      } catch (e) {
        if (opening !== mine) return;
        self.stop();
        return failed(e.name === 'NotAllowedError' ? T`Can’t use the microphone. Check microphone access in your browser.`
          : e.name === 'NotFoundError' ? T`Couldn’t find a microphone on this device.` : T`Microphone unavailable: ${e.message}`);
      }
    } else await opening.catch(() => {});
    if (!needed()) opening = undefined;
    apply();
  }
  function apply() {
    talk(self.track);
    if (stream && self.dictating && !tap) {
      const at = to(), broken = (e) => {
        if (!self.dictating) return;
        self.set('dictation', false);
        failed(T`Microphone unavailable: ${e.message}`);
      };
      try {
        tap = listen(stream, say.bind(null, at), dictate.bind(null, at), broken);
      } catch (e) { broken(e); } // A browser without the encoder.
    } else if (tap && !self.dictating) {
      tap.end();
      tap = undefined;
    }
    if (opening) return;
    stream?.getTracks().forEach((t) => t.stop());
    stream = undefined;
  }
  return self;
}
const allowed = () => navigator.permissions?.query({ name: 'microphone' }).then((p) => p.state === 'granted', () => false) ?? false;
// Speech for the recognizer. The last word goes ahead of the end.
function listen(stream, say, dictate, broken) {
  if (!globalThis.AudioEncoder) throw new Error('AudioEncoder');
  const context = new AudioContext({ sampleRate: 48000 }), loud = [];
  let at = 0;
  const encoder = new AudioEncoder({
    output: (chunk) => {
      const packet = new Uint8Array(chunk.byteLength);
      chunk.copyTo(packet);
      say(packet, loud.shift() ?? false);
    },
    error: broken,
  });
  try {
    encoder.configure({
      codec: 'opus', sampleRate: 48000, numberOfChannels: 1, bitrate: 32000,
      opus: { application: 'voip', frameDuration: 20000 },
    });
  } catch (e) {
    context.close();
    throw e;
  }
  dictate(true);
  const ready = context.audioWorklet.addModule('tap.js').then(() => {
    if (context.state === 'closed') return;
    const node = new AudioWorkletNode(context, 'tap', { numberOfOutputs: 0, channelCount: 1, channelCountMode: 'explicit' });
    node.port.onmessage = ({ data }) => {
      if (encoder.state !== 'configured') return;
      // About -40 dBFS, as dictate.rs has it.
      loud.push(data.reduce((sum, v) => sum + v * v, 0) > 1e-4 * data.length);
      encoder.encode(new AudioData({ format: 'f32', sampleRate: 48000, numberOfFrames: data.length, numberOfChannels: 1, timestamp: at, data }));
      at += 20000;
    };
    context.createMediaStreamSource(stream).connect(node);
  });
  ready.catch(broken);
  return {
    async end() {
      await ready.catch(() => {});
      context.close();
      await encoder.flush().catch(() => {});
      if (encoder.state !== 'closed') encoder.close();
      dictate(false);
    },
  };
}
