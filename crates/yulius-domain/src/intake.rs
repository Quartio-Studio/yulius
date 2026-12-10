//! Task intake (SPEC-001 TSK-011, TSK-013; SPEC-002 ADR-16): the fixed Jev Choice questions and
//! their thresholds, the prompts that always pass, the bounded texts Jev reads, and the checks a
//! split proposal must pass before anyone sees it.
//!
//! Everything here is deterministic. A question has a fixed option set; a verdict is a fixed
//! threshold on the validated probabilities; anything uncertain resolves to the default ("one
//! task", "context"). Predictability matters more than catching everything.

/// The exact Jev model (TypeSafe's Choice evaluator). Never `jev-latest`.
pub const JEV_MODEL: &str = "jev-1.13.0";

/// One option of a Choice question (fixed text, or built from stored records such as the
/// sandbox's workflows for the Auto workflow question).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceOption<'a> {
    /// Option key (`^[a-zA-Z][a-zA-Z0-9_-]{0,63}$`).
    pub key: &'a str,
    /// What the option means, as Jev reads it.
    pub description: &'a str,
}

/// A Choice question with a fixed text: one question per Jev request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceQuestion<'a> {
    /// Question key.
    pub id: &'a str,
    /// The question.
    pub instructions: &'a str,
    /// The complete option set (2 or more).
    pub options: &'a [ChoiceOption<'a>],
}

impl ChoiceQuestion<'_> {
    /// Whether `key` is one of the options.
    #[must_use]
    pub fn has_option(&self, key: &str) -> bool {
        self.options.iter().any(|o| o.key == key)
    }
}

/// "One task" or "several workstreams" for a new task's prompt (TSK-011).
pub const SPLIT_QUESTION: ChoiceQuestion<'static> = ChoiceQuestion {
    id: "split",
    instructions: "A person asks a coding agent for the work below. Is it one coherent thread of \
        work, or does it mix clearly separate workstreams in different areas of the product (for \
        example user-interface work and backend work) that could be built and reviewed \
        independently? A numbered or bulleted list of items in the same area or thread is still \
        one task.",
    options: &[
        ChoiceOption {
            key: "one",
            description: "One task: a single coherent thread of work, even when it lists several \
                steps, fixes or items",
        },
        ChoiceOption {
            key: "several",
            description: "Several tasks: clearly separate workstreams in different areas that \
                could be built and reviewed independently",
        },
    ],
};

/// "Focused" or "broad" for a new task's prompt: broad work runs best as a supertask, alone in
/// its project (SPEC-188, ADR-0152). A list of separate items is focused: it splits instead.
pub const BREADTH_QUESTION: ChoiceQuestion<'static> = ChoiceQuestion {
    id: "breadth",
    instructions: "A person asks a coding agent for the work below, as one task in a project where \
        other agents work in parallel on their own branches. Is it focused work, or broad work \
        that changes most of the product at once, so it should run alone while the project's \
        other tasks wait? Examples of broad work: security hardening of the whole product, \
        one-shotting the product (building all of it in one go), a project-wide refactor, \
        migration or dependency upgrade. A list of separate items, bugs or issues (for example \
        \"fix all open GitHub issues\") is not broad: it is split into separate tasks.",
    options: &[
        ChoiceOption {
            key: "focused",
            description: "Focused: a feature, fix or change in some areas of the product, or a \
                list of separate items, bugs or issues that can be done as separate tasks",
        },
        ChoiceOption {
            key: "broad",
            description: "Broad: one piece of work across most of the product at once, such as \
                security hardening or one-shotting the product, that would collide with any \
                parallel work",
        },
    ],
};

/// How a prompt typed into a running task relates to the task's scope (TSK-013).
pub const SCOPE_QUESTION: ChoiceQuestion<'static> = ChoiceQuestion {
    id: "scope",
    instructions: "A coding agent works on the task described under TASK. A person just typed the \
        message under NEW MESSAGE into the agent's session. How does the message relate to the \
        task's scope?",
    options: &[
        ChoiceOption {
            key: "context",
            description: "Context: a clarification, detail, answer, correction or instruction \
                within the current task",
        },
        ChoiceOption {
            key: "new_scope",
            description: "New scope: asks for an extra feature or extra work that the task does \
                not include",
        },
        ChoiceOption {
            key: "drops_scope",
            description: "Drops scope: rules out or cancels part of the current task, without \
                replacing the whole task",
        },
        ChoiceOption {
            key: "redirect",
            description: "Redirect: replaces the task with a substantially different goal, so \
                most of the current work no longer applies",
        },
    ],
};

