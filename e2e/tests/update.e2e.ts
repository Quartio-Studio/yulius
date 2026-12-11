import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, mock } from './support.ts';

failOnPageErrors();

// Instance updates and the Jev key (SPEC-001 OPS-006..OPS-009, ADM-001, ADM-002; SPEC-002 ADR-18;
// SPEC-160 OPS-014).
// The mock walks an update through its phases in about six seconds (mock/routes/update.js UPDATE_STEP_MS).

test('an update on offer is announced to the superadmin and runs to the end', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1'));
  // A calm pill in the tab row: the summary of the new commits, leading to the instance page.
  const offer = screen.getByRole('link', /^Update available: An update banner/);
  await expect(offer).toBeVisible();
  await offer.click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Instance');
  await expect(screen.getByText('Update to 9c1e7d3')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);

  await screen.getByRole('button', 'Update now…').click();
  const dialog = screen.getByRole('dialog', /to 9c1e7d3\?$/);
  await expect(dialog.getByText(/The agents don’t notice/)).toBeVisible();
  // Tasks are frozen at once, mid-turn, not at their next step (SPEC-160 OPS-014).
  await expect(dialog.getByText(/Tasks then pause at once, mid-step/)).toBeVisible();
  await dialog.getByRole('button', 'Update to 9c1e7d3').click();
  await expect(dialog).toBeHidden();

  // The steps show while it runs, then the outcome; the banner offers a reload of the new code.
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/Pause tasks/);
  await expect(screen.getByText('Tasks pause at once, mid-step. The agents don’t notice.')).toBeVisible();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/Pausing tasks: 2 of 3 paused\./);
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/next step/);
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/Updated to 9c1e7d3/);
  // The instance page says it all; elsewhere the banner offers a reload of the new code.
  await browser.evaluate(() => { window.location.hash = '#/'; });
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  await expect(screen.getByRole('button', 'Reload')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
});

// SPEC-432 RST-003: a superadmin restarts the server with the version it runs: the tasks pause,
// it restarts and they resume, with no build step; the outcome says "Restarted".
test('a superadmin restarts the server from the instance page', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', ''));
  await screen.getByRole('button', 'Restart…').click();
  const dialog = screen.getByRole('dialog', /^Restart Yulius\?$/);
  await expect(dialog.getByText(/Tasks pause at once, mid-step/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await dialog.getByRole('button', 'Restart').click();
  await expect(dialog).toBeHidden();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/Restarting Yulius/);
  const steps = await browser.evaluate(() => [...document.querySelectorAll('.update-step-title')].map((e) => e.textContent));
  expect(steps.join(' | ')).not.toMatch(/Build/);
  await expect(screen.getByRole('button', 'Cancel restart')).toBeVisible();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/Restarted/);
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/Updated to/);
  // Once it ended, it can be restarted again.
  await expect(screen.getByRole('button', 'Restart…')).toBeVisible();
});

