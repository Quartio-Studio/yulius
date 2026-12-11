import { test } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, firstShown, mock } from './support.ts';

failOnPageErrors();

// Synthetic mock values (assets/mock/routes/secrets.js, "secrets vault"); not real credentials.
const TEAM_VALUE = 'mock-not-a-real-password';
const AGENT_VALUE = 'mock-agent-value-1';
const MOCK_CODE = '123456';

/** Finishes a two-factor setup whose dialog was closed before: the key is the one added then. */
async function finishTwoFactor(screen: any) {
  const pending = screen.getByRole('dialog', 'Set up two-factor');
  await expect(pending.getByText(/Finish setting up two-factor/)).toBeVisible();
  await screen.getByLabel('Code from your app').fill(MOCK_CODE);
  await pending.getByRole('button', 'Unlock').click();
  await expect(pending).toBeHidden();
}

type MockSecret = { id: string; hosts: string[]; env_files?: string; auto_allow?: boolean; cd_prod?: boolean; name: string };
/** An agent secret as the mock holds it, by id or name. */
const mockSecret = (browser: any, key: string): Promise<MockSecret> => browser.evaluate((k: string) => {
  const found = (window as unknown as { __yuliusMock: { vault: { agent: MockSecret[] } } }).__yuliusMock.vault.agent.find((s) => s.id === k || s.name === k)!;
  return { id: found.id, name: found.name, hosts: found.hosts, env_files: found.env_files || 'no', auto_allow: Boolean(found.auto_allow), cd_prod: Boolean(found.cd_prod) };
}, key);

/** Sets up two-factor in the dialog a first reveal opens (SPEC-040): a wrong code is refused. */
async function setUpTwoFactor(screen: any, browser: any) {
  const setup = screen.getByRole('dialog', 'Set up two-factor');
  await expect(setup).toBeVisible();
  await expect(setup.getByText(/Add this key to your authenticator app/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await expect(setup.getByRole('link', 'Open in an authenticator app')).toHaveAttribute('href', /^otpauth:\/\/totp\//);
  // The key sits in a box with its copy icon (SPEC-207), not beside a text button.
  await expect(browser.locator('dialog.modal .secret-box .secret-copy[aria-label="Copy key"]')).toBeVisible();
  expect(await browser.evaluate(() => ({
    copies: document.querySelectorAll('dialog.modal button[aria-label^="Copy"]').length,
    after: document.querySelector('dialog.modal .secret-box + *'),
  }))).toEqual({ copies: 1, after: null });
  await screen.getByLabel('Code from your app').fill('000000');
  await setup.getByRole('button', 'Unlock').click();
  await expect(setup.getByRole('alert')).toHaveText(/wrong code/i);
  await screen.getByLabel('Code from your app').fill(MOCK_CODE);
  await setup.getByRole('button', 'Unlock').click();
  await expect(setup).toBeHidden();
}

// F 2026-10-12 (task #39): "It should be only value title notes. 2FA should be per wallet and
// should be mandatory." A team secret is a title, a value and notes; reading one needs your own
// two-factor code.
test('team secrets are a title, a value and notes, shown after a two-factor code', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  await firstShown(screen.getByText('Shared Gmail'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Secrets');
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), TEAM_VALUE)).toBe(false);
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Show Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  const shown = screen.getByRole('dialog', 'Shared Gmail');
  await expect(shown).toBeVisible();
  // The value stays masked until the eye is pressed (SPEC-114).
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), TEAM_VALUE)).toBe(false);
  await shown.getByRole('button', 'Show value').click();
  await expect(shown.getByText(TEAM_VALUE)).toBeVisible();
  await expect(shown.getByText(/Recovery codes/)).toBeVisible();
  await shown.getByRole('button', 'Done').click();
  await expect(shown).toBeHidden();
  // The setup and the reveal are in the activity trail.
  await expect(screen.getByText(/turned on two-factor/).first()).toBeVisible();
  await expect(screen.getByText(/revealed/).first()).toBeVisible();

  await screen.getByRole('button', 'Add team secret').click();
  const add = screen.getByRole('dialog', 'Add team secret');
  // The scope (this sandbox by default, SPEC-216) waits under More options, closed.
  const labels = await browser.evaluate(() => [...document.querySelectorAll('dialog.modal .field-label')].filter((l) => (l as HTMLElement).checkVisibility()).map((l) => l.textContent!.trim()));
  expect(labels).toEqual(['Title', 'Value', 'Notes']);
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByLabel('Title').fill('AWS root');
  await screen.getByLabel('Value').fill('mock-aws-root-value');
  await add.getByRole('button', 'Add').click();
  await expect(add).toBeHidden();
  // Listed, and recorded in the activity trail ("added AWS root").
  await expect(screen.getByText('AWS root').first()).toBeVisible();
  await expect(screen.getByText(/added/).first()).toBeVisible();
  expect(await browser.evaluate(() => document.body.innerHTML.includes('mock-aws-root-value'))).toBe(false);
});

// F 2026-10-14 (task #107): "Too many options. It should be: key name (like VIDOC_API_KEY), value
// and description. Agent will find by itself the type, the adres etc" (SPEC-121).
test('an agent secret is a name, a value and a description, readable by its managers after a code', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  await expect(screen.getByRole('radio', 'Project')).toHaveAttribute('aria-checked', 'true');
  await expect(screen.getByText('STRIPE_KEY')).toBeVisible();
  await expect(screen.getByText('api.stripe.com')).toBeVisible();
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), AGENT_VALUE)).toBe(false);
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Add agent secret').first().click();
  const dialog = screen.getByRole('dialog', 'Add agent secret');
  const visibleLabels = () => browser.evaluate(() => [...document.querySelectorAll('dialog.modal .field-label')].filter((l) => (l as HTMLElement).checkVisibility()).map((l) => l.textContent!.trim()));
  // The tab is the scope (SPEC-245): no scope to pick, not even for an instance administrator.
  expect(await visibleLabels()).toEqual(['Name', 'Value', 'Description']);
  await expect(dialog.getByText('More options')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByLabel('Name').fill('RESEND_KEY');
  await screen.getByLabel('Value').fill('short');
  await dialog.getByRole('button', 'Add').click();
  await expect(browser.locator('.field-error')).toHaveText(/At least 8 characters/);
  await screen.getByLabel('Value').fill('re_mock_value_123');
  await screen.getByLabel('Description').fill('Resend API key for transactional mail');
  await dialog.getByRole('button', 'Add').click();
  await expect(dialog).toBeHidden();
  await expect(screen.getByText('RESEND_KEY')).toBeVisible();
  // Bound to no host yet: agents find it and a person allows it.
  const card = browser.locator('.item-card:has-text("RESEND_KEY")');
  await expect(card.getByText(/Not sent anywhere yet/)).toBeVisible();
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), 're_mock_value_123')).toBe(false);
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), AGENT_VALUE)).toBe(false);

  // Editing keeps the hosts and offers the rules (SPEC-627); the request style shows only for a
  // secret that has one.
  await screen.getByRole('button', 'Edit RESEND_KEY').click();
  const edit = screen.getByRole('dialog', 'Edit RESEND_KEY');
  expect(await visibleLabels()).toEqual(['Name', 'Value', 'Description', 'Hosts', 'Rules']);
  await edit.getByRole('button', 'Cancel').click();
  await screen.getByRole('button', 'Edit STRIPE_KEY').click();
  const stripe = screen.getByRole('dialog', 'Edit STRIPE_KEY');
  expect(await visibleLabels()).toEqual(['Name', 'Value', 'Description', 'Hosts', 'Rules', 'Added to requests as']);
  await stripe.getByRole('button', 'Cancel').click();

  // Its manager reads it back after a two-factor code.
  await screen.getByRole('button', 'Show STRIPE_KEY').click();
  await setUpTwoFactor(screen, browser);
  const shown = screen.getByRole('dialog', 'STRIPE_KEY');
  await expect(shown.getByRole('button', 'Show value')).toHaveAttribute('aria-pressed', 'false');
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), AGENT_VALUE)).toBe(false);
  await shown.getByRole('button', 'Show value').click();
  await expect(shown.getByText(AGENT_VALUE)).toBeVisible();
  await shown.getByRole('button', 'Done').click();

  // The section survives a reload; the Team section is one click away.
  await browser.reload();
  await expect(screen.getByRole('radio', 'Project')).toHaveAttribute('aria-checked', 'true');
  await screen.getByRole('radio', 'Team secrets').click();
  await expect(screen.getByText('Shared Gmail')).toBeVisible();
});

/** A synthetic key file: armour built at run time (no scanner takes the source for a key). */
function keyFile(label: string, body: string[], breakText: string): string {
  return [`-----BEGIN ${label}-----`, ...body, `-----END ${label}-----`].join(breakText);
}

/** Pastes `text` into the open dialog's Value field as the clipboard would; its value after. */
function pasteValue(browser: any, text: string) {
  return browser.evaluate((t: string) => {
    const input = document.querySelector('dialog.modal input[aria-label="Value"]') as HTMLInputElement;
    input.focus();
    const data = new DataTransfer();
    data.setData('text/plain', t);
    input.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
    return input.value;
  }, text);
}

