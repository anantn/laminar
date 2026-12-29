// Exercise the real retry timer and picture handler without a browser or a host.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const main = readFileSync(new URL('web/main.js', import.meta.url), 'utf8');
let time = 0, dials = 0;
const el = { view: { hidden: true }, screen: { replaceWith() {}, cloneNode() {}, focus() {} } };
const $ = id => el[id] ??= {};
const context = vm.createContext({
  $, T: String.raw, Date: { now: () => time }, document: {}, typing: {}, LOST: 'lost',
  Session: function() { dials++; }, speak: { set() {} }, release() {}, copies() {},
  controllers: { again() {} }, layout() {}, fit() {},
  setTimeout: (f, ms) => ({ f, ms }), setInterval: (f, ms) => ({ f, ms }), clearTimeout() {}, clearInterval() {},
  leave() { assert.fail('left the session'); },
});
const run = code => vm.runInContext(code, context);
const part = (from, to) => main.slice(main.indexOf(from), main.indexOf(to));
run('let session; const {end, first} = ({' + part('  end({ why', '  input(kind') + ',' +
    part('  first() {', '  clearAdmin() {') + '});' + part('function permissionNotice', 'function leave(') +
    part("$('again').onclick", "$('back').onclick"));
function refuse() {
  run(`session = {index:1, name:"Workshop", known:{}, clearAdmin(){}, worker:{postMessage(){}}};
       end.call(session, {why:"refused", asking:{delay:2000, patience:60000}})`);
  assert.equal(el.view.hidden, false);
  assert.equal(el.trying.textContent, 'Workshop is asking for permission');
  assert.equal(el.why.textContent, 'Someone needs to respond at Workshop.');
  assert.equal(run('away.timer.ms'), 2000);
}
refuse();
time = 500;
run('again()');
assert.equal(dials, 0);
time = 2000;
run('away.timer.f()');
assert.equal(dials, 1);
time = 2500;
refuse();
assert.equal(run('away.since'), 0);
time = 15000;
run('waiting()');
assert.equal(el.away.className, '');
time = 60000;
refuse();
assert.equal(el.away.className, 'lost');
time += 2000;
run('away.timer.f()');
assert.equal(dials, 2);
el.again.onclick();
assert.equal(dials, 2);
assert.equal(el.away.className, 'lost');
refuse();
assert.equal(run('away.since'), 0);
time += 2000;
run('away.timer.f(); first.call(Object.assign(session, {worker:{postMessage(){}}}))');
assert.equal(el.away.hidden, true);
assert.equal(run('away'), undefined);
refuse();
time += 65000;
run('retry(away, LOST, false)');
assert.equal(run('away.since'), time);
assert.equal(run('away.timer.ms'), 500);
assert.equal(el.away.className, '');