// #1117 (SPEC-439 CUB-003): a cancel shows its outcome from the cancel's own answer, at once,
// with no further read of the update view (held here), and the Cancel button goes; a read asked
// before the cancel and answering after it does not bring the build back.
test('cancelling an update shows its outcome from the cancel’s answer', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&build=hold'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  const cancel = screen.getByRole('button', 'Cancel update');
  await expect(cancel).toBeVisible();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/Building the new version/);
  // A read of the building update is on its way when the cancel is confirmed.
  await updateMock(browser, (m) => { m.holdUpdateReads = true; m.announceUpdate(); });
  await expect.poll(() => updateMock(browser, (m) => m.updateReads())).toBeGreaterThanOrEqual(1);
  await cancel.click();
  const dialog = screen.getByRole('dialog', /^Cancel the update\?$/);
  await expect(dialog.getByText(/The build stops, nothing is installed/)).toBeVisible();
  await dialog.getByRole('button', 'Cancel update').click();
  await expect(dialog).toBeHidden();
  await expect(screen.getByText('The last update was cancelled')).toBeVisible();
  await expect(cancel).toBeHidden();
  // The read asked before the cancel (building) answers first: it does not replace the cancel's
  // answer. Then the rest.
  await updateMock(browser, (m) => { const oldest = m.updateHolds.shift(); if (oldest) oldest(); });
  await expect.poll(() => updateMock(browser, (m) => m.updateReadsTaken)).toBe(1);
  await expect(screen.getByText('The last update was cancelled')).toBeVisible();
  await expect(cancel).toBeHidden();
  // Another read of the page may arrive before the rest is released (CI run ea691b6c, 2026-11-09:
  // one came between counting the held reads and releasing them, which released two): the held
  // reads are counted as they are released, in one call, and such a read is made here on purpose.
  const before = await updateMock(browser, (m) => m.updateReads());
  await updateMock(browser, (m) => m.announceUpdate());
  await expect.poll(() => updateMock(browser, (m) => m.updateReads())).toBeGreaterThan(before);
  const held = await updateMock(browser, (m) => {
    m.holdUpdateReads = false;
    let released = 0;
    while (m.updateReads()) { m.releaseUpdate(); released += 1; }
    return released;
  });
  await expect.poll(() => updateMock(browser, (m) => m.updateReadsTaken)).toBe(held + 1);
  await expect(screen.getByText('The last update was cancelled')).toBeVisible();
  await expect(cancel).toBeHidden();
});

// SPEC-439 CUB-003: while the cancel is on its way its button is busy and cannot be pressed
// again; a cancel that fails says why and leaves the button usable.
test('a cancel on its way is busy, and a failed one says why', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&build=hold&holdpost=/api/admin/update/cancel'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  const cancel = screen.getByRole('button', 'Cancel update');
  await cancel.click();
  await screen.getByRole('dialog', /^Cancel the update\?$/).getByRole('button', 'Cancel update').click();
  await expect(cancel).toBeDisabled();
  await expect(cancel).toHaveAttribute('aria-busy', 'true');
  expect(await axeViolations(browser)).toEqual([]);
  await browser.evaluate(() => (window as unknown as { __yuliusMock: { release: () => void } }).__yuliusMock.release());
  await expect(screen.getByText('The last update was cancelled')).toBeVisible();

  await app.open(mock('/admin/instance', '&update=1&build=hold&failpost=/api/admin/update/cancel'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  const again = screen.getByRole('button', 'Cancel update');
  await again.click();
  await screen.getByRole('dialog', /^Cancel the update\?$/).getByRole('button', 'Cancel update').click();
  await expect(screen.getByText(/Couldn’t cancel the update/)).toBeVisible();
  await expect(again).toBeEnabled();
  await expect(again).not.toHaveAttribute('aria-busy', 'true');
});

// SPEC-342 DPU-006: a deploy running when the build is done is waited for, named under the Build
// step with a link to its project's CI/CD page (an environment run's: Git), before tasks pause.
test('an update waits for a running deploy before it pauses tasks and names it', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&deploying=1'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 })
    .toMatch(/Built\. Waiting for 2 deploy\(s\) to finish before pausing tasks; new deploys are refused until the update installed\./);
  const cd = screen.getByRole('link', 'studio · dev (CD)');
  await expect(cd).toBeVisible();
  await expect(cd).toHaveAttribute('href', '/s/studio/ci');
  await expect(screen.getByRole('link', 'studio · dev-vm (environment run)')).toHaveAttribute('href', '/s/studio/git');
  expect(await axeViolations(browser)).toEqual([]);
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/Pausing tasks: 2 of 3 paused\./);
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/Deploys still running/);
});