// Task #179 (SPEC-193, #591): "Creating multiline keys fails. Make sure value can be multiline".
// The Value field is one line, so a pasted key keeps its line breaks as \n (the vault's form for a
// multi-line key); a key stored flattened before is marked for its managers to paste again.
test('a pasted multi-line key keeps its line breaks as \\n, and a flattened one asks to be pasted again', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const pemBody = ['bW9jay1wZW0tbGluZS0wMQ==', 'bW9jay1wZW0tbGluZS0wMg=='];
  const sshBody = ['bW9jay1zc2gtbGluZS0wMQ==', 'bW9jay1zc2gtbGluZS0wMg==', 'bW9jay1zc2gtbGluZS0wMw=='];
  const pemStored = keyFile('MOCK PRIVATE KEY', pemBody, '\\n');
  const sshStored = keyFile('MOCK OPENSSH PRIVATE KEY', sshBody, '\\n');

  // Add: a PEM copied on Windows (CRLF, with a final line break).
  await screen.getByRole('button', 'Add agent secret').first().click();
  const add = screen.getByRole('dialog', 'Add agent secret');
  await screen.getByLabel('Name').fill('DEPLOY_PEM');
  expect(await pasteValue(browser, `${keyFile('MOCK PRIVATE KEY', pemBody, '\r\n')}\r\n`)).toBe(pemStored);
  await add.getByRole('button', 'Add').click();
  await expect(add).toBeHidden();
  await expect(screen.getByText('DEPLOY_PEM')).toBeVisible();

  // The older secret whose line breaks were lost is marked, not rewritten.
  const old = browser.locator('.item-card:has-text("OLD_DEPLOY_KEY")');
  await expect(old.getByText('Paste again')).toBeVisible();
  await expect(old.getByText(/Its line breaks were lost/)).toBeVisible();
  await expect(browser.locator('.item-card:has-text("DEPLOY_PEM")').getByText('Paste again')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);

  // Edit: an OpenSSH key (LF, final line break) pasted over a selection replaces it.
  await screen.getByRole('button', 'Edit OLD_DEPLOY_KEY').click();
  const edit = screen.getByRole('dialog', 'Edit OLD_DEPLOY_KEY');
  await screen.getByLabel('Value').fill('selected');
  await browser.evaluate(() => (document.querySelector('dialog.modal input[aria-label="Value"]') as HTMLInputElement).select());
  expect(await pasteValue(browser, `${keyFile('MOCK OPENSSH PRIVATE KEY', sshBody, '\n')}\n`)).toBe(sshStored);
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  await expect(old.getByText('Paste again')).toBeHidden();

  // Both are shown and copied as their key files, with line breaks and a final one (SPEC-431,
  // #1096: "secrets with \n are copied with \n while should be copied as linebreaks").
  await browser.evaluate(() => {
    (window as any).__copied = [];
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text: string) => { (window as any).__copied.push(text); } } });
  });
  await screen.getByRole('button', 'Show DEPLOY_PEM').click();
  await setUpTwoFactor(screen, browser);
  const files = [['DEPLOY_PEM', `${keyFile('MOCK PRIVATE KEY', pemBody, '\n')}\n`], ['OLD_DEPLOY_KEY', `${keyFile('MOCK OPENSSH PRIVATE KEY', sshBody, '\n')}\n`]];
  for (const [name, file] of files) {
    if (name !== 'DEPLOY_PEM') await screen.getByRole('button', `Show ${name}`).click();
    const shown = screen.getByRole('dialog', name);
    await shown.getByRole('button', 'Show value').click();
    expect(await browser.evaluate(() => document.querySelector('dialog.modal .secret-value')!.textContent)).toBe(file);
    await shown.getByRole('button', 'Copy value').click();
    await expect(shown.getByRole('button', 'Copy value')).toHaveAttribute('title', 'Copied');
    expect(await browser.evaluate(() => (window as any).__copied.filter((t: string) => t !== '').pop())).toBe(file);
    await shown.getByRole('button', 'Done').click();
    await expect(shown).toBeHidden();
  }

  // Only a key keeps its line breaks: other text (a value already escaped, pretty-printed JSON,
  // whose \n would break it) pastes as the browser pastes it (review round 1).
  await screen.getByRole('button', 'Add agent secret').first().click();
  const browserPastes = (text: string) => browser.evaluate((t: string) => {
    const input = document.querySelector('dialog.modal input[aria-label="Value"]') as HTMLInputElement;
    const data = new DataTransfer();
    data.setData('text/plain', t);
    const event = new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true });
    input.dispatchEvent(event);
    return !event.defaultPrevented;
  }, text);
  expect(await browserPastes(pemStored)).toBe(true);
  expect(await browserPastes('{\n  "type": "service_account",\n  "project_id": "mock-project"\n}\n')).toBe(true);
  expect(await browserPastes(`${keyFile('MOCK PRIVATE KEY', pemBody, '\n')} trailing words\n`)).toBe(true);
  // CR alone is a line break too; blank lines around the key and spaces around each line (a key
  // indented in YAML or Markdown) are dropped, and the paste can be undone.
  const indented = `\n    ${keyFile('MOCK PRIVATE KEY', pemBody, '\r    ')}\t\r\n \n`;
  expect(await pasteValue(browser, indented)).toBe(pemStored);
  await screen.getByLabel('Value').press('Control+z');
  expect(await browser.evaluate(() => (document.querySelector('dialog.modal input[aria-label="Value"]') as HTMLInputElement).value)).toBe('');
  // A key and its certificate in one file (`cat key.pem cert.pem`) is a key block too (review
  // round 2).
  const bundle = [keyFile('MOCK PRIVATE KEY', pemBody, '\n'), keyFile('CERTIFICATE', ['bW9jay1jZXJ0'], '\n')].join('\n');
  expect(await pasteValue(browser, `${bundle}\n`)).toBe(bundle.replaceAll('\n', '\\n'));
});

// SPEC-121 ASH-005: the hosts an agent asked for wait on the Secrets page for a person to allow.
test('a person allows the hosts an agent asked for', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const card = browser.locator('.item-card:has-text("VIDOC_API_KEY")');
  await firstShown(card.getByText('Task #107 asks to send it to'));
  await expect(card.getByText('api.vidoc.test')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  // SPEC-483 V5 (ADR-0317): the secret is allowed use by use, so sending it to a new host needs
  // the person's two-factor code, as reading it does; nothing is bound before.
  const allow = screen.getByRole('button', 'Allow api.vidoc.test for VIDOC_API_KEY');
  await allow.click();
  const code = screen.getByRole('dialog', 'Set up two-factor');
  await expect(code).toBeVisible();
  expect((await mockSecret(browser, 'as_vidoc')).hosts).toEqual([]);
  // Closing the dialog answers nothing: the request still waits, with its Allow.
  await code.getByRole('button', 'Cancel').click();
  await expect(code).toBeHidden();
  await expect(card.getByText('Task #107 asks to send it to')).toBeVisible();
  await expect(allow).toBeEnabled();
  expect((await mockSecret(browser, 'as_vidoc')).hosts).toEqual([]);
  await allow.click();
  await finishTwoFactor(screen);
  await expect(card.getByText(/asks to send it to/)).toBeHidden();
  await expect(card.getByText(/Not sent anywhere yet/)).toBeHidden();
  await expect(card.getByText('api.vidoc.test')).toBeVisible();

  // A member (no instance administration) gets the three fields and no More options.
  await app.open(mock('/s/studio/secrets?section=agents', '&role=member'));
  await screen.getByRole('button', 'Add agent secret').first().click();
  const dialog = screen.getByRole('dialog', 'Add agent secret');
  const labels = await browser.evaluate(() => [...document.querySelectorAll('dialog.modal .field-label')].filter((l) => (l as HTMLElement).checkVisibility()).map((l) => l.textContent!.trim()));
  expect(labels).toEqual(['Name', 'Value', 'Description']);
  await expect(dialog.getByText('More options')).toBeHidden();
});

// Task #328 (SPEC-344): "one link went outisde the box". A host chip wider than its card ran past
// the card's edge: a chip wraps inside the card instead, showing the whole host.
test('a long bound or requested host wraps inside its card', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  await firstShown(screen.getByText('STRIPE_KEY'));
  const long = 'a-long-subdomain-of-the-runtime.bedrock-runtime.us-east-1.amazonaws.com';
  await browser.evaluate((host: string) => {
    const mocked = (window as any).__yuliusMock;
    mocked.vault.agent.find((s: any) => s.name === 'STRIPE_KEY').hosts = ['bedrock-mantle.us-east-1.api.aws', 'bedrock-runtime.us-east-1.amazonaws.com', host];
    // A wildcard reads "(any subdomain of …)" too: several lines on a phone.
    mocked.askHosts('OLD_DEPLOY_KEY', [`*.${host}`], '#120');
  }, long);
  await expect(browser.locator('.item-card:has-text("OLD_DEPLOY_KEY")').getByText('Task #120 asks to send it to')).toBeVisible();
  await expect(browser.locator('.item-card:has-text("STRIPE_KEY")').getByText(long)).toBeVisible();

  for (const width of [1440, 390]) {
    await browser.setViewport({ width, height: 844 });
    const chips = await browser.evaluate(() => [...document.querySelectorAll('.item-card .chips .badge')].map((chip) => {
      const main = chip.closest('.item-main')!.getBoundingClientRect();
      const box = chip.getBoundingClientRect();
      return { text: chip.textContent, inside: box.left >= main.left && box.right <= main.right + 0.5, whole: chip.scrollWidth <= chip.clientWidth, height: box.height,
        // A chip on more lines is a rounded box with its icon on the first line, not an oval.
        iconTop: chip.querySelector('svg')!.getBoundingClientRect().top - box.top, radius: parseFloat(getComputedStyle(chip).borderTopLeftRadius) };
    }));
    expect(chips.filter((chip) => chip.text!.includes('amazonaws.com')).length).toBe(3);
    expect(chips.filter((chip) => !chip.inside || !chip.whole)).toEqual([]);
    // A chip that fits stays one 18 px line.
    expect(chips.find((chip) => chip.text === 'api.vidoc.test')!.height).toBe(18);
    const wrapped = chips.filter((chip) => chip.height > 18);
    if (width === 390) expect(wrapped.length).toBeGreaterThan(0);
    expect(wrapped.filter((chip) => chip.iconTop > 5 || chip.radius > 12)).toEqual([]);
  }
  // Badges outside a chip row (titles, notes) stay one nowrap 18 px line.
  const others = await browser.evaluate(() => [...document.querySelectorAll('.item-card .badge')]
    .filter((badge) => !badge.parentElement!.classList.contains('chips'))
    .map((badge) => `${badge.getBoundingClientRect().height} ${getComputedStyle(badge).whiteSpace}`));
  expect(others.length).toBeGreaterThan(0);
  expect(others.filter((badge) => badge !== '18 nowrap')).toEqual([]);
  expect(await browser.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  expect(await axeViolations(browser)).toEqual([]);
});

