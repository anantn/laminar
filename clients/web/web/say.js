// Texts in the person's language. The English text is the key, so the code says
// what it shows. A text that is missing or broken shows in English.
// core/live/src/texts.rs is the same for what
// the shared viewer says, with the same files, which tools/texts.py writes.
// clients/web/say_test.mjs tries it with texts/counting.json, as every app does.

// The language's texts by key, with {} for each part. Empty is English.
let texts = {}, decimal = '.';
// Which form a number takes: a letter for each of 0 to 99, then for 100 to 199,
// which stand for every larger number with the same last two digits.
let forms = '';
const SPARE = /\{(\w+)\}/g;

// Once, before the first text shows. Each worker has to hear it too.
export let language;
export function set(all) {
  language = all?.forms?.length === 200 && typeof all.texts === 'object' ? all : undefined;
  ({ texts = {}, forms = '', decimal = '.' } = language ?? {});
}
set(globalThis.texts); // There is no language yet but a made-up one, for pictures.

const known = (key) => (Object.hasOwn(texts, key) ? texts[key] : undefined);
const fill = (text, values) => text.replace(SPARE, (_, i) => values[i]);
function translated({ parts, values }, n) {
  let own = known(parts.join('{}'));
  const number = values.indexOf(n);
  // Whether it has all parts of the English. "One" may leave the number out,
  // but only where it is no other number, as 0 or 21.
  const whole = (words, one) => {
    if (typeof words !== 'string') return false;
    const used = new Set([...words.matchAll(SPARE)].map((m) => +m[1]));
    return [...used].every((i) => i in values) && values.every((_, i) => used.has(i) || (one && i === number));
  };
  if (typeof own === 'object') {
    const only = forms.indexOf('1') === 1 && forms.lastIndexOf('1') === 1;
    if (!own.other || !Object.entries(own).every(([form, words]) => whole(words, only && form === 'one'))) return;
    const form = { 1: 'one', f: 'few', m: 'many' }[n === undefined ? 'o' : forms[n < 100 ? Math.max(n, 0) : 100 + n % 100]];
    own = own[form] ?? own.other;
  } else if (!whole(own)) return;
  return fill(own, values);
}
const english = ({ parts, values }) => String.raw({ raw: parts }, ...values);

// A text: T`Pair again`, or with parts: T`Pair with ${name}`. A part is a name or
// a number, never a piece of a sentence. T(text) is for one that comes from the
// list every viewer has (clients/icons/icons.json).
export const T = (parts, ...values) => {
  const text = { parts: typeof parts === 'string' ? [parts] : parts, values };
  return translated(text) ?? english(text);
};
// For a number of things, with a whole sentence for 1 and for every other number,
// which is the key: N(n, A`1 device`, A`${n} devices`).
export const A = (parts, ...values) => ({ parts, values });
export const N = (n, one, many) => translated(many, n) ?? english(n === 1 ? one : many);
// A number with this many decimals, written as the language does.
export const decimals = (value, places) => value.toFixed(places).replace('.', decimal);

// What the page has from the start: its texts, and those for screen readers.
export function page() {
  if (!language) return;
  const all = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (all.nextNode()) {
    const at = all.currentNode, text = at.data.trim().replace(/\s+/g, ' ');
    if (known(text)) at.data = at.data.replace(at.data.trim(), T(text));
  }
  for (const name of ['aria-label', 'title', 'placeholder'])
    for (const e of document.querySelectorAll(`[${name}]`)) e.setAttribute(name, T(e.getAttribute(name)));
}