// SPEC-342 DPU-005: a deploy still running while tasks pause holds the restart; the pausing step
// names it and offers no Continue without waiting.
test('a deploy running while tasks pause is named and holds the restart', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&deploying=drain'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 })
    .toMatch(/Waiting for 1 deploy\(s\) to finish before restarting\./);
  await expect(screen.getByRole('link', 'studio · dev (CD)')).toBeVisible();
  await expect(screen.getByText('Still in a turn:', { exact: false })).toBeVisible();
  await expect(screen.getByRole('button', 'Continue without waiting')).toBeHidden();
  expect(await axeViolations(browser)).toEqual([]);
});

test('a superadmin can proceed while only a finishing CI run holds the update', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&build=hold'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect(screen.getByText('Building the new version. Tasks keep working meanwhile.')).toBeVisible();
  await updateMock(browser, (m) => {
    Object.assign(m.update.run, {
      state: 'pausing', step: 'pausing', can_proceed: true, progress: null,
      tasks: { paused: 3, total: 3, waiting: [] },
      message: 'Tasks paused. Giving a finishing CI run time to complete.',
    });
    m.announceUpdate();
  });
  await expect(screen.getByText(/Giving a finishing CI run time/)).toBeVisible();
  await screen.getByRole('button', 'Continue without waiting').click();
  const dialog = screen.getByRole('dialog', 'Restart without waiting?');
  await expect(dialog.getByText(/CI runs still executing at shutdown will be queued again/)).toBeVisible();
  await dialog.getByRole('button', 'Restart now').click();
  await expect(screen.getByText('Installing the new version.')).toBeVisible();
  await expect(screen.getByRole('button', 'Continue without waiting')).toBeHidden();
});

test('Proceed during a deploy holds a same-build restart until the deploy finishes', async ({ app, browser }) => {
  await app.open(mock('/admin/instance'));
  const result = await updateMock(browser, async (m) => {
    await m.request('POST', '/api/admin/restart', { confirm: true });
    const run = m.update.run;
    Object.assign(run, { can_proceed: false, deploys: [{ sandbox: 'studio', environment: 'dev', kind: 'cd', run: 'cdr_late' }] });
    const held = await m.request('POST', '/api/admin/update/proceed');
    const heldState = run.state;
    Object.assign(run, { can_proceed: true, deploys: [] });
    const released = await m.request('POST', '/api/admin/update/proceed');
    return [held, heldState, released, run.step, run.message];
  });
  expect(result).toEqual([200, 'pausing', 200, 'stopping', 'Stopping the server. Agent sessions keep running.']);
});

// The superadmin's Update button beside the account button (SPEC-133, task #121).
const footButton = (browser: Browser, name: string | RegExp) => browser.locator('.sidebar-foot').getByRole('button', name);

test('the sidebar foot offers Update and starts it after one confirmation', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  // Dismissing the tab-row pill hides the announcement, never the button (UPB-006).
  await screen.getByRole('button', 'Dismiss until the next update').click();
  await expect(screen.getByRole('link', /^Update available:/)).toBeHidden();
  const button = footButton(browser, 'Update Yulius to 9c1e7d3');
  await expect(button).toBeVisible();
  await expect(button).toHaveText('Update');
  await expect(button).toHaveAttribute('title', /^Update available: An update banner/);
  expect(await axeViolations(browser)).toEqual([]);

  // One click: the instance page's confirmation, on the page in view (UPB-003).
  await button.click();
  const dialog = screen.getByRole('dialog', 'Update Yulius to 9c1e7d3?');
  await expect(dialog.getByText(/The agents don’t notice/)).toBeVisible();
  await dialog.getByRole('button', 'Cancel').click();
  await expect(dialog).toBeHidden();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');

  await button.click();
  await screen.getByRole('dialog', 'Update Yulius to 9c1e7d3?').getByRole('button', 'Update to 9c1e7d3').click();
  await expect(screen.getByText('Update started. Tasks keep working while it builds.')).toBeVisible();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  // While it runs the button says so and leads to the page with the steps (UPB-004).
  const running = footButton(browser, /^Updating/);
  await expect(running).toBeVisible();
  await running.click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Instance');
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/Updated to 9c1e7d3/);
  await expect(footButton(browser, 'Version and updates')).toBeVisible();
});

