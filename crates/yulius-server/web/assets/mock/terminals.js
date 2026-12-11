// Fake WebSockets: task, shell and login terminals and the sandbox browser.

import { DAY, enc, HOUR, isoIn, LIVE, ORIGIN } from './base.js';
import { emit, hasStarted, ownerOf, RANK, touch } from './helpers.js';
import { withBilling } from './routes/admin.js';

// ------------------------------------------------------------------ fake WebSocket

class MockSocket {
  constructor(path) {
    this.path = path;
    this.readyState = 0;
    this.binaryType = 'blob';
    this.onopen = null;
    this.onmessage = null;
    this.onclose = null;
    this.onerror = null;
    this.server = null;
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      if (this.onopen) this.onopen({});
      if (this.server && this.server.open) this.server.open(this);
    }, 40);
  }

  send(data) {
    if (this.readyState !== 1) throw new Error('WebSocket is not open');
    setTimeout(() => { if (this.readyState === 1 && this.server && this.server.receive) this.server.receive(this, data); }, 0);
  }

  close(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    if (this.server && this.server.closed) this.server.closed(this);
    setTimeout(() => { if (this.onclose) this.onclose({ code, reason, wasClean: true }); }, 0);
  }

  /** Server → client message (string or ArrayBuffer). */
  push(data) {
    if (this.readyState !== 1) return;
    setTimeout(() => { if (this.readyState === 1 && this.onmessage) this.onmessage({ data }); }, 0);
  }

  /** Server-initiated close. */
  serverClose(code = 1000, reason = '') {
    if (this.readyState === 3) return;
    this.readyState = 3;
    if (this.server && this.server.closed) this.server.closed(this);
    setTimeout(() => { if (this.onclose) this.onclose({ code, reason, wasClean: code === 1000 }); }, 10);
  }
}

function terminalFrame(kind, seq, text) {
  const payload = typeof text === 'string' ? enc.encode(text) : text;
  const buffer = new ArrayBuffer(9 + payload.length);
  const view = new DataView(buffer);
  view.setUint8(0, kind);
  view.setBigUint64(1, BigInt(seq), false);
  new Uint8Array(buffer, 9).set(payload);
  return buffer;
}

// ANSI helpers
const E = '\x1b[';
const c = (n, s) => `${E}38;5;${n}m${s}${E}0m`;
const bold = (s) => `${E}1m${s}${E}0m`;
const dim = (s) => `${E}2m${s}${E}0m`;

const SCRIPT_CLAUDE = [
  `${c(255, '⏺')} I'll continue with the checkout handlers. Reading the current state first.`,
  `${c(255, '⏺')} ${bold('Read')}(src/api/checkout.rs)`,
  `  ${dim('⎿  Read 142 lines')}`,
  `${c(255, '⏺')} ${bold('Search')}(pattern: "fn cart_total", path: "src/")`,
  `  ${dim('⎿  Found 2 files')}`,
  `${c(255, '⏺')} ${bold('Update')}(src/api/checkout.rs)`,
  `  ${dim('⎿  Updated src/api/checkout.rs with 18 additions and 4 removals')}`,
  `     ${c(242, '41')} ${c(114, '+    let tax = rules.tax_for(&cart.region)?;')}`,
  `     ${c(242, '42')} ${c(114, '+    let total = cart.subtotal() + tax - discount;')}`,
  `     ${c(242, '43')} ${c(203, '-    let total = cart.subtotal();')}`,
  `${c(255, '⏺')} ${bold('yulius')} - steps_update (MCP)(step: "Implement checkout API", status: "in_progress", note: "tax rules wired")`,
  `  ${dim('⎿  Step 3/7 updated')}`,
  `${c(255, '⏺')} ${bold('Bash')}(cargo test -p checkout)`,
  `  ${dim('⎿  running 14 tests')}`,
  `     ${c(114, 'test cart::totals_include_tax ... ok')}`,
  `     ${c(114, 'test cart::discount_never_negative ... ok')}`,
  `     ${c(114, 'test result: ok. 14 passed; 0 failed')}`,
  `${c(255, '⏺')} The API is running at ${c(39, 'http://localhost:20003/api/cart')} — I opened it in the sandbox browser.`,
  `${c(255, '⏺')} ${bold('yulius')} - scope_claim (MCP)(pattern: "src/api/**")`,
  `  ${dim('⎿  Claimed src/api/**; no overlap with other tasks')}`,
  `${c(173, '✻')} ${c(173, 'Pondering…')} ${dim('(esc to interrupt)')}`,
  `${c(255, '⏺')} Done with this step. Anything else before I write the UI wiring?`,
];

// A collapsed tool group as Claude Code's full-screen transcript shows it: a click on it expands
// the calls it groups, another click collapses them (task #25).
const GROUP_CLOSED = `${c(255, '⏺')} Searched for 2 patterns, read 1 file ${dim('(click to expand)')}`;
const GROUP_OPEN = `${c(255, '⏺')} Searched for 2 patterns, read 1 file`;
const GROUP_CALLS = [
  `  ${dim('⎿')}  ${bold('Search')}(pattern: "checkout", path: "src/")`,
  `  ${dim('⎿')}  ${bold('Search')}(pattern: "loyalty_points", path: "src/")`,
  `  ${dim('⎿')}  ${bold('Read')}(src/api/tax.rs)`,
];

// A URL longer than a row (?wrapurl=1, SPEC-339): three rows of a 140-column terminal, eleven of
// a 40-column one.
const WRAPPED_LEAD = 'Sign in at ';
const WRAPPED_URL = 'https://example.com/admin/connectors?tab=all&page=2&sort=name&filter=active&view=compact'
  + '&columns=name,owner,status,updated&return=%2Fadmin%2Fconnectors%2Fsettings%2Fsecurity%2Fsigning-keys'
  + '&hint=rotate-the-signing-key-before-the-next-deploy&after=%2Fadmin%2Fdeploys%2Fproduction%2Fchecklist'
  + '&note=the-old-key-stays-valid-for-twenty-four-hours-after-the-rotation&state=done';

