//! UI ↔ server contract (docs/api.md, crates/yulius-server/web/README.md).
//!
//! The web UI is plain ES modules embedded by `crates/yulius-server/build.rs`, so nothing
//! type-checks its calls against the Rust router. These tests read the JavaScript sources at
//! test time and check that:
//!
//! - every `/api/...` path literal the UI uses (HTTP calls, WebSocket paths, links) resolves
//!   to a real route of the public router with the method the UI uses: an unauthenticated probe must reach the handler (401, or for the few public
//!   endpoints anything but 404/405) instead of the API fallback (404 `not_found`) or a
//!   405 for a wrong method;
//! - the `?mock=1` backend (`assets/mock.js` and its parts in `assets/mock/`) only fakes routes
//!   the server has;
//! - the embedded assets are served with the right content types, every module the UI
//!   imports is embedded (but the mock, which a real instance does not ship), and UI routes
//!   fall back to the SPA shell while unknown `/api/` paths and missing assets stay 404.

use crate::support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use support::{TestResult, harness};
use tower::ServiceExt;

/// Paths the UI may call without a session (handlers without the `Auth` extractor).
const PUBLIC_PATHS: &[&str] = &[
    "/api/setup/status",
    "/api/setup",
    "/api/auth/password",
    "/api/auth/recovery",
    "/api/auth/recover",
    "/api/auth/github/start",
    "/api/auth/github/callback",
    "/api/device/start",
    "/api/device/poll",
    // A playground's guest link: the link is the credential.
    "/api/guest-invites/{}",
    "/api/guest-invites/{}/join",
];

/// Mock-only endpoints: stand-ins for flows the mock cannot run (the GitHub OAuth redirect).
const MOCK_ONLY: &[(&str, &str)] = &[("POST", "/api/auth/mock-github")];

/// Documented in docs/api.md but not routed by the server yet. The UI handles their 404.
/// This list must not go stale: the test fails once a route appears, so the entry and the UI
/// fallback can be revisited.
const KNOWN_UNROUTED: &[(&str, &str)] = &[];

/// A path template with `{}` for each interpolated segment, e.g. `/api/tasks/{}/stop`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Call {
    method: String,
    path: String,
    origin: String,
}

fn web_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../yulius-server/web")
}

/// UI JavaScript files (vendored xterm excluded), as (relative path, source).
fn js_sources() -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) -> std::io::Result<()> {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        entries.sort();
        for path in entries {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                if rel != "assets/vendor" {
                    walk(&path, root, out)?;
                }
            } else if rel.ends_with(".js") {
                out.push((rel, std::fs::read_to_string(&path)?));
            }
        }
        Ok(())
    }
    let root = web_dir();
    let mut out = Vec::new();
    walk(&root.join("assets"), &root, &mut out)?;
    if out.len() < 10 {
        return Err(format!("expected the UI sources under {}", root.display()).into());
    }
    Ok(out)
}

/// Whether `file` is part of the `?mock=1` backend: the entry `assets/mock.js` or a module
/// under `assets/mock/`.
fn is_mock(file: &str) -> bool {
    file == "assets/mock.js" || file.starts_with("assets/mock/")
}

/// The mock backend's sources, (file, source), the entry first.
fn mock_sources() -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    let mut out: Vec<(String, String)> = js_sources()?
        .into_iter()
        .filter(|(file, _)| is_mock(file))
        .collect();
    out.sort_by_key(|(file, _)| file != "assets/mock.js");
    Ok(out)
}

