//! Local answer to a contained Claude task's own removal checks (SPEC-596, SPEC-680).
//! In bypass mode Claude Code still asks a person about some Bash scripts. An ordinary
//! variable-path removal gets a checked retry the calling agent runs; every other such
//! question is answered yes, because the run's containment is the boundary (ADR-0483),
//! unless a Claude settings file of the run holds a Bash ask rule: that person is asked.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tree_sitter::{Node, Parser};

use crate::hook_client::MAX_INPUT_BYTES;

/// Claude Code's managed settings on Linux (`managed-settings.json`, `managed-settings.d/`).
const MANAGED_SETTINGS_DIR: &str = "/etc/claude-code";
/// A settings file past this size is not judged: the person is asked.
const MAX_SETTINGS_BYTES: usize = 1 << 20;

pub(crate) fn answer(
    input: &mut dyn Read,
    output: &mut dyn Write,
    env: &dyn Fn(&str) -> Option<String>,
) -> i32 {
    let mut body = Vec::new();
    if input
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .is_err()
        || body.len() > MAX_INPUT_BYTES
    {
        return 0;
    }
    let Some(command) = bypass_bash_command(&body) else {
        return 0;
    };
    let decision = match retry_message(&command) {
        Some(retry) => json!({"behavior": "deny", "interrupt": false, "message": retry}),
        None if !person_may_ask(env, Path::new(MANAGED_SETTINGS_DIR)) => {
            json!({"behavior": "allow"})
        }
        None => return 0,
    };
    let reply = json!({"hookSpecificOutput": {
        "hookEventName": "PermissionRequest",
        "decision": decision,
    }});
    let _ = serde_json::to_writer(&mut *output, &reply)
        .and_then(|()| output.flush().map_err(serde_json::Error::io));
    0
}

// The Bash command of a bypass-mode question that offers only Yes or No. Claude Code 2.1.332
// sends an empty suggestion list for its own safety checks, also when a person's ask rule
// matches the same script, and no list at all for an ask rule alone (SPEC-680).
fn bypass_bash_command(body: &[u8]) -> Option<String> {
    let event: Value = serde_json::from_slice(body).ok()?;
    if event["hook_event_name"] != "PermissionRequest"
        || event["permission_mode"] != "bypassPermissions"
        || event["tool_name"] != "Bash"
        || !event["permission_suggestions"].as_array()?.is_empty()
    {
        return None;
    }
    event["tool_input"]["command"].as_str().map(str::to_owned)
}

fn retry_message(command: &str) -> Option<String> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(command, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let defines_rm = statements(root).any(|node| {
        node.kind() == "function_definition"
            && node
                .child_by_field_name("name")
                .is_some_and(|name| &command[name.byte_range()] == "rm")
    });
    let retry = statements(root).find_map(|node| checked_removal(node, command, defines_rm))?;
    Some(format!(
        "The Bash script has not run. Resubmit it, replacing this removal in place with `{retry}`. \
         Preserve the conditions, loop, variable bindings and other commands. Check the cleanup \
         result before rebuilding a scratch copy."
    ))
}

// Visit executable statements in source order. Words, expansions, definitions and here-doc
// bodies are not executable statement containers. Bash marks an asynchronous list with "&".
fn statements(root: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut pending = vec![root];
    std::iter::from_fn(move || {
        let node = pending.pop()?;
        match node.kind() {
            "program"
            | "list"
            | "pipeline"
            | "for_statement"
            | "c_style_for_statement"
            | "while_statement"
            | "if_statement"
            | "elif_clause"
            | "else_clause"
            | "case_statement"
            | "case_item"
            | "do_group"
            | "compound_statement"
            | "subshell"
            | "negated_command" => {
                for index in (0..node.named_child_count()).rev() {
                    if let Some(child) = node.named_child(index)
                        && !child.next_sibling().is_some_and(|next| next.kind() == "&")
                    {
                        pending.push(child);
                    }
                }
            }
            "redirected_statement" => pending.extend(node.child_by_field_name("body")),
            _ => {}
        }
        Some(node)
    })
}

// Tree-sitter attaches a trailing redirect to the entire list or pipeline. In Bash it
// belongs to the last command of that list. A redirect on an enclosing group stays in place.
fn has_trailing_redirect(mut node: Node<'_>) -> bool {
    while let Some(parent) = node.parent() {
        if parent.kind() == "redirected_statement" {
            return parent.child_by_field_name("body") == Some(node);
        }
        if !matches!(parent.kind(), "list" | "pipeline" | "negated_command")
            || node.next_named_sibling().is_some()
        {
            break;
        }
        node = parent;
    }
    false
}