test('without the update helper the button opens the instance page', async ({ app, screen, browser }) => {
  await app.open(mock('/', '&update=1&helper=0'));
  await footButton(browser, 'Update Yulius to 9c1e7d3').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Instance');
  await expect(screen.getByText(/Updates need the update helper/)).toBeVisible();
  await expect(browser.locator('dialog[open]')).toHaveCount(0);
  await expect(footButton(browser, 'Update Yulius to 9c1e7d3')).toHaveAttribute('title', /needs the update helper/);
});

test('with nothing on offer the button and the account menu lead to the instance page', async ({ app, browser, screen }) => {
  await app.open(mock('/'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  const quiet = footButton(browser, 'Version and updates');
  await expect(quiet).toBeVisible();
  await expect(quiet).toHaveText('');
  await quiet.click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Instance');

  await browser.evaluate(() => { window.location.hash = '#/'; });
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  await screen.getByRole('button', /account menu$/).click();
  await screen.getByRole('menuitem', 'Version and updates').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Instance');
});

test('at its narrowest the sidebar keeps the account name and the Update button', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1'));
  await screen.getByRole('separator', 'Resize sidebar').press('Home');
  await expect.poll(() => browser.evaluate(() => Math.round(document.querySelector('.sidebar')!.getBoundingClientRect().width))).toBe(200);
  await expect(footButton(browser, 'Update Yulius to 9c1e7d3')).toHaveText('Update');
  const fit = await browser.evaluate(() => {
    const foot = document.querySelector('.sidebar-foot')!.getBoundingClientRect();
    const button = document.querySelector('.sidebar-foot .update-btn')!.getBoundingClientRect();
    const name = document.querySelector('.sidebar-foot .user-name')!.getBoundingClientRect();
    return { inside: button.left >= foot.left && button.right <= foot.right, name: name.width > 8 };
  });
  expect(fit).toEqual({ inside: true, name: true });
  expect(await axeViolations(browser)).toEqual([]);
});

test('instance administrators get neither the button nor the menu entry', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1&role=admin'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  await screen.getByRole('button', /account menu$/).click();
  await expect(screen.getByRole('menuitem', 'Users')).toBeVisible();
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/Version and updates/);
  expect(await browser.locator('.sidebar-foot .update-btn:not([hidden])').count()).toBe(0);
});

test('in the phone drawer the account name and the Update button fit', async ({ app, browser, screen }) => {
  await browser.setViewport({ width: 390, height: 844 });
  await app.open(mock('/', '&update=1'));
  await screen.getByRole('button', 'Open navigation').click();
  const button = footButton(browser, 'Update Yulius to 9c1e7d3');
  await expect(button).toBeVisible();
  await expect(button).toHaveText('Update');
  const fit = await browser.evaluate(() => {
    const foot = document.querySelector('.sidebar-foot')!.getBoundingClientRect();
    const button = document.querySelector('.sidebar-foot .update-btn')!.getBoundingClientRect();
    const name = document.querySelector('.sidebar-foot .user-name')!.getBoundingClientRect();
    return { inside: button.left >= foot.left && button.right <= foot.right, name: name.width > 8 };
  });
  expect(fit).toEqual({ inside: true, name: true });
  expect(await axeViolations(browser)).toEqual([]);
});

test('a rolled-back update is said plainly', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=fail'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/The last update was rolled back/);
  await expect(screen.getByText(/did not become healthy/)).toBeVisible();
  await browser.evaluate(() => { window.location.hash = '#/'; });
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 5000 }).toMatch(/The update was rolled back; the previous version runs/);
});