/** Persistent fake PTY for one task: a scroll region above a native-looking footer. */
class TermSession {
  constructor(db, task) {
    this.db = db;
    this.task = task;
    this.seq = 0;
    this.lines = [];
    // Lines scrolled up from the bottom (the full-screen TUI scrolls its own transcript).
    this.scroll = 0;
    this.input = '';
    this.viewers = new Set();
    this.cols = 120;
    this.rows = 36;
    this.parkedScreen = null;
    // ?othercols=N[&otherrows=M]: another, active viewer sets the size (N×M) until this one types
    // or clicks into the terminal, as on the server (F 2026-10-10); this viewer's own size is kept
    // for then.
    const params = new URLSearchParams(location.search);
    const otherCols = Number(params.get('othercols'));
    const otherRows = Number(params.get('otherrows'));
    this.otherController = Number.isFinite(otherCols) && otherCols >= 20;
    if (this.otherController) {
      this.cols = Math.min(400, otherCols);
      if (Number.isFinite(otherRows) && otherRows >= 8) this.rows = Math.min(200, otherRows);
    }
    this.viewerSize = null;
    // ?classic=1: a run started before Claude Code was made to draw full screen (SPEC-310), still on
    // its classic renderer after the updates that froze and thawed it: the main screen without
    // mouse reporting, and a viewer gets only the visible screen (SPEC-326).
    this.classic = params.get('classic') === '1';
    // ?wrapurl=1: a URL longer than a row, cut as Claude Code cuts it (SPEC-339, #940).
    this.wrapUrl = params.get('wrapurl') === '1';
    // ?still=1: the agent prints no more of its script after the first screen, so a test that reads
    // or points at its lines finds them where they were drawn however slowly it runs (SPEC-412).
    this.still = params.get('still') === '1';
    // ?blank=1: a task that has not started has no session yet, so its screen is blank as on the
    // server, and the view says over it what the task waits for (SPEC-689 QWT-004).
    this.blank = params.get('blank') === '1';
    this.script = SCRIPT_CLAUDE;
    this.scriptIndex = 0;
    this.timer = null;
    this.exited = !LIVE.has(task.status);
    this.writeHeader();
  }

  sandbox() {
    return this.db.sandboxes.find((s) => s.id === this.task.sandbox_id) || { slug: 'x', access: 'read' };
  }

  writeHeader() {
    const cwd = `/srv/yulius/sandboxes/${this.sandbox().slug}/worktrees/${this.task.number}`;
    {
      const w = 54;
      const row = (s, visible) => `${c(173, '│')} ${s}${' '.repeat(Math.max(0, w - 3 - visible))}${c(173, '│')}`;
      this.lines.push(
        c(173, `╭${'─'.repeat(w - 2)}╮`),
        row(`${c(173, '✻')} Welcome to ${bold('Claude Code')}!`, 26),
        row('', 0),
        row(dim('/help for help, /status for your current setup'), 46),
        row('', 0),
        row(dim(`cwd: ${cwd}`), 5 + cwd.length),
        c(173, `╰${'─'.repeat(w - 2)}╯`),
        '',
      );
    }
    // A multi-line prompt shows as lines (a bare \n would only move the cursor down).
    this.lines.push(...`${c(245, '>')} ${this.task.prompt || this.task.title}`.split('\n'), '');
    if (this.task.number === 10 && this.task.sandbox_id === 'sb_studio') {
      this.lines.push(
        `${c(255, '⏺')} The deploy needs an AWS console session. I can't sign in for you.`,
        `${c(255, '⏺')} ${bold('yulius')} - browser_request_user_action (MCP)(tab: "tab-aws", reason: "Sign in to AWS")`,
        `  ${dim('⎿  Tab highlighted for the user')}`,
        `${c(214, '!')} Please sign in to AWS in the sandbox browser: ${c(39, `${ORIGIN}/s/studio/browser?tab=tab-aws`)}`,
        `  Docs for the deploy role: ${c(39, 'https://docs.aws.amazon.com/IAM/latest/UserGuide/id_roles.html')}`,
      );
    } else {
      this.lines.push(GROUP_CLOSED);
      for (const line of this.script.slice(0, 6)) this.lines.push(line);
      this.scriptIndex = 6;
      if (this.wrapUrl) {
        // Claude Code lays out its rows itself: a URL longer than a row is cut at the right edge and
        // continued on the next rows at the text's indent, after cursor moves, not soft wraps
        // (SPEC-339). Cut when drawn, for the session's width; twelve rows, enough down to 36
        // columns (unused ones blank).
        const cut = (cols) => {
          const first = Math.max(1, cols - 2 - WRAPPED_LEAD.length);
          const rest = Math.max(1, cols - 2);
          const rows = [`${c(255, '⏺')} ${WRAPPED_LEAD}${c(39, WRAPPED_URL.slice(0, first))}`];
          for (let at = first; at < WRAPPED_URL.length; at += rest) rows.push(`  ${c(39, WRAPPED_URL.slice(at, at + rest))}`);
          return rows;
        };
        for (let i = 0; i < 12; i += 1) this.lines.push((cols) => cut(cols)[i] || '');
      }
      // File references in every form the terminal links to the editor (F 2026-10-10) — a bare
      // path, `path:line:col` in backticks, a name in parentheses, an absolute path with #L, an OSC 8
      // file:// hyperlink — and some it must not: a missing file, a path above the worktree, .git,
      // a URL (a web link) and an OSC 8 link outside the worktree.
      const osc8 = (uri, label) => `\x1b]8;;${uri}\x1b\\${label}\x1b]8;;\x1b\\`;
      this.lines.push(
        `${c(255, '⏺')} Spec: docs/specs/2026-10-10-improve-the-code.md`,
        `  ${dim('⎿')}  See \`src/api/checkout.rs:2:5\`, (AGENTS.md), ${cwd}/README.md#L3 and ${osc8(`file://${cwd}/src/api/checkout.rs#L1`, 'the checkout source')}`,
        `  ${dim('⎿')}  ${dim('Not links:')} docs/missing.md, ../outside.md, .git/config, https://example.com/docs/guide.md, ${osc8('file:///etc/hosts', 'hosts')}`,
      );
    }
    if (this.exited) this.lines.push('', dim(`Session ended (${this.task.status}).`));
  }

  // The bottom of Claude Code as it really looks: the input between two rules, then the status line
  // (the repository and the task's branch, as Yulius would configure it) and the mode line —
  // contained runs use --dangerously-skip-permissions, so "bypass permissions on" — with the
  // background shells and agents when there are any.
  footer() {
    const sep = dim('─'.repeat(Math.max(10, this.cols - 1)));
    const prompt = `${bold('❯')} ${this.input}`;
    const sandbox = this.sandbox();
    const repo = (sandbox.repo && sandbox.repo.name) || sandbox.slug;
    const branch = this.task.branch || sandbox.default_branch || 'main';
    const status = ` ${c(114, '→')} ${c(80, repo)} ${c(75, 'git:(')}${c(203, branch)}${c(75, ')')}`;
    const contained = !(this.db.me.instance && this.db.me.instance.contained === false);
    const extras = [];
    if (!this.exited && this.task.number % 2 === 0) extras.push(c(80, '1 shell'));
    const mode = contained
      ? ` ${c(204, '⏵⏵ bypass permissions on')}${extras.length ? '' : dim(' (shift+tab to cycle)')}`
      : ` ${dim('? for shortcuts')}`;
    return { sep, prompt, status, mode: `${mode}${extras.map((x) => ` ${dim('·')} ${x}`).join('')}` };
  }

  regionBottom() {
    return Math.max(3, this.rows - 5);
  }

