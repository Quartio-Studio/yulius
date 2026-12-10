// The UI-free tests of subscription-names.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('a subscription without an email reads "email unknown" in Task details', async () => {
  const lines = await (async () => {
    const url = '/assets/format.js';
    const { accountRef } = await import(url);
    return [accountRef('personal', null), accountRef('work Max', 'pawel@example.com'), accountRef(null, null), accountRef('personal', null, { unknown: false })];
  })();
  // An administrator's view says the email is unknown; anyone else's leaves it out (UI-022).
  expect(lines).toEqual(['personal · email unknown', 'work Max · pawel@example.com', null, 'personal']);
});
