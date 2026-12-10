// The UI-free tests of playground.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('a folder is packed with its history and without what stays behind', async () => {
  const names = await (async () => {
    const url = '/assets/playground.js';
    const { tarOf } = await import(url);
    const long = `src/${'deep/'.repeat(30)}file.txt`;
    const entries = [
      'README.md', long, '.git/HEAD', '.git/packed-refs', '.git/objects/ab/cdef', '.git/refs/heads/main',
      '.git/config', '.git/hooks/pre-commit', '.git/index', '.git/info/attributes', '.git/objects/info/alternates',
      'node_modules/x/index.js', 'web/node_modules/y.js', 'target/debug/app', 'sub/.git/config', '.DS_Store', 'docs/target.md',
    ].map((path) => ({ path, file: new File([path], path.split('/').pop() || 'x') }));
    const { blob, files } = tarOf(entries);
    const data = new Uint8Array(await blob.arrayBuffer());
    const text = (from: number, length: number) => new TextDecoder().decode(data.subarray(from, from + length)).replace(/\0.*$/s, '');
    const out: string[] = [];
    let pax: string | null = null;
    for (let at = 0; at + 512 <= data.length;) {
      if (data.subarray(at, at + 512).every((b) => b === 0)) break;
      const size = parseInt(text(at + 124, 12), 8);
      const type = text(at + 156, 1);
      if (type === 'x') pax = /path=([^\n]*)\n/.exec(text(at + 512, size))?.[1] ?? null;
      else { out.push(pax || text(at, 100)); pax = null; }
      at += 512 + Math.ceil(size / 512) * 512;
    }
    return { out, files, long };
  })();
  expect(names.files).toBe(names.out.length);
  expect(names.out).toEqual([
    'files/README.md', `files/${names.long}`, 'git/HEAD', 'git/packed-refs', 'git/objects/ab/cdef', 'git/refs/heads/main', 'files/docs/target.md',
  ]);
});