/// A Choice answer whose contract the adapter already checked: `choice` is an option and
/// `probabilities` holds every option exactly once.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceAnswer {
    /// The provider's typed choice.
    pub choice: String,
    /// The provider's confidence (0–1).
    pub confidence: f64,
    /// Probability per option key.
    pub probabilities: Vec<(String, f64)>,
}

impl ChoiceAnswer {
    /// Probability of `key` (0 when absent).
    #[must_use]
    pub fn probability(&self, key: &str) -> f64 {
        self.probabilities
            .iter()
            .find(|(k, _)| k == key)
            .map_or(0.0, |(_, p)| *p)
    }

    /// The option with the highest probability (ties: the earlier one).
    #[must_use]
    pub fn top(&self) -> Option<(&str, f64)> {
        let mut best: Option<(&str, f64)> = None;
        for (key, p) in &self.probabilities {
            if best.is_none_or(|(_, b)| *p > b) {
                best = Some((key.as_str(), *p));
            }
        }
        best
    }

    /// `Some(key)` when the typed choice is also the most probable option with at least
    /// `threshold`; `None` when the answer is uncertain (a choice that disagrees with its own
    /// distribution counts as uncertain).
    #[must_use]
    pub fn confident(&self, threshold: f64) -> Option<&str> {
        let (top, p) = self.top()?;
        (top == self.choice && p >= threshold).then_some(top)
    }
}

/// Default probability of "several" needed to propose a split: conservative (one task wins
/// unless Jev is sure the request mixes separate workstreams).
pub const DEFAULT_SPLIT_THRESHOLD: f64 = 0.9;
/// Probability of "broad" needed to propose a supertask (fixed, between the scope and split
/// thresholds: the proposal stops a start, but really broad work should still be caught).
pub const BROAD_THRESHOLD: f64 = 0.85;
/// Default probability needed to hold a prompt as anything but context.
pub const DEFAULT_SCOPE_THRESHOLD: f64 = 0.8;
/// Prompts with fewer words are never proposed as a supertask without asking Jev.
pub const BREADTH_MIN_WORDS: usize = 3;
/// Prompts with fewer words are one task without asking Jev.
pub const SPLIT_MIN_WORDS: usize = 40;
/// Prompts of at most this many words pass into a running task without asking Jev ("yes",
/// "continue", "use option 2").
pub const SHORT_PROMPT_WORDS: usize = 3;
/// A prompt counts as a person's only when someone typed into the task's terminal this
/// recently; other turns are Claude Code's own (goal continuations, background agents) or
/// Yulius's (the first prompt, continuations).
pub const TYPED_WINDOW_MS: i64 = 60_000;
/// A person whose possible draft holds a message of Yulius's own back is told once their last
/// keystroke is this old (SPEC-480 DRF-006): before that they may still be writing.
pub const DRAFT_TOLD_MS: i64 = 10 * 60_000;
/// Largest task goal, user prompt and step list given to Jev (each), in bytes.
pub const STATE_PART_BYTES: usize = 8 * 1024;
/// Most steps listed in a scope question: a whole plan ([`crate::steps::MAX_STEPS`]), within
/// [`STATE_PART_BYTES`].
pub const STATE_MAX_STEPS: usize = crate::steps::MAX_STEPS;

/// Why Yulius types nothing into a session's prompt box now: a person holds it (SPEC-480).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxHeld {
    /// A person typed into the session since its prompt box was last empty, `typed_ms_ago`: what
    /// they typed may still sit there, unsent, however long ago that was (DRF-001).
    Draft {
        /// How long ago their last keystroke was (ms).
        typed_ms_ago: i64,
    },
    /// A person typed in the last minute and what they typed was sent: they are at the
    /// keyboard (DRF-002).
    AtKeyboard,
}

impl BoxHeld {
    /// Whether the person is told that a message of Yulius's own waits (DRF-006): their
    /// possible draft is at least [`DRAFT_TOLD_MS`] old.
    #[must_use]
    pub fn tells_person(self) -> bool {
        matches!(self, Self::Draft { typed_ms_ago } if typed_ms_ago >= DRAFT_TOLD_MS)
    }

    /// Whether a screen that shows the session's prompt box empty ends this hold (SPEC-572
    /// EBX-001, EBX-003): a possible draft whose keystroke is older than [`TYPED_WINDOW_MS`].
    /// Within that minute the person is at the keyboard and the screen may be behind their
    /// key, so the hold stays whatever it shows.
    #[must_use]
    pub fn ends_at_an_empty_box(self) -> bool {
        matches!(self, Self::Draft { typed_ms_ago } if typed_ms_ago > TYPED_WINDOW_MS)
    }
}

