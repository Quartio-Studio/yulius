// The UI-free tests of live-editor.e2e.ts: they import web modules and check what those return.

import { test } from 'node:test';
import { expect } from 'e2e';

// Review round 3 (minors 1 and 3), the browser's document alone against a scripted server: a
// whole-text catch-up keeps typing never sent, and an edit refused as too old is caught up, not
// put on top again (it may be in the text already).
test('a whole-text catch-up keeps unsent typing, and a refused old edit is not applied twice', async () => {
  const result = await (async () => {
    const { createLiveDoc, SEND_GAP_MS } = await import('/assets/livedoc.js' as string) as { createLiveDoc(o: unknown): Record<string, any>; SEND_GAP_MS: number };
    const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
    const until = async (test: () => boolean) => { for (let i = 0; i < 200 && !test(); i += 1) await wait(10); return test(); };
    const out: Record<string, unknown> = {};
    // 1. Unsent typing (in the send gap) survives a catch-up answered with the whole text.
    {
      let text = 'abc';
      const posts: { op: unknown }[] = [];
      let answer: (v: unknown) => void = () => {};
      const api = {
        post: async (url: string, body: { op: unknown }) => {
          if (url.endsWith('/files/live')) return { session: 's1', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null };
          if (url.endsWith('/edit')) { posts.push(body); return new Promise((r) => { answer = r; }); }
          return { session: 's1', revision: 5, sha256: 'x', saved: false, disk_sha256: null };
        },
        get: async () => ({ session: 's1', revision: 5, text: 'Xabc!', steps: null, eol: '\n', sha256: 'x', saved: false, disk_sha256: null }),
      };
      const doc = createLiveDoc({ api, sid: 'sb', root: 'sandbox', path: 'a', client: 'page', user: 'u', canWrite: () => true, getText: () => text, onRemote() {}, onReset: (t: string) => { text = t; }, onState() {}, onSynced() {} });
      await doc.join();
      text = 'abcd'; doc.local([3, 'd']);
      await until(() => posts.length === 1);
      doc.event({ session: 's1', revision: 1, user_id: 'u', client: (posts[0] as unknown as { client: string }).client, op: [3, 'd'], sha256: 'x', saved: false, disk_sha256: null, eol: '\n' });
      answer({ revision: 1 });
      text = 'abcde'; doc.local([4, 'e']); // within the send gap: kept, not sent yet
      doc.lost(); // the catch-up answers the whole text (steps no longer kept)
      await until(() => text !== 'abcde');
      await wait(SEND_GAP_MS * 3);
      out.kept = text;
      doc.destroy();
    }
    // 2. An edit refused as older than the kept steps, though it landed: caught up, not doubled.
    {
      let text = 'abc';
      let edits = 0;
      const api = {
        post: async (url: string) => {
          if (url.endsWith('/files/live')) return { session: 's2', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null };
          if (url.endsWith('/edit')) { edits += 1; throw Object.assign(new Error('ended'), { status: 409 }); }
          return { session: 's2', revision: 9, sha256: 'x', saved: false, disk_sha256: null };
        },
        // The same document, its text with this tab's edit and a teammate's.
        get: async () => ({ session: 's2', revision: 9, text: 'Tabcd', steps: null, eol: '\n', sha256: 'x', saved: false, disk_sha256: null }),
      };
      const doc = createLiveDoc({ api, sid: 'sb', root: 'sandbox', path: 'b', client: 'page', user: 'u', canWrite: () => true, getText: () => text, onRemote() {}, onReset: (t: string) => { text = t; }, onState() {}, onSynced() {} });
      await doc.join();
      text = 'abcd'; doc.local([3, 'd']);
      await until(() => text !== 'abcd');
      await wait(SEND_GAP_MS * 3);
      out.once = text;
      out.edits = edits;
      doc.destroy();
    }
    return out;
  })();
  expect(result).toEqual({ kept: 'Xabc!e', once: 'Tabcd', edits: 1 });
});