fn checked_removal(node: Node<'_>, source: &str, defines_rm: bool) -> Option<String> {
    if node.kind() != "command" || has_trailing_redirect(node) {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let program = &source[name.byte_range()];
    if !matches!(program, "rm" | "/bin/rm" | "/usr/bin/rm") || (program == "rm" && defines_rm) {
        return None;
    }
    let mut cursor = node.walk();
    // Only the executable and its operands may be replaced, never a redirect or assignment.
    if node.child_count() != 1 + node.children_by_field_name("argument", &mut cursor).count() {
        return None;
    }
    let mut words = node
        .children_by_field_name("argument", &mut cursor)
        .peekable();
    let mut recursive = false;
    let mut force = false;
    let mut end_options = false;
    while let Some(flag) = words
        .peek()
        .filter(|word| word.kind() == "word")
        .map(|word| &source[word.byte_range()])
        .filter(|s| s.starts_with('-'))
    {
        words.next();
        match flag {
            "--" => {
                end_options = true;
                break;
            }
            "--recursive" => recursive = true,
            "--force" => force = true,
            short if short.len() > 1 => {
                for c in short[1..].chars() {
                    match c {
                        'r' | 'R' => recursive = true,
                        'f' => force = true,
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
    }
    let mut retry = String::from("yulius remove --preserve-trailing-slash");
    if !end_options {
        retry.push_str(" --reject-option-operands");
    }
    if !recursive {
        retry.push_str(" --file-only");
    }
    if !force {
        retry.push_str(" --require-existing");
    }
    retry.push_str(" --");
    let mut relevant = false;
    for word in words {
        let (path, has_variable) = checked_path(word, source)?;
        if !end_options && path.starts_with('-') {
            return None;
        }
        relevant |= has_variable
            || path
                .strip_prefix('/')
                .is_some_and(|rest| !rest.trim_matches('/').contains('/'));
        retry.push_str(" \"");
        retry.push_str(&path);
        retry.push('"');
    }
    // A sourced function, alias or PATH entry is visible only in the actual shell.
    relevant.then(|| format!(
        r#"{{ [[ "$(builtin type -t {program})" = file && "$(builtin command -v {program})" -ef /bin/rm ]] && {retry}; }}"#
    ))
}

// Retain only ordinary path fragments and simple named variables. Never replay shell code
// from an expansion, glob pattern or quoted literal in the suggested replacement.
fn checked_path(node: Node<'_>, source: &str) -> Option<(String, bool)> {
    let text = &source[node.byte_range()];
    let literal = |text: &str| {
        text.chars()
            .all(|c| c.is_alphanumeric() || "/._- +".contains(c))
            .then(|| (text.to_owned(), false))
    };
    match node.kind() {
        "word" | "number" => {
            // A backslash in an unquoted Bash word quotes its next character.
            let mut word = String::new();
            let mut chars = text.chars();
            while let Some(c) = chars.next() {
                word.push(if c == '\\' { chars.next()? } else { c });
            }
            literal(&word)
        }
        "string_content" => literal(text),
        "raw_string" => literal(text.strip_prefix('\'')?.strip_suffix('\'')?),
        "simple_expansion" | "expansion" => {
            let name = node.named_child(0)?;
            if name.kind() != "variable_name" {
                return None;
            }
            let name = &source[name.byte_range()];
            if !crate::launch::shell_identifier(name) {
                return None;
            }
            if text != format!("${name}") && text != format!("${{{name}}}") {
                return None;
            }
            Some((format!("${{{name}:?}}"), true))
        }
        "string" | "concatenation" => {
            let mut path = String::new();
            let mut variable = false;
            let mut cursor = node.walk();
            // Some literal punctuation is anonymous in the grammar. Every input byte
            // between the quotes must belong to a fragment we actually rendered.
            let quotes = usize::from(node.kind() == "string");
            let mut offset = node.start_byte() + quotes;
            for part in node.named_children(&mut cursor) {
                if part.start_byte() != offset {
                    return None;
                }
                let (fragment, has_variable) = checked_path(part, source)?;
                path.push_str(&fragment);
                variable |= has_variable;
                offset = part.end_byte();
            }
            (offset == node.end_byte() - quotes).then_some((path, variable))
        }
        _ => None,
    }
}

// Whether a Claude settings file the run reads may hold a person's Bash ask rule (`Bash` or
// `Bash(...)`): the event looks the same with and without one. A file that cannot be read or
// judged, or a run whose settings cannot be located, counts as holding one.
fn person_may_ask(env: &dyn Fn(&str) -> Option<String>, managed: &Path) -> bool {
    settings_files(env, managed).is_none_or(|files| {
        files
            .iter()
            .any(|file| has_bash_ask_rule(file).unwrap_or(true))
    })
}

fn settings_files(env: &dyn Fn(&str) -> Option<String>, managed: &Path) -> Option<Vec<PathBuf>> {
    let set = |name: &str| {
        env(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let project = set("CLAUDE_PROJECT_DIR").filter(|dir| dir.is_absolute())?;
    let config =
        set("CLAUDE_CONFIG_DIR").or_else(|| set("HOME").map(|home| home.join(".claude")))?;
    let mut files = vec![
        config.join("settings.json"),
        // The server-managed settings Claude Code caches.
        config.join("remote-settings.json"),
    ];
    // The project's own files, those of a linked worktree's main checkout (a task's worktree is
    // one), and those of every folder above either, to be safe.
    let main = main_checkout(&project)?;
    for dir in project
        .ancestors()
        .chain(main.iter().flat_map(|main| main.ancestors()))
    {
        files.push(dir.join(".claude").join("settings.json"));
        files.push(dir.join(".claude").join("settings.local.json"));
    }
    files.push(managed.join("managed-settings.json"));
    match std::fs::read_dir(managed.join("managed-settings.d")) {
        Ok(entries) => {
            for entry in entries {
                files.push(entry.ok()?.path());
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    Some(files)
}

// The main checkout of a linked worktree `project` (`.git` a file naming its `gitdir`, whose
// `commondir` is the main `.git`): `Some(None)` when `project` is no linked worktree, `None`
// when the link cannot be followed.
fn main_checkout(project: &Path) -> Option<Option<PathBuf>> {
    let dot_git = project.join(".git");
    match std::fs::symlink_metadata(&dot_git) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Some(None),
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(None),
        Err(_) => return None,
    }
    let link = read_small(&dot_git)?;
    let gitdir = project.join(link.strip_prefix("gitdir:")?.trim());
    let common = match read_small(&gitdir.join("commondir")) {
        Some(common) => gitdir.join(common.trim()),
        None if gitdir.is_dir() => gitdir,
        None => return None,
    };
    let common = std::fs::canonicalize(common).ok()?;
    Some(Some(common.parent()?.to_path_buf()))
}

fn read_small(path: &Path) -> Option<String> {
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(4097)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= 4096).then_some(text)
}

// `Some(false)` for a missing file or one without a Bash ask rule; `None` when it cannot be judged.
fn has_bash_ask_rule(path: &Path) -> Option<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let mut body = Vec::new();
    file.take(MAX_SETTINGS_BYTES as u64 + 1)
        .read_to_end(&mut body)
        .ok()?;
    if body.len() > MAX_SETTINGS_BYTES {
        return None;
    }
    if body.iter().all(u8::is_ascii_whitespace) {
        return Some(false);
    }
    let settings: Value = serde_json::from_slice(&body).ok()?;
    match &settings["permissions"]["ask"] {
        Value::Null => Some(false),
        Value::Array(rules) => Some(rules.iter().any(|rule| {
            rule.as_str()
                .is_none_or(|rule| rule == "Bash" || rule.starts_with("Bash("))
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::person_may_ask;

    #[test]
    fn managed_settings_with_a_bash_ask_rule_keep_the_person()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let project = root.path().join("work");
        std::fs::create_dir_all(&project)?;
        let managed = root.path().join("etc-claude-code");
        let env = |name: &str| match name {
            "CLAUDE_PROJECT_DIR" => project.to_str().map(str::to_owned),
            "CLAUDE_CONFIG_DIR" => root.path().join("config").to_str().map(str::to_owned),
            _ => None,
        };
        assert!(!person_may_ask(&env, &managed), "no managed folder");
        std::fs::create_dir_all(managed.join("managed-settings.d"))?;
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"permissions":{"ask":["Read"]}}"#,
        )?;
        assert!(!person_may_ask(&env, &managed), "a rule for another tool");
        let drop_in = managed.join("managed-settings.d").join("10-team.json");
        std::fs::write(&drop_in, r#"{"permissions":{"ask":["Bash(git push:*)"]}}"#)?;
        assert!(person_may_ask(&env, &managed), "a drop-in Bash rule");
        std::fs::write(&drop_in, "{}")?;
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"permissions":{"ask":["Bash"]}}"#,
        )?;
        assert!(person_may_ask(&env, &managed), "a managed Bash rule");
        assert!(
            person_may_ask(&|_| None, Path::new("/nonexistent")),
            "no project folder"
        );
        Ok(())
    }
}