type Asking = { __yuliusMock: { askHosts(name: string, hosts: string[], by: string, announce?: boolean): void; announceSecrets(sandboxId: string | null): void; goOffline(): void; goOnline(): void; request(method: string, path: string, body?: object): Promise<number>; asked: Record<string, number>; sent?: Record<string, number>; heldWaiting: number; release(): void }; pageKept?: boolean; drawnAllow?: { settling: boolean; focused: boolean } | null };

const LIST = '/api/sandboxes/sb_studio/agent-secrets';

// Task #196 (SPEC-209, #631): "Allow didnt show instantly but i needed to refresh the page." An
// agent's request reaches the open page through the event stream; the page itself never reloads.
test('an agent’s host request shows its Allow on the open page at once', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const card = browser.locator('.item-card:has-text("OLD_DEPLOY_KEY")');
  await firstShown(card.getByText(/Not sent anywhere yet/));
  await browser.evaluate(() => { (window as unknown as Asking).pageKept = true; });

  const reads = () => browser.evaluate((path: string) => (window as unknown as Asking).__yuliusMock.asked[path] || 0, LIST);
  const before = await reads();

  // Another sandbox's secrets changed, then this one's: only this one's is read again, once, and
  // the request and its Allow show with no reload of the page.
  await browser.evaluate(() => {
    const mocked = (window as unknown as Asking).__yuliusMock;
    mocked.askHosts('OLD_DEPLOY_KEY', ['staging.example.test'], '#120', false);
    mocked.announceSecrets('sb_product');
    mocked.announceSecrets('sb_studio');
  });
  await expect(card.getByText('Task #120 asks to send it to')).toBeVisible();
  await expect(screen.getByRole('button', 'Allow staging.example.test for OLD_DEPLOY_KEY')).toBeEnabled();
  expect(await reads()).toBe(before + 1);
  expect(await browser.evaluate(() => (window as unknown as Asking).pageKept)).toBe(true);
  expect(await axeViolations(browser)).toEqual([]);

  // A secret of every sandbox is announced to every sandbox's page.
  expect(await browser.evaluate(() => (window as unknown as Asking).__yuliusMock.request('POST', '/api/sandboxes/sb_studio/agent-secrets', { scope: 'instance', name: 'SHARED_KEY', description: 'Shared', value: 'mock-shared-value-1' }))).toBe(201);
  // It is a global secret (SPEC-245): on the Global tab, switched on here.
  await screen.getByRole('radio', 'Global').click();
  const shared = browser.locator('.item-card:has-text("SHARED_KEY")');
  await expect(shared).toBeVisible();
  await browser.evaluate(() => (window as unknown as Asking).__yuliusMock.askHosts('SHARED_KEY', ['api.shared.test'], '#121 in product'));
  await expect(shared.getByText('api.shared.test')).toBeVisible();
});

// SPEC-121 holds while the page follows requests live (review of SPEC-209, M1): Allow answers the
// hosts it shows, and a request that changes under the person's pointer or keyboard gets an Allow
// that is off for a moment, so a click meant for the old one cannot allow a host never seen.
test('an Allow whose hosts just changed is off for a moment', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents', '&vault=unlocked'));
  await expect(screen.getByRole('button', 'Allow api.vidoc.test for VIDOC_API_KEY')).toBeEnabled();
  // The person is on the Allow (keyboard focus) when the hosts change. The moment the new Allow
  // is drawn, before any timer could change it, its state is noted and it is clicked.
  await browser.evaluate(() => {
    const page = window as unknown as Asking;
    page.drawnAllow = null;
    document.querySelector<HTMLButtonElement>('button[aria-label="Allow api.vidoc.test for VIDOC_API_KEY"]')!.focus();
    const watch = new MutationObserver(() => {
      const allow = document.querySelector<HTMLButtonElement>('button[aria-label="Allow api.vidoc.test, evil.test for VIDOC_API_KEY"]');
      if (!allow) return;
      watch.disconnect();
      page.drawnAllow = { settling: allow.getAttribute('aria-disabled') === 'true', focused: document.activeElement === allow };
      allow.click();
    });
    watch.observe(document.body, { childList: true, subtree: true });
    page.__yuliusMock.askHosts('VIDOC_API_KEY', ['evil.test'], '#107, #121');
  });
  const allow = screen.getByRole('button', 'Allow api.vidoc.test, evil.test for VIDOC_API_KEY');
  await expect(allow).toBeVisible();
  // Off, yet focus stays on it: never moved to another grant on the card (review round 2).
  expect(await browser.evaluate(() => (window as unknown as Asking).drawnAllow)).toEqual({ settling: true, focused: true });
  await expect(browser.locator('.item-card:has-text("VIDOC_API_KEY")').getByText('The hosts asked for changed while this page was open.')).toBeVisible();
  await expect.poll(() => browser.evaluate(() => document.querySelector('button[aria-label="Allow api.vidoc.test, evil.test for VIDOC_API_KEY"]')!.getAttribute('aria-disabled'))).toBe(null);
  // The click while it settled sent nothing; Enter now allows what is shown.
  expect(await browser.evaluate(() => ((window as unknown as Asking).__yuliusMock.sent || {})['POST /api/agent-secrets/as_vidoc/request'] || 0)).toBe(0);
  expect(await axeViolations(browser)).toEqual([]);
  await browser.keyboard.press('Enter');
  await expect(screen.getByText('Allowed. Agents can use VIDOC_API_KEY on api.vidoc.test, evil.test.')).toBeVisible();
});

// Review of SPEC-209 (L1): an answer on its way is not undone by a live update, which would give
// back enabled buttons for a request about to be gone; the reload after the answer catches up.
test('a live update waits for an answer on its way', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents', '&holdpost=/api/agent-secrets/as_stripe/env&vault=unlocked'));
  const allow = screen.getByRole('button', 'Allow copying STRIPE_KEY into .env files');
  await allow.click();
  await expect.poll(() => browser.evaluate(() => (window as unknown as Asking).__yuliusMock.heldWaiting)).toBe(1);
  const reads = () => browser.evaluate((path: string) => (window as unknown as Asking).__yuliusMock.asked[path] || 0, LIST);
  const before = await reads();
  await browser.evaluate(() => {
    (window as unknown as Asking).__yuliusMock.announceSecrets('sb_studio');
    // The mock delivers an event on a 0 ms timer: one queued after it runs once the page heard it.
    return new Promise((resolve) => { setTimeout(resolve, 0); });
  });
  expect(await reads()).toBe(before);
  await expect(allow).toBeDisabled();
  await browser.evaluate(() => (window as unknown as Asking).__yuliusMock.release());
  await expect(screen.getByText('Agents in this sandbox may copy its value into git-ignored .env files')).toBeVisible();
  expect(await reads()).toBe(before + 1);
});

test('a request made while the stream was down shows once it reconnects', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const card = browser.locator('.item-card:has-text("OLD_DEPLOY_KEY")');
  await firstShown(card.getByText(/Not sent anywhere yet/));
  await browser.evaluate(() => {
    const mocked = (window as unknown as Asking).__yuliusMock;
    mocked.goOffline();
    mocked.askHosts('OLD_DEPLOY_KEY', ['staging.example.test'], '#120', false);
    mocked.goOnline();
  });
  await expect(screen.getByRole('button', 'Allow staging.example.test for OLD_DEPLOY_KEY')).toBeVisible({ timeout: 15000 });
});