  /** A transcript line as drawn: a line may be a function of the width (?wrapurl=1). */
  drawn(line) {
    return typeof line === 'function' ? line(this.cols) : line;
  }

  snapshot() {
    if (this.parkedScreen) return this.parkedScreen.text;
    if (this.blank && !hasStarted(this.task)) return `${E}2J${E}H`;
    const bottom = this.regionBottom();
    const end = this.lines.length - this.scroll;
    const visible = this.lines.slice(Math.max(0, end - bottom), end).map((line) => this.drawn(line));
    while (visible.length < bottom) visible.unshift(''); // bottom-align like a scrolled TUI
    const f = this.footer();
    // Like Claude Code 2.1.292: full screen (alternate buffer) with mouse reporting, so the wheel
    // scrolls the transcript inside the app (#34). An old run (`?classic=1`, every session of the
    // page) draws the main screen without mouse reporting.
    let out = this.classic ? `${E}?1049l${E}?1000l${E}?1006l${E}?25l${E}2J${E}r${E}H` : `${E}?1049h${E}?1000h${E}?1006h${E}?25l${E}2J${E}r${E}H`;
    out += visible.join('\r\n');
    out += `${E}1;${bottom}r`;
    out += `${E}${bottom + 1};1H${f.sep}${E}${bottom + 2};1H${E}2K${f.prompt}${E}${bottom + 3};1H${f.sep}${E}${bottom + 4};1H${E}2K${f.status}${E}${bottom + 5};1H${E}2K${f.mode}`;
    out += `${E}${bottom + 2};${3 + this.input.length}H${E}?25h`;
    return out;
  }

  broadcast(text) {
    this.seq += 1;
    const frame = terminalFrame(1, this.seq, text);
    for (const ws of this.viewers) ws.push(frame);
  }

  sendSnapshot(ws) {
    ws.push(terminalFrame(2, this.seq, this.snapshot()));
  }

  appendLine(line) {
    this.lines.push(line);
    if (this.lines.length > 400) this.lines.splice(0, this.lines.length - 400);
    if (this.scroll) {
      // New output while scrolled up: back to the bottom, as the real TUI does.
      this.scroll = 0;
      this.broadcast(this.snapshot());
      return;
    }
    const bottom = this.regionBottom();
    this.broadcast(`${E}?25l${E}1;${bottom}r${E}${bottom};1H\r\n${E}2K${line}${E}${bottom + 2};${3 + this.input.length}H${E}?25h`);
  }

  redrawPrompt() {
    const bottom = this.regionBottom();
    this.broadcast(`${E}${bottom + 2};1H${E}2K${this.footer().prompt}`);
  }

  canWrite() {
    return (RANK[this.sandbox().access] || 0) >= RANK.write
      && (LIVE.has(this.task.status) || this.task.status === 'parked')
      && ownerOf(this.task).login === this.db.me.user.login;
  }

  // Like the server: a viewer with write access controls the size unless another one does.
  state(_ws) {
    const write = this.canWrite();
    const { cols, rows } = this.parkedScreen || this;
    return JSON.stringify({ type: 'state', attempt_seq: this.parkedScreen ? null : 1, parked_screen: Boolean(this.parkedScreen), harness: this.task.harness, cols, rows, can_write: write, controller: write && !this.otherController, status: this.task.status });
  }

