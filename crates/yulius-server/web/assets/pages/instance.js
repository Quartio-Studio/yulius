// Instance (superadmin; SPEC-001 OPS-006..OPS-009, ADM-002): the version this server runs, the
// update offered from main (checked when the page opens, SPEC-149) with its new commits, "Update
// now" and the update's progress (building → pausing tasks → restarting → resuming, with a
// failure or rollback said plainly, and the new version's re-check of sandboxes' Docker), a
// restart with the running version (pausing tasks → restarting → resuming, SPEC-432), the address
// and whether GitHub accepts it for sign-in (SPEC-466), the move to another host (SPEC-470), the
// Claude Code sandboxes run (SPEC-461),
// whether sandboxes get Docker (SPEC-203), the leftovers on the disk (SPEC-215), and the Jev and
// Vidoc keys.

import { h, icon, setChildren, toast, errorToast, confirmDialog, badge, skeleton } from '../dom.js';
import { relLong, dateTime, shortSha } from '../format.js';
import { BRAND } from '../brand.js';
import { pageFrame } from './common.js';
import { keySettingsCard } from '../instancekeys.js';
import { sandboxDockerCard, hostCheckKeptDocker, hostCheckItems } from '../sandboxdocker.js';
import { claudeCodeCard } from '../claudecode.js';
import { leftoversCard } from '../leftovers.js';
import { limitsCard } from '../instancelimits.js';
import { addressCard } from '../instanceaddress.js';
import { moveCard } from '../instancemove.js';
import { confirmAndStartUpdate, UPDATE_OUTCOMES as OUTCOMES } from '../updates.js';

const REPO_URL = 'https://github.com/Quartio-Studio/yulius';
const STEPS = [
  ['building', 'Build', 'The new version is built on this server while tasks keep working.'],
  ['pausing', 'Pause tasks', 'Tasks pause at once, mid-step. The agents don’t notice.'],
  ['restarting', 'Restart', 'Installs and starts the new version, after a database backup.'],
  ['resuming', 'Resume', 'Tasks continue one by one.'],
];
/** A restart builds and installs nothing (SPEC-432 RST-002). */
const RESTART_STEPS = [
  ['pausing', 'Pause tasks', 'Tasks pause at once, mid-step. The agents don’t notice.'],
  ['restarting', 'Restart', 'Stops and starts the server with the version it runs.'],
  ['resuming', 'Resume', 'Tasks continue one by one.'],
];

function commitLink(sha, text) {
  return h('a', { class: 'mono', href: `${REPO_URL}/commit/${sha}`, target: '_blank', rel: 'noopener noreferrer' }, text || shortSha(sha) || 'unknown');
}

