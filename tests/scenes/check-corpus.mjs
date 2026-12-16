// Run after record-all.sh from the workspace root.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { sizes, trace, workloads } from './record.mjs';

const { traces } = JSON.parse(readFileSync('corpus/manifest.json'));
const index = new Map(traces.map((item) => [item.dir, item.sha256]));
assert.equal(index.size, traces.length);
for (const size of sizes) {
  const [width, height, scale] = size.split(/[x@]/).map(Number);
  for (const name of workloads) {
    const id = name + '-' + size;
    const dir = 'corpus/' + id;
    const bytes = readFileSync(dir + '/manifest.json');
    assert.equal(createHash('sha256').update(bytes).digest('hex'), index.get(id), id);
    const m = JSON.parse(bytes);
    assert.deepEqual([m.width, m.height, m.scale_factor], [width * scale, height * scale, scale], id);
    assert.equal(m.duration_ns, (name === 'mixed-work' ? 90 : 30) * 1e9, id);
    const events = readFileSync(dir + '/meta.jsonl', 'utf8')
      .trim()
      .split('\n')
      .map((line) => JSON.parse(line));
    for (const kind of ['segment', 'input', 'motion-start', 'motion-end', 'cursor', 'full-screen']) {
      assert.ok(
        events.some((e) => e.kind === kind),
        id + ' ' + kind,
      );
    }
    assert.equal(
      events.find((e) => e.kind === 'full-screen').enabled,
      name.startsWith('fullscreen-video'),
    );
    const expected = {
      'cursor-only': 1,
      typing: 240,
      'typing-dark': 240,
      'web-video': 900,
      'fullscreen-video-30': 900,
      'fullscreen-video-60': 1800,
    }[name];
    if (expected) assert.equal(m.frame_count, expected, id);
    else assert.ok(m.frame_count > 1, id);
    if (name === 'cursor-only')
      assert.ok(new Set(events.filter((e) => e.kind === 'cursor').map((e) => e.x)).size > 100);
  }
}
console.log(
  'Checked corpus hashes, geometry, durations, metadata and cadence for',
  sizes.length * workloads.length,
  'traces',
);

const dir = 'corpus/typing-1280x800@1';
const out = 'out/runs/wp2/raw-lan';
const info = JSON.parse(execFileSync(trace, ['info', dir]));
execFileSync(
  'target/release/laminar-harness',
  [
    'run',
    '--engine',
    'raw',
    '--profile',
    'lan',
    '--source',
    'trace:' + dir,
    '--seed',
    '1',
    '--out',
    out,
  ],
  { stdio: 'inherit' },
);
const report = JSON.parse(readFileSync(out + '/report.json'));
assert.equal(report.source_frames, info.frame_count);
assert.equal(report.inputs.duration_ms, info.duration_ns / 1e6);
assert.equal(report.final_source_hash, info.final_frame_blake3);
assert.equal(report.presentation.samples.at(-1).hash, info.final_frame_blake3);
console.log('Final decoded, source and presentation BLAKE3 match', info.final_frame_blake3);