  sendStates() {
    for (const ws of this.viewers) ws.push(this.state(ws));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      // A test can hold a task terminal's first screen (`window.__yuliusHoldTerminal = promise`,
      // set by an init script) to act in the view before the terminal shows; once released, this
      // session stays open for good (`released` is per session).
      const hold = window.__yuliusHoldTerminal;
      if (hold && !this.released) { hold.then(() => { this.released = true; this.receive(ws, data); }); return; }
      this.viewers.add(ws);
      if (this.canWrite() && msg.cols && msg.rows) this.viewerSize = [msg.cols, msg.rows];
      if (this.canWrite() && !this.otherController && msg.cols && msg.rows) { this.cols = Math.max(20, Math.min(400, msg.cols)); this.rows = Math.max(8, Math.min(200, msg.rows)); }
      ws.push(this.state(ws));
      this.sendSnapshot(ws);
      this.ensureTicking();
    } else if (msg.type === 'resize') {
      if (!this.canWrite()) return;
      this.viewerSize = [msg.cols, msg.rows];
      if (!this.otherController) this.applySize(msg.cols, msg.rows);
    } else if (msg.type === 'take_control') {
      this.takeControl();
    } else if (msg.type === 'input') {
      if (!this.canWrite()) { ws.push(JSON.stringify({ type: 'error', code: 'forbidden', message: 'Input requires write access to the repository.' })); return; }
      if (this.otherController && !msg.scroll) this.takeControl(); // the typist controls
      this.onInput(String(msg.data || ''));
    }
    // `active` / `idle`: the other mock viewer is always active, so presence alone moves nothing.
  }

  closed(ws) {
    this.viewers.delete(ws);
    if (this.viewers.size === 0) this.stopTicking();
  }

  /** The PTY takes a new size: every viewer gets the state and a redraw. */
  applySize(cols, rows) {
    const c2 = Math.max(20, Math.min(400, cols));
    const r2 = Math.max(8, Math.min(200, rows));
    if (c2 === this.cols && r2 === this.rows) { this.sendStates(); return; }
    this.cols = c2;
    this.rows = r2;
    this.seq += 1;
    for (const viewer of this.viewers) { viewer.push(this.state(viewer)); viewer.push(terminalFrame(2, this.seq, this.snapshot())); }
  }

  /** This viewer takes the size from the other one: the PTY takes its window's size at once. */
  takeControl() {
    if (!this.otherController) return;
    this.otherController = false;
    if (this.viewerSize) this.applySize(this.viewerSize[0], this.viewerSize[1]);
    else this.sendStates();
  }

  /** A wheel report (SGR button 64 up, 65 down) scrolls the transcript by a line, as Claude Code does (SPEC-280). */
  wheel(button) {
    const most = Math.max(0, this.lines.length - this.regionBottom());
    const next = Math.min(most, Math.max(0, this.scroll + (button === 64 ? 1 : button === 65 ? -1 : 0)));
    if (next === this.scroll) return;
    this.scroll = next;
    this.broadcast(this.snapshot());
  }

  /** A primary click at 1-based `row` toggles the collapsed tool group drawn there, if any. */
  click(row) {
    const bottom = this.regionBottom();
    if (row < 1 || row > bottom) return;
    const index = this.lines.length - this.scroll - bottom + row - 1;
    const line = this.lines[index];
    if (line === GROUP_CLOSED) {
      this.lines.splice(index, 1, GROUP_OPEN, ...GROUP_CALLS);
    } else if (line === GROUP_OPEN) {
      this.lines.splice(index, 1 + GROUP_CALLS.length, GROUP_CLOSED);
    } else {
      return;
    }
    this.broadcast(this.snapshot());
  }

  /**
   * A primary release at another column of the press's row ends a drag: like Claude Code 2.1.292,
   * the program copies the text it selected with OSC 52 (task #149).
   */
  release(col, row) {
    const press = this.pressed;
    this.pressed = null;
    const bottom = this.regionBottom();
    if (!press || press[1] !== row || press[0] === col || row < 1 || row > bottom) return;
    const line = this.drawn(this.lines[this.lines.length - this.scroll - bottom + row - 1]);
    if (!line) return;
    const text = line.replace(/\x1b\[[0-9;]*m/g, '').slice(Math.min(press[0], col) - 1, Math.max(press[0], col)).trim();
    const bytes = new TextEncoder().encode(text);
    this.broadcast(`\x1b]52;c;${btoa(String.fromCharCode(...bytes))}\x07`);
  }

  onInput(data) {
    // Mouse reports (the viewer's wheel and clicks) are not typed text: a wheel turn scrolls, a
    // primary press clicks, its release after a drag copies the dragged text.
    const typed = data.replace(/\x1b\[<(\d+);(\d+);(\d+)([Mm])/g, (_, button, col, row, kind) => {
      if (Number(button) !== 0) this.wheel(Number(button));
      else if (kind === 'M') { this.pressed = [Number(col), Number(row)]; this.click(Number(row)); }
      else this.release(Number(col), Number(row));
      return '';
    });
    for (const ch of typed.replace(/\x1b\[[AB]/g, '')) {
      if (ch === '\r' || ch === '\n') this.submit();
      else if (ch === '\x7f' || ch === '\b') { this.input = this.input.slice(0, -1); this.redrawPrompt(); }
      else if (ch === '\x03') { this.input = ''; this.redrawPrompt(); this.appendLine(dim('Interrupted by user')); }
      else if (ch === '\x1b') { this.appendLine(dim('(esc) interrupted')); }
      else if (ch === '\t') { /* no completion in the mock */ }
      else if (ch >= ' ' && this.input.length < 200) { this.input += ch; this.broadcast(ch); }
    }
  }

  submit() {
    const text = this.input.trim();
    this.input = '';
    this.redrawPrompt();
    if (!text) return;
    this.appendLine(`${c(245, '>')} ${text}`);
    if (text === '/exit') {
      this.appendLine(dim('Goodbye.'));
      this.finish('closed', 0);
      return;
    }
    if (text === '/lag') {
      this.appendLine(dim('(mock) closing this viewer with code 4008 to exercise reconnect…'));
      setTimeout(() => { for (const ws of [...this.viewers]) ws.serverClose(4008, 'lagged'); }, 300);
      return;
    }
    if (text === '/help') {
      this.appendLine(dim('Mock commands: /exit (close task), /lag (force reconnect), /model, anything else gets a canned reply.'));
      return;
    }
    if (text.startsWith('/model')) {
      this.appendLine(`  ${dim('⎿')}  Model set to ${bold(this.task.model)} (mock)`);
      return;
    }
    touch(this.db, this.task, { activity: 'working' });
    const replies = [
      `${c(255, '⏺')} Understood: “${text.slice(0, 60)}”. Let me look at the relevant files.`,
      `${c(255, '⏺')} ${bold('Read')}(docs/specs/2026-10-07-${this.task.branch.replace('feat/', '')}.md)`,
      `  ${dim('⎿  Read 64 lines')}`,
      /aws|login|browser/i.test(text)
        ? `${c(214, '!')} Open the sign-in tab: ${c(39, `${ORIGIN}/s/${this.sandbox().slug}/browser?tab=tab-aws`)}`
        : `${c(255, '⏺')} Preview is at ${c(39, `http://localhost:${this.sandbox().port_base || 20000}/`)}`,
      `${c(255, '⏺')} I'll update the plan and continue.`,
    ];
    replies.forEach((line, i) => setTimeout(() => { if (!this.exited) this.appendLine(line); }, 400 + i * 450));
    setTimeout(() => { if (!this.exited) touch(this.db, this.task, { activity: 'waiting' }); }, 400 + replies.length * 450);
  }

  finish(status, code) {
    this.exited = true;
    this.stopTicking();
    touch(this.db, this.task, { status, activity: null, account_label: null });
    for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'exit', status, code }));
    this.sendStates();
  }

  notice(text) {
    this.appendLine(c(141, text));
    for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'notice', text }));
  }

  taskChanged() {
    const live = LIVE.has(this.task.status);
    if (live && this.exited) {
      this.exited = false;
      this.appendLine(dim(`Resuming session (${this.task.harness})…`));
      this.sendStates();
    } else if (!live && !this.exited) {
      this.exited = true;
      this.stopTicking();
      this.appendLine(dim(`Session ended (${this.task.status}).`));
      for (const ws of this.viewers) ws.push(JSON.stringify({ type: 'exit', status: this.task.status, code: this.task.status === 'closed' ? 0 : null }));
      this.sendStates();
    } else {
      this.sendStates();
    }
    this.ensureTicking();
  }

  ensureTicking() {
    if (this.still || this.timer || this.viewers.size === 0) return;
    if (!(this.task.status === 'running' && this.task.activity === 'working')) return;
    this.timer = setInterval(() => {
      if (this.task.status !== 'running' || this.task.activity !== 'working' || this.scriptIndex >= this.script.length) {
        if (this.scriptIndex >= this.script.length && this.task.activity === 'working') {
          this.appendLine(`${c(173, '✻')} ${dim('Waiting for your input.')}`);
          touch(this.db, this.task, { activity: 'waiting' });
        }
        this.stopTicking();
        return;
      }
      this.appendLine(this.script[this.scriptIndex]);
      this.scriptIndex += 1;
      if (this.scriptIndex === 12) this.advanceStep();
    }, 1300);
  }

  advanceStep() {
    const list = this.task.stepsList;
    const index = list.findIndex((s) => s.status === 'in_progress');
    if (index < 0) return;
    list[index] = { ...list[index], status: 'done', updated_by: `task #${this.task.number} (${this.task.harness})`, updated_at: new Date().toISOString(), note: 'tests green' };
    if (list[index + 1]) list[index + 1] = { ...list[index + 1], status: 'in_progress', updated_by: `task #${this.task.number} (${this.task.harness})`, updated_at: new Date().toISOString() };
    emit(this.db, { type: 'steps.updated', task_id: this.task.id });
    touch(this.db, this.task);
  }

  stopTicking() {
    clearInterval(this.timer);
    this.timer = null;
  }
}