// SPEC-700 SIG-007: the helper's check of the release signature shows while the update runs and
// in its outcome; an unsigned release warns and says it is installed anyway (the switch is off).
test('an unsigned release warns while it installs, and a verified one says so quietly', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&signature=unsigned'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect(screen.getByText(/This server does not require a verified signature yet, so the update goes on/)).toBeVisible();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/Updated to 9c1e7d3/);
  const text = await browser.evaluate(() => document.body.innerText);
  expect(text).toContain('This release is not hybrid-signed. Not hybrid-signed: the ML-DSA-65 half is missing. It was installed anyway: this server does not require a verified signature yet.');
  expect(await axeViolations(browser)).toEqual([]);

  await app.open(mock('/admin/instance', '&update=1&signature=verified'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/Updated to 9c1e7d3/);
  const verified = await browser.evaluate(() => document.body.innerText);
  expect(verified).toContain('Release signature: Signed with key 009674df0f8bdbe5: Ed25519 and ML-DSA-65 both verify.');
  expect(verified).not.toContain('hybrid-signed');
});

// Review round 1 of SPEC-700: an ended update's warning says what happened to that update.
test('a rolled-back or refused update says so beside its signature warning', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=fail&signature=unsigned'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/The last update was rolled back/);
  const rolledBack = await browser.evaluate(() => document.body.innerText);
  expect(rolledBack).toContain('This release is not hybrid-signed. Not hybrid-signed: the ML-DSA-65 half is missing. This server did not require a verified signature for this build.');
  expect(rolledBack).not.toContain('installed anyway');
  expect(rolledBack).not.toContain('goes on');

  await app.open(mock('/admin/instance', '&update=1&signature=refused'));
  await screen.getByRole('button', 'Update now…').click();
  await screen.getByRole('dialog', /to 9c1e7d3\?$/).getByRole('button', 'Update to 9c1e7d3').click();
  await expect.poll(() => browser.evaluate(() => document.body.innerText), { timeout: 15000 }).toMatch(/The last update failed/);
  const refused = await browser.evaluate(() => document.body.innerText);
  expect(refused).toContain('This release’s signature does not verify. The ML-DSA-65 half of the signature does not verify. This server requires a verified release signature, so the build was refused.');
  expect(await axeViolations(browser)).toEqual([]);
});

test('members see no offer and no instance page', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1&role=member'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/Update available/);
  // No Update button and no menu entry: updates are the superadmin's (UPB-001, UPB-007).
  expect(await browser.locator('.sidebar-foot .update-btn:not([hidden])').count()).toBe(0);
  await screen.getByRole('button', /account menu$/).click();
  await expect(screen.getByRole('menuitem', 'Sign out')).toBeVisible();
  expect(await browser.evaluate(() => document.body.innerText)).not.toMatch(/Version and updates/);
  await app.open(mock('/admin/instance', '&update=1&role=member'));
  await expect(screen.getByText(/Only the superadmin manages updates/)).toBeVisible();
});

