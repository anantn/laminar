// The system calls that Rust's standard library makes in laminar.wasm. Files
// live in memory under /logs, and `save` keeps them in this browser.
let wasm, log = '';
export const bytes = (at, n) => new Uint8Array(wasm.memory.buffer, at, n);
const view = () => new DataView(wasm.memory.buffer);
const string = (at, n) => new TextDecoder().decode(bytes(at, n));
// Uptime zero would read as "never" in the shared code.
const clock = () => BigInt(Math.round((performance.now() + 1e6) * 1e6));

const [OK, BADF, EXIST, IO, NOENT, NOSYS, NOTEMPTY] = [0, 8, 20, 29, 44, 52, 55];
const [DIRECTORY, FILE] = [3, 4], ROOT = 3;
// Name: {data, size, time}. `data` is missing until `load` reads it.
export const files = new Map();
const folders = new Set(['']);
const open = new Map([[ROOT, { folder: '' }]]);
// What `save` has yet to write: {name, make, gone, at, data, time}.
let journal = [];

function note(name, change) {
  const last = journal.at(-1), time = Date.now();
  // A log mostly grows, so its rows join into one write.
  if (change.data && last?.name === name && last.data && last.at !== undefined && last.at + last.data.length === change.at) {
    const data = new Uint8Array(last.data.length + change.data.length);
    data.set(last.data);
    data.set(change.data, last.data.length);
    return Object.assign(last, { data, time });
  }
  journal.push({ name, time, ...change });
}
function make(name) {
  files.set(name, { data: new Uint8Array(256), size: 0, time: Date.now() });
  note(name, { make: true });
}
function remove(name) {
  files.delete(name);
  note(name, { gone: true });
}
function put(f, at, data) {
  const end = at + data.length;
  if (end > f.data.length) {
    const more = new Uint8Array(Math.max(end, f.data.length * 2));
    more.set(f.data.subarray(0, f.size));
    f.data = more;
  }
  f.data.set(data, at);
  f.size = Math.max(f.size, end);
  f.time = Date.now();
}
const within = (folder, at, n) => {
  const parts = `${folder}/${string(at, n)}`.split('/').filter((p) => p && p !== '.');
  return parts.join('/');
};
const list = (at, n) => Array.from({ length: n }, (_, i) => [0, 4].map((o) => view().getUint32(at + i * 8 + o, true)));
const children = (folder) => [...folders, ...files.keys()].filter((name) => name
  && name.slice(0, Math.max(0, name.lastIndexOf('/'))) === folder);
function describe(name, out) {
  const f = files.get(name), v = view(), time = BigInt(f?.time ?? 0) * 1000000n;
  bytes(out, 64).fill(0);
  v.setUint8(out + 16, f ? FILE : DIRECTORY);
  v.setBigUint64(out + 24, 1n, true);
  v.setBigUint64(out + 32, BigInt(f?.size ?? 0), true);
  for (const o of [40, 48, 56]) v.setBigUint64(out + o, time, true);
  return OK;
}
const known = (name) => files.has(name) || folders.has(name);

