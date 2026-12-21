// KeyboardEvent.code to USB HID usage, the same numbers native viewers send.
const usage = {
  Enter: 40, Escape: 41, Backspace: 42, Tab: 43, Space: 44, Minus: 45, Equal: 46,
  BracketLeft: 47, BracketRight: 48, Backslash: 49, IntlHash: 50, Semicolon: 51, Quote: 52,
  Backquote: 53, Comma: 54, Period: 55, Slash: 56, CapsLock: 57, PrintScreen: 70,
  ScrollLock: 71, Pause: 72, Insert: 73, Home: 74, PageUp: 75, Delete: 76, End: 77,
  PageDown: 78, ArrowRight: 79, ArrowLeft: 80, ArrowDown: 81, ArrowUp: 82, NumLock: 83,
  NumpadDivide: 84, NumpadMultiply: 85, NumpadSubtract: 86, NumpadAdd: 87, NumpadEnter: 88,
  Numpad0: 98, NumpadDecimal: 99, IntlBackslash: 100, NumpadEqual: 103,
  ControlLeft: 224, ShiftLeft: 225, AltLeft: 226, MetaLeft: 227,
  ControlRight: 228, ShiftRight: 229, AltRight: 230, MetaRight: 231,
};
for (let i = 0; i < 26; i++) usage[`Key${String.fromCharCode(65 + i)}`] = 4 + i;
for (let i = 1; i <= 9; i++) {
  usage[`Digit${i}`] = 29 + i;
  usage[`Numpad${i}`] = 88 + i;
}
usage.Digit0 = 39;
for (let i = 1; i <= 12; i++) usage[`F${i}`] = 57 + i;
for (let i = 13; i <= 20; i++) usage[`F${i}`] = 91 + i;
export { usage };
export const modifiers = (e) => e.metaKey | e.altKey << 1 | e.ctrlKey << 2 | e.shiftKey << 3;