// ---- Superagent chats (SPEC-708): kept in sessionStorage with what each said, so a reload finds
// them and a chat's next session resumes its conversation, as the server's do.
const CHATS_KEY = 'yulius.mock.chats';
/** The person's chats (`{ id, title, pinned, created_at, opened_at, archived_at, said }`). */
export function chatsOf(db) {
  if (!db.chats) {
    try { db.chats = JSON.parse(sessionStorage.getItem(CHATS_KEY) || 'null'); } catch { db.chats = null; }
    if (!Array.isArray(db.chats)) db.chats = [];
  }
  return db.chats;
}
export function saveChats(db) {
  try { sessionStorage.setItem(CHATS_KEY, JSON.stringify(chatsOf(db))); } catch { /* memory only */ }
}

/**
 * Fake bash behind a sandbox terminal (`state` has attempt_seq and harness null). It outlives its
 * viewers like the real shell: a reload or another tab reattaches and gets the screen so far.
 */
class ShellSession {
  constructor(db, shell, slug) {
    this.db = db;
    this.shell = shell;
    this.slug = slug;
    this.seq = 0;
    this.input = '';
    this.viewers = new Set();
    this.cols = 100;
    this.rows = 30;
    // Whether a viewer has said its size (its hello or a resize): until then cols × rows is only
    // this mock's start, which tests must not take for the page's (#924).
    this.sized = false;
    const cwd = shell.task_id ? `~/sandbox/worktrees/${shell.task_id}` : '~/sandbox';
    // Like bash with Yulius's PROMPT_COMMAND: the working directory as OSC 7 before each prompt.
    this.prompt = `\x1b]7;file://sandbox${shell.folder || ''}\x1b\\${c(114, `you@${slug}`)}:${c(39, cwd)}$ `;
    this.screen = `${dim('Contained sandbox shell (mock). Try: ls, pwd, git status, exit')}\r\n${this.prompt}`;
    if (shell.cockpit) {
      // A plain Claude Code session (mock): its welcome and prompt; /exit ends it.
      this.prompt = `${c(39, '>')} `;
      // A chat's earlier conversation shows again when it is resumed.
      const chat = shell.chat ? chatsOf(db).find((c) => c.id === shell.chat) : null;
      const said = chat && shell.resumed ? chat.said || '' : '';
      this.screen = `${c(208, '✻')} Welcome to Claude Code${shell.resumed ? dim(' · resumed your last conversation') : ''}\r\n${dim(`  cwd: ${shell.folder}`)}\r\n\r\n${said}${this.prompt}`;
    }
  }

  out(text) {
    this.seq += 1;
    this.screen = (this.screen + text).slice(-8000);
    for (const ws of this.viewers) ws.push(terminalFrame(1, this.seq, text));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      // A test can hold a shell's first screen too (`window.__yuliusHoldShell = promise`); once
      // released, this session stays open for good (`released` is per session).
      const hold = window.__yuliusHoldShell;
      if (hold && !this.released) { hold.then(() => { this.released = true; this.receive(ws, data); }); return; }
      this.viewers.add(ws);
      if (msg.cols && msg.rows) { this.cols = msg.cols; this.rows = msg.rows; this.sized = true; }
      ws.push(JSON.stringify({ type: 'state', attempt_seq: null, harness: null, cols: this.cols, rows: this.rows, can_write: true, controller: true, status: 'running' }));
      ws.push(terminalFrame(2, this.seq, `${E}2J${E}H${this.screen}`));
    } else if (msg.type === 'resize') {
      if (msg.cols && msg.rows) { this.cols = msg.cols; this.rows = msg.rows; this.sized = true; }
    } else if (msg.type === 'input') {
      for (const ch of String(msg.data || '')) {
        if (ch === '\r') this.run();
        else if (ch === '\x7f') { if (this.input) { this.input = this.input.slice(0, -1); this.out('\b \b'); } }
        else if (ch === '\x03') { this.input = ''; this.out(`^C\r\n${this.prompt}`); }
        else if (ch >= ' ') { this.input += ch; this.out(ch); }
      }
    }
  }

  run() {
    const cmd = this.input.trim();
    this.input = '';
    const outputs = {
      ls: 'AGENTS.md  Cargo.toml  README.md  docs  src  tests',
      pwd: this.shell.folder || `/srv/yulius/sandboxes/${this.slug}/repo`,
      'git status': 'On branch main\r\nYour branch is up to date with \'origin/main\'.\r\n\r\nnothing to commit, working tree clean',
      whoami: 'you',
    };
    if (this.shell.cockpit) {
      if (cmd === '/exit') { this.out('\r\n'); this.end(0); return; }
      if (cmd === '/clear') { this.out(`${E}2J${E}H${this.prompt}`); return; }
      const answer = cmd ? `${c(208, '⏺')} ${cmd.endsWith('?') ? 'Good question. (mock answer)' : 'Done. (mock)'}\r\n\r\n` : '';
      this.out(`\r\n${answer}${this.prompt}`);
      const chat = this.shell.chat ? chatsOf(this.db).find((c) => c.id === this.shell.chat) : null;
      if (chat && cmd) {
        chat.said = `${chat.said || ''}${this.prompt}${cmd}\r\n${answer}`.slice(-4000);
        saveChats(this.db);
      }
      return;
    }
    if (cmd === 'exit') {
      this.out('\r\nlogout\r\n');
      this.end(0);
      return;
    }
    const result = cmd ? outputs[cmd] ?? `bash: ${cmd.split(' ')[0]}: command not found (mock shell)` : '';
    this.out(`\r\n${result ? `${result}\r\n` : ''}${this.prompt}`);
  }

  /** The shell process ended: the server sends `exit` and closes every viewer's socket. */
  end(code, status = 'closed') {
    for (const ws of [...this.viewers]) {
      ws.push(JSON.stringify({ type: 'exit', status, code }));
      setTimeout(() => ws.serverClose(1000, 'shell ended'), 50);
    }
    this.viewers.clear();
    this.db.shells.delete(this.shell.id);
  }

  closed(ws) { this.viewers.delete(ws); }
}

/** Starts a sign-in for `accountId`, replacing (cancelling) one still running, as the server does. */
function startLogin(db, accountId) {
  // Like the server, a replaced sign-in that already holds its credential is sealed (SPEC-515).
  for (const session of db.logins.values()) if (session.accountId === accountId && !session.done) { if (session.status === 'signed_in') session.succeed(); else session.end('cancelled', null); }
  db.nextId += 1;
  const loginId = `login_${accountId}_${db.nextId}`;
  db.logins.set(loginId, new LoginSession(db, accountId));
  return loginId;
}

/** A Google sign-in link as long as the Antigravity CLI 1.5.10's (704 characters), synthetic. */
const GOOGLE_SIGN_IN_URL = `https://accounts.google.com/o/oauth2/v2/auth?access_type=offline&client_id=mock.apps.googleusercontent.com&code_challenge_method=S256&prompt=consent&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Foauth2callback&response_type=code&scope=${encodeURIComponent('openid email profile https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile')}&state=`.padEnd(704, 'x');