function progressBar(progress, label) {
  const total = progress && progress.total;
  const done = progress ? progress.done : 0;
  const pct = total ? Math.min(100, Math.floor((done / total) * 100)) : null;
  return h('div', { class: 'update-progress' },
    h('div', { class: ['update-track', pct === null && 'indeterminate'], role: 'progressbar', 'aria-label': label, 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': pct === null ? undefined : pct },
      h('div', { class: 'update-fill', style: pct === null ? null : { width: `${pct}%` } })),
    h('span', { class: 'muted xs update-count' }, total ? `${done} of ${total}` : ''));
}

/** The deploys an update waits for, each linking where its run shows: CI/CD for a CD run, Git for
 * a delivery environment run (SPEC-342). */
function deploysLine(deploys) {
  return h('div', { class: 'muted xs' }, 'Deploys still running: ', deploys.map((d, n) => {
    const environment = d.kind === 'environment';
    const route = `/s/${encodeURIComponent(d.sandbox)}/${environment ? 'git' : 'ci'}`;
    return h('span', null, n ? ', ' : '',
      h('a', { href: route, dataset: { route } }, `${d.sandbox} · ${d.environment} (${environment ? 'environment run' : 'CD'})`));
  }));
}

/** The stepper of a running update or restart. */
function stepper(run) {
  const steps = run.restart ? RESTART_STEPS : STEPS;
  const index = steps.findIndex(([state]) => state === run.state);
  return h('ol', { class: 'update-steps' }, steps.map(([state, title, text], i) => {
    const status = i < index ? 'done' : i === index ? 'current' : 'next';
    let extra = null;
    if (status === 'current' && state === 'building') extra = progressBar(run.progress, 'Build progress');
    if (status === 'current' && state === 'resuming') extra = progressBar(run.progress, 'Tasks resumed');
    if (status === 'current' && state === 'pausing' && run.tasks) {
      const t = run.tasks;
      extra = h('div', { class: 'stack-sm' },
        progressBar({ done: t.paused, total: Math.max(t.total, 1) }, 'Tasks paused'),
        t.waiting.length
          ? h('div', { class: 'muted xs' }, 'Still in a turn: ', t.waiting.map((w, n) => h('span', null, n ? ', ' : '',
            h('a', { href: `/s/${encodeURIComponent(w.sandbox)}/t/${w.number}`, dataset: { route: `/s/${encodeURIComponent(w.sandbox)}/t/${w.number}` } }, `#${w.number} ${w.title}`))))
          : null,
        // Only a task that could not be frozen waits for its turn to end (SPEC-160 OPS-011).
        t.deadline && t.waiting.length ? h('div', { class: 'muted xs' }, `If a task is still in a turn at ${dateTime(t.deadline)}, the update is cancelled and nothing changes.`) : null);
    }
    // Deploys running when the build is done finish before tasks pause and the restart (SPEC-342).
    if (status === 'current' && (state === 'building' || state === 'pausing') && run.deploys && run.deploys.length) {
      extra = h('div', { class: 'stack-sm' }, extra, deploysLine(run.deploys));
    }
    return h('li', { class: ['update-step', `update-step-${status}`], 'aria-current': status === 'current' ? 'step' : null },
      h('span', { class: 'update-step-mark', 'aria-hidden': 'true' }, status === 'done' ? icon('check', { size: 12 }) : status === 'current' ? h('span', { class: 'spinner' }) : String(i + 1)),
      h('div', { class: 'update-step-body' },
        h('div', { class: 'update-step-title' }, title, status === 'current' ? h('span', { class: 'sr-only' }, ' (in progress)') : null),
        h('div', { class: 'muted xs' }, status === 'current' && run.message ? run.message : text),
        extra));
  }));
}

/** The update helper's check of the target commit's release signature (SPEC-700 SIG-007): a quiet
 * line when Ed25519 and ML-DSA-65 both verify, a warning that says what is wrong otherwise, and
 * whether the server installs it anyway (the switch off) or refused it. */
function signatureLine(signature, state) {
  if (!signature) return null;
  if (signature.state === 'verified') {
    return h('p', { class: 'muted small update-signature' }, icon('shield', { size: 14 }), ` Release signature: ${signature.reason}`);
  }
  const title = {
    unsigned: 'This release is not hybrid-signed.',
    invalid: 'This release’s signature does not verify.',
    unchecked: 'This release’s signature could not be checked.',
  }[signature.state] || 'This release’s signature is not verified.';
  const then = signature.required
    ? 'This server requires a verified release signature, so the build was refused.'
    : state === 'succeeded' || state === 'rolled_back'
      ? 'It was installed anyway: this server does not require a verified signature yet.'
      : 'This server does not require a verified signature yet, so the update goes on.';
  return h('div', { class: 'banner banner-warn update-signature', role: 'status' }, icon('warn', { size: 16 }),
    h('div', { class: 'banner-text' }, h('strong', null, title), ` ${signature.reason} ${then}`));
}

/** The outcome of the last update or restart. */
function outcome(run) {
  const tone = { succeeded: 'ok', failed: 'danger', rolled_back: 'danger', cancelled: '' }[run.state];
  const title = run.restart ? {
    succeeded: 'Restarted',
    failed: 'The last restart failed',
    cancelled: 'The last restart was cancelled',
  }[run.state] : {
    succeeded: `Updated to ${shortSha(run.target.commit) || 'unknown'}`,
    failed: 'The last update failed',
    rolled_back: 'The last update was rolled back',
    cancelled: 'The last update was cancelled',
  }[run.state];
  const when = run.finished_at ? relLong(run.finished_at) : '';
  return h('div', { class: ['update-outcome', tone && `update-outcome-${tone}`] },
    h('div', { class: 'row' }, icon(run.state === 'succeeded' ? 'check' : run.state === 'cancelled' ? 'clock' : 'warn', { size: 16 }),
      h('strong', null, title), h('span', { class: 'muted small' }, [when, run.requested_by ? `started by ${run.requested_by}` : null].filter(Boolean).join(' · '))),
    run.state === 'rolled_back' ? h('p', { class: 'small' }, 'The previous version and its database were restored and run again. Tasks continued.') : null,
    run.error ? h('p', { class: 'small' }, run.error) : null,
    signatureLine(run.signature, run.state),
    dockerRecheck(run.docker),
    run.log_tail && run.log_tail.length
      ? h('details', null, h('summary', { class: 'muted small' }, 'Last lines of the helper’s output'), h('pre', { class: 'update-log mono' }, run.log_tail.join('\n')))
      : null);
}

/** The new version's re-check of sandboxes' Docker after the install (SPEC-203 HST-012), in one
 * line: its items are the Sandbox Docker card's, which shows the latest root check (#674). */
function dockerRecheck(report) {
  if (!report) return null;
  if (report.ok) return h('p', { class: 'muted small' }, icon('check', { size: 14 }), ' Sandboxes still get Docker.');
  if (hostCheckKeptDocker(report)) {
    return h('p', { class: 'muted small' }, icon('warn', { size: 14 }), ` Sandboxes still get Docker; the host check after it left ${hostCheckItems(report)} to fix (Sandbox Docker, below).`);
  }
  return h('div', { class: 'banner banner-warn', role: 'status' }, icon('warn', { size: 16 }),
    h('div', { class: 'banner-text' }, h('strong', null, 'Sandboxes may have lost Docker with this update.'), ' The Sandbox Docker card below has the latest host check.'));
}

/** Superadmin: version, updates, address, the move to another host, Claude Code, resource limits, sandboxes' Docker, the Jev and Vidoc keys. */
export function mountInstancePage(ctx) {
  if (!ctx.isSuperadmin()) {
    const frame = pageFrame({ title: 'Instance' });
    frame.body.append(h('div', { class: 'card placeholder' }, 'Only the superadmin manages updates and the instance keys.'));
    return { el: frame.el };
  }
  const frame = pageFrame({ title: 'Instance', sub: 'version, updates, address, moving to another host, Claude Code, resource limits, sandboxes’ Docker, leftovers, the Jev and Vidoc keys' });
  const updatesBody = h('div', { class: 'settings-body instance-body' }, skeleton('Loading updates…', 3, { block: true }));
  const checkButton = h('button', { type: 'button', class: 'btn btn-sm', onClick: () => checkNow() }, icon('refresh', { size: 14 }), 'Check now');
  const updatesCard = h('section', { class: 'settings-section', 'aria-labelledby': 'updates-title' },
    h('div', { class: 'settings-head' }, icon('download', { size: 16 }), h('h2', { id: 'updates-title' }, 'Updates'), h('span', { class: 'muted small' }, 'from main of Quartio-Studio/yulius'), h('span', { class: 'spacer' }), checkButton),
    updatesBody);
  const claude = claudeCodeCard(ctx);
  const docker = sandboxDockerCard(ctx);
  const leftovers = leftoversCard(ctx);
  const address = addressCard(ctx);
  const move = moveCard(ctx);
  frame.body.append(updatesCard, address.el, move.el, claude.el, limitsCard(ctx), docker.el, leftovers.el, keySettingsCard(ctx, 'jev'), keySettingsCard(ctx, 'vidoc'));

  /** Whether a cancel is on its way to the server (its button is busy, SPEC-439). */
  let cancelling = false;
  /** The run outcome last rendered; `undefined` before the first render. */
  let shownOutcome;

  function render(view) {
    if (!view) return;
    const run = view.run;
    // An update that ends while the page is open wrote a new host check: the Sandbox Docker
    // card, which the outcome points to, reads it again (#674).
    const ended = run && OUTCOMES.has(run.state) ? `${run.id}:${run.state}:${run.docker ? 'checked' : ''}` : null;
    if (shownOutcome !== undefined && ended && ended !== shownOutcome) docker.refresh();
    shownOutcome = ended;
    const running = run && !OUTCOMES.has(run.state);
    const check = view.check || {};
    const available = view.available;
    const parts = [];
    parts.push(h('div', { class: 'instance-version' },
      h('span', { class: 'muted small' }, 'This server runs'),
      view.current && view.current.commit ? commitLink(view.current.commit) : h('span', { class: 'mono' }, 'an unknown build'),
      running ? badge(run.restart ? 'restarting' : 'updating', 'warn') : available ? badge('update available', 'accent') : check.relation === 'up_to_date' ? badge('up to date', 'ok') : null));
    if (check.error) {
      parts.push(h('div', { class: 'banner banner-warn', role: 'status' }, icon('warn', { size: 16 }), h('span', { class: 'banner-text' }, check.error)));
    } else if (check.checked_at) {
      const via = { app: 'with the GitHub App', token: 'with the configured read token', anonymous: 'without credentials' }[check.via] || '';
      const relation = check.relation === 'ahead' ? ' This build is newer than main.' : '';
      parts.push(h('p', { class: 'muted xs' }, `Checked ${relLong(check.checked_at)} ${via}.${relation}`));
    } else {
      parts.push(h('p', { class: 'muted xs' }, `${BRAND.name} checks main when this page opens and every hour.`));
    }
    if (view.helper_installed === false) {
      parts.push(h('div', { class: 'banner banner-info', role: 'note' }, icon('shield', { size: 16 }),
        h('span', { class: 'banner-text' }, 'Updates need the update helper on this server (yulius-update.path). The operations guide has the two unit files to install.')));
    }
    if (running) {
      parts.push(h('div', { class: 'update-run' },
        run.restart
          ? h('div', { class: 'row' }, h('strong', null, `Restarting ${BRAND.name}`), h('span', { class: 'muted small' }, `with ${shortSha(run.target.commit) || 'unknown'}`))
          : h('div', { class: 'row' }, h('strong', null, `Updating to ${shortSha(run.target.commit) || 'unknown'}`), h('span', { class: 'muted small' }, run.summary)),
        stepper(run),
        signatureLine(run.signature, run.state),
        h('div', { class: 'row' },
          run.can_proceed
            ? h('button', { type: 'button', class: 'btn btn-sm', onClick: () => proceed() }, 'Continue without waiting')
            : null,
          run.can_cancel
            ? h('button', { type: 'button', class: ['btn', 'btn-sm', cancelling && 'busy'], disabled: cancelling, 'aria-busy': cancelling ? 'true' : null, onClick: () => cancel(run) }, run.restart ? 'Cancel restart' : 'Cancel update')
            : null)));
    } else if (available) {
      const shown = available.commits.slice(0, 12);
      parts.push(h('div', { class: 'update-offer' },
        h('div', { class: 'row' }, h('strong', null, `Update to ${available.short}`), commitLink(available.commit, 'on GitHub')),
        available.relation === 'unknown' ? h('p', { class: 'muted xs' }, 'This server’s build is unknown, so every recent commit of main is listed.') : null,
        available.relation === 'diverged' ? h('p', { class: 'muted xs' }, 'This server runs commits that are not on main; updating replaces them with main.') : null,
        h('ul', { class: 'update-commits' }, shown.map((c) => h('li', null,
          commitLink(c.sha), h('span', null, c.title), c.author ? h('span', { class: 'muted xs' }, c.author) : null))),
        available.count > shown.length ? h('p', { class: 'muted xs' }, `and ${available.count - shown.length} more`) : null,
        h('div', { class: 'row' },
          h('button', { type: 'button', class: 'btn btn-primary', disabled: view.helper_installed === false, onClick: () => confirmAndStartUpdate(ctx, available) }, icon('download', { size: 14 }), 'Update now…'))));
    }
    if (run && OUTCOMES.has(run.state)) parts.push(outcome(run));
    // A restart checks that the same build comes back: it needs the build known.
    if (!running && view.helper_installed === true && view.current && view.current.commit) {
      parts.push(h('div', { class: 'row instance-restart' },
        h('span', { class: 'muted small' }, 'Restart the server with the version it runs; tasks pause and continue.'),
        h('span', { class: 'spacer' }),
        h('button', { type: 'button', class: 'btn btn-sm', onClick: () => restart() }, icon('refresh', { size: 14 }), 'Restart…')));
    }
    setChildren(updatesBody, ...parts);
  }

  /** Reads main now; `quiet` (the check on opening) keeps the last result if it fails (SPEC-149). */
  async function checkNow({ quiet = false } = {}) {
    checkButton.disabled = true;
    checkButton.classList.add('busy');
    try {
      await ctx.api.post('/api/admin/update/check', {});
      await ctx.updates.refresh();
    } catch (error) {
      if (!quiet) errorToast(error, 'Couldn’t check for updates');
    } finally {
      checkButton.disabled = false;
      checkButton.classList.remove('busy');
    }
  }

  async function cancel(run) {
    const what = run && run.restart ? 'restart' : 'update';
    const message = what === 'restart' ? 'Nothing restarts, and paused tasks continue at once.' : 'The build stops, nothing is installed, and paused tasks continue at once.';
    if (!(await confirmDialog({ title: `Cancel the ${what}?`, message, confirmLabel: `Cancel ${what}`, danger: true }))) return;
    cancelling = true;
    render(ctx.updates.view());
    try {
      // The answer is the cancelled run: shown at once, not after another read (SPEC-439).
      const view = await ctx.api.post('/api/admin/update/cancel', {});
      cancelling = false;
      ctx.updates.apply(view);
    } catch (error) {
      cancelling = false;
      render(ctx.updates.view());
      errorToast(error, `Couldn’t cancel the ${what}`);
      // It may have moved on meanwhile (a 409): show where it is now.
      ctx.updates.refresh();
    }
  }

  /** Restarts the server with the version it runs, as an update does without installing. */
  async function restart() {
    const ok = await confirmDialog({
      title: `Restart ${BRAND.name}?`,
      message: h('ol', { class: 'update-confirm-steps' },
        h('li', null, 'Tasks pause at once, mid-step. The agents don’t notice; terminals stay open.'),
        h('li', null, 'The server stops and starts again with the version it runs (about a minute).'),
        h('li', null, 'Tasks continue one by one.')),
      confirmLabel: 'Restart',
    });
    if (!ok) return;
    try {
      await ctx.api.post('/api/admin/restart', { confirm: true });
      toast('Restarting. Tasks pause and continue right after.', { kind: 'ok' });
      await ctx.updates.refresh();
    } catch (error) {
      errorToast(error, 'Couldn’t restart');
    }
  }

  async function proceed() {
    const ok = await confirmDialog({
      title: 'Restart without waiting?',
      message: `Tasks still in a turn may see a short interruption of their ${BRAND.name} tools while the server restarts. The others stay paused as usual. CI runs still executing at shutdown will be queued again.`,
      confirmLabel: 'Restart now',
      danger: true,
    });
    if (!ok) return;
    try {
      await ctx.api.post('/api/admin/update/proceed', {});
      await ctx.updates.refresh();
    } catch (error) {
      errorToast(error, 'Couldn’t continue the update');
    }
  }

  const off = ctx.updates ? ctx.updates.onChange(render) : () => {};
  if (ctx.updates) {
    ctx.updates.setQuiet(true);
    if (ctx.updates.view()) render(ctx.updates.view());
    ctx.updates.refresh();
    // Opening the page checks main at once; the server reuses a check younger than 30 s.
    checkNow({ quiet: true });
  }
  return {
    el: frame.el,
    destroy() {
      off();
      claude.destroy();
      docker.destroy();
      leftovers.destroy();
      address.destroy();
      move.destroy();
      if (ctx.updates) ctx.updates.setQuiet(false);
    },
  };
}