// SPEC-483 LVE-001 (finding W3): an edit the server refuses with 403 (the person may no longer
// change the folder) left the typing unsent for good: the file read Unsaved, the page asked
// before every unload, more typing piled up unsent, and a close waited its full 10 s. Now the
// document takes the server's text back, nothing of this tab's waits, typing is not kept, and it
// says it is read-only until it is joined again.
test('an edit refused for lack of access gives the text back and leaves nothing waiting', async () => {
  const result = await (async () => {
    const { createLiveDoc, SEND_GAP_MS } = await import('/assets/livedoc.js' as string) as { createLiveDoc(o: unknown): Record<string, any>; SEND_GAP_MS: number };
    const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
    const until = async (test: () => boolean) => { for (let i = 0; i < 200 && !test(); i += 1) await wait(10); return test(); };
    let text = 'abc';
    let edits = 0;
    let states = 0;
    let joins = 0;
    const api = {
      post: async (url: string) => {
        if (url.endsWith('/files/live')) { joins += 1; return { session: 's1', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null }; }
        if (url.endsWith('/edit')) { edits += 1; throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' }); }
        return { session: 's1', revision: 0, sha256: 'x', saved: true, disk_sha256: null };
      },
      get: async () => ({ session: 's1', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null }),
    };
    const doc = createLiveDoc({ api, sid: 'sb', root: 'task:t1', path: 'a', client: 'page', user: 'u', canWrite: () => true, getText: () => text, onRemote() {}, onReset: (t: string) => { text = t; }, onState() { states += 1; }, onSynced() {} });
    await doc.join();
    text = 'abcd'; doc.local([3, 'd']);
    await until(() => doc.readOnly && text === 'abc');
    const refused = { text, readOnly: doc.readOnly, busy: doc.busy, saved: doc.saved, told: states > 0 };
    // More typing is not kept to be sent later.
    text = 'abcX'; doc.local([3, 'X']);
    await wait(SEND_GAP_MS * 3);
    const after = { edits, busy: doc.busy, saved: doc.saved };
    const started = Date.now();
    await doc.close();
    const closedFast = Date.now() - started < 1000;
    // Joined again (the file opened again): its access is asked again.
    await doc.join();
    const rejoined = { joins, readOnly: doc.readOnly };
    doc.destroy();

    // A refusal of a stale session token (403 csrf_invalid) is not a refusal of access: the edit
    // is sent again once the page has its token.
    let csrfText = 'abc';
    let csrfEdits = 0;
    const csrfApi = {
      post: async (url: string) => {
        if (url.endsWith('/files/live')) return { session: 's2', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null };
        if (url.endsWith('/edit')) {
          csrfEdits += 1;
          if (csrfEdits === 1) throw Object.assign(new Error('stale'), { status: 403, code: 'csrf_invalid' });
          return { revision: 1 };
        }
        return { session: 's2', revision: 1, sha256: 'x', saved: true, disk_sha256: null };
      },
      get: async () => ({ session: 's2', revision: 0, steps: [], sha256: 'x', saved: true, disk_sha256: null }),
    };
    const csrfDoc = createLiveDoc({ api: csrfApi, sid: 'sb', root: 'task:t1', path: 'c', client: 'page', user: 'u', canWrite: () => true, getText: () => csrfText, onRemote() {}, onReset: (t: string) => { csrfText = t; }, onState() {}, onSynced() {} });
    await csrfDoc.join();
    csrfText = 'abcd'; csrfDoc.local([3, 'd']);
    await until(() => csrfEdits === 2);
    const csrf = { edits: csrfEdits, readOnly: csrfDoc.readOnly, text: csrfText };
    csrfDoc.destroy();

    // A person who lost all access: the catch-up after the refused edit is refused too. The
    // document stays read-only with the text it had, and asks nothing more.
    let lostText = 'abc';
    let lostJoins = 0;
    let lostGets = 0;
    const lostApi = {
      post: async (url: string) => {
        if (url.endsWith('/files/live')) { lostJoins += 1; if (lostJoins > 1) throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' }); return { session: 's3', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null }; }
        throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' });
      },
      get: async () => { lostGets += 1; throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' }); },
    };
    const lostDoc = createLiveDoc({ api: lostApi, sid: 'sb', root: 'task:t1', path: 'l', client: 'page', user: 'u', canWrite: () => true, getText: () => lostText, onRemote() {}, onReset: (t: string) => { lostText = t; }, onState() {}, onSynced() {} });
    await lostDoc.join();
    lostText = 'abcd'; lostDoc.local([3, 'd']);
    await until(() => lostDoc.readOnly && lostText === 'abc');
    await wait(1500);
    const lost = { text: lostText, readOnly: lostDoc.readOnly, busy: lostDoc.busy, joins: lostJoins, gets: lostGets };
    lostDoc.destroy();

    // The catch-up says the document ended, and joining it again is refused: while the joins
    // are refused the document stays read-only, and typing is not kept.
    let endedText = 'abc';
    let endedJoins = 0;
    const endedApi = {
      post: async (url: string) => {
        if (url.endsWith('/files/live')) { endedJoins += 1; if (endedJoins > 1) throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' }); return { session: 's4', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null }; }
        throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' });
      },
      get: async () => { throw Object.assign(new Error('ended'), { status: 409, code: 'conflict' }); },
    };
    const endedDoc = createLiveDoc({ api: endedApi, sid: 'sb', root: 'task:t1', path: 'e', client: 'page', user: 'u', canWrite: () => true, getText: () => endedText, onRemote() {}, onReset: (t: string) => { endedText = t; }, onState() {}, onSynced() {} });
    await endedDoc.join();
    endedText = 'abcd'; endedDoc.local([3, 'd']);
    await until(() => endedJoins > 1);
    endedText = 'abcY'; endedDoc.local([3, 'Y']);
    // A join refused for lack of access is not tried again every second.
    await wait(2500);
    const ended = { readOnly: endedDoc.readOnly, busy: endedDoc.busy, text: endedText, joins: endedJoins };
    endedDoc.destroy();

    // The edit itself meets a document the server no longer has (409), its catch-up too, and
    // the rejoin is refused for lack of access: the typing is given up as for a refused edit.
    let goneText = 'abc';
    let goneJoins = 0;
    let goneEdits = 0;
    const goneApi = {
      post: async (url: string) => {
        if (url.endsWith('/files/live')) { goneJoins += 1; if (goneJoins > 1) throw Object.assign(new Error('forbidden'), { status: 403, code: 'forbidden' }); return { session: 's5', revision: 0, text: 'abc', steps: null, eol: '\n', sha256: 'x', saved: true, disk_sha256: null }; }
        if (url.endsWith('/edit')) goneEdits += 1;
        throw Object.assign(new Error('ended'), { status: 409, code: 'conflict' });
      },
      get: async () => { throw Object.assign(new Error('ended'), { status: 409, code: 'conflict' }); },
    };
    const goneDoc = createLiveDoc({ api: goneApi, sid: 'sb', root: 'task:t1', path: 'g', client: 'page', user: 'u', canWrite: () => true, getText: () => goneText, onRemote() {}, onReset: (t: string) => { goneText = t; }, onState() {}, onSynced() {} });
    await goneDoc.join();
    goneText = 'abcd'; goneDoc.local([3, 'd']);
    await until(() => goneDoc.readOnly);
    await wait(2500);
    const goneStarted = Date.now();
    await goneDoc.close();
    const gone = { readOnly: goneDoc.readOnly, busy: goneDoc.busy, saved: goneDoc.saved, text: goneText, joins: goneJoins, edits: goneEdits, closedFast: Date.now() - goneStarted < 1000 };
    goneDoc.destroy();
    return { refused, after, closedFast, rejoined, csrf, lost, ended, gone };
  })();
  expect(result).toEqual({
    refused: { text: 'abc', readOnly: true, busy: false, saved: true, told: true },
    after: { edits: 1, busy: false, saved: true },
    closedFast: true,
    rejoined: { joins: 2, readOnly: false },
    csrf: { edits: 2, readOnly: false, text: 'abcd' },
    lost: { text: 'abc', readOnly: true, busy: false, joins: 1, gets: 1 },
    ended: { readOnly: true, busy: false, text: 'abc', joins: 2 },
    gone: { readOnly: true, busy: false, saved: true, text: 'abc', joins: 2, edits: 1, closedFast: true },
  });
});

// EDT-016: the browser's operations converge as the server's do (the mock uses them as the server).
test('text operations converge in either order, compose, and place a caret through them', async () => {
  const failures = await (async () => {
    type Op = (number | string)[];
    const m = await import('/assets/livetext.js' as string) as {
      builder(): { ops: Op; retain(n: number): unknown; insert(t: string): unknown; delete(n: number): unknown };
      apply(t: string, op: Op): string; transform(a: Op, b: Op): [Op, Op]; compose(a: Op, b: Op): Op;
      transformIndex(i: number, op: Op): number; fromChanges(c: { rangeOffset: number; rangeLength: number; text: string }[], length: number): Op;
    };
    let seed = 411;
    const rnd = (n: number) => { seed = (seed * 1103515245 + 12345) % 2147483648; return seed % Math.max(1, n); };
    const pieces = ['a', 'bc', '\n', 'é', 'xyz'];
    const text = () => Array.from({ length: rnd(8) }, () => pieces[rnd(pieces.length)]).join('');
    const op = (t: string) => {
      const b = m.builder();
      let at = 0;
      while (at < t.length) {
        const n = Math.min(t.length, at + 1 + rnd(3));
        const k = rnd(3);
        if (k === 0) b.retain(n - at); else if (k === 1) b.delete(n - at); else { b.insert(pieces[rnd(pieces.length)]); b.retain(n - at); }
        at = n;
      }
      if (rnd(2)) b.insert(pieces[rnd(pieces.length)]);
      return b.ops;
    };
    const out: string[] = [];
    for (let i = 0; i < 2000 && out.length < 3; i += 1) {
      const s = text();
      const a = op(s);
      const b = op(s);
      const [a2, b2] = m.transform(a, b);
      if (m.apply(m.apply(s, a), b2) !== m.apply(m.apply(s, b), a2)) out.push(`transform ${JSON.stringify({ s, a, b })}`);
      const c = op(m.apply(s, a));
      if (m.apply(s, m.compose(a, c)) !== m.apply(m.apply(s, a), c)) out.push(`compose ${JSON.stringify({ s, a, c })}`);
    }
    // At one place, the first operation's insert comes first, as on the server.
    const [x2] = m.transform([1, 'X', 1], [1, 'Y', 1]);
    if (m.apply(m.apply('ab', [1, 'Y', 1]), x2) !== 'aXYb') out.push('insert order');
    if (m.transformIndex(3, [1, 'XY', 4]) !== 5 || m.transformIndex(3, [1, -2, 2]) !== 1) out.push('transformIndex');
    if (JSON.stringify(m.fromChanges([{ rangeOffset: 4, rangeLength: 1, text: '' }, { rangeOffset: 1, rangeLength: 0, text: 'Q' }], 6)) !== JSON.stringify([1, 'Q', 3, -1, 1])) out.push('fromChanges');
    return out;
  })();
  expect(failures).toEqual([]);
});