/**
 * Fake provider login for the account login terminal: a fixed 1000×40 PTY; `state.status`
 * goes running → ok | error | cancelled and the exit frame carries the same status. Tokens are
 * masked. Enter signs in; the code `fail` makes the sign-in fail as the CLI's would (SPEC-243).
 * An Antigravity sign-in says `signed_in` instead and runs on for the CLI's setup until it is
 * ended through the cancel route, which then answers `ok` (SPEC-515).
 */
/** Why the mock's sign-in fails: what the server's exit frame and a first sign-in's error say. */
const SIGN_IN_FAILED = 'the sign-in ended without producing a token (exit code 1)';

class LoginSession {
  constructor(db, accountId) {
    this.db = db;
    this.accountId = accountId;
    this.seq = 0;
    this.input = '';
    this.ws = null;
    this.done = false;
    this.status = 'running';
    this.code = null;
  }

  out(text) {
    this.seq += 1;
    if (this.ws) this.ws.push(terminalFrame(1, this.seq, text));
  }

  open() {}

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    if (msg.type === 'hello') {
      this.ws = ws;
      ws.push(JSON.stringify(this.state()));
      this.seq += 1;
      // A Codex subscription's sign-in is Codex's device code (SPEC-503), an Antigravity one the
      // Antigravity CLI's Google sign-in with its 704-character link (SPEC-505), a Claude one
      // Claude's.
      ws.push(terminalFrame(2, this.seq, (this.google() ? [
        bold('Antigravity CLI'),
        '',
        ' You are currently not signed in. Sign in with Google:',
        ` ${c(39, GOOGLE_SIGN_IN_URL)}`,
        '',
        'Press Enter once signed in (in mock mode; "fail" fails):',
        '> ',
      ] : this.codex() ? [
        bold('codex login --device-auth'),
        '',
        'Follow these steps to sign in with ChatGPT using device code authorization:',
        `1. Open this link in your browser and sign in to your account: ${c(39, 'https://auth.openai.com/codex/device')}`,
        `2. Enter this one-time code: ${bold('MOCK-1234')}`,
        '',
        'Press Enter once it is approved (in mock mode; "fail" fails):',
        '> ',
      ] : [
        bold('Claude Code login'),
        '',
        'Open this URL in your browser and approve access:',
        c(39, 'https://claude.ai/oauth/authorize?code=true&client_id=mock&state=xyz'),
        '',
        'Paste the authorization code here (any text in mock mode; "fail" fails), then press Enter:',
        '> ',
      ]).join('\r\n')));
      if (this.done) ws.push(JSON.stringify({ type: 'exit', status: this.status, code: this.code, cause: this.cause }));
    } else if (msg.type === 'input' && !this.done) {
      for (const ch of String(msg.data || '')) {
        if (ch === '\r') { this.finish(); return; }
        if (ch === '\x7f') { if (this.input) { this.input = this.input.slice(0, -1); this.out('\b \b'); } } else if (ch >= ' ') { this.input += ch; this.out('*'); }
      }
    }
  }

  /** Whether the account signing in is an Antigravity subscription. */
  google() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    return Boolean(account && account.provider === 'google');
  }

  /** Whether the account signing in is a Codex subscription. */
  codex() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    return Boolean(account && account.provider === 'openai');
  }

  state() {
    return { type: 'state', attempt_seq: null, harness: this.google() ? 'antigravity' : this.codex() ? 'codex' : 'claude', cols: 1000, rows: 40, can_write: !this.done, controller: true, status: this.status };
  }

  finish() {
    // The Antigravity CLI's setup after the sign-in takes its answers (SPEC-515).
    if (this.status === 'signed_in') { this.input = ''; this.out('\r\n'); return; }
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    if (this.input === 'fail') {
      this.out(`\r\n${c(203, this.codex() ? 'Error logging in with device code: the code was not approved.' : 'OAuth error: the authorization code was not accepted.')}\r\n`);
      if (account) {
        // Like the server: a working account keeps its state and notes the failed re-login, one
        // Claude refused keeps needing a sign-in with Claude's reason, and only a first sign-in
        // that fails is an error (SPEC-483 SGN-001).
        const working = account.status === 'ok' || account.status === 'limited';
        if (working) account.last_error = `re-login failed: ${SIGN_IN_FAILED}`;
        else if (account.status === 'relogin') account.last_error = account.last_error || SIGN_IN_FAILED;
        else Object.assign(account, { status: 'error', last_error: SIGN_IN_FAILED });
        emit(this.db, { type: 'account.updated', account: withBilling(account) });
      }
      this.end('error', 1, SIGN_IN_FAILED);
      return;
    }
    if (this.google()) {
      // Like agy: the token file is written now, and its setup goes on (SPEC-515).
      this.input = '';
      this.status = 'signed_in';
      this.out(`\r\n${c(114, '✔')} Signed in with Google.\r\n Help improve Antigravity: may Google use your data to improve its models? (y/N) `);
      if (this.ws) this.ws.push(JSON.stringify(this.state()));
      return;
    }
    this.succeed();
  }

  /** The credential is sealed: the account is connected and the sign-in ends `ok`. */
  succeed() {
    const account = this.db.accounts.find((a) => a.id === this.accountId);
    this.out(this.google() ? `\r\n${c(114, '✔')} Antigravity is set up.\r\n` : this.codex() ? `\r\n${c(114, '✔')} Successfully logged in.\r\n` : `\r\nToken: sk-ant-oat01-[REDACTED]\r\n${c(114, '✔')} Logged in. Credentials stored encrypted for this account.\r\n`);
    if (account) {
      this.db.unsignedAccounts.delete(account.id);
      Object.assign(account, { status: 'ok', last_error: null, usage: { primary: { used_percent: 3.0, resets_at: isoIn(5 * HOUR), window_minutes: 300 }, secondary: { used_percent: 1.0, resets_at: isoIn(7 * DAY), window_minutes: 10080 }, observed_at: new Date().toISOString() } });
      emit(this.db, { type: 'account.updated', account: withBilling(account) });
      // Like the server, the email of the Claude account is read right after the sign-in ended
      // and arrives as a later update (SPEC-244 SUB-003).
      setTimeout(() => {
        if (!account.email) account.email = 'signed-in@example.com';
        emit(this.db, { type: 'account.updated', account: withBilling(account) });
      }, 300);
    }
    this.end('ok', 0);
  }

  /** Ends the sign-in with `status` (ok | error | cancelled) and tells the viewer, a failed one with `cause`. */
  end(status, code, cause = undefined) {
    if (this.done) return;
    this.done = true;
    this.status = status;
    this.code = code;
    this.cause = cause;
    if (this.ws) {
      this.ws.push(JSON.stringify(this.state()));
      this.ws.push(JSON.stringify({ type: 'exit', status, code, cause }));
    }
  }

  closed() { this.ws = null; }
}