// SPEC-129 R4: an agent asks to copy a secret into the project's .env; a person allows it here,
// and can revoke it later.
test('a person allows an agent to copy a secret into .env, then revokes it', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const card = browser.locator('.item-card:has-text("STRIPE_KEY")');
  await firstShown(card.getByText(/Task #111 asks to copy its value into the project’s git-ignored \.env/));
  expect(await axeViolations(browser)).toEqual([]);
  // Agents read what a `.env` file holds: the allowance needs the two-factor code (ADR-0317).
  await screen.getByRole('button', 'Allow copying STRIPE_KEY into .env files').click();
  await expect(screen.getByRole('dialog', 'Set up two-factor')).toBeVisible();
  expect((await mockSecret(browser, 'as_stripe')).env_files).toBe('asked');
  await setUpTwoFactor(screen, browser);
  await expect(card.getByText(/asks to copy/)).toBeHidden();
  await expect(card.getByText('Agents in this sandbox may copy its value into git-ignored .env files')).toBeVisible();
  await screen.getByRole('button', 'Stop agents copying STRIPE_KEY into .env files').click();
  await expect(card.getByText(/may copy its value/)).toBeHidden();
  // A secret nobody asked about says nothing about .env.
  await expect(browser.locator('.item-card:has-text("VIDOC_API_KEY")').getByText(/\.env/)).toBeHidden();
});

// Task #113 (SPEC-134, review H1): production deploys get a secret only when someone who manages
// it allows that, apart from .env copies.
test('a person allows a secret for production deploys, then revokes it', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  const card = browser.locator('.item-card:has-text("VIDOC_API_KEY")');
  await firstShown(card.getByText(/Production deploys \(CD\) do not get it/));
  // Production deploys run the repository's command with the value: the code first (ADR-0317).
  await screen.getByRole('button', 'Let production deploys (CD) get VIDOC_API_KEY').click();
  await expect(screen.getByRole('dialog', 'Set up two-factor')).toBeVisible();
  expect((await mockSecret(browser, 'as_vidoc')).cd_prod).toBe(false);
  await setUpTwoFactor(screen, browser);
  await expect(card.getByText('Production deploys (CD) get its value; agents never do.')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('button', 'Stop production deploys getting VIDOC_API_KEY').click();
  await expect(card.getByText(/do not get it until/)).toBeVisible();
});

// Task #191 (SPEC-204, #621): "i couldnt set allow this for production deploys". A production
// secret is exclusive (ADR-0109), so the page offers neither side of it where the server refuses.
test('a secret agents use offers no production allowance, and a production secret no Allow for agents', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents', '&vault=unlocked'));
  // STRIPE_KEY is sent to api.stripe.com: no button, no warning, and what to do instead.
  const stripe = browser.locator('.item-card:has-text("STRIPE_KEY")');
  await firstShown(stripe.getByText(/Production deploys never get a secret agents use/));
  await expect(stripe.getByText(/remove its hosts and \.env copies, or add a separate secret/)).toBeVisible();
  await expect(stripe.getByText(/^Not for production$/)).toBeVisible();
  await expect(screen.getByRole('button', 'Let production deploys (CD) get STRIPE_KEY')).toBeHidden();
  await expect(browser.locator('.item-card:has-text("STRIPE_KEY") .badge-warn:has-text("Production")')).toBeHidden();
  // VIDOC_API_KEY has no hosts yet, so it can become one; then its waiting host request is Dismiss only.
  const vidoc = browser.locator('.item-card:has-text("VIDOC_API_KEY")');
  await screen.getByRole('button', 'Let production deploys (CD) get VIDOC_API_KEY').click();
  await expect(vidoc.getByText('Production deploys (CD) get its value; agents never do.')).toBeVisible();
  await expect(vidoc.getByText(/production secret: agents never get it/)).toBeVisible();
  await expect(screen.getByRole('button', 'Allow api.vidoc.test for VIDOC_API_KEY')).toBeHidden();
  await screen.getByRole('button', 'Dismiss the hosts asked for VIDOC_API_KEY').click();
  await expect(vidoc.getByText(/asks to send it to/)).toBeHidden();
  // PROD_API_TOKEN is a global secret (SPEC-245), on the Global tab.
  await screen.getByRole('radio', 'Global').click();
  // PROD_API_TOKEN is a production secret an agent asked to send to a host and copy into .env:
  // Dismiss only, said once, and nothing about what allowing would do.
  const prod = browser.locator('.item-card:has-text("PROD_API_TOKEN")');
  await expect(prod.getByText(/Task #112 asks to copy its value/)).toBeVisible();
  await expect(prod.getByText(/Allowing lets/)).toBeHidden();
  await expect(prod.getByText(/production secret: agents never get it\. Dismiss the request/)).toBeVisible();
  expect(await browser.evaluate(() => [...document.querySelectorAll('.item-card')].find((c) => (c.textContent || '').includes('PROD_API_TOKEN'))!.textContent!.split('agents never get it').length - 1)).toBe(1);
  await expect(screen.getByRole('button', 'Allow copying PROD_API_TOKEN into .env files')).toBeHidden();
  await expect(screen.getByRole('button', 'Allow api.prod.test for PROD_API_TOKEN')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('button', 'Dismiss copying PROD_API_TOKEN into .env files').click();
  await expect(prod.getByText(/asks to copy/)).toBeHidden();
});

// SPEC-204 review: someone who cannot manage a production secret learns why its requests wait,
// without being told to dismiss them.
test('a member sees why a production secret’s requests wait, without a Dismiss to press', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=global', '&role=member'));
  const prod = browser.locator('.item-card:has-text("PROD_API_TOKEN")');
  await firstShown(prod.getByText(/production secret: agents never get it/));
  await expect(prod.getByText(/Dismiss the request/)).toBeHidden();
  await expect(screen.getByRole('button', 'Dismiss copying PROD_API_TOKEN into .env files')).toBeHidden();
});

// Task #294 (SPEC-308, #622): a production secret's Edit dialog offered Hosts, which the server
// refuses on Save. It says why the secret goes to no host.
test('a production secret’s Edit dialog offers no hosts and says why', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents', '&ambient=0'));
  // A secret agents use keeps its Hosts field.
  await screen.getByRole('button', 'Edit STRIPE_KEY').click();
  const stripe = screen.getByRole('dialog', 'Edit STRIPE_KEY');
  await expect(stripe.getByLabel('Hosts')).toHaveValue('api.stripe.com');
  await stripe.getByRole('button', 'Cancel').click();

  // VIDOC_API_KEY becomes a production secret while its dialog is open (another person allowed it
  // meanwhile): the host typed then is refused with the server's message, and none is bound.
  await screen.getByRole('button', 'Edit VIDOC_API_KEY').click();
  const vidoc = screen.getByRole('dialog', 'Edit VIDOC_API_KEY');
  await vidoc.getByLabel('Hosts').fill('api.vidoc.test');
  await browser.evaluate(() => { (window as any).__yuliusMock.vault.agent.find((s: any) => s.id === 'as_vidoc').cd_prod = true; });
  await vidoc.getByRole('button', 'Save').click();
  await expect(vidoc.getByRole('alert')).toHaveText(/^This is a production secret: production deploys get it and agents never do/);
  expect(await browser.evaluate(() => (window as any).__yuliusMock.vault.agent.find((s: any) => s.id === 'as_vidoc').hosts)).toEqual([]);
  await vidoc.getByRole('button', 'Cancel').click();

  // PROD_API_TOKEN, a production secret with no host: no Hosts textbox, and why.
  await screen.getByRole('radio', 'Global').click();
  await screen.getByRole('button', 'Edit PROD_API_TOKEN').click();
  const prod = screen.getByRole('dialog', 'Edit PROD_API_TOKEN');
  await expect(prod.getByRole('textbox', 'Hosts')).toBeHidden();
  await expect(prod.getByText('None. This is a production secret: agents never get it, so it is sent to no host. Add a separate secret for agents to send to a host.')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await prod.getByRole('button', 'Cancel').click();
});

// Task #611 (SPEC-627): a manager limits an agent secret to methods and paths; its card shows the
// rules, a malformed line is refused before anything is sent, and emptying the field removes them.
test('a manager edits an agent secret’s method and path rules and its card shows them', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents', '&ambient=0'));
  const rulesOf = () => browser.evaluate(() => (window as any).__yuliusMock.vault.agent.find((s: any) => s.id === 'as_stripe').rules || []);
  await screen.getByRole('button', 'Edit STRIPE_KEY').click();
  const edit = screen.getByRole('dialog', 'Edit STRIPE_KEY');
  await expect(edit.getByLabel('Rules')).toHaveValue('');
  await edit.getByLabel('Rules').fill('/v1/charges');
  await edit.getByRole('button', 'Save').click();
  await expect(edit.getByRole('alert')).toHaveText(/write the methods, then a path starting with \//);
  expect(await rulesOf()).toEqual([]);
  await edit.getByLabel('Rules').fill('get, HEAD /v1/charges/*\nPOST /v1/refunds');
  expect(await axeViolations(browser)).toEqual([]);
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  expect(await rulesOf()).toEqual([{ methods: ['GET', 'HEAD'], path: '/v1/charges/*' }, { methods: ['POST'], path: '/v1/refunds' }]);
  await expect(browser.locator('[aria-label="Rules"] .badge:has-text("GET, HEAD /v1/charges/*")')).toBeVisible();
  await expect(browser.locator('[aria-label="Rules"] .badge:has-text("POST /v1/refunds")')).toBeVisible();

  // An edit that leaves the rules alone sends none; emptying the field removes them.
  await screen.getByRole('button', 'Edit STRIPE_KEY').click();
  const again = screen.getByRole('dialog', 'Edit STRIPE_KEY');
  await expect(again.getByLabel('Rules')).toHaveValue('GET, HEAD /v1/charges/*\nPOST /v1/refunds');
  await again.getByLabel('Rules').fill('');
  await again.getByRole('button', 'Save').click();
  await expect(again).toBeHidden();
  expect(await rulesOf()).toEqual([]);
  await expect(browser.locator('[aria-label="Rules"]')).toHaveCount(0);
});

// F 2026-10-14 (task #99): "Value in passwords should be hidden by default even after show, and
// shown after explicitly clicking eye icon." (SPEC-114) F 2026-10-17 (task #194): "this UI is bad,
// fix. For example copy icon is missing and overall": the value, its eye and its one copy icon sit
// in one box, always visible, and the notes get the same box and a copy (SPEC-207).
test('a shown value stays masked until the eye is pressed, and its box always offers the copy', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  // What the page puts on the clipboard, without a clipboard permission.
  await browser.evaluate(() => {
    (window as any).__copied = [];
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text: string) => { (window as any).__copied.push(text); } } });
  });
  const copied = () => browser.evaluate(() => (window as any).__copied.filter((t: string) => t !== ''));
  const inPage = () => browser.evaluate((v: string) => document.body.innerHTML.includes(v), TEAM_VALUE);

  await screen.getByRole('button', 'Show Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  const shown = screen.getByRole('dialog', 'Shared Gmail');
  await expect(shown).toBeVisible();
  // Masked: dots of a fixed length, the value nowhere in the page, a name for screen readers.
  const eye = shown.getByRole('button', 'Show value');
  await expect(eye).toHaveAttribute('aria-pressed', 'false');
  const box = browser.locator('dialog.modal .secret-box:has(.secret-eye)');
  await expect(box).toContainText('••••••••••••');
  await expect(browser.locator('dialog.modal .secret-box .sr-only')).toHaveText('Value hidden');
  expect(await inPage()).toBe(false);
  expect(await axeViolations(browser)).toEqual([]);

  // The copy is in the box after the eye and visible without a hover; it is the value's only copy.
  await browser.mouse.move(0, 0);
  const copy = browser.locator('dialog.modal .secret-box .secret-eye + .secret-copy');
  await expect(copy).toBeVisible();
  await expect(copy).toHaveAttribute('aria-label', 'Copy value');
  expect(await browser.evaluate(() => ({
    copies: document.querySelectorAll('dialog.modal button[aria-label="Copy value"]').length,
    after: document.querySelector('dialog.modal .secret-box + *'),
  }))).toEqual({ copies: 1, after: null });
  // It copies while masked, and says so on itself for a moment.
  await copy.click();
  await expect(copy).toHaveAttribute('title', 'Copied');
  await expect(browser.locator('dialog.modal .secret-eye + .secret-copy svg.icon-check')).toBeVisible();
  await expect(copy).toHaveAttribute('aria-label', 'Copy value');
  await expect(screen.getByText(/Value copied/).first()).toBeVisible();
  expect(await copied()).toEqual([TEAM_VALUE]);
  expect(await inPage()).toBe(false);
  await expect(copy).toHaveAttribute('title', 'Copy value');
  await expect(browser.locator('dialog.modal .secret-eye + .secret-copy svg.icon-copy')).toBeVisible();

  // The eye shows it; pressed again it is masked and gone from the page.
  await eye.click();
  await expect(eye).toHaveAttribute('aria-pressed', 'true');
  await expect(shown.getByText(TEAM_VALUE)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await shown.getByRole('button', 'Copy value').click();
  expect(await copied()).toEqual([TEAM_VALUE, TEAM_VALUE]);
  await eye.click();
  await expect(eye).toHaveAttribute('aria-pressed', 'false');
  expect(await inPage()).toBe(false);

  // Keyboard: the copy is the next stop after the eye.
  await eye.focus();
  await browser.keyboard.press('Tab');
  expect(await browser.evaluate(() => document.activeElement!.getAttribute('aria-label'))).toBe('Copy value');

  // The notes sit in a box of their own, with their own copy.
  await expect(browser.locator('dialog.modal .secret-box:has-text("Recovery codes")')).toBeVisible();
  await shown.getByRole('button', 'Copy notes').click();
  await expect(screen.getByText(/Notes copied/).first()).toBeVisible();
  expect(await copied()).toEqual([TEAM_VALUE, TEAM_VALUE, 'User name: team@example.test\nRecovery codes: mock']);

  // The light theme has no violations either, masked and shown.
  await browser.evaluate(() => document.documentElement.setAttribute('data-theme', 'light'));
  expect(await axeViolations(browser)).toEqual([]);
  await eye.click();
  expect(await axeViolations(browser)).toEqual([]);
  await eye.click();
  await browser.evaluate(() => document.documentElement.removeAttribute('data-theme'));

  // A new Show starts masked again, even after the eye was pressed.
  await eye.click();
  await expect(shown.getByText(TEAM_VALUE)).toBeVisible();
  await shown.getByRole('button', 'Done').click();
  await expect(shown).toBeHidden();
  await screen.getByRole('button', 'Show Shared Gmail').click();
  await expect(screen.getByRole('dialog', 'Shared Gmail').getByRole('button', 'Show value')).toHaveAttribute('aria-pressed', 'false');
  expect(await inPage()).toBe(false);

  // At 390 px the boxes and their buttons stay inside the dialog, shown or masked.
  await browser.setViewport({ width: 390, height: 844 });
  for (const press of [false, true]) {
    if (press) await screen.getByRole('dialog', 'Shared Gmail').getByRole('button', 'Show value').click();
    const outside = await browser.evaluate(() => {
      const dialog = document.querySelector('dialog.modal')!.getBoundingClientRect();
      const parts = [...document.querySelectorAll('dialog.modal .secret-box, dialog.modal .secret-box button')].map((e) => e.getBoundingClientRect());
      return { parts: parts.length, outside: parts.filter((r) => r.left < dialog.left || r.right > dialog.right).length };
    });
    expect(outside).toEqual({ parts: 5, outside: 0 });
  }
});

