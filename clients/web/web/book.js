// Reads the session logs for sessions.js, with the shared code of every viewer.
import { bytes, files, load, save, speak, start } from './system.js';
import { set } from './say.js';

const ready = start().then((wasm) => ({ wasm, book: wasm.book_new() }));
let turn = Promise.resolve();
async function ask(q) {
  const { wasm, book } = await ready;
  if (q.op !== 'part') await load(true);
  const request = new TextEncoder().encode(JSON.stringify(q));
  bytes(wasm.book_input(book, request.length), request.length).set(request);
  const at = wasm.book_ask(book);
  const reply = JSON.parse(new TextDecoder().decode(bytes(at, wasm.book_length(book))));
  if (reply.folder) {
    const all = [...files].filter(([name]) => name.startsWith(`${reply.folder}/`));
    reply.files = all.map(([name, f]) => [name.slice(reply.folder.length + 1), f.data.slice(0, f.size)]);
  }
  await save();
  return reply;
}
// One at a time, in order: a later one may read what this one changes.
onmessage = ({ data: { all, n, q } }) => {
  if (!q) {
    set(all);
    ready.then(() => speak(all));
    return;
  }
  turn = turn.then(() => ask(q)).catch((e) => ({ error: e.message })).then((reply) => postMessage({ n, reply }));
};