/// Whether a person holds a session's prompt box at `now_ms`, so that Yulius types no message
/// into it (SPEC-480 DRF-001, DRF-002). `typed_at_ms` is a person's last keystroke (0: none),
/// `box_emptied_ms` records the run's start, a submitted prompt or the key whose empty
/// box the shared typing path confirmed (SPEC-572). Every later viewer key counts.
#[must_use]
pub fn box_held(now_ms: i64, typed_at_ms: i64, box_emptied_ms: i64) -> Option<BoxHeld> {
    if typed_at_ms <= 0 {
        return None;
    }
    let typed_ms_ago = now_ms.saturating_sub(typed_at_ms);
    if crate::agent_cli::is_draft(typed_at_ms, box_emptied_ms) {
        return Some(BoxHeld::Draft { typed_ms_ago });
    }
    (typed_ms_ago <= TYPED_WINDOW_MS).then_some(BoxHeld::AtKeyboard)
}

/// The verdict on a new task's prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitVerdict {
    /// Keep one task (the default).
    One,
    /// Propose a split.
    Several,
}

impl SplitVerdict {
    /// Wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Several => "several",
        }
    }
}

/// "Several" only when Jev is confident (see [`ChoiceAnswer::confident`]).
#[must_use]
pub fn split_verdict(answer: &ChoiceAnswer, threshold: f64) -> SplitVerdict {
    match answer.confident(threshold) {
        Some("several") => SplitVerdict::Several,
        _ => SplitVerdict::One,
    }
}

/// Whether a new task's prompt is long enough to be checked for a split.
#[must_use]
pub fn needs_split_check(prompt: &str) -> bool {
    prompt.split_whitespace().count() >= SPLIT_MIN_WORDS
}

/// Whether a new task's prompt is long enough to be checked for breadth.
#[must_use]
pub fn needs_breadth_check(prompt: &str) -> bool {
    prompt.split_whitespace().count() >= BREADTH_MIN_WORDS
}

/// Whether to propose running a new task as a supertask: Jev is confident it is broad work, and
/// it does not split (work the split card divides is never supertask work).
#[must_use]
pub fn supertask_proposed(breadth: &ChoiceAnswer, threshold: f64, split: SplitVerdict) -> bool {
    split == SplitVerdict::One && breadth.confident(threshold) == Some("broad")
}

/// The class of a prompt typed into a running task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PromptClass {
    /// Within scope; passes untouched.
    Context,
    /// Extra work; held.
    NewScope,
    /// Rules out part of the task; held.
    DropsScope,
    /// A different task; held.
    Redirect,
}

impl PromptClass {
    /// Wire name (the Jev option key).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::NewScope => "new_scope",
            Self::DropsScope => "drops_scope",
            Self::Redirect => "redirect",
        }
    }

    /// Parses a wire name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "context" => Some(Self::Context),
            "new_scope" => Some(Self::NewScope),
            "drops_scope" => Some(Self::DropsScope),
            "redirect" => Some(Self::Redirect),
            _ => None,
        }
    }

    /// The short reason Claude Code shows the person (never the agent) when the prompt is held.
    #[must_use]
    pub fn held_reason(self) -> &'static str {
        match self {
            Self::Context => "",
            Self::NewScope => {
                "Held by Yulius: this looks like new work outside this task. Choose in the card \
                 above the terminal: start it in parallel, run it after this task, or send it \
                 anyway."
            }
            Self::DropsScope => {
                "Held by Yulius: this rules out part of this task. Choose in the card above the \
                 terminal: skip those steps and run the new direction after this task, or send it \
                 anyway."
            }
            Self::Redirect => {
                "Held by Yulius: this looks like a different task. Choose in the card above the \
                 terminal: cancel and revert this task and start the new one, or send it anyway."
            }
        }
    }
}

/// The class of a typed prompt: the confident non-context option, else context.
#[must_use]
pub fn scope_class(answer: &ChoiceAnswer, threshold: f64) -> PromptClass {
    answer
        .confident(threshold)
        .and_then(PromptClass::parse)
        .unwrap_or(PromptClass::Context)
}

/// Why a typed prompt passes without asking Jev.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bypass {
    /// Empty after trimming.
    Empty,
    /// A slash command (`/goal`, `/clear`, `/compact`, `/model` …): always Claude Code's.
    SlashCommand,
    /// At most [`SHORT_PROMPT_WORDS`] words: answers, confirmations, "continue".
    Short,
    /// Claude Code's own structured turn (a background agent's report and similar), which
    /// starts with a tag such as `<task-notification>`.
    HarnessTurn,
}

