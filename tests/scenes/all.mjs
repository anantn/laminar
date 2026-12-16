import { pinTraces } from './manifest.mjs';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, rename, rm } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { prepareMedia, trace, sizes, workloads } from './record.mjs';

const run = promisify(execFile);
const workers = Number(process.env.JOBS ?? 8);
if (!Number.isInteger(workers) || workers < 1) throw Error('expected a positive JOBS count');
prepareMedia();
await mkdir('corpus', { recursive: true });
const jobs = sizes.flatMap((size) => workloads.map((name) => ({ size, name, id: name + '-' + size })));
// Start the biggest jobs early. Each process can decode its screenshots independently.
const weight = ({ size, name }) =>
  (size.endsWith('@2') ? 4 : size.startsWith('1920') ? 2 : 1) *
  (name === 'fullscreen-video-60'
    ? 6
    : name.startsWith('fullscreen')
      ? 4
      : name.startsWith('scroll') || ['window-move', 'mixed-work', 'web-video'].includes(name)
        ? 3
        : 1);
const queue = jobs.slice().sort((a, b) => weight(b) - weight(a));
async function worker() {
  while (queue.length) {
    const { name, size, id } = queue.shift();
    const dest = join('corpus', id);
    if (process.env.RESUME === '1' && existsSync(join(dest, 'manifest.json'))) {
      console.log((await run(trace, ['verify', dest])).stdout.trim());
      continue;
    }
    const temp = await mkdtemp(join('corpus', '.' + id + '-'));
    try {
      console.log('recording', id);
      await run(process.execPath, ['tests/scenes/record.mjs', name, '--size', size, '--out', temp]);
      const check = await run(trace, ['verify', temp]);
      // Replace only recorder-owned tracks. Leave any exports in place.
      await mkdir(dest, { recursive: true });
      for (const file of ['frames.ltr', 'meta.jsonl', 'manifest.json']) {
        await rename(join(temp, file), join(dest, file));
      }
      console.log(check.stdout.trim().replace(temp, dest));
    } catch (error) {
      queue.length = 0;
      throw error;
    } finally {
      await rm(temp, { recursive: true, force: true });
    }
  }
}
await Promise.all(Array.from({ length: Math.min(workers, jobs.length) }, worker));
await pinTraces(jobs.map(({ id }) => id));
console.log('verified', jobs.length, 'traces');
