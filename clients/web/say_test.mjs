// The page's texts in a language, with the cases every app has: node clients/web/say_test.mjs
import { readFileSync } from 'node:fs';
import { A, N, T, decimals, set } from './web/say.js';

let bad = 0;
const is = (got, want, why) => { if (got !== want) { bad++; console.error(`${why}: ${got} is not ${want}`); } };
const cases = JSON.parse(readFileSync(new URL('../../texts/counting.json', import.meta.url)));
for (const { why, said, ...all } of cases) {
  set(all);
  for (const [n, want] of said) is(N(n, A`1 file for ${'Sam'}`, A`${n} files for ${'Sam'}`), want, why);
}
const computers = (n) => N(n, A`${'Sam'} can use 1 computer`, A`${'Sam'} can use ${n} computers`);
set({ ...cases[0], texts: { '{} can use {} computers': { one: '{0} kann einen Computer benutzen', other: '{0} kann {1} Computer benutzen' } } });
is(computers(1), 'Sam kann einen Computer benutzen', 'a number that isn’t first');
is(computers(2), 'Sam kann 2 Computer benutzen', 'a number that isn’t first');
const { forms } = cases[0], name = 'Sam';
set({ forms, decimal: ',', texts: { 'Pair again': 'Neu koppeln', 'Pair with {}': 'Mit {0} koppeln', '{} to {}': '{1} ab {0}', '{} ms': 'ms' } });
is(T`Pair again`, 'Neu koppeln', 'without parts');
is(T('Pair again'), 'Neu koppeln', 'from the list all viewers have');
is(T`Pair with ${name}`, 'Mit Sam koppeln', 'with a part');
is(T`${1} to ${2}`, '2 ab 1', 'in another order');
is(T`${7} ms`, '7 ms', 'broken, so in English');
is(T`Not there ${1}`, 'Not there 1', 'missing, so in English');
is(T`toString`, 'toString', 'no text of its own');
is(decimals(2.5, 1), '2,5', 'a number');
set();
is(T`Pair with ${name}`, 'Pair with Sam', 'English');
is(decimals(2.5, 1), '2.5', 'a number in English');
console.log(bad ? `${bad} wrong` : 'ok');
process.exit(bad ? 1 : 0);