function write(fd, parts, at) {
  const o = open.get(fd), f = files.get(o?.name);
  if (!o?.name) return [BADF, 0];
  // Pruned meanwhile. Like an unlinked file, it takes rows that nobody reads.
  const total = parts.reduce((n, [, size]) => n + size, 0);
  if (!f) return [OK, total];
  if (!f.data) return [IO, 0];
  let to = at ?? (o.append ? f.size : o.at);
  for (const [from, size] of parts) {
    const data = bytes(from, size).slice();
    put(f, to, data);
    // Another tab may add to the same file, so its real end is looked up.
    note(o.name, { at: o.append ? undefined : to, data });
    to += size;
  }
  if (at === undefined) o.at = to;
  return [OK, total];
}
function read(fd, parts, at) {
  const o = open.get(fd), f = files.get(o?.name);
  if (!f) return [BADF, 0];
  if (!f.data) return [IO, 0];
  let from = at ?? o.at, total = 0;
  for (const [to, size] of parts) {
    const part = f.data.subarray(from, Math.min(f.size, from + size));
    bytes(to, part.length).set(part);
    from += part.length;
    total += part.length;
  }
  if (at === undefined) o.at = from;
  return [OK, total];
}
const done = ([code, n], out) => {
  view().setUint32(out, n, true);
  return code;
};
const system = {
  environ_sizes_get(n, size) { view().setUint32(n, 0, true); view().setUint32(size, 0, true); return OK; },
  environ_get: () => OK,
  clock_time_get(id, _, out) {
    view().setBigUint64(out, id === 0 ? BigInt(Date.now()) * 1000000n : clock(), true);
    return OK;
  },
  random_get(at, n) { crypto.getRandomValues(bytes(at, n)); return OK; },
  proc_exit(code) { throw new Error(`stopped (${code})`); },
  fd_prestat_get(fd, out) {
    if (fd !== ROOT) return BADF;
    view().setUint32(out, 0, true);
    view().setUint32(out + 4, 5, true);
    return OK;
  },
  fd_prestat_dir_name(fd, at, n) { bytes(at, n).set(new TextEncoder().encode('/logs').subarray(0, n)); return OK; },
  fd_fdstat_get(fd, out) {
    const o = open.get(fd);
    if (!o && fd > 2) return BADF;
    bytes(out, 24).fill(255, 8).fill(0, 0, 8);
    view().setUint8(out, o ? o.name ? FILE : DIRECTORY : 2);
    view().setUint16(out + 2, o?.append ? 1 : 0, true);
    return OK;
  },
  fd_write(fd, at, n, out) {
    if (fd > 2) return done(write(fd, list(at, n)), out);
    let total = 0;
    for (const [from, size] of list(at, n)) {
      log += string(from, size);
      total += size;
    }
    const lines = log.split('\n');
    log = lines.pop();
    for (const line of lines) console.debug(line);
    return done([OK, total], out);
  },
  fd_pwrite: (fd, at, n, to, out) => done(write(fd, list(at, n), Number(to)), out),
  fd_read: (fd, at, n, out) => done(read(fd, list(at, n)), out),
  fd_pread: (fd, at, n, from, out) => done(read(fd, list(at, n), Number(from)), out),
  fd_seek(fd, by, from, out) {
    const o = open.get(fd);
    if (!o?.name) return BADF;
    o.at = Number(by) + [0, o.at, files.get(o.name)?.size ?? 0][from];
    view().setBigUint64(out, BigInt(o.at), true);
    return OK;
  },
  fd_tell(fd, out) { return system.fd_seek(fd, 0n, 1, out); },
  fd_sync: () => OK,
  fd_datasync: () => OK,
  fd_close: (fd) => (fd !== ROOT && open.delete(fd) ? OK : BADF),
  fd_filestat_get: (fd, out) => {
    const o = open.get(fd);
    return o ? describe(o.name ?? o.folder, out) : BADF;
  },
  path_filestat_get(fd, _, at, n, out) {
    const name = within(open.get(fd)?.folder, at, n);
    return known(name) ? describe(name, out) : NOENT;
  },
  path_open(fd, _, at, n, how, rights, inherit, flags, out) {
    const name = within(open.get(fd)?.folder, at, n), [create, , exclusive, empty] = [1, 2, 4, 8].map((b) => how & b);
    if (create && exclusive && known(name)) return EXIST;
    if (!known(name) && !create) return NOENT;
    if (!folders.has(name) && (empty || !files.has(name))) make(name);
    let next = ROOT + 1;
    while (open.has(next)) next++;
    open.set(next, folders.has(name) ? { folder: name } : { name, at: 0, append: !!(flags & 1) });
    view().setUint32(out, next, true);
    return OK;
  },
  fd_readdir(fd, at, room, cookie, out) {
    const { folder } = open.get(fd) ?? {}, all = children(folder);
    let used = 0;
    for (let i = Number(cookie); i < all.length && used < room; i++) {
      const name = new TextEncoder().encode(all[i].slice(folder ? folder.length + 1 : 0));
      const entry = new Uint8Array(24 + name.length), v = new DataView(entry.buffer);
      v.setBigUint64(0, BigInt(i + 1), true);
      v.setBigUint64(8, BigInt(i + 1), true);
      v.setUint32(16, name.length, true);
      v.setUint8(20, files.has(all[i]) ? FILE : DIRECTORY);
      entry.set(name, 24);
      const part = entry.subarray(0, room - used);
      bytes(at + used, part.length).set(part);
      used += part.length;
    }
    return done([OK, used], out);
  },
  path_create_directory(fd, at, n) {
    const name = within(open.get(fd)?.folder, at, n);
    if (known(name)) return EXIST;
    folders.add(name);
    return OK;
  },
  path_remove_directory(fd, at, n) {
    const name = within(open.get(fd)?.folder, at, n);
    if (children(name).length) return NOTEMPTY;
    return folders.delete(name) ? OK : NOENT;
  },
  path_unlink_file(fd, at, n) {
    const name = within(open.get(fd)?.folder, at, n);
    if (!files.has(name)) return NOENT;
    remove(name);
    return OK;
  },
  path_rename(fd, at, n, other, to, size) {
    const [from, name] = [within(open.get(fd)?.folder, at, n), within(open.get(other)?.folder, to, size)];
    const f = files.get(from);
    if (!f?.data) return f ? IO : NOENT;
    make(name);
    put(files.get(name), 0, f.data.subarray(0, f.size));
    note(name, { at: 0, data: f.data.slice(0, f.size) });
    remove(from);
    return OK;
  },
};
export async function start() {
  const env = { wasi_snapshot_preview1: new Proxy({}, { get: (_, name) => system[name] ?? (() => NOSYS) }) };
  wasm = (await WebAssembly.instantiateStreaming(fetch('laminar.wasm'), env)).instance.exports;
  wasm._initialize();
  return wasm;
}
// The person's language for what the shared code says, before it says anything.
export function speak(all) {
  if (!all) return;
  const book = wasm.book_new(), request = new TextEncoder().encode(JSON.stringify({ op: 'texts', all }));
  bytes(wasm.book_input(book, request.length), request.length).set(request);
  wasm.book_ask(book);
}