/// The mock backend's whole text, for the tests that look for one of its rules.
fn mock_text() -> Result<String, Box<dyn std::error::Error>> {
    Ok(mock_sources()?
        .into_iter()
        .map(|(_, source)| source)
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Reads the string or template literal whose opening delimiter is at `start`. Template
/// substitutions `${…}` become `{}`. Returns the normalized text and the index after the
/// closing delimiter.
fn read_literal(src: &[u8], start: usize) -> Option<(String, usize)> {
    let quote = *src.get(start)?;
    let mut text = Vec::new();
    let mut i = start + 1;
    while let Some(&b) = src.get(i) {
        match b {
            b'\\' => {
                text.extend_from_slice(src.get(i..i + 2)?);
                i += 2;
            }
            _ if b == quote => return Some((String::from_utf8_lossy(&text).into_owned(), i + 1)),
            b'\n' if quote != b'`' => return None,
            b'$' if quote == b'`' && src.get(i + 1) == Some(&b'{') => {
                i = skip_expression(src, i + 2)?;
                text.extend_from_slice(b"{}");
            }
            _ => {
                text.push(b);
                i += 1;
            }
        }
    }
    None
}

/// Skips a `${…}` expression starting after `${`; returns the index after its `}`.
fn skip_expression(src: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while let Some(&b) = src.get(i) {
        match b {
            b'\'' | b'"' | b'`' => i = read_literal(src, i)?.1,
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Method used at a literal: `api.get|post|put|patch|del(` → that method, `path:` (WebSocket
/// paths for the socket clients) and everything else (links, iframe sources) → GET.
fn method_at(src: &[u8], start: usize) -> &'static str {
    let before = String::from_utf8_lossy(src.get(..start).unwrap_or_default());
    let trimmed = before.trim_end();
    let Some(call) = trimmed.strip_suffix('(') else {
        return "GET";
    };
    let call = call.trim_end();
    for (suffix, method) in [
        (".get", "GET"),
        (".post", "POST"),
        (".put", "PUT"),
        (".patch", "PATCH"),
        (".del", "DELETE"),
    ] {
        if call.ends_with(suffix) {
            return method;
        }
    }
    "GET"
}

fn line_of(src: &[u8], index: usize) -> usize {
    src.get(..index)
        .map_or(0, |s| s.iter().filter(|&&b| b == b'\n').count())
        + 1
}

/// Every `/api/...` literal of one source file.
fn calls_in(file: &str, source: &str) -> Vec<Call> {
    let src = source.as_bytes();
    let mut out = Vec::new();
    for (i, &b) in src.iter().enumerate() {
        if !matches!(b, b'\'' | b'"' | b'`') {
            continue;
        }
        let rest = src.get(i + 1..).unwrap_or_default();
        if !rest.starts_with(b"/api/") {
            continue;
        }
        let Some((text, _)) = read_literal(src, i) else {
            continue;
        };
        let path = text.split(['?', '#']).next().unwrap_or_default().to_owned();
        let origin = format!("{file}:{}", line_of(src, i));
        out.push(Call {
            method: method_at(src, i).to_owned(),
            path,
            origin,
        });
    }
    out
}

/// Routes the mock backend defines: `route('METHOD', '<path>' | `<path with ${ID}>`, …)`.
fn mock_routes(file: &str, source: &str) -> Vec<Call> {
    let src = source.as_bytes();
    let mut out = Vec::new();
    let needle = b"route('";
    let mut i = 0;
    while let Some(pos) = src
        .get(i..)
        .and_then(|rest| rest.windows(needle.len()).position(|w| w == needle))
    {
        let start = i + pos;
        i = start + needle.len();
        let Some((method, after)) = read_literal(src, start + needle.len() - 1) else {
            continue;
        };
        let mut j = after;
        while matches!(src.get(j), Some(b',' | b' ')) {
            j += 1;
        }
        if let Some((path, _)) = read_literal(src, j)
            && path.starts_with("/api/")
        {
            out.push(Call {
                method,
                path,
                origin: format!("{file}:{}", line_of(src, start)),
            });
        }
    }
    out
}

/// Concrete probe path for a template, or an error when an interpolation is not a whole
/// path segment (such paths cannot be checked statically: keep API paths literal).
fn probe_path(template: &str) -> Result<String, String> {
    let segments: Vec<String> = template
        .split('/')
        .map(|segment| {
            if segment == "{}" {
                Ok("probe-id".to_owned())
            } else if segment.contains("{}") {
                Err(format!(
                    "`{template}` interpolates part of a path segment; keep API paths literal"
                ))
            } else {
                Ok(segment.to_owned())
            }
        })
        .collect::<Result<_, _>>()?;
    Ok(segments.join("/"))
}

struct Probe {
    status: StatusCode,
    content_type: String,
    body: Vec<u8>,
}

async fn probe(
    router: &Router,
    method: &str,
    path: &str,
) -> Result<Probe, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::from_bytes(method.as_bytes())?)
        .uri(path)
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = response.into_body().collect().await?.to_bytes().to_vec();
    Ok(Probe {
        status,
        content_type,
        body,
    })
}

/// Why a call does not reach a handler of the real router, if it does not.
async fn route_problem(
    router: &Router,
    call: &Call,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let path = match probe_path(&call.path) {
        Ok(path) => path,
        Err(problem) => return Ok(Some(problem)),
    };
    let response = probe(router, &call.method, &path).await?;
    let public = PUBLIC_PATHS.contains(&call.path.as_str());
    let problem = match response.status {
        StatusCode::METHOD_NOT_ALLOWED => {
            Some("the route exists but not for this method (405)".to_owned())
        }
        StatusCode::NOT_FOUND => Some(format!(
            "no route (404: {})",
            String::from_utf8_lossy(&response.body)
        )),
        StatusCode::UNAUTHORIZED => None,
        _ if public => None,
        status => Some(format!(
            "expected the handler's 401 for an unauthenticated request, got {status}"
        )),
    };
    Ok(problem)
}

#[tokio::test]
async fn every_api_call_of_the_ui_exists_in_the_router() -> TestResult {
    let h = harness()?;
    let mut calls = BTreeSet::new();
    for (file, source) in js_sources()? {
        if is_mock(&file) {
            continue;
        }
        for call in calls_in(&file, &source) {
            calls.insert(call);
        }
    }
    // The scan must see the main areas; a parser regression must not pass silently.
    for expected in [
        ("GET", "/api/sandboxes"),
        ("POST", "/api/tasks/{}/stop"),
        ("GET", "/api/tasks/{}/terminal"),
        ("GET", "/api/events"),
        ("PUT", "/api/sandboxes/{}/skills/{}"),
        ("DELETE", "/api/sandboxes/{}"),
        ("GET", "/api/sandboxes/{}/delivery/runs/{}"),
        ("GET", "/api/admin/accounts/login/{}/terminal"),
        ("PUT", "/api/sandboxes/{}/files/content"),
        ("DELETE", "/api/tasks/{}"),
    ] {
        assert!(
            calls
                .iter()
                .any(|c| (c.method.as_str(), c.path.as_str()) == expected),
            "the UI scan did not find {expected:?}"
        );
    }
    let mut problems = Vec::new();
    for call in &calls {
        let key = (call.method.as_str(), call.path.as_str());
        if MOCK_ONLY.contains(&key) || KNOWN_UNROUTED.contains(&key) {
            continue;
        }
        if let Some(problem) = route_problem(&h.router, call).await? {
            problems.push(format!(
                "{} {} ({}): {problem}",
                call.method, call.path, call.origin
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "UI calls without a matching server route:\n{}",
        problems.join("\n")
    );
    Ok(())
}

#[tokio::test]
async fn mock_backend_only_fakes_real_routes() -> TestResult {
    let h = harness()?;
    let routes: BTreeSet<Call> = mock_sources()?
        .iter()
        .flat_map(|(file, source)| mock_routes(file, source))
        .collect();
    assert!(
        routes.len() > 60,
        "expected the mock route table, found {}",
        routes.len()
    );
    let mut problems = Vec::new();
    for call in &routes {
        if MOCK_ONLY.contains(&(call.method.as_str(), call.path.as_str())) {
            continue;
        }
        if let Some(problem) = route_problem(&h.router, call).await? {
            problems.push(format!(
                "{} {} ({}): {problem}",
                call.method, call.path, call.origin
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "mock routes the server does not have:\n{}",
        problems.join("\n")
    );
    Ok(())
}

#[tokio::test]
async fn known_unrouted_and_mock_only_paths_are_still_absent() -> TestResult {
    let h = harness()?;
    for (method, path) in KNOWN_UNROUTED.iter().chain(MOCK_ONLY) {
        let response = probe(&h.router, method, path).await?;
        assert_eq!(
            response.status,
            StatusCode::NOT_FOUND,
            "{method} {path} is routed now: remove it from the allowlist in tests/ui_contract.rs and revisit the UI fallback"
        );
        let body: serde_json::Value = serde_json::from_slice(&response.body)?;
        assert_eq!(body["error"]["code"], "not_found");
    }
    Ok(())
}

#[tokio::test]
async fn ui_routes_serve_the_shell_and_unknown_api_paths_stay_json_404() -> TestResult {
    let h = harness()?;
    let root = probe(&h.router, "GET", "/").await?;
    assert_eq!(root.status, StatusCode::OK);
    assert!(
        root.content_type.starts_with("text/html"),
        "GET / content type {}",
        root.content_type
    );
    let shell = String::from_utf8(root.body.clone())?;
    assert!(shell.contains(r#"<script type="module" src="/assets/app.js"></script>"#));

    // Route names come from router.js so a new page cannot miss the server fallback.
    let router_js = std::fs::read_to_string(web_dir().join("assets/router.js"))?;
    let set_items = |name: &str| -> Vec<String> {
        router_js
            .split_once(&format!("const {name} = new Set(["))
            .and_then(|(_, rest)| rest.split_once("])"))
            .map(|(items, _)| {
                items
                    .split(',')
                    .map(|item| item.trim().trim_matches('\'').to_owned())
                    .filter(|item| !item.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let sandbox_pages = set_items("SANDBOX_PAGES");
    let admin_pages = set_items("ADMIN_PAGES");
    assert!(
        sandbox_pages.contains(&"git".to_owned()) && admin_pages.contains(&"accounts".to_owned())
    );
    let mut paths: Vec<String> = [
        "/setup",
        "/signin?next=%2Fs%2Fstudio",
        "/device?code=ABCD-EFGH",
        "/archived",
        "/settings",
        "/design",
        "/s/studio",
        "/s/studio/t/12",
        "/s/studio/browser?tab=E3C8B2A1",
        "/s/studio/skills?source=instance",
    ]
    .iter()
    .map(|p| (*p).to_owned())
    .collect();
    paths.extend(sandbox_pages.iter().map(|page| format!("/s/studio/{page}")));
    paths.extend(admin_pages.iter().map(|page| format!("/admin/{page}")));
    for path in &paths {
        let response = probe(&h.router, "GET", path).await?;
        assert_eq!(response.status, StatusCode::OK, "GET {path}");
        assert!(
            response.content_type.starts_with("text/html"),
            "GET {path}: {}",
            response.content_type
        );
        assert_eq!(
            response.body, root.body,
            "GET {path} must serve the SPA shell"
        );
    }

    let unknown = probe(&h.router, "GET", "/api/no-such-endpoint").await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let body: serde_json::Value = serde_json::from_slice(&unknown.body)?;
    assert_eq!(body["error"]["code"], "not_found");
    for missing in ["/assets/no-such-file.js", "/assets/vendor/README.md"] {
        assert_eq!(
            probe(&h.router, "GET", missing).await?.status,
            StatusCode::NOT_FOUND,
            "GET {missing}"
        );
    }
    Ok(())
}

/// Relative module specifiers of `import … from './x.js'` and `import('./x.js')`.
fn imports_of(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in ["from '", "import('", "import '"] {
        for (pos, _) in source.match_indices(marker) {
            let rest = source.get(pos + marker.len()..).unwrap_or_default();
            if let Some((spec, _)) = rest.split_once('\'')
                && spec.starts_with('.')
            {
                out.push(spec.to_owned());
            }
        }
    }
    out
}

/// Resolves `spec` relative to the asset `file` (both relative to `web/`).
fn resolve(file: &str, spec: &str) -> String {
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for segment in spec.split('/') {
        match segment {
            "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The composer offers Antigravity in a Google group whose
/// first model is the server's default for an Antigravity task (Gemini 4 Neon, whose effort the
/// server sets when none is chosen), keeps Gemini 4 Carbon below it, and the browser mock creates
/// an Antigravity task without a model on that default.
#[test]
fn the_composer_offers_antigravity_on_its_default_model() -> TestResult {
    use yulius_domain::harness::{DEFAULT_ANTIGRAVITY_EFFORT, DEFAULT_ANTIGRAVITY_MODEL};
    let models = std::fs::read_to_string(web_dir().join("assets/models.js"))?;
    let google = models
        .split_once("    id: 'google',")
        .map(|(_, rest)| rest)
        .ok_or("models.js has no google provider")?;
    assert!(
        google.starts_with("\n    name: 'Google',\n    harness: 'antigravity',\n"),
        "{}",
        &google[..google.len().min(120)]
    );
    assert_eq!(
        DEFAULT_ANTIGRAVITY_MODEL, "gemini-4-neon",
        "the menu names Gemini 4 Neon"
    );
    assert!(
        google.contains(&format!(
            "    models: [\n      {{ id: '{DEFAULT_ANTIGRAVITY_MODEL}', name: 'Gemini 4 Neon'"
        )),
        "models.js does not list {DEFAULT_ANTIGRAVITY_MODEL} first for Antigravity"
    );
    assert!(
        google.contains("{ id: 'gemini-4-carbon', name: 'Gemini 4 Carbon'"),
        "models.js does not keep Gemini 4 Carbon for Antigravity"
    );
    assert_eq!(
        DEFAULT_ANTIGRAVITY_EFFORT, "high",
        "the menu's description says high"
    );
    assert!(google.contains("high effort by default"));
    let mock = mock_text()?;
    assert!(
        mock.contains(&format!(
            "harness === 'antigravity' ? '{DEFAULT_ANTIGRAVITY_MODEL}'"
        )),
        "the mock creates an Antigravity task without a model on another default"
    );
    let uses_default_effort = mock_sources()?.iter().any(|(_, source)| {
        source.contains("import { DEFAULT_EFFORT } from '../../models.js';")
            && source.contains("const effort = options.effort || DEFAULT_EFFORT;")
    });
    assert!(
        uses_default_effort
            && models.contains(&format!(
                "export const DEFAULT_EFFORT = '{DEFAULT_ANTIGRAVITY_EFFORT}';"
            )),
        "the mock must use the shared {DEFAULT_ANTIGRAVITY_EFFORT} effort when Antigravity effort is omitted"
    );
    // A Claude Code task without a model or effort runs the server's defaults in the
    // mock too, Opus 5.5 at the same shared effort.
    use yulius_domain::harness::{DEFAULT_CLAUDE_EFFORT, DEFAULT_CLAUDE_MODEL};
    assert!(
        mock.contains(&format!(
            "harness === 'antigravity' ? '{DEFAULT_ANTIGRAVITY_MODEL}' : '{DEFAULT_CLAUDE_MODEL}');"
        )),
        "the mock creates a Claude Code task without a model on another default"
    );
    assert_eq!(
        DEFAULT_CLAUDE_EFFORT, DEFAULT_ANTIGRAVITY_EFFORT,
        "the mock's shared effort is no longer Claude Code's default"
    );
    assert!(
        mock.contains(&format!(
            "an Antigravity task takes a Gemini model (such as {DEFAULT_ANTIGRAVITY_MODEL})"
        )),
        "the mock's invalid-model message does not name {DEFAULT_ANTIGRAVITY_MODEL}"
    );
    Ok(())
}

/// The composer's Codex entry sends no model, so the server's default runs, and
/// says which: GPT-6.2 Astra at high effort; the browser mock creates such a task on them.
#[test]
fn the_composer_says_codex_runs_its_default_model() -> TestResult {
    use yulius_domain::harness::{DEFAULT_CODEX_MODEL, codex_effort};
    let models = std::fs::read_to_string(web_dir().join("assets/models.js"))?;
    let openai = models
        .split_once("    id: 'openai',")
        .and_then(|(_, rest)| rest.split_once("    id: 'google',"))
        .map(|(openai, _)| openai)
        .ok_or("models.js has no openai provider before google")?;
    assert!(
        openai.contains(
            "{ id: 'codex', name: 'Codex default', description: 'GPT-6.2 Astra at high effort by default', harnessOnly: true }"
        ),
        "{openai}"
    );
    assert_eq!(
        DEFAULT_CODEX_MODEL, "gpt-6.2-astra",
        "the menu says GPT-6.2 Astra"
    );
    assert_eq!(codex_effort(None), "high");
    let mock = mock_text()?;
    assert!(
        mock.contains(&format!("harness === 'codex' ? '{DEFAULT_CODEX_MODEL}'")),
        "the mock creates a Codex task without a model on another default"
    );
    Ok(())
}

/// The pages name the fallback model the server launches (the Status line, the
/// Capacity panel and "Run #N on…" work out from it what the pool does), and offer it.
#[test]
fn the_ui_names_the_fallback_model_a_launch_uses() -> TestResult {
    use yulius_domain::harness::{
        DEFAULT_CLAUDE_MODEL, FALLBACK_CLAUDE_MODEL, REVIEW_CLAUDE_MODEL, fallback_model,
    };
    let models = std::fs::read_to_string(web_dir().join("assets/models.js"))?;
    assert!(
        models.contains(&format!(
            "export const FALLBACK_MODEL = '{FALLBACK_CLAUDE_MODEL}';"
        )),
        "models.js does not fall back to {FALLBACK_CLAUDE_MODEL}"
    );
    assert!(models.contains(&format!("{{ id: '{FALLBACK_CLAUDE_MODEL}', name: '")));
    // The page's rule is the server's: a Fable model falls back, and the default one does not.
    // The pages watch the review's model for the fallback line.
    assert!(models.contains("includes('fable') ? FALLBACK_MODEL : null"));
    assert_eq!(
        fallback_model(REVIEW_CLAUDE_MODEL),
        Some(FALLBACK_CLAUDE_MODEL)
    );
    assert_eq!(fallback_model(DEFAULT_CLAUDE_MODEL), None);
    assert!(
        models.contains(&format!(
            "export const REVIEW_MODEL = '{REVIEW_CLAUDE_MODEL}';"
        )),
        "models.js does not watch {REVIEW_CLAUDE_MODEL}"
    );
    // The first model listed is the default: `usage.js` and the composer read it so.
    assert!(
        models.contains(&format!(
            "    models: [\n      {{ id: '{DEFAULT_CLAUDE_MODEL}', name: '"
        )),
        "models.js does not list {DEFAULT_CLAUDE_MODEL} first"
    );
    Ok(())
}

/// The composer and Settings describe the no-choice item
/// ("Random") with each drawn harness's default model (`yulius_domain::harness`), and "Default"
/// in the effort menu with the default effort, so a changed constant cannot leave the labels
/// behind.
#[test]
fn the_ui_describes_default_as_the_model_and_effort_a_launch_uses() -> TestResult {
    use yulius_domain::harness::{
        DEFAULT_ANTIGRAVITY_MODEL, DEFAULT_CLAUDE_EFFORT, DEFAULT_CLAUDE_MODEL, DEFAULT_CODEX_MODEL,
    };
    let models = std::fs::read_to_string(web_dir().join("assets/models.js"))?;
    // The listed entry with the default's id gives the name people read ("Opus 5.5", "High").
    let named = |id: &str| -> Result<&str, String> {
        let listed = format!("{{ id: '{id}', name: '");
        models
            .split_once(&listed)
            .and_then(|(_, rest)| rest.split_once('\''))
            .map(|(name, _)| name)
            .ok_or(format!("models.js does not list {id}"))
    };
    let name = named(DEFAULT_CLAUDE_MODEL)?;
    let gemini = named(DEFAULT_ANTIGRAVITY_MODEL)?;
    assert_eq!(DEFAULT_CODEX_MODEL, "gpt-6.2-astra");
    let random = format!("Claude Code ({name}), Codex (GPT-6.2 Astra) or Antigravity ({gemini})");
    // The menu's Random and the composer's chip read the agents from one constant: each file
    // names it exactly twice (its declaration or import, and its one use), so no second binding of
    // that name can stand in for it.
    let uses = |source: &str| source.matches("RANDOM_AGENTS").count();
    assert_eq!(
        uses(&models),
        2,
        "models.js names RANDOM_AGENTS other than declared and used once"
    );
    assert!(
        models.contains(&format!("export const RANDOM_AGENTS = '{random}';")),
        "RANDOM_AGENTS does not name {random}"
    );
    assert!(
        models.contains("{ label: 'Random', description: `${RANDOM_AGENTS}, drawn for each task`,"),
        "the model menu's Random does not name RANDOM_AGENTS"
    );
    let level = named(DEFAULT_CLAUDE_EFFORT)?;
    assert!(
        models.contains(&format!("DEFAULT_EFFORT = '{DEFAULT_CLAUDE_EFFORT}'")) && level == "High",
        "the effort menu's Default is not {level}"
    );
    assert!(
        models.contains(&format!("{name} at {DEFAULT_CLAUDE_EFFORT} effort")),
        "the module comment names another default"
    );
    let composer = std::fs::read_to_string(web_dir().join("assets/composer.js"))?;
    // The names the composer imports from models.js, read from the whole statement.
    let from_models = composer
        .split_once("} from './models.js';")
        .and_then(|(before, _)| before.rsplit_once("import {"))
        .map(|(_, names)| names.split(',').map(str::trim).collect::<Vec<_>>())
        .ok_or("composer.js imports nothing from models.js")?;
    assert!(
        from_models.contains(&"RANDOM_AGENTS"),
        "the composer does not import RANDOM_AGENTS from models.js: {from_models:?}"
    );
    assert_eq!(
        uses(&composer),
        2,
        "composer.js names RANDOM_AGENTS other than imported and used once"
    );
    assert!(
        composer.contains("`Agent: drawn for each task, ${RANDOM_AGENTS}`"),
        "the composer's model chip does not name RANDOM_AGENTS"
    );
    Ok(())
}

#[tokio::test]
async fn embedded_assets_serve_with_content_types_and_every_import_resolves() -> TestResult {
    let h = harness()?;
    for (path, mime) in [
        ("/assets/app.js", "text/javascript"),
        ("/assets/styles.css", "text/css"),
        ("/assets/vendor/xterm/xterm.css", "text/css"),
        ("/assets/vendor/xterm/xterm.mjs", "text/javascript"),
    ] {
        let response = probe(&h.router, "GET", path).await?;
        assert_eq!(response.status, StatusCode::OK, "GET {path}");
        assert!(
            response.content_type.starts_with(mime),
            "GET {path}: {}",
            response.content_type
        );
        assert!(!response.body.is_empty(), "GET {path} is empty");
    }
    let index = std::fs::read_to_string(web_dir().join("index.html"))?;
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for marker in ["href=\"/assets/", "src=\"/assets/"] {
        for (pos, _) in index.match_indices(marker) {
            let rest = index
                .get(pos + marker.len() - "/assets/".len()..)
                .unwrap_or_default();
            if let Some((path, _)) = rest.split_once('"') {
                referenced.insert(path.to_owned());
            }
        }
    }
    for (file, source) in js_sources()? {
        for spec in imports_of(&source) {
            referenced.insert(resolve(&file, &spec));
        }
    }
    assert!(
        referenced.contains("/assets/mock.js")
            && referenced.contains("/assets/vendor/xterm/xterm.mjs")
    );
    // The mock (its entry and its parts in `assets/mock/`) is the e2e suite's backend and the
    // brand lab a design aid of mock mode, both served from the source tree; a real instance ships
    // neither (the lab styles the page from its address, which made an approval one blind click).
    let unshipped = [
        "/assets/mock.js",
        "/assets/lab.js",
        "/assets/lab-proposals.js",
    ];
    let is_unshipped = |path: &str| unshipped.contains(&path) || path.starts_with("/assets/mock/");
    for path in unshipped {
        assert!(referenced.contains(path), "{path} is imported by the UI");
    }
    // `mock/routes/git.js` is reached only by a bare `import './…';`.
    for part in ["/assets/mock/base.js", "/assets/mock/routes/git.js"] {
        assert!(referenced.contains(part), "{part} is imported by the mock");
    }
    for path in referenced.iter().filter(|path| is_unshipped(path)) {
        let response = probe(&h.router, "GET", path).await?;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "GET {path}");
    }
    for path in referenced.iter().filter(|path| !is_unshipped(path)) {
        let response = probe(&h.router, "GET", path).await?;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "GET {path} (imported or linked by the UI)"
        );
        let expected = if path.ends_with(".css") {
            "text/css"
        } else if path.ends_with(".woff2") {
            "font/woff2"
        } else {
            "text/javascript"
        };
        assert!(
            response.content_type.starts_with(expected),
            "GET {path}: {}",
            response.content_type
        );
    }
    Ok(())
}

/// A demo link (`?mock=1`) opens the real app on a real instance, which has no mock to load:
/// the page is redirected without the parameter, other parameters kept.
#[tokio::test]
async fn a_mock_link_opens_the_real_app() -> TestResult {
    let h = harness()?;
    for (path, location) in [
        ("/?mock=1", "/"),
        ("/?mock=1&lab=1", "/?lab=1"),
        ("/s/x/tasks?a=1&mock=1&b=2", "/s/x/tasks?a=1&b=2"),
        ("/index.html?mock=1", "/index.html"),
        // Never another site: `//host` in Location is a protocol-relative URL, and browsers
        // read `/\host` as one too.
        ("//example.com/x?mock=1", "/example.com/x"),
        ("/\\example.com/x?mock=1", "/example.com/x"),
        // The page decodes the query (`URLSearchParams`), so encoded and repeated switches count.
        ("/?mock=%31", "/"),
        ("/?%6Dock=1&a=1", "/?a=1"),
        ("/?mock=1&mock=1&x=2", "/?x=2"),
        ("/?mock=1&&x=2&", "/?x=2"),
    ] {
        let request = Request::builder().uri(path).body(Body::empty())?;
        let response = h.router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "GET {path}");
        assert_eq!(
            response.headers()[header::LOCATION].to_str()?,
            location,
            "GET {path}"
        );
    }
    for (path, status) in [
        ("/?mock=0", StatusCode::OK),
        ("/?mockery=1", StatusCode::OK),
        // The page reads the first `mock`.
        ("/?mock=0&mock=1", StatusCode::OK),
        ("/assets/app.js?mock=1", StatusCode::OK),
        ("/api/setup/status?mock=1", StatusCode::OK),
    ] {
        let response = probe(&h.router, "GET", path).await?;
        assert_eq!(response.status, status, "GET {path}");
    }
    Ok(())
}

/// Assets carry an ETag, so a reload revalidates them (304, no body) instead of downloading
/// the UI again (F 2026-10-09: the terminal "loads for a while").
#[tokio::test]
async fn embedded_assets_revalidate_with_etags() -> TestResult {
    let h = harness()?;
    for (path, cache) in [
        ("/assets/terminal-core.js", "no-cache"),
        ("/assets/fonts/ibm-plex-mono-latin-400.woff2", "no-cache"),
        ("/assets/vendor/xterm/xterm.mjs", "public, max-age=86400"),
        ("/s/fixture/t/1", "no-cache"),
    ] {
        let get = |etag: Option<&str>| {
            let mut request = Request::builder().method(Method::GET).uri(path);
            if let Some(etag) = etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            request.body(Body::empty())
        };
        let first = h.router.clone().oneshot(get(None)?).await?;
        assert_eq!(first.status(), StatusCode::OK, "GET {path}");
        assert_eq!(first.headers()[header::CACHE_CONTROL], cache, "GET {path}");
        let etag = first.headers()[header::ETAG].to_str()?.to_owned();
        assert!(
            etag.starts_with('"') && etag.ends_with('"') && etag.len() == 18,
            "{etag}"
        );
        let again = h.router.clone().oneshot(get(Some(&etag))?).await?;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "GET {path} again");
        assert_eq!(again.headers()[header::ETAG].to_str()?, etag);
        assert!(again.into_body().collect().await?.to_bytes().is_empty());
        let changed = h
            .router
            .clone()
            .oneshot(get(Some("\"0000000000000000\""))?)
            .await?;
        assert_eq!(
            changed.status(),
            StatusCode::OK,
            "GET {path} with a stale tag"
        );
    }
    Ok(())
}

#[test]
fn literal_scanner_handles_templates_methods_and_partial_segments() -> TestResult {
    let src = "ctx.api.post(`/api/tasks/${enc(task.id)}/stop`);\n\
               const x = live ? await ctx.api.del(\n  `/api/a/${f({ b: '}' })}/c?x=${y}`) : 0;\n\
               socket({ path: '/api/events' });\n\
               el.href = `/api/analytics/tasks?${query({ format: 'csv' })}`;\n";
    let calls = calls_in("t.js", src);
    let pairs: Vec<(&str, &str)> = calls
        .iter()
        .map(|c| (c.method.as_str(), c.path.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("POST", "/api/tasks/{}/stop"),
            ("DELETE", "/api/a/{}/c"),
            ("GET", "/api/events"),
            ("GET", "/api/analytics/tasks"),
        ]
    );
    assert_eq!(calls.first().map(|c| c.origin.as_str()), Some("t.js:1"));
    assert_eq!(
        probe_path("/api/tasks/{}/stop")?,
        "/api/tasks/probe-id/stop"
    );
    assert!(probe_path("/api/tasks/x{}").is_err());
    assert_eq!(
        imports_of("import './a.js';\nimport { b } from '../b.js';\nimport('./c.js');"),
        vec!["../b.js", "./c.js", "./a.js"]
    );
    let mock =
        "route('GET', `/api/sandboxes/${ID}/git`, () => 1);\nroute('POST', '/api/setup', h);";
    let routes: Vec<(String, String)> = mock_routes("m.js", mock)
        .into_iter()
        .map(|c| (c.method, c.path))
        .collect();
    assert_eq!(
        routes,
        vec![
            ("GET".to_owned(), "/api/sandboxes/{}/git".to_owned()),
            ("POST".to_owned(), "/api/setup".to_owned())
        ]
    );
    Ok(())
}

/// SPEC-704 ASR-006: the composer's Asari AI group lists exactly the models the server runs on
/// Asari (`asari::MODELS`), each with its name and no effort level, as a Claude Code model only a
/// sandbox with the project's key offers; the mock seeds that key under the server's name and
/// host.
#[test]
fn the_composer_offers_asaris_models_as_the_server_knows_them() -> TestResult {
    use yulius_domain::asari;
    let models = std::fs::read_to_string(web_dir().join("assets/models.js"))?;
    let group = models
        .split_once("    id: 'asari',")
        .and_then(|(_, rest)| rest.split_once("\n  },"))
        .map(|(group, _)| group)
        .ok_or("models.js has no asari provider")?;
    assert!(
        group.starts_with(&format!(
            "\n    name: '{}',\n    harness: 'claude',\n    efforts: [],\n",
            asari::NAME
        )),
        "{group}"
    );
    assert!(group.contains("needsAsariKey: true"), "{group}");
    let listed: Vec<&str> = group
        .split("{ id: '")
        .skip(1)
        .filter_map(|rest| rest.split_once('\'').map(|(id, _)| id))
        .collect();
    let known: Vec<&str> = asari::MODELS.iter().map(|m| m.id).collect();
    assert_eq!(listed, known);
    for model in asari::MODELS {
        assert!(
            group.contains(&format!("{{ id: '{}', name: '{}',", model.id, model.name)),
            "{group}"
        );
    }
    // The flag the composer reads is the contract's field (`Sandbox::asari`).
    let contract =
        std::fs::read_to_string(web_dir().join("../../yulius-contracts/src/api/sandboxes.rs"))?;
    assert!(contract.contains("    pub asari: bool,"));
    let composer = std::fs::read_to_string(web_dir().join("assets/composer.js"))?;
    assert!(
        composer.contains(".asari)"),
        "the composer reads the sandbox's flag"
    );
    let mock = mock_text()?;
    assert!(mock.contains(&format!("name: '{}'", asari::KEY_SECRET)));
    assert!(mock.contains(&format!("hosts: ['{}']", asari::API_HOST)));
    Ok(())
}
