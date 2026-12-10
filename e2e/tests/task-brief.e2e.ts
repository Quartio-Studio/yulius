import { test, type Browser } from '@e2e-dev/web';
import { expect } from 'e2e';
import { axeViolations, failOnPageErrors, firstShown, mock } from './support.ts';

failOnPageErrors();

// A task's overview shows the task namer's English brief with the person's own request, in any
// language, folded under it (SPEC-709 ENG-004).

type Mocked = {
  __yuliusMock: {
    tasks: { prompt: string; number: number; brief?: string }[];
    request(method: string, path: string, body: unknown): Promise<number>;
    touchTask(sandboxId: string, number: number, changes: Record<string, unknown>): void;
  };
};

const POLISH = 'Popraw literówkę w stopce strony głównej.\nSprawdź też wersję mobilną.';
const BRIEF = 'Fix the typo in the home page footer, on desktop and mobile.';

/** Creates a prepared task from `prompt` in the mock, with `brief` when given; its number. */
async function created(browser: Browser, prompt: string, brief: string | null): Promise<number> {
  return browser.evaluate(async ({ prompt, brief }) => {
    const db = (window as unknown as Mocked).__yuliusMock;
    await db.request('POST', '/api/sandboxes/sb_studio/tasks', { prompt, prepared: true });
    const task = db.tasks.find((t) => t.prompt === prompt);
    if (task && brief) task.brief = brief;
    return task ? task.number : 0;
  }, { prompt, brief });
}

const card = (browser: Browser) => browser.evaluate(() => {
  const heading = [...document.querySelectorAll('h2')].find((el) => (el as HTMLElement).innerText.trim() === 'Request');
  const section = heading ? heading.closest('section') : null;
  const details = section ? section.querySelector('details') : null;
  return section ? {
    brief: (section.querySelector('.ti-brief') as HTMLElement | null)?.innerText ?? null,
    summary: (details?.querySelector('summary') as HTMLElement | null)?.innerText ?? null,
    open: details ? details.open : null,
    request: (section.querySelector('.ti-request-text') as HTMLElement | null)?.textContent ?? null,
  } : null;
});

test('the overview shows the English brief and the Polish request as written', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks', '&ambient=0'));
  const number = await created(browser, POLISH, BRIEF);
  expect(number).toBeGreaterThan(0);
  await app.open(mock(`/s/studio/tasks/${number}`, '&ambient=0'));
  await firstShown(screen.getByRole('heading', { level: 2, name: 'Request' }));
  await expect.poll(() => card(browser)).toEqual({ brief: BRIEF, summary: 'Original request', open: false, request: POLISH });
  await screen.getByText('Original request').click();
  await expect.poll(async () => (await card(browser))?.open).toBe(true);
  expect(await axeViolations(browser)).toEqual([]);
});

test('without a brief the request shows open, as written', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks', '&ambient=0'));
  const number = await created(browser, 'Dodaj tryb ciemny', null);
  await app.open(mock(`/s/studio/tasks/${number}`, '&ambient=0'));
  await firstShown(screen.getByRole('heading', { level: 2, name: 'Request' }));
  await expect.poll(() => card(browser)).toEqual({ brief: null, summary: 'As written', open: true, request: 'Dodaj tryb ciemny' });
});

test('a brief that comes after the overview opened shows without a reload', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks', '&ambient=0'));
  const number = await created(browser, POLISH, null);
  await app.open(mock(`/s/studio/tasks/${number}`, '&ambient=0'));
  await firstShown(screen.getByRole('heading', { level: 2, name: 'Request' }));
  await expect.poll(async () => (await card(browser))?.summary).toBe('As written');
  // The namer answers: the server stores the brief and announces the task, its title kept.
  await browser.evaluate(({ number, brief }) => {
    const db = (window as unknown as Mocked).__yuliusMock;
    db.touchTask('sb_studio', number, { brief });
  }, { number, brief: BRIEF });
  await expect.poll(() => card(browser)).toEqual({ brief: BRIEF, summary: 'Original request', open: false, request: POLISH });
});

test('a started task created a moment ago shows its late brief too', async ({ app, browser, screen }) => {
  await app.open(mock('/s/studio/tasks', '&ambient=0'));
  const number = await created(browser, POLISH, null);
  // It started at once (a title was given, so its start did not wait for the namer).
  await browser.evaluate(({ number }) => {
    (window as unknown as Mocked).__yuliusMock.touchTask('sb_studio', number, { status: 'running', activity: 'working', started: true });
  }, { number });
  await app.open(mock(`/s/studio/tasks/${number}`, '&ambient=0'));
  await firstShown(screen.getByRole('heading', { level: 2, name: 'Request' }));
  await expect.poll(async () => (await card(browser))?.summary).toBe('As written');
  await browser.evaluate(({ number, brief }) => {
    (window as unknown as Mocked).__yuliusMock.touchTask('sb_studio', number, { brief });
  }, { number, brief: BRIEF });
  await expect.poll(async () => (await card(browser))?.brief).toBe(BRIEF);
});
