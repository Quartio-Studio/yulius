// The UI-free tests of filedrop.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

// SPEC-325: the limit is 1 GiB by default, so sizes read in GB from there (unit, in the page).
test('sizes from a gibibyte read in GB, as the server words the limit', async () => {
  const sizes = await (async () => {
    // SPEC-483 slice 28 (W6): one home for the size wordings and the short commit.
    const url = '/assets/format.js';
    const { limitSize, bytes, shortSha } = await import(url);
    return {
      limit: [1024 ** 3, 1.5 * 1024 ** 3, 12 * 1024 ** 3, 1023 * 1024 ** 2, 3.5 * 1024 ** 2, 300 * 1024, 12, 12.5 * 1024 ** 3, 1.99 * 1024 ** 3, 10.5 * 1024 ** 2, 1945, 10_000_000_000].map((n) => limitSize(n)),
      measured: [3 * 1024 ** 3, 312 * 1024 ** 3].map((n) => bytes(n)),
      sha: [shortSha('0123456789abcdef'), shortSha(null), shortSha('abc')],
    };
  })();
  expect(sizes).toEqual({
    // `human_size` in uploads.rs: whole units, else one decimal cut, not rounded.
    limit: ['1 GB', '1.5 GB', '12 GB', '1023 MB', '3.5 MB', '300 KB', '12 bytes', '12.5 GB', '1.9 GB', '10.5 MB', '1 KB', '9.3 GB'],
    measured: ['3.0 GiB', '312 GiB'],
    sha: ['0123456', '', 'abc'],
  });
});