/// The fixed pass-through rules, applied before any Jev call.
#[must_use]
pub fn bypass(prompt: &str) -> Option<Bypass> {
    let text = prompt.trim();
    if text.is_empty() {
        return Some(Bypass::Empty);
    }
    if text.starts_with('/') {
        return Some(Bypass::SlashCommand);
    }
    if text.split_whitespace().count() <= SHORT_PROMPT_WORDS {
        return Some(Bypass::Short);
    }
    if harness_tag(text) {
        return Some(Bypass::HarnessTurn);
    }
    None
}

/// `<name>` or `<name ...>` at the start, with an ASCII tag name.
fn harness_tag(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && rest[name.len()..].starts_with(['>', ' '])
}

/// Cuts `text` to at most `max` bytes on a character boundary, marking the cut.
#[must_use]
pub fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max.saturating_sub(4);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{} […]", &text[..end])
}

/// The text Jev reads for a split check.
#[must_use]
pub fn split_state(prompt: &str) -> String {
    format!("REQUEST\n{}", clip(prompt.trim(), STATE_PART_BYTES * 2))
}

/// The text Jev reads for a scope question: the task (title, goal, steps with status) and the
/// new message.
#[must_use]
pub fn scope_state(title: &str, goal: &str, steps: &[(String, String)], prompt: &str) -> String {
    let mut out = format!(
        "TASK\nTitle: {}\nGoal:\n{}\n",
        clip(title.trim(), 300),
        clip(goal.trim(), STATE_PART_BYTES)
    );
    if !steps.is_empty() {
        let mut list = String::new();
        for (title, status) in steps.iter().take(STATE_MAX_STEPS) {
            list.push_str(&format!("- [{status}] {}\n", clip(title.trim(), 200)));
        }
        out.push_str("Steps:\n");
        out.push_str(&clip(&list, STATE_PART_BYTES));
        out.push('\n');
    }
    out.push_str("\nNEW MESSAGE\n");
    out.push_str(&clip(prompt.trim(), STATE_PART_BYTES));
    out
}

/// Most tasks a split proposal may have; more means "one task per item" and is rejected.
pub const MAX_PROPOSED_TASKS: usize = 4;
/// Longest proposed title kept, in characters.
pub const MAX_PROPOSED_TITLE_CHARS: usize = 80;
/// Largest proposed task prompt.
pub const MAX_PROPOSED_PROMPT_BYTES: usize = 64 * 1024;

/// One task of a split proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedTask {
    /// Title, `Area: what` (for example "UX: layout and terminal fixes").
    pub title: String,
    /// The task's prompt, carrying its items of the original request word for word.
    pub prompt: String,
    /// Whether this task must run after the previous one.
    pub after_previous: bool,
}

/// A checked split proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    /// Keep one task (Claude found one thread).
    One,
    /// Two to [`MAX_PROPOSED_TASKS`] tasks.
    Split(Vec<ProposedTask>),
}

/// Why a proposal is not shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProposalError {
    /// No tasks.
    #[error("the proposal has no tasks")]
    Empty,
    /// More than [`MAX_PROPOSED_TASKS`].
    #[error("the proposal has {0} tasks; at most {MAX_PROPOSED_TASKS} are shown")]
    TooMany(usize),
    /// One task per listed item instead of workstreams.
    #[error("the proposal makes one task per item instead of grouping them")]
    OnePerItem,
    /// A listed item of the request is in no task (word for word).
    #[error("an item of the request is missing from the proposal")]
    MissingItem,
    /// A task has an empty title or prompt, or an oversized prompt.
    #[error("a proposed task has an empty or oversized title or prompt")]
    BadTask,
}

/// The listed items of a request: lines starting with `1.`, `1)`, `(1)`, `-`, `*` or `•`,
/// without the marker. Used only to check that a proposal keeps every item.
#[must_use]
pub fn list_items(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = strip_marker(line)?;
            let item = normalize(rest);
            (!item.is_empty()).then_some(item)
        })
        .collect()
}

fn strip_marker(line: &str) -> Option<&str> {
    for bullet in ["- ", "* ", "• "] {
        if let Some(rest) = line.strip_prefix(bullet) {
            return Some(rest);
        }
    }
    let (open, body) = match line.strip_prefix('(') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let after = &body[digits..];
    let after = if open {
        after.strip_prefix(')')?
    } else {
        after
            .strip_prefix('.')
            .or_else(|| after.strip_prefix(')'))?
    };
    after.strip_prefix(' ')
}