// The browser's copy: a size and time for each file, and its content in
// blocks, so that a row more doesn't write a day again.
const BLOCK = 8192;
const answer = (r) => new Promise((ok, failed) => {
  r.onsuccess = () => ok(r.result);
  r.onerror = () => failed(r.error);
});
let kept;
const store = () => kept ??= (() => {
  const r = indexedDB.open('laminar-logs', 1);
  r.onupgradeneeded = () => ['files', 'blocks'].forEach((s) => r.result.createObjectStore(s));
  return answer(r);
})();
const all = (name) => IDBKeyRange.bound([name], [name, []]);

let saving = Promise.resolve(), refused = 0;
export const save = () => saving = saving.then(async () => {
  const changes = journal;
  journal = [];
  if (!changes.length) return;
  try {
    const t = (await store()).transaction(['files', 'blocks'], 'readwrite');
    const [about, blocks] = [t.objectStore('files'), t.objectStore('blocks')];
    const finished = new Promise((ok, failed) => {
      t.oncomplete = ok;
      t.onabort = () => failed(t.error);
    });
    finished.catch(() => {}); // Reported below, whatever fails first.
    for (const { name, make, gone, at, data, time } of changes) {
      if (make || gone) {
        blocks.delete(all(name));
        if (gone) about.delete(name);
        else about.put({ size: 0, time }, name);
        continue;
      }
      const f = await answer(about.get(name));
      if (!f) continue; // Deleted in another tab.
      const from = at ?? f.size, end = from + data.length;
      for (let n = Math.floor(from / BLOCK); n * BLOCK < end; n++) {
        const block = await answer(blocks.get([name, n])) ?? new Uint8Array(BLOCK), start = n * BLOCK;
        block.set(data.subarray(Math.max(0, start - from), Math.max(0, start + BLOCK - from)), Math.max(0, from - start));
        blocks.put(block, [name, n]);
      }
      about.put({ size: Math.max(f.size, end), time }, name);
    }
    await finished;
    refused = 0;
  } catch (e) {
    // Once more, with the next rows. A browser that has no room for a minute gets no older ones.
    if (++refused < 12) journal = [...changes, ...journal];
    console.warn(`session log: ${e?.message}`);
  }
});
// Take over what the browser has. A session needs only the names and sizes,
// to stay within its limit. A reader needs the content.
export async function load(content) {
  await save();
  const t = (await store()).transaction(['files', 'blocks']), about = t.objectStore('files'), blocks = t.objectStore('blocks');
  const [names, sizes] = await Promise.all([answer(about.getAllKeys()), answer(about.getAll())]);
  for (const name of files.keys()) if (!names.includes(name)) files.delete(name);
  await Promise.all(names.map(async (name, i) => {
    const { size, time } = sizes[i], old = files.get(name);
    if (old?.size === size && old.time === time) return;
    if (!content) return files.set(name, { size, time });
    const parts = await answer(blocks.getAll(all(name))), data = new Uint8Array(parts.length * BLOCK);
    parts.forEach((b, n) => data.set(b, n * BLOCK));
    files.set(name, { data, size, time });
  }));
}