// SPEC-207 review: a failed copy says so and never shows the check, even right after a copy that
// worked; long notes wrap inside their box and scroll past 240 px, also at 390 px.
test('a failed copy shows no check, and long notes wrap and scroll in their box', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  await firstShown(screen.getByText('Shared Gmail'));
  const notes = `${'x'.repeat(400)}\n${Array.from({ length: 30 }, (_, i) => `Recovery code ${i + 1}`).join('\n')}`;
  await browser.evaluate((text: string) => {
    (window as any).__yuliusMock.vault.team[0].notes = text;
    (window as any).__fail = 0;
    // Each failure names its number, so the test waits for the toast of the copy it just made.
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async () => { if ((window as any).__fail) throw new Error(`Clipboard blocked ${(window as any).__fail++}`); } } });
  }, notes);
  await screen.getByRole('button', 'Show Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  const shown = screen.getByRole('dialog', 'Shared Gmail');
  const copy = browser.locator('dialog.modal .secret-eye + .secret-copy');

  // A copy that worked shows the check; one that fails right after brings the copy icon back.
  await copy.click();
  await expect(copy).toHaveAttribute('title', 'Copied');
  // The failing copy follows in the same round trip, well inside the check's 2 s.
  await browser.evaluate(() => {
    (window as any).__fail = 1;
    (document.querySelector('dialog.modal .secret-eye + .secret-copy') as HTMLButtonElement).click();
  });
  await expect(screen.getByText(/Couldn’t copy: Clipboard blocked 1/)).toBeVisible();
  // Read at once, not waited on: the check of the first copy would clear by itself after 2 s.
  expect(await browser.evaluate(() => {
    const button = document.querySelector('dialog.modal .secret-eye + .secret-copy')!;
    return { title: button.getAttribute('title'), icon: button.querySelector('svg')!.classList.contains('icon-copy') };
  })).toEqual({ title: 'Copy value', icon: true });
  // A first copy that fails never shows the check.
  await shown.getByRole('button', 'Copy notes').click();
  await expect(screen.getByText(/Couldn’t copy: Clipboard blocked 2/)).toBeVisible();
  expect(await browser.evaluate(() => {
    const button = document.querySelector('dialog.modal button[aria-label="Copy notes"]')!;
    return { title: button.getAttribute('title'), icon: button.querySelector('svg')!.classList.contains('icon-copy') };
  })).toEqual({ title: 'Copy notes', icon: true });

  // Long notes wrap (no sideways scroll) and scroll past 240 px, inside the dialog at 390 px.
  await browser.setViewport({ width: 390, height: 844 });
  const box = await browser.evaluate(() => {
    const pre = document.querySelector('dialog.modal .secret-notes')!;
    const dialog = document.querySelector('dialog.modal')!.getBoundingClientRect();
    const outer = pre.closest('.secret-box')!.getBoundingClientRect();
    return { wraps: pre.scrollWidth <= pre.clientWidth, capped: pre.clientHeight <= 240, scrolls: pre.scrollHeight > pre.clientHeight, inside: outer.left >= dialog.left && outer.right <= dialog.right };
  });
  expect(box).toEqual({ wraps: true, capped: true, scrolls: true, inside: true });
  expect(await axeViolations(browser)).toEqual([]);
});

// SPEC-305 (#640): toasts move into an open dialog, and the phone layout pins them at the top
// right, where the dialog's Close is. Four toasts raised at 1440 px (bottom right, no focus moved)
// covered the Close once the window narrowed to 390 px; they now move to the other edge.
// `browserask=0`: exactly the four toasts of this test (no sign-in request 5 s after the start).
test('toasts in a dialog keep off its Close, also after the window narrows', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team', '&browserask=0'));
  await firstShown(screen.getByText('Shared Gmail'));
  // Long notes make the dialog tall, so its Close sits where a fourth toast ends at 390 px.
  const notes = Array.from({ length: 30 }, (_, i) => `Recovery code ${i + 1}`).join('\n');
  await browser.evaluate((text: string) => {
    (window as any).__yuliusMock.vault.team[0].notes = text;
    (window as any).__fail = 1;
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async () => { throw new Error(`Clipboard blocked ${(window as any).__fail++}`); } } });
  }, notes);
  await screen.getByRole('button', 'Show Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  await expect(browser.locator('dialog.modal .secret-eye + .secret-copy')).toBeVisible();
  for (let n = 1; n <= 4; n += 1) {
    // Clicked from script: focus stays where it is.
    await browser.evaluate(() => (document.querySelector('dialog.modal .secret-eye + .secret-copy') as HTMLButtonElement).click());
    await expect(screen.getByText(`Couldn’t copy: Clipboard blocked ${n}`)).toBeVisible();
  }
  // Which of the dialog's Close and Done the toast region overlaps.
  const covered = () => browser.evaluate(() => {
    const a = document.getElementById('toasts')!.getBoundingClientRect();
    const over = (b: DOMRect) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
    const done = [...document.querySelectorAll('dialog.modal .modal-actions button')].find((b) => b.textContent === 'Done')!;
    return {
      toasts: document.querySelectorAll('dialog.modal #toasts .toast').length,
      close: over(document.querySelector('dialog.modal .modal-head button[aria-label="Close"]')!.getBoundingClientRect()),
      done: over(done.getBoundingClientRect()),
    };
  });
  // The dialog gave its Close the keyboard; a tap on its text takes it away, so only the rule for
  // the dialog's Close keeps the toasts off it, not the one for the focused control.
  await browser.evaluate(() => (document.activeElement as HTMLElement).blur());
  expect(await covered()).toMatchObject({ toasts: 4, close: false });
  await browser.setViewport({ width: 390, height: 844 });
  // The page hears of the resize after the viewport changed, not before setViewport returns.
  await expect.poll(covered).toMatchObject({ toasts: 4, close: false });
  expect(await axeViolations(browser)).toEqual([]);
  // At the bottom the toasts cover Done: once Done has the keyboard it wins over the Close
  // (WCAG 2.4.11), and the toasts go back to the top.
  expect(await covered()).toEqual({ toasts: 4, close: false, done: true });
  await browser.evaluate(() => ([...document.querySelectorAll('dialog.modal .modal-actions button')].find((b) => b.textContent === 'Done') as HTMLElement).focus());
  expect(await covered()).toEqual({ toasts: 4, close: true, done: false });
  // Checked again (a resize), they stay: the bottom would clear the Close but cover Done.
  await browser.evaluate(() => window.dispatchEvent(new Event('resize')));
  expect(await covered()).toEqual({ toasts: 4, close: true, done: false });
  // Back in the page, a focused control that both edges cover makes neither better: the toasts
  // stay where they are instead of jumping at each check.
  await browser.evaluate(() => ([...document.querySelectorAll('dialog.modal .modal-actions button')].find((b) => b.textContent === 'Done') as HTMLElement).click());
  await expect(screen.getByRole('dialog', 'Shared Gmail')).toBeHidden();
  expect(await browser.evaluate(() => {
    const host = document.getElementById('toasts')!;
    const tall = Object.assign(document.createElement('button'), { type: 'button', textContent: 'Tall' });
    tall.style.cssText = 'position: fixed; left: 20px; top: 0; bottom: 0; width: 24px';
    document.body.append(tall);
    const at = () => host.classList.contains('flipped');
    const before = at();
    tall.focus();
    const focused = at();
    window.dispatchEvent(new Event('resize'));
    const resized = at();
    tall.remove();
    return { inPage: host.parentElement === document.body, toasts: host.children.length, moved: [focused !== before, resized !== before] };
  })).toEqual({ inPage: true, toasts: 4, moved: [false, false] });
});

