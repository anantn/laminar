import { createHash } from 'node:crypto';
import { readFile, rename, writeFile } from 'node:fs/promises';

// Each recorder owns a subset of the shared corpus.
export async function pinTraces(ids) {
  const path = 'corpus/manifest.json';
  const manifest = await readFile(path, 'utf8').then(JSON.parse, (error) => {
    if (error.code !== 'ENOENT') throw error;
    return { version: 1, traces: [] };
  });
  if (manifest.version !== 1) throw Error('unknown corpus version');
  const traces = new Map(manifest.traces.map((trace) => [trace.dir, trace]));
  for (const dir of ids) {
    const data = await readFile('corpus/' + dir + '/manifest.json');
    traces.set(dir, { dir, sha256: createHash('sha256').update(data).digest('hex') });
  }
  manifest.traces = [...traces.values()];
  const temp = path + '.' + process.pid;
  await writeFile(temp, JSON.stringify(manifest, null, 2) + '\n');
  await rename(temp, path);
}