/// Whitespace collapsed to single spaces.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Checks a proposal against its request: 2–4 tasks, each with a title and a prompt, never one
/// task per listed item, and every listed item of the request carried word for word by some
/// task. A single task means "keep one". Titles are trimmed and cut to
/// [`MAX_PROPOSED_TITLE_CHARS`]; the first task never runs "after the previous one".
///
/// # Errors
/// [`ProposalError`] when the proposal must not be shown.
pub fn check_proposal(request: &str, tasks: Vec<ProposedTask>) -> Result<Proposal, ProposalError> {
    match tasks.len() {
        0 => return Err(ProposalError::Empty),
        1 => return Ok(Proposal::One),
        n if n > MAX_PROPOSED_TASKS => return Err(ProposalError::TooMany(n)),
        _ => {}
    }
    let mut checked = Vec::with_capacity(tasks.len());
    for (i, task) in tasks.into_iter().enumerate() {
        let title: String = normalize(&task.title)
            .chars()
            .take(MAX_PROPOSED_TITLE_CHARS)
            .collect();
        let prompt = task.prompt.trim().to_owned();
        if title.is_empty() || prompt.is_empty() || prompt.len() > MAX_PROPOSED_PROMPT_BYTES {
            return Err(ProposalError::BadTask);
        }
        checked.push(ProposedTask {
            title,
            prompt,
            after_previous: i > 0 && task.after_previous,
        });
    }
    let items = list_items(request);
    if items.len() >= 3 && checked.len() == items.len() {
        return Err(ProposalError::OnePerItem);
    }
    let prompts: Vec<String> = checked.iter().map(|t| normalize(&t.prompt)).collect();
    if items
        .iter()
        .any(|item| !prompts.iter().any(|p| p.contains(item.as_str())))
    {
        return Err(ProposalError::MissingItem);
    }
    Ok(Proposal::Split(checked))
}

/// Longest task title the namer may give, in characters (as long as a derived title).
pub const MAX_NAMED_TITLE_CHARS: usize = 80;
/// Longest task brief the namer may give, in characters.
pub const MAX_BRIEF_CHARS: usize = 600;

/// A task's English name (SPEC-709 ENG-001): a concise title and a short brief of its request,
/// whatever language the request is in. The request itself is never replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskName {
    /// One line of 1 to [`MAX_NAMED_TITLE_CHARS`] characters.
    pub title: String,
    /// 1 to [`MAX_BRIEF_CHARS`] characters, with its whitespace collapsed.
    pub brief: String,
}

/// Checks the namer's answer: the title is one line of 1 to [`MAX_NAMED_TITLE_CHARS`]
/// characters, the brief 1 to [`MAX_BRIEF_CHARS`]; both are trimmed and their whitespace
/// collapsed. Anything else is no answer: the task keeps its derived title and has no brief.
#[must_use]
pub fn check_name(title: &str, brief: &str) -> Option<TaskName> {
    let title = normalize(title);
    let brief = normalize(brief);
    let fits = |text: &str, max: usize| {
        let length = text.chars().count();
        (1..=max).contains(&length) && !text.chars().any(|c| c.is_control() || is_format(c))
    };
    (fits(&title, MAX_NAMED_TITLE_CHARS) && fits(&brief, MAX_BRIEF_CHARS))
        .then_some(TaskName { title, brief })
}

/// Invisible format characters a title or brief never needs: zero-width and joiner characters,
/// directional marks, embeddings, overrides and isolates, invisible operators and the byte-order
/// mark.
fn is_format(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{00ad}')
}