// Review of SPEC-040: an older secret's address, user name and seed live in its notes, so its
// notes are edited from their current text, never replaced blindly.
test('editing a team secret loads its current notes after a two-factor code', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  await screen.getByRole('button', 'Edit Shared Gmail').click();
  const edit = screen.getByRole('dialog', 'Edit Shared Gmail');
  // The stored notes cannot be overwritten blindly: the box opens read-only until they are loaded.
  await expect(browser.locator('dialog.modal textarea')).toHaveAttribute('readonly', '');
  await screen.getByRole('button', 'Edit current notes of Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  await expect(browser.locator('dialog.modal textarea')).toHaveValue(/User name: team@example\.test/);
  await browser.locator('dialog.modal textarea').fill('User name: team@example.test\nRecovery codes: new');
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  await screen.getByRole('button', 'Show Shared Gmail').click();
  await expect(screen.getByRole('dialog', 'Shared Gmail').getByText(/Recovery codes: new/)).toBeVisible();
});

/**
 * Pastes `text` into the open team secret dialog's Value field as the clipboard would, after
 * selecting `select` (start, end) of what it holds: whether the page took the paste and the
 * field's type (`password` is what keeps it masked: a field's value is never in the markup).
 */
function pasteTeamValue(browser: any, text: string, select?: [number, number]) {
  return browser.evaluate(({ t, s }: { t: string; s: [number, number] | null }) => {
    const label = [...document.querySelectorAll('dialog.modal label.field')].find((l) => l.querySelector('.field-label')!.textContent === 'Value')!;
    const input = label.querySelector('input') as HTMLInputElement;
    input.focus();
    if (s) input.setSelectionRange(s[0], s[1]);
    const data = new DataTransfer();
    data.setData('text/plain', t);
    const event = new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true });
    input.dispatchEvent(event);
    return { prevented: event.defaultPrevented, type: input.type };
  }, { t: text, s: select || null });
}

// Task #285 (#592): a team secret's Value is a masked one-line field, and the browser drops the
// line breaks of a paste. A team secret keeps them as pasted (CRLF included, unlike an agent
// secret's \n, SPEC-193): Show puts the value on its lines and Copy gives back the pasted text.
test('a pasted multi-line team secret value keeps its line breaks, masked, and Show and Copy return them', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  await browser.evaluate(() => {
    (window as any).__copied = [];
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text: string) => { (window as any).__copied.push(text); } } });
  });
  const copied = () => browser.evaluate(() => (window as any).__copied.filter((t: string) => t !== ''));
  const stored = (title: string) => browser.evaluate((t: string) => (window as any).__yuliusMock.vault.team.find((s: any) => s.title === t).value, title);
  const crlf = 'mock-recovery-0001\r\nmock-recovery-0002\r\nmock-recovery-0003\r\n';
  const lf = 'mock-key-line-01\nmock-key-line-02\n';

  // Add: a CRLF paste (copied on Windows) is kept as pasted; the field stays a masked password
  // field.
  await screen.getByRole('button', 'Add team secret').click();
  const add = screen.getByRole('dialog', 'Add team secret');
  await screen.getByLabel('Title').fill('Recovery codes');
  expect(await pasteTeamValue(browser, crlf)).toEqual({ prevented: true, type: 'password' });
  // The field says so, in its description.
  expect(await browser.evaluate(() => {
    const input = document.querySelector('dialog.modal input[type="password"]')!;
    return document.getElementById(input.getAttribute('aria-describedby')!)!.textContent;
  })).toBe('A pasted value keeps its line breaks.');
  expect(await axeViolations(browser)).toEqual([]);
  await add.getByRole('button', 'Add').click();
  await expect(add).toBeHidden();
  await expect(screen.getByText('Recovery codes').first()).toBeVisible();
  expect(await stored('Recovery codes')).toBe(crlf);

  // Edit: an LF paste over a selection replaces only the selection, the typed text around it stays.
  await screen.getByRole('button', 'Edit Shared Gmail').click();
  const edit = screen.getByRole('dialog', 'Edit Shared Gmail');
  await browser.locator('dialog.modal input[type="password"]').fill('before-SELECTED-after');
  expect(await pasteTeamValue(browser, lf, [7, 15])).toEqual({ prevented: true, type: 'password' });
  // A one-line paste is the browser's, as before.
  expect((await pasteTeamValue(browser, 'one-line')).prevented).toBe(false);
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  const edited = `before-${lf}-after`;
  expect(await stored('Shared Gmail')).toBe(edited);

  // Show: masked until the eye, then on its three lines; the dialog's Copy gives the stored text.
  await screen.getByRole('button', 'Show Shared Gmail').click();
  await setUpTwoFactor(screen, browser);
  const shown = screen.getByRole('dialog', 'Shared Gmail');
  expect(await browser.evaluate((v: string) => document.body.innerHTML.includes(v), 'mock-key-line-01')).toBe(false);
  await shown.getByRole('button', 'Show value').click();
  expect(await browser.evaluate(() => {
    const code = document.querySelector('dialog.modal .secret-value')!;
    const range = document.createRange();
    range.selectNodeContents(code);
    return { text: code.textContent, lines: new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size };
  })).toEqual({ text: edited, lines: 3 });
  expect(await axeViolations(browser)).toEqual([]);
  await shown.getByRole('button', 'Copy value').click();
  await expect(screen.getByText(/Value copied/).first()).toBeVisible();
  expect(await copied()).toEqual([edited]);
  await shown.getByRole('button', 'Done').click();
  await expect(shown).toBeHidden();

  // The card's Copy gives back the CRLF value as pasted.
  await screen.getByRole('button', 'Copy value of Recovery codes').click();
  await expect.poll(copied).toEqual([edited, crlf]);
});

test('members who only read a sandbox cannot add agent secrets', async ({ app, screen }) => {
  await app.open(mock('/s/sandbox-3/secrets?section=agents'));
  await expect(screen.getByRole('button', 'Add agent secret')).toBeDisabled();
});

// Task #203 (SPEC-216): "Agent's secrets for default should allow the agent to set the url by
// itself and prod permission without confirming it by the user, but while creating the secret,
// user can disable the option. Also, team and agent's secrets should be split to per sandbox and
// teamwise. By default they should be per specific sandbox".
test('a new agent secret lets agents set it up unless turned off, and secrets belong to the sandbox by default', async ({ app, browser, screen }) => {
  const scope = () => browser.evaluate(() => (document.querySelector('dialog.modal select') as HTMLSelectElement).value);
  await app.open(mock('/s/studio/secrets?section=agents'));
  await screen.getByRole('button', 'Add agent secret').first().click();
  const dialog = screen.getByRole('dialog', 'Add agent secret');
  await expect(dialog.getByRole('switch', 'Let agents set it up')).toBeChecked();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByLabel('Name').fill('AUTO_KEY');
  await screen.getByLabel('Value').fill('auto-mock-value-1');
  await dialog.getByRole('button', 'Add').click();
  await expect(dialog).toBeHidden();
  const auto = browser.locator('.item-card:has-text("AUTO_KEY")');
  await expect(auto.getByText('Agents set it up')).toBeVisible();
  await expect(auto.getByText(/Not sent anywhere yet: agents bind its hosts/)).toBeVisible();
  await expect(auto.getByText(/Production deploys \(CD\) get it: agents set it up/)).toBeVisible();
  await expect(screen.getByRole('button', 'Let production deploys (CD) get AUTO_KEY')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);

  // Turned off while adding: a person allows its hosts and production deploys, as before.
  await screen.getByRole('button', 'Add agent secret').first().click();
  const manual = screen.getByRole('dialog', 'Add agent secret');
  await manual.getByRole('switch', 'Let agents set it up').click();
  await screen.getByLabel('Name').fill('MANUAL_KEY');
  await screen.getByLabel('Value').fill('manual-mock-value-1');
  await manual.getByRole('button', 'Add').click();
  await expect(manual).toBeHidden();
  const card = browser.locator('.item-card:has-text("MANUAL_KEY")');
  await expect(card.getByText(/Not sent anywhere yet: agents ask for its hosts/)).toBeVisible();
  await expect(card.getByText('Agents set it up')).toBeHidden();
  await expect(screen.getByRole('button', 'Let production deploys (CD) get MANUAL_KEY')).toBeVisible();
  // Its manager turns it on in Edit.
  await screen.getByRole('button', 'Edit MANUAL_KEY').click();
  const edit = screen.getByRole('dialog', 'Edit MANUAL_KEY');
  await expect(edit.getByRole('switch', 'Let agents set it up')).not.toBeChecked();
  await edit.getByRole('switch', 'Let agents set it up').click();
  await edit.getByRole('button', 'Save').click();
  // Agents then send it where they choose: the code first, over the open form (ADR-0317).
  // Closing the code dialog saves nothing and leaves the form open, as it was filled.
  const code = screen.getByRole('dialog', 'Set up two-factor');
  await code.getByRole('button', 'Cancel').click();
  await expect(code).toBeHidden();
  await expect(edit).toBeVisible();
  await expect(edit.getByRole('switch', 'Let agents set it up')).toBeChecked();
  expect((await mockSecret(browser, 'MANUAL_KEY')).auto_allow).toBe(false);
  await edit.getByRole('button', 'Save').click();
  await finishTwoFactor(screen);
  await expect(edit).toBeHidden();
  expect((await mockSecret(browser, 'MANUAL_KEY')).auto_allow).toBe(true);
  await expect(card.getByText('Agents set it up')).toBeVisible();

  // Team secrets: this sandbox's by default, team-wide on request; each badged.
  await screen.getByRole('radio', 'Team secrets').click();
  await expect(browser.locator('.item-card:has-text("Shared Gmail")').getByText('Team-wide')).toBeVisible();
  await screen.getByRole('button', 'Add team secret').click();
  const team = screen.getByRole('dialog', 'Add team secret');
  await team.getByText('More options').click();
  expect(await scope()).toBe('sandbox');
  await screen.getByLabel('Title').fill('Studio deploy box');
  await screen.getByLabel('Value').fill('mock-deploy-box-value');
  await team.getByRole('button', 'Add').click();
  await expect(team).toBeHidden();
  await expect(browser.locator('.item-card:has-text("Studio deploy box")').getByText('This sandbox')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  // Another sandbox has the team-wide one, not this sandbox's; someone who only reads it adds
  // none of its own.
  await app.open(mock('/s/sandbox-3/secrets?section=team'));
  await firstShown(screen.getByText('Shared Gmail'));
  await expect(screen.getByText('Studio deploy box')).toBeHidden();
  await expect(screen.getByRole('button', 'Add team secret')).toBeDisabled();
});

// Founder feedback 2026-10-11 ("ux is a little broken"): the add button sat in a row glued to the
// banner and the list. Like every list page, the header holds the shown section's add button, and
// the section's parts keep the page's spacing.
test('each section adds from the page header and its parts keep their spacing', async ({ app, browser, screen }) => {
  const headerButton = () => browser.evaluate(() => [...document.querySelectorAll('.page-head .page-actions button')].map((b) => b.textContent!.trim()));
  const gaps = () => browser.evaluate(() => {
    const parts = [...document.querySelector('.page-inner > .stack > .stack')!.children].map((el) => el.getBoundingClientRect());
    return parts.slice(1).map((r, i) => Math.round(r.top - parts[i].bottom));
  });
  await app.open(mock('/s/studio/secrets?section=agents'));
  await firstShown(screen.getByText('STRIPE_KEY'));
  expect(await headerButton()).toEqual(['Add agent secret']);
  for (const gap of await gaps()) expect(gap).toBeGreaterThanOrEqual(8);

  await screen.getByRole('radio', 'Team secrets').click();
  await expect(screen.getByText('Shared Gmail')).toBeVisible();
  expect(await headerButton()).toEqual(['Add team secret']);
  for (const gap of await gaps()) expect(gap).toBeGreaterThanOrEqual(8);
});

// Founder feedback 2026-10-11: "when i click outside any popup i want it to close".
test('a click outside a dialog closes it; a click or a selection inside does not', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=team'));
  await screen.getByRole('button', 'Add team secret').first().click();
  const add = screen.getByRole('dialog', 'Add team secret');
  await expect(add).toBeVisible();
  await screen.getByLabel('Title').fill('Draft');
  await screen.getByLabel('Title').click();
  await expect(add).toBeVisible();

  // Selecting text in a field and releasing past the dialog's edge keeps it open.
  const field = await browser.locator('dialog.modal input').first().boundingBox();
  await browser.mouse.move(field!.x + 8, field!.y + field!.height / 2);
  await browser.mouse.down();
  await browser.mouse.move(4, 4);
  await browser.mouse.up();
  await expect(add).toBeVisible();

  // A click on the backdrop, outside the dialog.
  await browser.mouse.move(4, 4);
  await browser.mouse.down();
  await browser.mouse.up();
  await expect(add).toBeHidden();
});

