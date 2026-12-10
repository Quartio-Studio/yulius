// The UI-free tests of intake.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

test('picked conditions become the canonical start rule text', async () => {
  const result = await (async () => {
    const url = '/assets/ruleeditor.js';
    const { ruleText, ruleChoices, conditionChoices, RULE_MAX_CONDITIONS } = await import(url);
    const tasks = [
      { id: 'a', number: 3, title: 'Three', archived: false },
      { id: 'b', number: 9, title: 'Nine', archived: false },
      { id: 'c', number: 5, title: 'Five', archived: true },
    ];
    const live = tasks.filter((t) => !t.archived); // as ctx.store.tasksOf lists them
    const label = (o: { number: number; label: string }) => `${o.number}:${o.label}`;
    return {
      none: ruleText({ join: 'and', conditions: [] }),
      one: ruleText({ join: 'or', conditions: [{ number: 12, state: 'done' }] }),
      all: ruleText({ join: 'and', conditions: [{ number: 12, state: 'done' }, { number: 13, state: 'merged' }] }),
      any: ruleText({ join: 'or', conditions: [{ number: 12, state: 'done' }, { number: 4, state: 'ended' }, { number: 3, state: 'done' }] }),
      choices: ruleChoices([
        { id: 'a', number: 3, title: 'Three', archived: false },
        { id: 'b', number: 9, title: 'Nine', archived: false },
        { id: 'c', number: 5, title: 'Five', archived: true },
      ]).map((t: { number: number }) => t.number),
      empty: ruleChoices([{ id: 'c', number: 5, title: 'Five', archived: true }]).length,
      // The editor builds at most 16 conditions; the server takes 64 (MAX_ATOMS in yulius-domain).
      max: RULE_MAX_CONDITIONS,
      // A picked task that is no longer offered stays in its row. The store lists only tasks that
      // are not archived, so a live one beyond the offered choices keeps its title, and one the
      // store no longer has is archived or removed.
      listed: conditionChoices(ruleChoices(tasks), 9, live).map(label),
      older: conditionChoices(ruleChoices(tasks).slice(0, 1), 3, live).map(label),
      unlisted: conditionChoices(ruleChoices(tasks), 5, live).map(label),
    };
  })();
  expect(result).toEqual({
    none: '',
    one: '#12 done',
    all: '#12 done and #13 merged',
    any: '#12 done or #4 ended or #3 done',
    choices: [9, 3],
    empty: 0,
    max: 16,
    listed: ['9:#9 Nine', '3:#3 Three'],
    older: ['9:#9 Nine', '3:#3 Three'],
    unlisted: ['9:#9 Nine', '3:#3 Three', '5:#5 (archived or removed)'],
  });
});