/// How long a "send anyway" stays valid for the identical prompt.
pub const SENT_HOLD_TTL_MS: i64 = 10 * 60 * 1000;

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-480 AC3 (DRF-001, DRF-002, DRF-006): a keystroke after the prompt box was last
    /// empty holds messages at any age; one that was sent holds them for a minute; the person
    /// is told from ten minutes on.
    #[test]
    fn a_persons_draft_holds_the_prompt_box_however_old() {
        const MIN: i64 = 60_000;
        let now = 100 * MIN;
        assert_eq!(box_held(now, 0, 0), None, "nobody typed");
        assert_eq!(box_held(now, 0, now - MIN), None, "nobody typed");
        // Typed after the box was emptied (or with no time known for that): a draft, at any age.
        for ago in [0, 1_000, MIN, MIN + 1, 9 * MIN, 90 * MIN] {
            for emptied in [0, now - 95 * MIN] {
                let held = box_held(now, now - ago, emptied);
                assert_eq!(held, Some(BoxHeld::Draft { typed_ms_ago: ago }), "{ago}");
            }
        }
        // Typed and then sent (the box was emptied at or after the last key): a minute.
        for (ago, held) in [
            (1_000, Some(BoxHeld::AtKeyboard)),
            (MIN, Some(BoxHeld::AtKeyboard)),
            (MIN + 1, None),
            (90 * MIN, None),
        ] {
            assert_eq!(box_held(now, now - ago, now - ago), held, "{ago}");
            assert_eq!(box_held(now, now - ago, now - ago + 30), held, "{ago}");
        }
        // The person is told once their last key is ten minutes old, never while at the keyboard.
        let draft = |typed_ms_ago| BoxHeld::Draft { typed_ms_ago };
        assert!(!draft(0).tells_person());
        assert!(!draft(DRAFT_TOLD_MS - 1).tells_person());
        assert!(draft(DRAFT_TOLD_MS).tells_person());
        assert!(draft(90 * MIN).tells_person());
        assert!(!BoxHeld::AtKeyboard.tells_person());
    }

    /// SPEC-572 EBX-001, EBX-003: a screen that shows the prompt box empty ends the hold of a
    /// possible draft only once the minute after its keystroke has passed; the minute of a
    /// person at the keyboard is not the screen's to end.
    #[test]
    fn an_empty_box_ends_a_possible_draft_after_the_minute() {
        let draft = |typed_ms_ago| BoxHeld::Draft { typed_ms_ago };
        assert!(!draft(0).ends_at_an_empty_box());
        assert!(!draft(TYPED_WINDOW_MS).ends_at_an_empty_box());
        assert!(draft(TYPED_WINDOW_MS + 1).ends_at_an_empty_box());
        assert!(draft(DRAFT_TOLD_MS).ends_at_an_empty_box());
        assert!(!BoxHeld::AtKeyboard.ends_at_an_empty_box());
        // The box then counts as emptied at that keystroke: nothing holds it any more.
        let now = 100 * TYPED_WINDOW_MS;
        let typed = now - TYPED_WINDOW_MS - 1;
        assert_eq!(box_held(now, typed, typed), None);
        // A key typed after the judged one is a possible draft of its own.
        assert_eq!(
            box_held(now, now - 5, typed),
            Some(BoxHeld::Draft { typed_ms_ago: 5 })
        );
    }

    fn answer(choice: &str, probabilities: &[(&str, f64)]) -> ChoiceAnswer {
        ChoiceAnswer {
            choice: choice.to_owned(),
            confidence: 0.9,
            probabilities: probabilities
                .iter()
                .map(|(k, p)| ((*k).to_owned(), *p))
                .collect(),
        }
    }

    #[test]
    fn split_needs_a_confident_several() {
        let sure = answer("several", &[("one", 0.04), ("several", 0.96)]);
        assert_eq!(split_verdict(&sure, 0.9), SplitVerdict::Several);
        let unsure = answer("several", &[("one", 0.15), ("several", 0.85)]);
        assert_eq!(split_verdict(&unsure, 0.9), SplitVerdict::One);
        // A choice that disagrees with its own distribution is uncertain.
        let disagree = answer("one", &[("one", 0.05), ("several", 0.95)]);
        assert_eq!(split_verdict(&disagree, 0.9), SplitVerdict::One);
        assert_eq!(
            split_verdict(&answer("one", &[("one", 0.99), ("several", 0.01)]), 0.9),
            SplitVerdict::One
        );
    }

    #[test]
    fn scope_classes_need_confidence_and_default_to_context() {
        let all = |c: &str, p: f64| {
            let rest = (1.0 - p) / 3.0;
            let mut probs: Vec<(&str, f64)> = ["context", "new_scope", "drops_scope", "redirect"]
                .iter()
                .map(|k| (*k, rest))
                .collect();
            for entry in &mut probs {
                if entry.0 == c {
                    entry.1 = p;
                }
            }
            answer(c, &probs)
        };
        assert_eq!(
            scope_class(&all("new_scope", 0.9), 0.8),
            PromptClass::NewScope
        );
        assert_eq!(
            scope_class(&all("drops_scope", 0.85), 0.8),
            PromptClass::DropsScope
        );
        assert_eq!(
            scope_class(&all("redirect", 0.81), 0.8),
            PromptClass::Redirect
        );
        assert_eq!(
            scope_class(&all("redirect", 0.7), 0.8),
            PromptClass::Context
        );
        assert_eq!(
            scope_class(&all("context", 0.95), 0.8),
            PromptClass::Context
        );
        for class in [
            PromptClass::Context,
            PromptClass::NewScope,
            PromptClass::DropsScope,
            PromptClass::Redirect,
        ] {
            assert_eq!(PromptClass::parse(class.as_str()), Some(class));
            assert!(SCOPE_QUESTION.has_option(class.as_str()));
        }
    }

    #[test]
    fn slash_commands_short_answers_and_harness_turns_pass() {
        for (prompt, expected) in [
            ("", Some(Bypass::Empty)),
            ("   \n", Some(Bypass::Empty)),
            (
                "/goal finish the checkout and test it",
                Some(Bypass::SlashCommand),
            ),
            ("/clear", Some(Bypass::SlashCommand)),
            ("/compact keep the API notes", Some(Bypass::SlashCommand)),
            ("yes", Some(Bypass::Short)),
            ("continue", Some(Bypass::Short)),
            ("use option 2", Some(Bypass::Short)),
            (
                "<task-notification> background agent finished its work </task-notification>",
                Some(Bypass::HarnessTurn),
            ),
            ("also add a dark mode to the settings page", None),
            ("<3 thanks, now also add a dark mode please", None),
        ] {
            assert_eq!(bypass(prompt), expected, "{prompt:?}");
        }
    }

    /// SPEC-188 OSP-003/004: broad work is proposed as a supertask only when Jev is sure and
    /// the request does not split.
    #[test]
    fn a_supertask_is_proposed_for_confident_broad_work_that_does_not_split() {
        let broad = answer("broad", &[("focused", 0.08), ("broad", 0.92)]);
        assert!(supertask_proposed(&broad, 0.85, SplitVerdict::One));
        // A request that splits ("fix all GitHub issues") is never a supertask.
        assert!(!supertask_proposed(&broad, 0.85, SplitVerdict::Several));
        let unsure = answer("broad", &[("focused", 0.2), ("broad", 0.8)]);
        assert!(!supertask_proposed(&unsure, 0.85, SplitVerdict::One));
        let disagree = answer("focused", &[("focused", 0.05), ("broad", 0.95)]);
        assert!(!supertask_proposed(&disagree, 0.85, SplitVerdict::One));
        let focused = answer("focused", &[("focused", 0.97), ("broad", 0.03)]);
        assert!(!supertask_proposed(&focused, 0.85, SplitVerdict::One));
    }

    #[test]
    fn the_breadth_question_counts_lists_of_separate_items_as_focused() {
        assert!(BREADTH_QUESTION.has_option("focused"));
        assert!(BREADTH_QUESTION.has_option("broad"));
        assert_eq!(BREADTH_QUESTION.options.len(), 2);
        let text = format!(
            "{} {}",
            BREADTH_QUESTION.instructions,
            BREADTH_QUESTION
                .options
                .iter()
                .map(|o| o.description)
                .collect::<Vec<_>>()
                .join(" ")
        );
        for named in [
            "security hardening",
            "one-shotting the product",
            "fix all open GitHub issues",
        ] {
            assert!(text.contains(named), "missing {named:?}: {text}");
        }
        assert!(!needs_breadth_check("harden everything"));
        assert!(needs_breadth_check("harden the whole product"));
    }

    #[test]
    fn short_requests_skip_the_split_check() {
        assert!(!needs_split_check(
            "fix the login page and add a billing API"
        ));
        assert!(needs_split_check(&"word ".repeat(SPLIT_MIN_WORDS)));
    }

    #[test]
    fn states_are_bounded() {
        let long = "x".repeat(100_000);
        let steps: Vec<(String, String)> = (0..100)
            .map(|i| (format!("step {i} {long}"), "pending".to_owned()))
            .collect();
        let state = scope_state(&long, &long, &steps, &long);
        assert!(state.len() < 4 * STATE_PART_BYTES, "{}", state.len());
        assert!(state.contains("NEW MESSAGE"));
        assert!(split_state(&long).len() <= 2 * STATE_PART_BYTES + 16);
        assert_eq!(clip("żółw", 3), " […]");
        assert_eq!(clip("abc", 3), "abc");
    }

    /// Michał's own 10-item goal of 2026-10-10, shaped: UI fixes plus backend features.
    const TEN_ITEMS: &str = "Make it the final state.\n\
        1. The attention bar must be opaque over the terminal.\n\
        2. The tools rail pills overflow the rail.\n\
        3. Let the editor wrap lines.\n\
        4. The task terminal should appear once at its final size.\n\
        5. Messages panel shows the wrong count.\n\
        6. Subscription pool: route new tasks past exhausted accounts.\n\
        7. Make Done reliable on the server.\n\
        8. Task intake with Jev split detection.\n\
        9. Chaining tasks to run after the current one.\n\
        10. Usage refresh must honour Retry-After.";

    fn two_workstreams() -> Vec<ProposedTask> {
        let items: Vec<&str> = TEN_ITEMS.lines().skip(1).collect();
        vec![
            ProposedTask {
                title: "UX: layout, terminal and messages fixes".into(),
                prompt: items[..5].join("\n"),
                after_previous: false,
            },
            ProposedTask {
                title: "Backend: subscription pool, Done, intake and chaining".into(),
                prompt: items[5..].join("\n"),
                after_previous: false,
            },
        ]
    }

    #[test]
    fn a_ten_item_goal_becomes_two_workstreams() -> Result<(), ProposalError> {
        assert_eq!(list_items(TEN_ITEMS).len(), 10);
        match check_proposal(TEN_ITEMS, two_workstreams())? {
            Proposal::Split(tasks) => {
                assert_eq!(tasks.len(), 2);
                assert!(tasks[0].title.starts_with("UX"));
            }
            Proposal::One => return Err(ProposalError::Empty),
        }
        Ok(())
    }

    #[test]
    fn one_task_per_item_too_many_and_dropped_items_are_rejected() {
        let per_item: Vec<ProposedTask> = TEN_ITEMS
            .lines()
            .skip(1)
            .map(|line| ProposedTask {
                title: line.chars().take(30).collect(),
                prompt: line.to_owned(),
                after_previous: false,
            })
            .collect();
        assert_eq!(
            check_proposal(TEN_ITEMS, per_item.clone()),
            Err(ProposalError::TooMany(10))
        );
        // Three items, three tasks: one per item even under the cap.
        let three = "Do this:\n1. add a field\n2. migrate the table\n3. show it in the UI";
        let per_three: Vec<ProposedTask> = three
            .lines()
            .skip(1)
            .map(|line| ProposedTask {
                title: "Step".into(),
                prompt: line.to_owned(),
                after_previous: true,
            })
            .collect();
        assert_eq!(
            check_proposal(three, per_three),
            Err(ProposalError::OnePerItem)
        );
        let mut dropped = two_workstreams();
        dropped[1].prompt = "Subscription pool work, rewritten in other words.".into();
        assert_eq!(
            check_proposal(TEN_ITEMS, dropped),
            Err(ProposalError::MissingItem)
        );
        let mut blank = two_workstreams();
        blank[0].title = "  ".into();
        assert_eq!(
            check_proposal(TEN_ITEMS, blank),
            Err(ProposalError::BadTask)
        );
        assert_eq!(
            check_proposal(TEN_ITEMS, Vec::new()),
            Err(ProposalError::Empty)
        );
    }

    #[test]
    fn a_single_task_means_keep_one_and_the_first_task_never_waits() -> Result<(), ProposalError> {
        let one = vec![ProposedTask {
            title: "All of it".into(),
            prompt: TEN_ITEMS.into(),
            after_previous: true,
        }];
        assert_eq!(check_proposal(TEN_ITEMS, one)?, Proposal::One);
        let mut chained = two_workstreams();
        chained[0].after_previous = true;
        chained[1].after_previous = true;
        let Proposal::Split(tasks) = check_proposal(TEN_ITEMS, chained)? else {
            return Err(ProposalError::Empty);
        };
        assert!(!tasks[0].after_previous);
        assert!(tasks[1].after_previous);
        Ok(())
    }

    #[test]
    fn list_items_reads_common_markers() {
        let text = "Intro\n(1) first thing\n2) second  thing\n3. third\n- dash\n* star\n• dot\n10x faster\n";
        assert_eq!(
            list_items(text),
            vec![
                "first thing",
                "second thing",
                "third",
                "dash",
                "star",
                "dot"
            ]
        );
    }

    /// SPEC-709 ENG-001: the namer's answer is trimmed and collapsed to one line, kept within
    /// its bounds, and refused when empty, too long or carrying control characters; a Polish
    /// request is never what is checked, only the English answer.
    #[test]
    fn a_task_name_is_one_short_line_and_a_bounded_brief() {
        let name = check_name(
            "  Fix the typo in the\nhome page footer ",
            "Fix the spelling\tmistake in the footer of the home page.",
        );
        assert_eq!(
            name,
            Some(TaskName {
                title: "Fix the typo in the home page footer".into(),
                brief: "Fix the spelling mistake in the footer of the home page.".into(),
            })
        );
        let longest = "ł".repeat(MAX_NAMED_TITLE_CHARS);
        assert!(check_name(&longest, "b").is_some(), "characters, not bytes");
        assert!(check_name(&format!("{longest}x"), "b").is_none());
        assert!(check_name("t", &"b".repeat(MAX_BRIEF_CHARS)).is_some());
        assert!(check_name("t", &"b".repeat(MAX_BRIEF_CHARS + 1)).is_none());
        assert!(check_name(" \n ", "brief").is_none());
        assert!(check_name("title", "").is_none());
        assert!(check_name("bell\u{7}", "brief").is_none());
        assert!(check_name("title", "zero\u{0}width").is_none());
        // Invisible format characters (a bidi override, a zero-width space) are no answer either.
        assert!(check_name("Fix the \u{202e}footer", "brief").is_none());
        assert!(check_name("title", "zero\u{200b}width").is_none());
        assert!(check_name("title", "\u{feff}brief").is_none());
    }
}