/**
 * Fake shared browser for one sandbox (SPEC-002 ADR-15): tabs, a page drawn on a canvas and sent
 * as video — encoded in the browser with WebCodecs (VP8, which every engine with WebCodecs
 * encodes; the real server sends H.264) — or as JPEG frames when a viewer asks for pixels or
 * WebCodecs is missing. Clicks and keys change the drawn page; copy answers with the typed text.
 */
/** What the server answers a click or a key while the host's browser policy is missing. */
// The refusal with the reason a test may set (`browserLockMessage`, SPEC-493 fix 10b).
const inputLocked = (db) => (db.browserLockMessage ? { ...INPUT_LOCKED, code: 'input_locked_until_restart', message: db.browserLockMessage } : INPUT_LOCKED);
const INPUT_LOCKED = { type: 'error', code: 'input_locked', message: "clicks and keys are off in this browser: the host's browser policy is not in force, so Chrome's own file dialogs and developer tools would reach the host's files. An administrator runs `sudo yulius host setup` on the host" };

class BrowserSession {
  constructor(db, sandbox) {
    this.db = db;
    this.sandbox = sandbox;
    this.inputLocked = db.browserLocked;
    this.viewers = new Map(); // ws → 'video' | 'pixels'
    this.size = { width: 1280, height: 800 };
    this.cursor = { x: 200, y: 200 };
    this.typed = new Map();
    this.next = 3;
    this.renderPending = false;
    this.encoder = null; // VideoEncoder
    this.encoderSize = null;
    this.config = null; // the video_config message
    this.needKey = true;
    this.frameNo = 0;
    this.acked = 0; // video frames the viewer acknowledged (flow control, F 2026-10-10)
    const port = sandbox.port_base || 20000;
    this.tabs = [
      { id: 'tab-app', title: `Checkout — localhost:${port + 3}`, url: `http://localhost:${port + 3}/`, active: true, action_requested: null },
      { id: 'tab-aws', title: 'Amazon Web Services Sign-In', url: 'https://signin.aws.amazon.com/', active: false, action_requested: sandbox.id === 'sb_studio' ? { reason: 'Sign in to AWS so task #10 can deploy', task_id: 'tsk_studio_10' } : null },
    ];
  }

  open(ws) {
    this.viewers.set(ws, 'video');
    ws.push(JSON.stringify({ type: 'tabs', tabs: this.tabs }));
    ws.push(JSON.stringify({ type: 'viewport', ...this.size }));
    this.announce(ws);
  }

  /** Tells a viewer what it gets and starts its stream from a keyframe. */
  announce(ws) {
    const wanted = this.viewers.get(ws);
    const video = wanted === 'video' && typeof VideoEncoder === 'function';
    if (wanted === 'video' && !video) this.viewers.set(ws, 'pixels');
    ws.push(JSON.stringify(video ? { type: 'stream', mode: 'video' } : { type: 'stream', mode: 'pixels', reason: wanted === 'video' ? 'the mock browser cannot encode video here' : undefined }));
    if (video && this.config) ws.push(JSON.stringify(this.config));
    this.needKey = true;
    this.render();
  }

