# Changes

What changed for the people and agents using Yulius in the last four weeks, newest first, one line
each. A change nobody using Yulius would notice (a refactor, a test fix, this repository's own process)
gets no line; the merged pull request is its record. Older entries: [archive](archive/changes-until-2026-11-26.md).

## 2026-12-10

- A provider outage no longer asks anyone: when Claude Code gives up retrying a goal turn after API errors, the task reads "Waiting for the provider" instead of "Needs you", Yulius asks the provider a one-token question every few minutes (2, then up to 15 minutes apart) and, once it answers, types one "The provider answers again: continue your goal." into the session, also across a restart of Yulius. A message typed meanwhile, or the agent's own work, ends the wait. A refused sign-in, a wait past 24 hours, a pause right after that wake, and runs Yulius cannot ask about (no stored Claude sign-in, Asari AI models) still ask a person as before (ADR-0493).
- Asari AI joins the models: where a project's agent secret `ASARI_API_KEY` is bound to `api.asari.ai`, the composer offers Asari's DeepSeek V4.1 Flash, which runs in Claude Code on that key with no Claude subscription and no effort level (the sandbox's `asari` flag says where). Without the key a start answers 409 `asari_key_required`. Asari's refusals and limits stay off the Claude pool: the task keeps its session and asks a person in Asari's words. Asari lists no "DeepSeek Fast" model, so none is offered.
- The Superagent panel shows your **chats** instead of the This sandbox and All sandboxes tabs, the same in every sandbox and page: a chat bar switches between them (pinned first, then by last opened), + New chat starts one, and its menu renames, pins or archives the chat in front; Archived chats restores one. After a reload the chat you had in front comes back with its conversation. A chat brought over from a sandbox you no longer see says so instead of opening. A sandbox Superagent's requests still show above the chat in its sandbox, and its scheduled checks keep running; its own terminal, lost-link banner and Restart button are no longer in the panel, so a check cannot be set, listed or deleted there, and merges and deploys stay on the project's pages (chats withhold them).
- A Superagent's scheduled check can watch the project's tasks: `superagent_check_set` with `on: "task_changes"` looks at every interval but is typed only when a task's status, its open request to a person or its pull request's stage changed since the last one, listing what changed ('#12 "Fix login": running, pull request pr_open → closed, pull request merged_integration'); while nothing changed it types nothing and costs no turn, also across restarts. Checks without `on` run every interval as before (ADR-0492).
- Each sandbox Superagent's conversation becomes one of its person's **Superagent chats**, "<sandbox> Superagent", the first time their chats are listed while they can work in that sandbox: it resumes that conversation, and opens only while they can still see the sandbox. The sandbox's Superagent itself keeps its checks and requests.
- A blocked step a person decided to leave undone (`step_update` with `decided: true` and its note) stays on the plan and on the page ("1 left by a decision") but no longer raises "Needs you", running or parked. A task whose fix reached `dev` through another task's merged pull request says so with `delivery_merge {delivered_by: N}`, which Yulius checks with GitHub; its unmet goal then raises no card, and `delivery_status` names that pull request.
- "Needs you" asks only for what a person must do: an agent's `needs_you`, and a Superagent's `person_ask`, name it in `kind` (a credential, an access change, a payment, production, or something outside Yulius); a reversible choice, such as an architecture or where a test file goes, is refused and raises no card, so the agent decides it. Several of one person's tasks asking the same access change show one card and send one notification, and a person's answer to one answers them all, each task hearing it. A research task unsure whether a fix is wanted answers and starts a Fix task instead of asking.
- New tasks are named in concise English whatever language the request is in: a small Claude model on a subscription of the pool writes the title and a short brief in the background a few seconds after the task is created, and the branch and spec file follow the English title (a task's first start waits up to 45 s for it). The request stays exactly as the person wrote it: the agent gets it as before, the briefing quotes it after a `Brief:` line, `task_get` shows `brief` beside `prompt`, and the task overview has a Request card with the brief and the original request under it. A title given by a person or an agent is kept and only briefed; without a Claude subscription, or when the model fails, the title comes from the request's first line as before. Split proposals now have English titles with each item kept word for word, and `task_create` asks agents for English titles and prompts.
- A goal task that waits for its pull request's Yulius CI run, its armed merge or its staging request no longer spends model turns while nothing changes, on Claude Code, Codex and Antigravity alike: its turn ends at Stop (Claude Code's goal judge cannot start another), the task rests idle, and Yulius types the outcome once, also across a restart. Claude Code task runs start with `CLAUDE_CODE_GOAL_CHECKIN_MINUTES=10080`, so its own background check-ins do not come. Yulius's 45-minute check-in on a pull request waits while its run, or a merge candidate holding it, is queued or running; "in merge train … hands off" notes are no longer typed (the task list shows them); a rerun at a head whose pass was typed is typed once when it passes; and a merge a `yulius wait` already printed is not typed again. `python3 -I scripts/measure_wakes.py` counts such wakes in a home's transcripts (ADR-0492).
- A person's Global Superagent becomes their **Superagent chats**: `GET`/`POST /api/superagent/chats`, `PATCH /api/superagent/chats/{id}` (rename, pin, archive, restore) and `POST …/{id}/open`. Each chat works in every sandbox its owner can access, like the Global Superagent, and resumes its own conversation from its own folder; up to three run at once, and a fourth ends the idle one opened least recently. The earlier Global Superagent conversation is the chat "Global Superagent", and `/superagent` opens the chat opened last. An archived chat's session ends and its Yulius tools stop answering.
- Each sandbox has a Backlog in the tools rail, below the Superagent and the Browser: write down something to do later without starting a task. The team sees the same list, live; a writer removes an item when it is done, and Start task opens the composer in a new draft with the item's text. Agents do not see the Backlog.
- "Needs you" reaches people once per request: an agent that asks again exactly what it already asked, while that request is still open, changes nothing and notifies nobody again (the tool answers `already_open: true`). A different request, or the same one after it was answered or resolved, is asked as before.
- A task an agent creates is briefed short and says when it is done: a task's agent and a Superagent give `task_create` (and `sandbox_task_create`) `done_when`, one line saying how the result is accepted ("cargo test -p web passes"), and keep the prompt within 400 characters, linking details (a path, a spec, an issue, a task) instead of copying them. The new task's request ends with "Done when: …", and a Superagent's request to another sandbox shows it on the card before the person approves. A brief without it, or longer, is refused and creates nothing. The remote MCP and Telegram, which carry a person's own words, are unchanged.
- A Markdown file opened from the Editor's Files explorer shows formatted: headings by level, bulleted and numbered lists, bold text, following edits as they arrive. The eye button in the Editor's toolbar (or a double-click on the preview) shows the source to edit it, and back; a terminal link to a line opens the source at that line, and a new, empty Markdown file opens in its source. Links in the preview to other files open them in the Editor, and links to a heading scroll to it. While you read the preview, teammates see no cursor of yours. Other files open in the code editor as before.
- A sandbox's tab can leave the top row: Hide from tab row in its menu. The row then ends with Hidden (N), whose list brings each one back (or Show all). The choice is per person and per browser and survives a reload; the sandbox in view keeps its tab, and Home and the phone's dropdown still list every sandbox. In the tools rail, Editor, Shell and Notes moved under More at its foot, below the Superagent and Browser; More stays open or closed as it was left.
- Selecting the "Working…" line of a task you watch no longer makes its words disappear: they show in the transcript's text colour on the selection highlight, in both themes.

## 2026-12-06

- A new top-level table of `yulius.toml`, `[cd_optional_secrets]`, names per environment the agent secrets its CD runs get only when they exist and are allowed for that stage (`prod = "A B"`). A secret that is not allowed is left out without refusing the run, and the run's output says which ("[yulius] optional secrets left out of this run: …; it runs without them"); a secret in `[cd.<name>]`'s `secrets` still refuses the run as before. Yulius's own production names the two release-signing secrets there, so signing starts once a person allows them for production deploys, and nothing waits until then.

## 2026-12-05

- Yulius's own production deploy (`[cd.prod]`) signs the release it promotes, best effort: right after the promotion its verify pushes the hybrid signature tag `yulius-signature/<commit>` (Ed25519 and ML-DSA-65) to GitHub over SSH, with GitHub's host keys pinned, then reads the tag back and checks it with the keys that release pins. Signing never stops a release: without its two production secrets, or when anything fails, the run prints "WARNING: release … has no confirmed signature" and passes. Production still has no deploy or rollback command, so nothing else about promoting changes.
- Updates check a post-quantum hybrid signature (Ed25519 and ML-DSA-65) on each release before building it: production CD will sign every commit it promotes to `main` with a tag `yulius-signature/<commit>`, and the update helper checks it with keys built into the running Yulius. Settings, Instance shows the result on the update (a warning when a release is unsigned or its signature does not verify) and `yulius doctor` has a `release signature` line. Nothing is refused yet: an unsigned release still installs with the warning until the owner turns on `YULIUS_UPDATE_REQUIRE_SIGNATURE` in the update unit (operations guide, "Release signatures"). The first release with the check installs unchecked; checks apply from the next one. Until production CD signs (it waits for the owner to allow its two secrets), every update shows "not hybrid-signed".
- `python3 scripts/bootstrap.py --install-rustup` (and unattended runs: CI) installs rustup 1.29.3 from rustup's versioned archive, checked against a SHA-256 pinned per platform in `.config/tools.toml`, instead of running the latest installer from sh.rustup.rs. A mismatching download installs nothing and prints both digests; a platform without a pin is told to install rustup itself.
- `yulius doctor` says whether the host's sshd offers hybrid post-quantum key exchange: `ok  sshd key exchange  sshd offers mlkem768x25519-sha256, … (hybrid post-quantum) and 9 others (for older clients)`, a warning when it offers none of them (with the OpenSSH versions that add them), and a note when nothing listens on 127.0.0.1:22. It reads only what sshd sends before any sign-in and never fails the doctor; sshd logs each run as a connection closed before authentication.
- Yulius's own staging CD asks its SSH connection for the hybrid post-quantum key exchange first (`mlkem768x25519-sha256`, then `sntrup761x25519-sha512`), only those the local OpenSSH knows, with every classical one kept after them, so a staging VM whose sshd is classical-only still accepts it. Each CD run's log says which key exchange it offered first and the type of `STAGING_VM_SSH_KEY` (Ed25519).

## 2026-12-04

- A `[cd.<name>]` table of `yulius.toml` may name up to 64 agent secrets instead of 16, so a deploy that needs post-quantum keys beside the classical ones (ML-DSA, hybrid ML-KEM) fits in one table. Past 64, Yulius CI and the CD page say "[cd.dev] names 65 secrets, Yulius takes at most 64 per table" instead of repeating the list. A deploy gets every secret its table names, as before.
- Post-quantum key exchange into an instance and to its host, added beside the classical one: a move (`yulius instance migrate`) now asks its `ssh` for `mlkem768x25519-sha256` and `sntrup761x25519-sha512` first, but only those the local OpenSSH knows, so a move from an older host runs as before. `yulius doctor --public-url https://…` says whether the reverse proxy takes X25519MLKEM768 and still X25519 (a warning, never a failure). The operations guide's new section "Post-quantum TLS and SSH" gives the minimum Caddy, OpenSSL and OpenSSH versions, the checks and the rollback for the proxy and for `sshd_config`, which Yulius never writes.
- Every TLS connection Yulius makes itself (the GitHub API, model and subscription APIs, update checks, Telegram, webhooks, MCP servers, requests the egress proxy sends on to hosts bound to agent secrets, the `yulius` CLI) offers the hybrid post-quantum key exchange X25519MLKEM768 first and uses it where the server supports it. Servers without it connect as before on X25519, P-384 or P-256; GitHub's do so today. Git over HTTPS and agents' own connections keep their own TLS. `YULIUS_TLS_HYBRID=off` turns the hybrid group off should a network refuse it. Instances that update build aws-lc as well, so the update's build takes a little longer.
- Agents' HTTPS to hosts that carry an agent secret is now intercepted with ECDSA P-384 certificates of a new egress CA instead of P-256 ones (part of the post-quantum migration; ML-DSA certificates are refused by git, Go, Java and Claude Code's runtime today). The P-256 CA stays: sessions started before the update keep their egress, and new sessions trust both CAs, so a rollback breaks nothing either. A trust store you filled by copying Yulius's CA out of an earlier `egress-ca.pem` (a Java truststore, an image) needs the new CA too: rebuild it from a new session's bundle. The one-time SSH key of an instance move stays Ed25519; ADR-0487 lists each key Yulius makes and why it changes or stays.

## 2026-12-02

- A Superagent's scheduled check is typed as soon as no turn of its session is open: background work (a Monitor, a sub-agent), a restart for new tools that waits or cannot start, and a turn or agent an earlier process of the session left unfinished no longer hold it. `superagent_checks` shows for a check that is due since when and what it waits for, and how many runs it missed; a check overdue by more than its interval tells its person once.
- Every queued task says why it waits and what clears the wait, on its page, in the list and in `tasks_list` and `task_get` (a task's, the Superagent's, the remote MCP's). A task queued behind a supertask used to show no reason in the tools at all; it now names the supertask and says what that task is doing ("is working", "waits for its person, @login", "itself waits for #3") and that it starts when the supertask is done, parked, stopped or closed. A queued supertask says the same of the tasks it waits for. A queued task that nothing holds says so as well when the queue itself stands: it starts its tasks one after the other, and when one start has not returned for five minutes the tasks behind it name it. What makes a task wait is unchanged.
- While a red after-merge gate stops the merge queue, the task whose merge turned it red is told at once, also when its own work is finished: which tests, which run, which armed pull requests wait, and to repair first in a small pull request of its own. No other working task is assigned that repair, and the project's people get no notice per failing test. A person is asked only when that task cannot act: at once when it is parked, ended or gone, after 10 minutes when it cannot take the message, and 2 minutes after its turn ended with no repair on its way (an hour when it left background work running); a failure no task is named for asks the project's owner once after 10 minutes. Nobody is asked while a gate run judges a merged repair or narrows whose failure it is, and a repair that leaves the gate red tells its task so. These requests end by themselves when the gate is green, and the Superagent's `merge_queue` says who was told and who was asked.

## 2026-12-01

- A task whose armed pull request waits only because the integration branch's after-merge gate is red no longer shows "Needs you" after 20 minutes, and gets no check-in or "stalled" mark for it: it shows "Waiting for the gate repair by #N" (the task the failure is attributed to), its agent is told once to keep its hands off (no re-arming, no merge of the integration branch, no push), and it merges by itself when the gate is green. A request already open for it ends at the watch's next pass. `tasks_list`, `task_get` and `merge_queue` say the same, and a task that waits so is not asked to repair the gate.

## 2026-11-30

- A session whose reviewer a usage limit cut off, with no Claude subscription able to run its model, is told to start the review again on Opus 5.5 even when that turn's end left a task with nothing open waiting: the note was refused as "the task finished its work" whenever the turn's end came first.
- `docker run --privileged` works in isolated sandboxes. It failed with "error mounting sysfs" in every sandbox. Its container gets a writable `/sys` of its own network, inside the sandbox's user namespace: host files there stay unwritable, and ordinary containers still see `/sys` read-only. Running sandboxes get it after the update, once Yulius has replaced their Docker front (when it is idle) and the engine starts again.
- The Superagent's `ci_run` (and the remote MCP's) reads a large run: job by job, its state and exit code, and under a failed job its failing tests and the end of its output, without the passed jobs' output; with `job` (a name or id, `yulius ci run <id> --job <name>`) it shows one job's output end. A run whose first job kept a long log no longer hides why a later job failed.

## 2026-11-28

- A message typed into a task after its run was replaced reaches the new run, never the old one whose terminal host still answered.
- A contained Claude task no longer waits for a person when Claude Code asks "Do you want to proceed?" about a command it cannot rule out as a dangerous removal: Yulius answers yes, and the task keeps working instead of showing "needs you". An ordinary variable-path `rm` still gets its checked `yulius remove` retry, and a Bash ask rule in the person's Claude settings still asks them.
- A task's overview, its Git review and a session's page follow the page's own width, not the window's: with a tool panel open beside them in a wide window the buttons go under a title that would get narrower than 20rem (any title on a page under 768 px), the overview's buttons move as one group with Fork's reason beside Fork, Plan stacks above Details, and the Author's and Owner's names stay on one line, ending in an ellipsis when too long.
- "Send anyway" on a held prompt of a Codex task works after a server restart: Yulius repaints the terminal it cannot read before pressing Enter, as it does before typing a message.
- Sessions' redaction fingerprint files are written as version 2 only: a session still running from before 2026-11-13 runs no command until it is continued (ADR-0313).
- In an instance whose GitHub owner is a personal account, only that owner (or the superadmin) can create a project; anyone else is told why before anything is created. A created repository the App cannot reach says who must add it and import it.
- A dialog closed after its page was redrawn gives the keyboard back to the same control, and a dialog whose action fails keeps the keyboard where the person had it, or on its action, not on the page body.
- The host check's memory stopgap line says when its walk stopped at its bound or could not read an entry, in a dry run too, instead of reading "ok" or "0 of N could not be cleared".

## 2026-11-27

- The Security scan card reads `.config/vidoc.toml` as the scanner does: a file the scan refuses (a byte-order mark, a TOML 1.1 escape) shows as unreadable, not as on or off.
- A branch moved straight to a pull request's head whose run skipped jobs (by their `paths`, or an after-merge full suite) gets a CI run of its own that runs every job.
- A watch's write past its file-size bound is refused ("File too large") instead of killing the writer, the same on every host.
- An automation whose creator is disabled creates no task; each skipped run says why, and the automation runs again once the person is enabled.
- `yulius wait` follows a merged task's staging request: it waits while the request is tested and deployed and ends with its verdict, instead of ending at once on the merge's old checks or saying there is no staging request.

## 2026-11-26

- The superadmin, who signs in with a password, can deploy production, release and merge a pull request: Yulius acts through the GitHub App, and the run and the audit say so. Every other rule still applies, GitHub's ruleset on the production branch included.
- The CI tab of the CI/CD page shows when a red after-merge gate stops merges: which failures hold them, which merges wait, and the run to read or rerun.
- Beside merge-first staging, a red after-merge gate stops the merge queue until the integration branch is green again. Armed merges wait in their places, told which failure holds them. Only the repair merges, marked with `delivery_merge`'s `repairs_gate`, or the task whose merge broke the gate. Quarantined flaky tests stop nothing, and `[merge_queue] stop_on_red_gate = false` turns it off.
- Disabling a person stops their tasks, and a task's agent gets no GitHub credential once its owner is disabled or lost write access; a task's owner down to read access can no longer answer its handoffs.
- The README says who Yulius is for, what leaves the server (Vidoc and Jev off without a key; Vidoc on for every project once a key is saved) and what is not supported.
- A project's `yulius.toml` with an invalid `[disk]` table is now refused by the whole-file check as the disk upkeep's own reader refuses it, and the Security scan card reads `.config/vidoc.toml` as TOML, as the scanner does: an inline `ignore = []`, a multi-line string or `1_0` no longer reads as unreadable (audit L3 F8).
- Agents write an ADR only for a reversible build or run choice, and note only user-visible changes in a project's changes log.

## 2026-11-25

- Agents can no longer write to their harness's persistent memory or user instructions; existing notes still load, and a refused write says why.
- Merge-first staging moves on by itself and judges the newest waiting revision first; writers can deploy its verified head from the CD page.
- An agent asks for a secret's allowance with a tool that shows an Allow button on the Secrets page, not a Needs you card.
- Each card on the Subscriptions page can say when its subscription next charges, once an administrator sets the date.
- The person who creates an organization's project in Yulius is its admin on GitHub, so they can deploy its production.

## 2026-11-24

- Pastes reach the sandbox browser as real pastes, including long sign-in codes in terminals, and a terminal's right-click menu can paste screenshots.
- A task's terminal that appears late no longer takes the keyboard from a control the person moved to meanwhile.

## 2026-11-23

- Script watches: a project's bash script runs on a schedule in the sandbox, without an agent, listed under More → Watches with Run now, Pause and Edit.
- Brokered commands that need approval wait in Needs you; secret managers approve them on the Secrets page's Commands tab or by replying on Telegram.
- Fork a task from its menu or details page: a dialog sets what the fork does differently, its model and subscription, and both pages link each other.
- A live task whose goal is met but whose PR still has an integration failure reads "Waiting for checks or merge" instead of Done.

## 2026-11-22

- New tasks run Claude Code on Opus 5.5 at High effort when nothing is chosen, from the composer, the CLI, the Superagents and Telegram.
- Administrators define brokered commands next to a project's secrets; agents run them with `command_run` or `yulius run`, with secrets blanked from the output.
- A subscription past 95 % of a usage window gets no new tasks while another has room, and its idle tasks move to the one with the most room.
- `task_get` shows an agent where its project's other tasks stand: owner, PR, delivery stage, claimed paths and what each waits for.
- An agent secret can be limited to HTTP methods and paths on the Secrets page.
- A red integration branch gets one repair owner, and project CI and Status name the failing test and the merge that introduced it.

## 2026-11-21

- Task delivery shows each review round of the landed PR, for Claude Code and Codex reviewers, and whether each round reported.
- Merge-first projects: `delivery_status` and the task show when a staging request is due, where it stands and what its revision needs next.
- Codex tasks run at High effort on every model, prefer the subscription with the most quota, and Continue now gives a stopped Codex task its next turn.
- Goal tasks continue unfinished plan and spec work without asking their owner to type "continue".
- Agents fix review findings and get an independent re-review without asking the task owner for another round.
- An armed PR's owner hears its CI failure once, and a green armed PR stuck outside a merge train gets a check-in, then a Needs you.
- Production CD can release the last verified dev revision while a newer verification runs.
- The new-task composer keeps several unfinished drafts per sandbox, each with its own text, attachments and choices.
- The Browser panel offers Copy to my clipboard after a web page copies text, and a plain right-click in a Codex terminal opens the clipboard menu.
- The seven-day API estimate includes Codex runs and shows what the pool would cost on Ultrafast.

## 2026-11-20

- Every task in Needs you carries a notice saying what happened, what a person must do and where, in the UI, notifications and task tools.
- Merge-first staging: a project can mark its staging target `merge_first`, `cd_deploy` queues the merged revision, and Promote takes only verified revisions.
- Parked sessions show their last screen and a Resume button; Resume, Reply or typing wakes them in the same session, and CI results wake them too.
- Work from Telegram, off by default: a person turns on their chat's intake in Settings → Notifications.
- Tasks can hand work to another sandbox, off by default; an instance administrator sets handoffs to Ask or Automatic.
- Task delivery links the landed commit to its CI and deployment checks, and a red CI notice includes partial test failures.
- A sandbox writer can choose Restart browser when Chrome's input stays locked.

## 2026-11-19

- Parked sessions: a task waiting for a person gives up its idle session after 30 minutes, keeping its place, question and PR.
- Take control of a teammate's task after a confirmation, or Reply to its Needs you without taking control.
- An agent's `needs_you` can name the people besides the owner who should answer.
- A task that finds a bug fixes it as a goal with the Fix workflow, instead of reporting it and stopping.
- The composer lists 11 Codex and eight Gemini models in searchable groups; Codex defaults to GPT-6.2 Astra, with Ultrafast on ChatGPT Pro 500.
- Watchers see other people's Codex and Antigravity sessions, and Antigravity tasks show Working while a background command runs.
- Subscription cards show a Claude, Codex or Antigravity badge, and Dashboard → Harnesses compares tasks, run times and tokens per harness.
- An optional end-of-day digest: an administrator turns it on in Settings with a time and an idle threshold.
- Only an automation's creator can edit it, switch its schedule or Run now.

## 2026-11-18

- Antigravity is a third agent: administrators add a Google subscription by Gemini API key or the Antigravity sign-in, and the UI offers it.

## 2026-11-17

- Codex is back as a second agent, offered in the web UI, with its CLI provided by Yulius.
- Every sandbox gets changed skills at a server start, before any task resumes.
- A bad `yulius.toml` never blocks CI: the integration branch's jobs always run, and an invalid file fails the run with the parser's message.
- A CI job removes the Docker containers and networks it created when it ends.
- A merge candidate that passes merges at once, and members whose runs errored stay in the candidate.
- A test failing in the same job on two PRs within 48 hours is quarantined with a flaky-test issue.
- `[merge_queue] apart` keeps PRs that touch the same derived files out of one merge candidate.

## 2026-11-16

- Notifications can reach a person's own Telegram chat.
- A Claude subscription can be connected by pasting a token.
- CI takes jobs out of one host budget and gives each sandbox's Docker 4,096 networks.
- Overlapping `scope_claim`s name the holding task, both tasks show "overlaps #N", and `task_create` can queue a task after the holder.
- A shared Docker problem is one Needs you card for all tasks of a sandbox, and Yulius restarts a jammed sandbox Docker itself.
- A review survives a usage limit: the session moves to a subscription that runs the reviewer's model and resumes the reviewer.

## 2026-11-15

- Yulius picks each review round's model: Fable 5.2 for the first two rounds, then Opus 5.5 (also when no subscription can run Fable).
- Delivery records who wrote and reviewed each PR, and the Dashboard's Pipeline tab shows review statistics per model.
- An approval carries across a follow-up of at most 20 product lines.
- Yulius CI tests a head while its review runs, and an armed PR whose base moved waits about one CI run, not two.
- The Superagent shows a task's screen, token usage and checkout lag, keeps its jobs across restarts, and takes secret values on its panel.

## 2026-11-14

- The Superagent can do what its person does on project pages, such as continue, pause, edit and reorder tasks, run CI, deploy and merge.
- Control handed over on request can be taken back with one click, and requests for control reach the owner anywhere.
- Anyone who may work in a project can stop, archive, restore and delete its tasks; steering a task stays its owner's.
- The web UI asks about unsaved work on every way out.

## 2026-11-13

- A PR delivers the finished part of a task's plan while later steps stay open, so steps show all the work.
- Sessions no longer show Claude Code's "Language server couldn't start" notice.
- Security fixes: production secrets reach no run, `browser_fill_secret` types only into the shown page, and sandbox browser viewers cannot read host files.

## 2026-11-12

- A superadmin moves the instance to another host from Settings → Instance.
- A Fable task continues on Opus 5.5 while no subscription can run Fable.
- Subscription moves and restarts keep what waits in Claude Code's queue, and Yulius's messages no longer land on a person's unsent draft.
- A task in Needs your action says why, and Reply shows where the answer goes.

## 2026-11-11

- `sudo yulius instance migrate root@new-host` moves the instance, copying while it runs and freezing only for the last changes.
- A subscription out of credits for its model no longer stops tasks while others have capacity.
- A restart on a newer Claude Code keeps a person's goal and prompt-box draft, and sessions survive restarts on systemd 258.
- `browser_screenshot` never shows a secret typed with `browser_fill_secret`.
- Your own Anthropic key can be named `ANTHROPIC_API_KEY_<NAME>`, and `yulius tool` and `yulius remove` work in task sessions.

## 2026-11-10

- Each task shows its subscription, "Run #N on…" moves it to another, and removing a subscription always works.

## 2026-11-09

- A subscription that stops working moves its tasks to a working one.
- Tasks hear what happens to their pull request, and a failed update check says why and retries within minutes.

## 2026-11-08

- A pull request's own CI run always finishes; behind a moved `dev`, a merge queue tests waiting pull requests together and merges them in order.
- Agents can ask for a copy of a production secret, and the Superagent follows up tasks it asked for in other sandboxes.

## 2026-11-07

- Deploy production proves its rollback on dev by itself, and the Superagents can use the project browser.

## 2026-11-06

- A `[[ci.jobs]]` entry can set `exclusive = true` (one run at a time per sandbox) and its own `timeout_minutes`; a job's limit counts only its own run.
- The Superagent panel has This sandbox and All sandboxes tabs; the global one takes typing, clicks and pasted screenshots in its terminal.
- A task session whose Yulius MCP server dropped is reconnected, and a superadmin can restart Yulius.

## 2026-11-05

- A code edit waits until the task has a spec with a Plan, and the refusal says where to write it.
- Commits made after a task's PR merged are opened as a new PR of the same task.
- A sandbox's admins can waive the production ruleset on the Git page when the repository plan cannot have one.
- Claude Code updates itself on an instance.

## 2026-11-04

- Rollback is part of every project's CD, shown as "Not needed" where an environment deploys nothing.

## 2026-11-03

- The Editor is shared live: teammates see each other's keystrokes and carets before anyone saves.
- Teammates can try a playground without signing in with GitHub.
- Deleting a task keeps attachments other tasks still use and holds the rest 7 days in a trash that `attachments_trash` restores.

## 2026-11-02

- The egress proxy stops adding agent secrets the moment a run ends.