test('setup asks for the Jev key, then the Vidoc key, both optional', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&setup=1&signedout=1'));
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Set up this instance');
  await screen.getByLabel('Setup token').fill('YUL-SETUP-1234');
  await browser.locator('input[autocomplete="new-password"]').nth(0).fill('a long enough password');
  await browser.locator('input[autocomplete="new-password"]').nth(1).fill('a long enough password');
  await browser.locator('#ack-recover').check();
  await browser.locator('#ack-stored').check();
  await screen.getByRole('button', 'Create superadmin').click();

  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Task intake with Jev');
  await expect(screen.getByRole('button', 'Skip for now')).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await browser.locator('#setup-jev').fill('jev-good-key-0001');
  await screen.getByRole('button', 'Save and test').click();
  await expect(screen.getByText(/the key works/)).toBeVisible();
  await screen.getByRole('button', 'Continue').click();

  // SPEC-195 VDK-004: the Vidoc key is the last optional step, and skipping it changes nothing.
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Security scans with Vidoc');
  await expect(screen.getByText(/The code being scanned is sent to Vidoc/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('button', 'Skip for now').click();
  // SPEC-283: the first Claude subscription is the last step, skippable too.
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Add your first Claude subscription');
  await screen.getByRole('button', 'Skip for now').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
  await app.open(mock('/admin/instance'));
  await expect(screen.getByText(/No key: security scans are off/)).toBeVisible();
});

test('the Vidoc setup step saves and tests a key', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&setup=1&signedout=1'));
  await screen.getByLabel('Setup token').fill('YUL-SETUP-1234');
  await browser.locator('input[autocomplete="new-password"]').nth(0).fill('a long enough password');
  await browser.locator('input[autocomplete="new-password"]').nth(1).fill('a long enough password');
  await browser.locator('#ack-recover').check();
  await browser.locator('#ack-stored').check();
  await screen.getByRole('button', 'Create superadmin').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Task intake with Jev');
  await screen.getByRole('button', 'Skip for now').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Security scans with Vidoc');
  await browser.locator('#setup-vidoc').fill('vidoc-good-key-0001');
  await screen.getByRole('button', 'Save and test').click();
  await expect(screen.getByText(/vidoc-1 is available/)).toBeVisible();
  await screen.getByRole('button', 'Continue').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Add your first Claude subscription');
  await screen.getByRole('button', 'Skip for now').click();
  await expect(screen.getByRole('heading', { level: 1 })).toHaveText('Sandboxes');
});

test('the superadmin sets, tests, replaces and removes the Jev key', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance'));
  await expect(screen.getByText(/No key: task intake checks nothing/)).toBeVisible();
  await browser.locator('#settings-jev').fill('jev-bad-key-0001');
  await screen.getByRole('region', 'Jev key').getByRole('button', 'Save').click();
  await expect(screen.getByText(/Jev refused this key/)).toBeVisible();
  await browser.locator('#settings-jev').fill('jev-good-key-0002');
  await screen.getByRole('region', 'Jev key').getByRole('button', 'Replace').click();
  await expect(screen.getByText(/the key works/)).toBeVisible();
  await expect(screen.getByText(/In use: saved here/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('region', 'Jev key').getByRole('button', 'Remove').click();
  await screen.getByRole('dialog', 'Remove the Jev key?').getByRole('button', 'Remove').click();
  await expect(screen.getByText(/No key: task intake checks nothing/)).toBeVisible();
});

test('the superadmin sets, tests, replaces and removes the Vidoc key', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance'));
  await expect(screen.getByText(/No key: security scans are off/)).toBeVisible();
  await browser.locator('#settings-vidoc').fill('vidoc-bad-key-0001');
  await screen.getByRole('region', 'Vidoc key').getByRole('button', 'Save').click();
  await expect(screen.getByText(/Vidoc refused this key/)).toBeVisible();
  await browser.locator('#settings-vidoc').fill('vidoc-good-key-0002');
  await screen.getByRole('region', 'Vidoc key').getByRole('button', 'Replace').click();
  await expect(screen.getByText(/vidoc-1 is available/)).toBeVisible();
  expect(await axeViolations(browser)).toEqual([]);
  await screen.getByRole('region', 'Vidoc key').getByRole('button', 'Remove').click();
  await screen.getByRole('dialog', 'Remove the Vidoc key?').getByRole('button', 'Remove').click();
  await expect(screen.getByText(/No key: security scans are off/)).toBeVisible();
});

test('a Vidoc key file shows as config and moves into settings in one click', async ({ app, screen }) => {
  await app.open(mock('/admin/instance', '&vidoc=config'));
  await expect(screen.getByText(/YULIUS_VIDOC_API_KEY_FILE/)).toBeVisible();
  await screen.getByRole('region', 'Vidoc key').getByRole('button', 'Save it here').click();
  await expect(screen.getByRole('region', 'Vidoc key').getByText(/In use: saved here/)).toBeVisible();
});

