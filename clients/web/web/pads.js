// Controllers. Browsers show one after its first button, and only to a page.
// `Pad` in core/live/src/game.rs has the order of the buttons.
const BITS = [0, 1, 2, 3, 4, 5, , , 13, 12, 6, 7, 8, 9, 10, 11, 14, 20];
const KINDS = [[/045e|xbox|xinput/i, 1], [/0ce6|0df2|dualsense/i, 2], [/28de|steam/i, 3], [/05c4|09cc|dualshock|wireless controller/i, 4]];
const stick = (v = 0) => Math.round(Math.max(-1, Math.min(1, v)) * 32767);

// Calls `send` with what `web_pad` takes, each time something changed.
export function pads(send, used = () => {}) {
  const last = [];
  let timer;
  function read() {
    // In another window, let go of everything.
    const here = document.hasFocus() && !document.hidden;
    const all = navigator.getGamepads().filter((p) => p?.connected && p.mapping === 'standard').slice(0, 4);
    for (let i = 0; i < Math.max(all.length, last.length); i++) {
      const p = all[i];
      let now = [i, 0, 0, 0, 0, 0, 0, 0, 0, 0];
      if (p) {
        const press = (n) => (here && p.buttons[n]?.value) || 0, axis = (n, by) => (here ? stick(by * p.axes[n]) : 0);
        const kind = KINDS.find(([name]) => name.test(p.id))?.[1] ?? 0;
        const buttons = BITS.reduce((bits, bit, n) => (here && p.buttons[n]?.pressed ? bits | 1 << bit : bits), 0);
        now = [i, p.vibrationActuator ? 7 : 3, kind, buttons, Math.round(press(6) * 255), Math.round(press(7) * 255),
          axis(0, 1), axis(1, -1), axis(2, 1), axis(3, -1)];
        if (buttons) used();
      }
      if (`${now}` === last[i]) continue;
      last[i] = `${now}`;
      send(now);
    }
    if (!all.length) {
      last.length = 0;
      stop();
    }
  }
  function stop() {
    clearInterval(timer);
    timer = undefined;
  }
  const start = () => { timer ??= setInterval(read, 4); };
  addEventListener('gamepadconnected', start);
  if (navigator.getGamepads?.().some(Boolean)) start();
  return {
    // A new session knows nothing yet.
    again() {
      last.length = 0;
      if (navigator.getGamepads?.().some(Boolean)) start();
    },
    rumble({ index, strength: [low, high, left, right], ms }) {
      const motor = navigator.getGamepads().filter((p) => p?.connected && p.mapping === 'standard')[index]?.vibrationActuator;
      if (!motor) return;
      const [strongMagnitude, weakMagnitude, leftTrigger, rightTrigger] = [low, high, left, right].map((v) => v / 255);
      if (!low && !high && !left && !right) return motor.reset();
      const how = (left || right) && motor.effects?.includes('trigger-rumble') ? 'trigger-rumble' : 'dual-rumble';
      motor.playEffect(how, { duration: ms || 255, strongMagnitude, weakMagnitude, leftTrigger, rightTrigger }).catch(() => {});
    },
  };
}