  receive(ws, data) {
    let msg;
    try { msg = JSON.parse(data); } catch { return; }
    const tab = this.tabs.find((t) => t.id === msg.tab_id);
    const activate = (target) => { for (const t of this.tabs) t.active = t === target; };
    switch (msg.type) {
      case 'viewport':
        this.size = { width: Math.max(320, Math.min(1920, msg.width | 0)) & ~1, height: Math.max(240, Math.min(1200, msg.height | 0)) & ~1 };
        this.broadcast(JSON.stringify({ type: 'viewport', ...this.size }));
        this.render();
        break;
      case 'view':
        this.viewers.set(ws, msg.mode === 'pixels' ? 'pixels' : 'video');
        this.announce(ws);
        break;
      case 'watch':
        // The display shows one tab: watching brings it to the front.
        if (tab) { activate(tab); this.sendTabs(); this.render(); }
        break;
      case 'open': {
        this.next += 1;
        const url = msg.url || `http://127.0.0.1:8081/browser/welcome?sandbox=${this.sandbox.id}`;
        let host = url;
        try { host = new URL(url).host || 'New tab'; } catch { /* keep raw */ }
        const created = { id: `tab-${this.next}`, title: msg.url ? host : 'Welcome', url, active: true, action_requested: null };
        this.tabs.push(created);
        activate(created);
        this.sendTabs();
        this.render();
        break;
      }
      case 'navigate':
        if (tab) { tab.url = msg.url; try { tab.title = new URL(msg.url).host || msg.url; } catch { tab.title = msg.url; } this.sendTabs(); this.render(); }
        break;
      case 'activate':
        if (tab) { activate(tab); this.sendTabs(); this.render(); }
        break;
      case 'history':
      case 'reload':
        this.render();
        break;
      case 'close':
        if (tab) {
          const wasActive = tab.active;
          this.tabs = this.tabs.filter((t) => t !== tab);
          if (wasActive && this.tabs.length) this.tabs[this.tabs.length - 1].active = true;
          this.sendTabs();
          this.render();
        }
        break;
      case 'copy':
        ws.push(JSON.stringify({ type: 'clipboard', text: this.typed.get(msg.tab_id) || '' }));
        break;
      case 'ack':
        // Flow control of the video: the mock streams too little to pace.
        this.acked = Math.max(this.acked, Number(msg.frames) || 0);
        break;
      case 'keyframe':
        this.needKey = true;
        this.render();
        break;
      case 'mouse': {
        const shown = this.tabs.find((t) => t.active);
        if (!shown || msg.event === 'wheel') break;
        if (this.inputLocked && msg.event !== 'move') { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        this.cursor = { x: msg.x, y: msg.y };
        if (msg.event === 'down' && shown.id === 'tab-aws' && shown.action_requested && msg.x > 60 && msg.x < 360 && msg.y > 330 && msg.y < 380) {
          shown.action_requested = null;
          shown.title = 'AWS Management Console';
          shown.url = 'https://console.aws.amazon.com/';
          this.sendTabs();
        }
        this.render();
        break;
      }
      case 'paste': {
        // As the server (SPEC-639): a paste over 32 KiB is refused; one the page does not take
        // (the mock's `pasteUnread`) is answered `paste_failed`.
        const shown = this.tabs.find((t) => t.active);
        if (!shown || typeof msg.text !== 'string') break;
        if (this.inputLocked) { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        this.pastes = [...(this.pastes || []), msg.text];
        if (new TextEncoder().encode(msg.text).length > 32 * 1024) {
          ws.push(JSON.stringify({ type: 'error', code: 'invalid', message: 'invalid input: text exceeds 32768 bytes' }));
        } else if (this.db.browserPasteUnread) {
          ws.push(JSON.stringify({ type: 'error', code: 'paste_failed', message: 'the paste did not reach the page: the page did not take it. Click where the text goes and paste again' }));
        } else {
          this.typed.set(shown.id, ((this.typed.get(shown.id) || '') + msg.text).slice(-80));
          this.render();
        }
        break;
      }
      case 'key': {
        const shown = this.tabs.find((t) => t.active);
        if (!shown) break;
        if (this.inputLocked && msg.event !== 'up') { ws.push(JSON.stringify(inputLocked(this.db))); break; }
        const typed = this.typed.get(shown.id) || '';
        if (msg.event === 'down' && msg.key === 'Backspace') this.typed.set(shown.id, typed.slice(0, -1));
        else if (msg.event === 'down' && typeof msg.key === 'string' && msg.key.length === 1) this.typed.set(shown.id, (typed + msg.key).slice(-80));
        else if (msg.event === 'char' && msg.text) this.typed.set(shown.id, (typed + msg.text).slice(-80));
        this.render();
        break;
      }
      default:
        break;
    }
  }

  closed(ws) {
    this.viewers.delete(ws);
  }

  broadcast(data) {
    for (const ws of this.viewers.keys()) ws.push(data);
  }

  sendTabs() {
    this.broadcast(JSON.stringify({ type: 'tabs', tabs: this.tabs }));
  }

  render() {
    if (this.renderPending || this.viewers.size === 0) return;
    this.renderPending = true;
    setTimeout(() => { this.renderPending = false; this.drawFrame(); }, 60);
  }

  /** The video encoder for the current size (re-created on a resize, announced to viewers). */
  videoEncoder() {
    const { width, height } = this.size;
    if (this.encoder && this.encoderSize && this.encoderSize.width === width && this.encoderSize.height === height) return this.encoder;
    if (this.encoder) { try { this.encoder.close(); } catch { /* closed */ } }
    this.encoderSize = { width, height };
    this.config = { type: 'video_config', codec: 'vp8', description: '', width, height };
    this.needKey = true;
    try {
      this.encoder = new VideoEncoder({
        output: (chunk) => {
          const bytes = new Uint8Array(10 + chunk.byteLength);
          bytes[0] = 4;
          bytes[1] = chunk.type === 'key' ? 1 : 0;
          new DataView(bytes.buffer).setBigUint64(2, BigInt(Math.max(0, Math.round(chunk.timestamp))), false);
          chunk.copyTo(bytes.subarray(10));
          for (const [ws, mode] of this.viewers) if (mode === 'video') ws.push(bytes.buffer.slice(0));
        },
        error: () => { this.encoder = null; },
      });
      this.encoder.configure({ codec: 'vp8', width, height, bitrate: 2_000_000, framerate: 30, latencyMode: 'realtime' });
    } catch {
      this.encoder = null;
    }
    for (const [ws, mode] of this.viewers) if (mode === 'video') ws.push(JSON.stringify(this.config));
    return this.encoder;
  }

  async drawFrame() {
    if (this.db.holdPath === 'frames' && !this.db.released) {
      if (!this.heldFrame) this.heldFrame = this.db.held.then(() => this.render());
      return;
    }
    const tab = this.tabs.find((t) => t.active);
    if (!tab || this.viewers.size === 0) return;
    const { width, height } = this.size;
    const canvas = typeof OffscreenCanvas !== 'undefined' ? new OffscreenCanvas(width, height) : Object.assign(document.createElement('canvas'), { width, height });
    const g = canvas.getContext('2d');
    const aws = tab.id === 'tab-aws';
    const welcome = /\/browser\/welcome/.test(tab.url);
    g.fillStyle = '#ffffff';
    g.fillRect(0, 0, width, height);
    g.fillStyle = aws ? '#232f3e' : '#0f172a';
    g.fillRect(0, 0, width, 56);
    g.fillStyle = '#ffffff';
    g.font = 'bold 20px system-ui, sans-serif';
    g.fillText(aws ? 'aws' : welcome ? 'Welcome' : 'Checkout (dev)', 24, 36);
    g.fillStyle = '#111827';
    g.font = 'bold 28px system-ui, sans-serif';
    g.fillText(welcome ? `Browser of ${this.sandbox.name || this.sandbox.slug}` : tab.title, 60, 120);
    g.font = '15px ui-monospace, monospace';
    g.fillStyle = '#6b7280';
    g.fillText(welcome ? `localhost:${(this.sandbox.port_base || 20000) + 3} is listening` : tab.url, 60, 150);
    g.strokeStyle = '#d1d5db';
    g.lineWidth = 1;
    g.strokeRect(60, 250, 300, 40);
    g.fillStyle = '#111827';
    g.font = '16px system-ui, sans-serif';
    g.fillText(this.typed.get(tab.id) || (aws ? 'Account ID or alias' : 'Search products…'), 72, 276);
    if (aws && tab.action_requested) {
      g.fillStyle = '#ff9900';
      g.fillRect(60, 330, 300, 50);
      g.fillStyle = '#111827';
      g.font = 'bold 18px system-ui, sans-serif';
      g.fillText('Sign in (click me)', 130, 362);
    } else if (aws) {
      g.fillStyle = '#16a34a';
      g.font = 'bold 18px system-ui, sans-serif';
      g.fillText('✓ Signed in — the agent can continue.', 60, 362);
    } else if (!welcome) {
      for (let i = 0; i < 3; i += 1) {
        g.fillStyle = '#f3f4f6';
        g.fillRect(60 + i * 240, 330, 220, 160);
        g.fillStyle = '#374151';
        g.font = '15px system-ui, sans-serif';
        g.fillText(['Espresso cup', 'Pour-over kit', 'Grinder'][i], 76 + i * 240, 520);
      }
    }
    g.fillStyle = '#9ca3af';
    g.font = '12px system-ui, sans-serif';
    g.fillText(`Mock sandbox browser · ${this.sandbox.name} · ${width}×${height}`, 60, height - 20);
    const modes = [...this.viewers.values()];
    if (modes.includes('video')) {
      const encoder = this.videoEncoder();
      if (encoder && encoder.state === 'configured') {
        this.frameNo += 1;
        const frame = new VideoFrame(canvas, { timestamp: this.frameNo * 33_333 });
        encoder.encode(frame, { keyFrame: this.needKey });
        frame.close();
        this.needKey = false;
      }
    }
    if (!modes.includes('pixels')) return;
    let blob;
    if (canvas.convertToBlob) blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.8 });
    else blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/jpeg', 0.8));
    if (!blob) return;
    const jpeg = new Uint8Array(await blob.arrayBuffer());
    const frame = new Uint8Array(33 + jpeg.length);
    frame[0] = 3;
    const id = tab.id.padEnd(32, ' ').slice(0, 32);
    for (let i = 0; i < 32; i += 1) frame[1 + i] = id.charCodeAt(i);
    frame.set(jpeg, 33);
    for (const [ws, mode] of this.viewers) if (mode === 'pixels') ws.push(frame.buffer.slice(0));
  }
}

export { BrowserSession, c, MockSocket, ShellSession, startLogin, TermSession };