test('a key file shows as config and moves into settings in one click', async ({ app, screen }) => {
  await app.open(mock('/admin/instance', '&jev=config'));
  await expect(screen.getByText(/the key from the server’s configuration/)).toBeVisible();
  await screen.getByRole('button', 'Save it here').click();
  await expect(screen.getByText(/In use: saved here/)).toBeVisible();
});

// Opening the instance page checks main by itself; "Check now" stays for a later look (SPEC-149,
// task #143).
test('opening the instance page checks main without a click', async ({ app, screen }) => {
  // The mock's last check is 10 minutes old.
  await app.open(mock('/admin/instance', '&update=1'));
  await expect(screen.getByText(/^Checked just now with the GitHub App\.$/)).toBeVisible();
  await expect(screen.getByRole('button', 'Check now')).toBeEnabled();
});

test('an automatic check that fails keeps the last result and raises no error', async ({ app, browser, screen }) => {
  await app.open(mock('/admin/instance', '&update=1&failpost=/api/admin/update/check'));
  await expect(screen.getByText('Update to 9c1e7d3')).toBeVisible();
  // The automatic check was sent and failed; it has settled once the button is enabled again.
  await expect.poll(() => browser.evaluate(() => (window as unknown as { __yuliusMock: { failedPosts: number } }).__yuliusMock.failedPosts)).toBe(1);
  await expect(screen.getByRole('button', 'Check now')).toBeEnabled();
  await expect(screen.getByText(/^Checked 10 min ago with the GitHub App\.$/)).toBeVisible();
  expect(await browser.locator('.toast').count()).toBe(0);
  // Asked for, a failed check is said.
  await screen.getByRole('button', 'Check now').click();
  await expect(screen.getByText(/Couldn’t check for updates/)).toBeVisible();
});

// #502 (SPEC-226 UPC-002): reads of the update view overlap (events, the reconnect, the poll); an
// older read answering after a newer one must not bring its older view back.
type UpdateMock = {
  update: { offer: string | null; run: { state: string; step: string; message: string } };
  request(method: string, path: string, body?: object): Promise<number>;
  holdUpdateReads: boolean;
  updateReads: () => number;
  updateHolds: (() => void)[];
  updateReadsTaken: number;
  releaseUpdate: () => void;
  announceUpdate: () => void;
};
const updateMock = <T>(browser: Browser, run: (m: UpdateMock) => T) => browser.evaluate(`(${run.toString()})(window.__yuliusMock)`) as Promise<T>;

test('an older update read answering last does not replace a newer one', async ({ app, browser, screen }) => {
  await app.open(mock('/', '&update=1'));
  const offer = screen.getByRole('link', /^Update available:/);
  await expect(offer).toBeVisible();
  // A read starts while the update is on offer; the offer goes (installed elsewhere) and a second
  // read starts. Each answers what it saw when it arrived.
  await updateMock(browser, (m) => { m.holdUpdateReads = true; m.announceUpdate(); });
  await expect.poll(() => updateMock(browser, (m) => m.updateReads())).toBe(1);
  await updateMock(browser, (m) => { m.update.offer = null; m.announceUpdate(); });
  await expect.poll(() => updateMock(browser, (m) => m.updateReads())).toBe(2);
  // The newer answer first: the offer is gone.
  await updateMock(browser, (m) => m.releaseUpdate());
  await expect.poll(() => updateMock(browser, (m) => m.updateReadsTaken)).toBe(1);
  await expect(offer).toBeHidden();
  // The older answer last: once read it is handled at once, and dropped.
  await updateMock(browser, (m) => m.releaseUpdate());
  await expect.poll(() => updateMock(browser, (m) => m.updateReadsTaken)).toBe(2);
  await expect(offer).toBeHidden();
});