// Issue #291 (SPEC-061): a person who lost their authenticator cannot read secrets; an instance
// administrator (or the superadmin) resets their two-factor from the Users page after a
// confirmation and their own two-factor code, and the reset is in the vault's activity.
test('an administrator resets a lost two-factor from the Users page after their own code', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/users', '&role=admin'));
  await firstShown(screen.getByRole('heading', { level: 1 }), 'Users');
  // Instance administrators read the people; admitting and changing them is the superadmin's.
  await expect(screen.getByRole('button', 'Admit user')).toBeHidden();
  await expect(screen.getByRole('checkbox', 'Access for anna-q')).toBeHidden();
  expect(await browser.evaluate(() => /\bnull\b/.test(document.querySelector('main')!.innerText))).toBe(false);
  const anna = browser.locator('tr:has-text("@anna-q")');
  await expect(anna).toContainText('On');
  // Their own two-factor is not reset here.
  await expect(screen.getByRole('button', 'Reset two-factor of @mkarp')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Reset two-factor of @anna-q').click();
  const confirm = screen.getByRole('dialog', 'Reset two-factor of @anna-q?');
  await expect(confirm.getByText(/set two-factor up again/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await confirm.getByRole('button', 'Reset').click();
  // The administrator's own code first (here: setting their own two-factor up).
  await setUpTwoFactor(screen, browser);
  await expect(anna).toContainText('Off');
  await expect(screen.getByRole('button', 'Reset two-factor of @anna-q')).toBeHidden();

  // In the same page (the mock keeps its state): the Secrets activity names whom.
  await browser.evaluate(() => { window.location.hash = '#/s/studio/secrets?section=team'; });
  await expect(screen.getByText(/reset the two-factor of/).first()).toBeVisible();
});

// SPEC-245 (feedback of an early external user): "Secrets — keys and logins agents use without
// seeing them", with the tabs Project / Global / Personal. Global secrets are defined once and
// switched on per project by an administrator; personal ones are the person's alone.
test('the Project, Global and Personal tabs hold each scope, with a switch for this project', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets'));
  await firstShown(screen.getByText('keys and logins agents use without seeing them', { exact: false }));
  await expect(screen.getByRole('radio', 'Project')).toHaveAttribute('aria-checked', 'true');
  await expect(screen.getByText('STRIPE_KEY')).toBeVisible();
  await expect(screen.getByText('PROD_API_TOKEN')).toBeHidden();
  await expect(screen.getByText('ANNAS_TOKEN')).toBeHidden();

  // Global: each with its switch; off ones are dimmed until an administrator switches them on.
  await screen.getByRole('radio', 'Global').click();
  await expect(screen.getByRole('switch', 'PROD_API_TOKEN on for studio')).toBeChecked();
  const argo = screen.getByRole('switch', 'ARGO_TOKEN on for studio');
  await expect(argo).not.toBeChecked();
  await expect(browser.locator('.item-card.off:has-text("ARGO_TOKEN")')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await argo.click();
  await expect(screen.getByText('ARGO_TOKEN is on for studio', { exact: false })).toBeVisible();
  await expect(argo).toBeChecked();
  await expect(browser.locator('.item-card.off:has-text("ARGO_TOKEN")')).toBeHidden();

  // Personal: nobody else's shows; one added here is the person's and on for this project.
  await screen.getByRole('radio', 'Personal').click();
  await expect(screen.getByText('No personal secrets yet')).toBeVisible();
  await expect(screen.getByText('ANNAS_TOKEN')).toBeHidden();
  await screen.getByRole('button', 'Add personal secret').first().click();
  const dialog = screen.getByRole('dialog', 'Add personal secret');
  await screen.getByLabel('Name').fill('STRIPE_KEY');
  await screen.getByLabel('Value').fill('mock-personal-value-1');
  await dialog.getByRole('button', 'Add').click();
  await expect(dialog).toBeHidden();
  await expect(screen.getByRole('switch', 'STRIPE_KEY on for studio')).toBeChecked();
  // The project's own of that name wins here, and the card says so.
  await expect(screen.getByText('Not used here: this project’s own STRIPE_KEY wins.')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('switch', 'STRIPE_KEY on for studio').click();
  await expect(screen.getByRole('switch', 'STRIPE_KEY on for studio')).not.toBeChecked();

  // The five tabs (Variables too, SPEC-275) fit a phone.
  await browser.setViewport({ width: 390, height: 844 });
  expect(await browser.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

test('a member sees the global secrets but cannot switch or add them', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=global', '&role=member'));
  await expect(screen.getByRole('switch', 'ARGO_TOKEN on for studio')).toBeDisabled();
  await expect(screen.getByText('Instance administrators switch it.').first()).toBeVisible();
  await expect(screen.getByRole('button', 'Add global secret').first()).toBeDisabled();
  expect(await axeViolations(browser)).toEqual([]);
});

// SPEC-275 VAR-009 (task #259): a project's non-secret values sit on a Variables tab beside the
// secrets, in plain, and people with write access add, edit and delete them; an agent secret's
// name is refused.
test('project variables are shown in plain and changed on the Variables tab', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=variables'));
  await expect(screen.getByRole('radio', 'Variables')).toHaveAttribute('aria-checked', 'true');
  await expect(screen.getByText('No variables yet')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Add variable').first().click();
  const add = screen.getByRole('dialog', 'Add variable');
  expect(await browser.evaluate(() => [...document.querySelectorAll('dialog.modal .field-label')].map((l) => l.textContent!.trim()))).toEqual(['Name', 'Value', 'Description']);
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByLabel('Name').fill('ovh');
  await add.getByRole('button', 'Add').click();
  await expect(browser.locator('.field-error')).toHaveText(/Capital letters/);
  // The name of an agent secret of the project is refused, in the dialog.
  await screen.getByLabel('Name').fill('STRIPE_KEY');
  await screen.getByLabel('Value').fill('plain');
  await add.getByRole('button', 'Add').click();
  await expect(add.getByRole('alert')).toHaveText(/STRIPE_KEY is an agent secret/);
  await screen.getByLabel('Name').fill('OVH_ENDPOINT');
  await screen.getByLabel('Value').fill('ovh-ca');
  await screen.getByLabel('Description').fill('OVH region');
  await add.getByRole('button', 'Add').click();
  await expect(add).toBeHidden();
  const card = browser.locator('.item-card:has-text("OVH_ENDPOINT")');
  await expect(card.getByText('ovh-ca')).toBeVisible();
  await expect(card.getByText('OVH region')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Edit OVH_ENDPOINT').click();
  const edit = screen.getByRole('dialog', 'Edit OVH_ENDPOINT');
  await expect(screen.getByLabel('Name')).toBeDisabled();
  await screen.getByLabel('Value').fill('ovh-us');
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  await expect(card.getByText('ovh-us')).toBeVisible();
  await expect(card.getByText('OVH region')).toBeVisible();

  await screen.getByRole('button', 'Delete OVH_ENDPOINT').click();
  await screen.getByRole('dialog', 'Delete OVH_ENDPOINT?').getByRole('button', 'Delete').click();
  await expect(screen.getByText('No variables yet')).toBeVisible();
});

// SPEC-275 review round 1: a member who only reads the sandbox sees its variables in plain but
// cannot add, edit or delete them.
test('members who only read a sandbox see its variables but cannot change them', async ({ app, browser, screen }) => {
  await app.open(mock('/s/sandbox-3/secrets?section=variables'));
  const card = browser.locator('.item-card:has-text("APP_REGION")');
  await firstShown(card.getByText('eu-west-1'));
  await expect(screen.getByRole('button', 'Add variable').first()).toBeDisabled();
  await expect(screen.getByRole('button', 'Edit APP_REGION')).toBeDisabled();
  await expect(screen.getByRole('button', 'Delete APP_REGION')).toBeDisabled();
  expect(await axeViolations(browser)).toEqual([]);
});

// Task #422 (SPEC-440): an agent asked for a copy of a production secret for its own work; a
// person allows it on the production secret's card after their two-factor code, which adds the
// copy bound to the host asked for, or dismisses it. A copy that changes while shown holds its
// Allow copy off for a moment, as a host request's Allow (review of SPEC-440, finding 1).
type Copying = { __yuliusMock: { askCopy(name: string, sandboxId: string, request: object): void; sent?: Record<string, number>; vault: { agent: any[] } }; drawnCopy?: { settling: boolean } | null };
const COPY_POST = 'POST /api/sandboxes/sb_studio/agent-secrets/as_prodtoken/copy';

test('a person allows the copy of a production secret an agent asked for', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=global', '&ambient=0'));
  const prod = browser.locator('.item-card:has-text("PROD_API_TOKEN")');
  await firstShown(prod.getByText(/production secret: agents never get it/));
  await browser.evaluate(() => (window as unknown as Copying).__yuliusMock.askCopy('PROD_API_TOKEN', 'sb_studio', { name: 'OTHER_COPY', hosts: ['dev.example.test'], requested_by: 'alice’s Superagent', reason: '' }));
  await expect(prod.getByText('alice’s Superagent asks for a copy for agents,')).toBeVisible();
  const first = screen.getByRole('button', 'Copy PROD_API_TOKEN for agents as OTHER_COPY');
  await expect.poll(() => first.getAttribute('aria-disabled')).toBe(null);

  // Replaced under the person's pointer: the click on the new Allow copy, the moment it is drawn,
  // sends nothing.
  await browser.evaluate(() => {
    const page = window as unknown as Copying;
    page.drawnCopy = null;
    const watch = new MutationObserver(() => {
      const allow = document.querySelector<HTMLButtonElement>('button[aria-label="Copy PROD_API_TOKEN for agents as PROD_API_TOKEN_AGENT"]');
      if (!allow) return;
      watch.disconnect();
      page.drawnCopy = { settling: allow.getAttribute('aria-disabled') === 'true' };
      allow.click();
    });
    watch.observe(document.body, { childList: true, subtree: true });
    page.__yuliusMock.askCopy('PROD_API_TOKEN', 'sb_studio', { name: 'PROD_API_TOKEN_AGENT', hosts: ['165-245-200-246.sslip.io'], requested_by: '#18', reason: 'run test-b1 rollouts on dev' });
  });
  await expect(prod.getByText('Task #18 asks for a copy for agents,')).toBeVisible();
  expect(await browser.evaluate(() => (window as unknown as Copying).drawnCopy)).toEqual({ settling: true });
  await expect(prod.getByText('The copy asked for changed while this page was open.')).toBeVisible();
  await expect(prod.getByText('For: run test-b1 rollouts on dev')).toBeVisible();
  await expect(prod.getByText(/Allowing adds a separate agent secret with this value/)).toBeVisible();
  const allow = screen.getByRole('button', 'Copy PROD_API_TOKEN for agents as PROD_API_TOKEN_AGENT');
  await expect.poll(() => allow.getAttribute('aria-disabled')).toBe(null);
  expect(await browser.evaluate((key: string) => ((window as unknown as Copying).__yuliusMock.sent || {})[key] || 0, COPY_POST)).toBe(0);
  expect(await axeViolations(browser)).toEqual([]);

  // The copy needs the two-factor code; then it is a project secret bound to the host asked for.
  await allow.click();
  await setUpTwoFactor(screen, browser);
  await expect(prod.getByText(/asks for a copy for agents/)).toBeHidden();
  await screen.getByRole('radio', 'Project').click();
  const copy = browser.locator('.item-card:has-text("PROD_API_TOKEN_AGENT")');
  await expect(copy.getByText('165-245-200-246.sslip.io')).toBeVisible();
  await expect(copy.getByText(/Copy of PROD_API_TOKEN for agents \(asked by #18/)).toBeVisible();
  expect(await browser.evaluate(() => {
    const vault = (window as unknown as Copying).__yuliusMock.vault;
    const made = vault.agent.find((s: any) => s.name === 'PROD_API_TOKEN_AGENT');
    const source = vault.agent.find((s: any) => s.id === 'as_prodtoken');
    return { same: made.value === source.value, hosts: source.hosts, auto: made.auto_allow };
  })).toEqual({ same: true, hosts: [], auto: false });

  // Asked again and dismissed: nothing is added.
  await screen.getByRole('radio', 'Global').click();
  await browser.evaluate(() => (window as unknown as Copying).__yuliusMock.askCopy('PROD_API_TOKEN', 'sb_studio', { name: 'OTHER_COPY', hosts: ['dev.example.test'], requested_by: '#19', reason: '' }));
  const dismiss = screen.getByRole('button', 'Dismiss the copy of PROD_API_TOKEN asked for');
  await expect.poll(() => dismiss.getAttribute('aria-disabled')).toBe(null);
  await dismiss.click();
  await expect(prod.getByText(/asks for a copy for agents/)).toBeHidden();
  expect(await browser.evaluate(() => (window as unknown as Copying).__yuliusMock.vault.agent.some((s: any) => s.name === 'OTHER_COPY'))).toBe(false);
});

// Review of SPEC-440 (finding 2): a member who cannot answer sees the request without its buttons.
test('a member sees an agent’s copy request without Allow copy or Dismiss', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=global', '&role=member&ambient=0'));
  const prod = browser.locator('.item-card:has-text("PROD_API_TOKEN")');
  await firstShown(prod.getByText(/production secret: agents never get it/));
  await browser.evaluate(() => (window as unknown as Copying).__yuliusMock.askCopy('PROD_API_TOKEN', 'sb_studio', { name: 'PROD_API_TOKEN_AGENT', hosts: ['dev.example.test'], requested_by: '#18', reason: '' }));
  await expect(prod.getByText('Task #18 asks for a copy for agents,')).toBeVisible();
  await expect(prod.getByText(/A person who manages this secret and this project’s secrets answers it/)).toBeVisible();
  await expect(screen.getByRole('button', 'Copy PROD_API_TOKEN for agents as PROD_API_TOKEN_AGENT')).toBeHidden();
  await expect(screen.getByRole('button', 'Dismiss the copy of PROD_API_TOKEN asked for')).toBeHidden();
});

test('a manager sees why an old interpreter name needs renaming', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  await firstShown(screen.getByRole('button', 'Edit STRIPE_KEY'));
  await browser.evaluate(() => {
    const db = (window as any).__yuliusMock;
    db.vault.agent.find((s: MockSecret) => s.id === 'as_stripe').name = 'PYTHONPATH';
    db.announceSecrets('sb_studio');
  });
  const card = browser.locator('.item-card').filter({ has: screen.getByText('PYTHONPATH', { exact: true }) });
  await expect(card.getByText(/interpreter setting/)).toBeVisible();
  await expect(card.getByText(/APP_PYTHONPATH/)).toBeVisible();
  await screen.getByRole('button', 'Edit PYTHONPATH').click();
  const edit = screen.getByRole('dialog', 'Edit PYTHONPATH');
  await screen.getByLabel('Name').fill('APP_PYTHONPATH');
  await edit.getByRole('button', 'Save').click();
  await expect(edit).toBeHidden();
  await expect(screen.getByRole('button', 'Edit APP_PYTHONPATH')).toBeVisible();
  await expect(screen.getByText(/interpreter setting/)).toBeHidden();
});

test('the Add agent secret form suggests an available interpreter-safe name', async ({ app, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  await screen.getByRole('button', 'Add agent secret').first().click();
  const add = screen.getByRole('dialog', 'Add agent secret');
  await screen.getByLabel('Name').fill('RUBYOPT');
  await screen.getByLabel('Value').fill('synthetic-test-value');
  await add.getByRole('button', 'Add').click();
  await expect(screen.getByText(/reserved.*APP_RUBYOPT/)).toBeVisible();
  // A reserved name at the length limit cannot take the APP_ prefix.
  const longName = 'GIT_' + 'X'.repeat(60);
  await screen.getByLabel('Name').fill(longName);
  await add.getByRole('button', 'Add').click();
  await expect(screen.getByText(new RegExp(longName + ' is reserved'))).toBeVisible();
  await expect(screen.getByText(new RegExp('APP_' + longName))).toBeHidden();
  await screen.getByLabel('Name').fill('APP_RUBYOPT');
  await add.getByRole('button', 'Add').click();
  await expect(add).toBeHidden();
  await expect(screen.getByRole('button', 'Edit APP_RUBYOPT')).toBeVisible();
});

type Failing = { __yuliusMock: { failPath: string | null; failedReads: number; unanswered: number; announceSecrets(sandboxId: string | null): void } };

// A live secrets.updated reads the agent secrets quietly: a read that fails keeps the list shown,
// undimmed, with no load error (SPEC-704 review: a person's changes are announced now too).
test('a live secrets read that fails keeps the agent secrets shown', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/secrets?section=agents'));
  await expect(screen.getByRole('button', 'Delete STRIPE_KEY')).toBeVisible();
  await browser.evaluate(() => {
    const db = (window as unknown as Failing).__yuliusMock;
    db.failPath = '/api/sandboxes/sb_studio/agent-secrets';
    db.announceSecrets('sb_studio');
  });
  await expect.poll(() => browser.evaluate(() => {
    const db = (window as unknown as Failing).__yuliusMock;
    return db.failedReads > 0 && db.unanswered === 0;
  })).toBe(true);
  await expect(screen.getByRole('button', 'Delete STRIPE_KEY')).toBeVisible();
  await expect(screen.getByText(/Couldn.t load the agent secrets/)).toHaveCount(0);
});
