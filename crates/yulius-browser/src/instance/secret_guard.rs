//! The secret-typing guard: what a sandbox's browsers remember about typed secrets, the page
//! probe that reads what a page can show, and the checks around typing a secret.

use super::*;

const FOCUS_FUNCTION: &str = "function (selector) {
  const element = this.querySelector(selector);
  if (!element) return { found: false };
  element.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  element.focus();
  return { found: true };
}";

/// Distinct secrets a sandbox's browser remembers (SPEC-450); typing another one is refused.
const TYPED_SECRETS_MAX: usize = 32;
/// Lines of multi-line secrets remembered, each matched on its own.
const TYPED_LINES_MAX: usize = 1024;
/// Documents, and hosts, with a typed secret remembered; past the bound every screenshot is
/// refused.
const TYPED_DOCUMENTS_MAX: usize = 256;
/// Name of the isolated world the secret probe runs in, out of reach of the page's scripts.
const SECRET_PROBE_WORLD: &str = "yulius-secret-probe";

/// Reads what a page can show (SPEC-450 SSC-003): the text of its documents (all but `head`),
/// open shadow roots and same-origin frames, objects and embeds, and the values and
/// placeholders of fields drawn as text (`shown`), the values of password fields (`masked`),
/// where typed text goes (`focus`: a password field and its value, a frame it cannot read,
/// other), and how many frame documents at addresses of the page's own origin it read, PDFs
/// apart (`frames`); `over` past 4 000 000 characters. It takes nothing in: Yulius compares the
/// typed values, which never reach the page. The marker comment names it for the fake.
const SECRET_PROBE_EXPRESSION: &str = "(() => {
  // yulius:secret-probe
  // Read through the prototypes: a page's named elements override a document's own properties.
  const getter = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
  const rootOf = getter(Document.prototype, 'documentElement');
  const kindOf = getter(Node.prototype, 'nodeType');
  const inDocument = Document.prototype.querySelectorAll;
  const inFragment = DocumentFragment.prototype.querySelectorAll;
  const textOf = getter(Node.prototype, 'textContent');
  const addressOf = getter(Document.prototype, 'URL');
  const typeOf = getter(Document.prototype, 'contentType');
  const shown = [], masked = [];
  let size = 0, over = false, frames = 0;
  const add = (list, value) => {
    const text = value == null ? '' : String(value);
    if (!text) return;
    size += text.length;
    if (size > 4000000) over = true; else list.push(text);
  };
  const walk = (root) => {
    const all = (kindOf.call(root) === 9 ? inDocument : inFragment).call(root, '*');
    for (const el of all) {
      const name = String(el.localName).toLowerCase();
      if (name === 'input') {
        const type = String(el.type).toLowerCase();
        if (type === 'password') add(masked, el.value); else if (type !== 'hidden') add(shown, el.value);
        add(shown, el.placeholder);
      } else if (name === 'textarea') { add(shown, el.value); add(shown, el.placeholder); }
      if (el.shadowRoot) { add(shown, textOf.call(el.shadowRoot)); walk(el.shadowRoot); }
      if (name === 'iframe' || name === 'frame' || name === 'object' || name === 'embed') {
        let doc = null;
        try { doc = el.contentDocument || (el.getSVGDocument ? el.getSVGDocument() : null); } catch (_) {}
        if (doc) { if (own(doc)) frames += 1; text(doc); walk(doc); }
      }
    }
  };
  // A frame document at an address of the page's own origin, as the frame tree lists it; not
  // one that holds a PDF, which has no page text.
  const own = (doc) => {
    try {
      return typeOf.call(doc) !== 'application/pdf' && new URL(addressOf.call(doc)).origin === location.origin;
    } catch (_) { return false; }
  };
  const text = (doc) => {
    const top = rootOf.call(doc);
    if (!top) return;
    for (const child of top.children) if (String(child.localName).toLowerCase() !== 'head') add(shown, textOf.call(child));
  };
  // Where typed text goes: the focused element, through open shadow roots and same-origin
  // frames. `field` and `password` are text fields of a document read here; `frame` is an
  // element holding a document that cannot be read (a frame, an object or an embed of another
  // site); `sealed` one no frame list names (a fenced frame); anything else is `other` (also
  // the host of a closed shadow root, whatever has the focus inside it).
  const focus = () => {
    let el = document.activeElement;
    for (;;) {
      if (!el) return { kind: 'none' };
      if (el.shadowRoot && el.shadowRoot.activeElement) { el = el.shadowRoot.activeElement; continue; }
      const name = String(el.localName).toLowerCase();
      if (name === 'fencedframe') return { kind: 'sealed' };
      if (name === 'iframe' || name === 'frame' || name === 'object' || name === 'embed') {
        let inner = null;
        try { inner = el.contentDocument || (el.getSVGDocument ? el.getSVGDocument() : null); } catch (_) {}
        if (!inner) return { kind: 'frame' };
        el = inner.activeElement;
        continue;
      }
      if (name === 'input' && String(el.type).toLowerCase() === 'password') return { kind: 'password', value: String(el.value) };
      if (name === 'input' || name === 'textarea' || el.isContentEditable === true) return { kind: 'field' };
      return { kind: 'other' };
    }
  };
  text(document);
  walk(document);
  return { shown, masked, over, focus: focus(), frames };
})()";

/// Tells whether a text holds a secret Yulius hides (the redactor's matcher), for
/// [`BrowserInstance::tool_screenshot_guarded`].
pub type SecretCheck<'a> = &'a (dyn Fn(&str) -> bool + Send + Sync + 'a);

/// What a sandbox's browsers remember about secrets typed with
/// [`BrowserInstance::tool_type_secret`] (SPEC-450). The [`crate::BrowserManager`] keeps it per
/// sandbox, so it outlives a browser that stops (idle, crash) while the site keeps what was typed.
#[derive(Clone, Default)]
pub struct SecretMemory(Arc<Mutex<TypedSecrets>>);

impl std::fmt::Debug for SecretMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretMemory").finish_non_exhaustive()
    }
}

impl SecretMemory {
    fn lock(&self) -> MutexGuard<'_, TypedSecrets> {
        lock(&self.0)
    }

    /// For a new browser: documents (loader ids) belong to the old one.
    pub(super) fn restart(&self) {
        self.lock().documents.clear();
    }
}

#[derive(Clone, Default)]
struct TypedSecrets {
    /// Distinct values, at most [`TYPED_SECRETS_MAX`].
    values: Vec<Zeroizing<String>>,
    /// Lines of multi-line values (typed one by one, each may be echoed alone), at most
    /// [`TYPED_LINES_MAX`].
    lines: Vec<Zeroizing<String>>,
    /// Each document (main-frame loader id) a value was typed into, with that value.
    documents: Vec<(String, Zeroizing<String>)>,
    /// Hosts a value was typed into: a page framing one is refused (its frame is unreadable).
    hosts: Vec<String>,
    /// Hosts where a value went outside a password field or was found shown or edited: every
    /// page of them is refused (the site may show an edited copy anywhere).
    exposed: Vec<String>,
    /// A value went where a browser could not tell the page, or a bound was passed: every
    /// screenshot is refused (until Yulius restarts).
    everywhere: bool,
}

/// The lines of a multi-line `value` worth matching alone: at least 8 characters, and not a
/// PEM armour line (`-----BEGIN …-----`), which documentation shows too.
fn lines_of(value: &str) -> Vec<&str> {
    if !value.contains('\n') {
        return Vec::new();
    }
    value
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| line.chars().count() >= 8 && !line.starts_with("-----"))
        .collect()
}

/// Adds `item` to `list` unless there; `false` when the list is at `max` (not added).
fn remember(list: &mut Vec<String>, item: &str, max: usize) -> bool {
    if list.iter().any(|known| known == item) {
        return true;
    }
    if list.len() >= max {
        return false;
    }
    list.push(item.to_owned());
    true
}

/// The host of an origin or URL (`scheme://host[:port]…`); `None` for opaque ones
/// (`about:blank`, `null`).
fn host_of(origin: &str) -> Option<String> {
    let (_, rest) = origin.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.split(':').next()?,
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// `scheme://host[:port]` of an origin or URL, lowercased; `None` for opaque ones.
fn origin_of(text: &str) -> Option<String> {
    let (scheme, rest) = text.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    (!scheme.is_empty() && !authority.is_empty())
        .then(|| format!("{scheme}://{authority}").to_ascii_lowercase())
}

/// The address of Chrome's and Chromium's PDF viewer, a built-in extension: it shows a PDF in a
/// frame of its own at the PDF's address.
const PDF_VIEWER: &str = "chrome-extension://mhjfbmdgcfjbbpaeojofohoefgiehjai/";

/// The document a tab's main frame shows, from `Page.getFrameTree`.
pub(super) struct Document {
    frame: String,
    loader: String,
    /// The main frame's address.
    address: String,
    /// Its host; `None` for an opaque origin.
    host: Option<String>,
    /// Hosts of its frames the probe cannot read: those of another origin in the frame tree,
    /// the `iframe` targets of out-of-process frames ([`Document::add_frame_targets`]), which
    /// the tree may list without their address or not at all, and its own host when the probe
    /// did not read every frame of its own origin ([`Document::add_unread_frames`]).
    framed: Vec<String>,
    /// The addresses of the frames of another origin and of the out-of-process frames (empty
    /// for one whose address is not said): where keys go when the focus is in such a frame.
    framed_addresses: Vec<String>,
    /// Its frames at addresses of its own origin, those holding a PDF apart (no page text). The
    /// frame tree says the origin of a frame's address, sandboxed or not, so only the probe tells
    /// whether it read them.
    own_frames: usize,
    /// Ids of its frames, the main one included.
    frames: Vec<String>,
}

impl Document {
    fn parse(tree: &Value) -> Option<Self> {
        let main = tree.pointer("/frameTree/frame")?;
        let host = |frame: &Value| {
            ["securityOrigin", "url"]
                .iter()
                .find_map(|field| frame.get(*field).and_then(Value::as_str).and_then(host_of))
        };
        // A frame of another origin (another host, port or scheme) is one the probe cannot read,
        // and so is one the tree calls opaque (sandboxed), whatever its address and whatever the
        // page's own origin: two opaque origins are never the same one.
        let origin = |frame: &Value| match frame.get("securityOrigin").and_then(Value::as_str) {
            Some(own) => origin_of(own),
            None => frame.get("url").and_then(Value::as_str).and_then(origin_of),
        };
        let own = host(main);
        let own_origin = origin(main);
        let mut framed = Vec::new();
        let mut framed_addresses = Vec::new();
        let mut own_frames = 0;
        let mut frames = Vec::new();
        let mut stack: Vec<&Value> = tree
            .pointer("/frameTree/childFrames")
            .and_then(Value::as_array)
            .map(|children| children.iter().collect())
            .unwrap_or_default();
        while let Some(child) = stack.pop() {
            if let Some(id) = child.pointer("/frame/id").and_then(Value::as_str) {
                frames.push(id.to_owned());
            }
            let child_origin = child.get("frame").and_then(origin);
            if child_origin.is_some() && child_origin == own_origin {
                let pdf = child.pointer("/frame/mimeType").and_then(Value::as_str)
                    == Some("application/pdf");
                own_frames += usize::from(!pdf);
            } else {
                framed_addresses.push(
                    child
                        .pointer("/frame/url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
                if let Some(child_host) = child.get("frame").and_then(host)
                    && !framed.contains(&child_host)
                {
                    framed.push(child_host);
                }
            }
            if let Some(children) = child.get("childFrames").and_then(Value::as_array) {
                stack.extend(children);
            }
        }
        let frame = main.get("id")?.as_str()?.to_owned();
        frames.push(frame.clone());
        Some(Self {
            frame,
            loader: main.get("loaderId")?.as_str()?.to_owned(),
            address: main
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            host: own,
            framed,
            framed_addresses,
            own_frames,
            frames,
        })
    }

    /// Adds the hosts of the out-of-process frames among `targets` (`Target.getTargets`) that
    /// belong to the tab `tab`: `iframe` targets whose parent frame is one of its frames, nested
    /// ones too, and, failing closed, any whose parent is not said or is no target listed (a
    /// frame inside another out-of-process frame). Also on the page's own host: the probe reads
    /// no frame in another process (Chrome runs a sandboxed frame in one). Not the PDF viewer's
    /// frames: a PDF is pixels, as an image is, with no page text.
    fn add_frame_targets(&mut self, tab: &TabId, targets: &Value) {
        let iframes: Vec<&Value> = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .map(|infos| {
                infos
                    .iter()
                    .filter(|info| info.get("type").and_then(Value::as_str) == Some("iframe"))
                    .collect()
            })
            .unwrap_or_default();
        let listed: Vec<&str> = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .map(|infos| {
                infos
                    .iter()
                    .filter_map(|info| info.get("targetId").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        let mut ours: Vec<String> = self.frames.clone();
        ours.push(tab.as_str().to_owned());
        let mut viewers: Vec<&str> = Vec::new();
        let mut taken = vec![false; iframes.len()];
        let mut grew = true;
        while grew {
            grew = false;
            for (index, info) in iframes.iter().enumerate() {
                if taken[index] {
                    continue;
                }
                let parent = ["parentFrameId", "parentId"]
                    .iter()
                    .find_map(|field| info.get(*field).and_then(Value::as_str));
                if parent.is_some_and(|parent| {
                    !ours.iter().any(|id| id == parent) && listed.contains(&parent)
                }) {
                    continue;
                }
                taken[index] = true;
                grew = true;
                let id = info.get("targetId").and_then(Value::as_str);
                if let Some(id) = id {
                    ours.push(id.to_owned());
                }
                let url = info.get("url").and_then(Value::as_str).unwrap_or_default();
                if url.starts_with(PDF_VIEWER) {
                    viewers.extend(id);
                    continue;
                }
                // The viewer's frame at the PDF's address.
                if parent.is_some_and(|parent| viewers.contains(&parent)) {
                    continue;
                }
                self.framed_addresses.push(url.to_owned());
                if let Some(host) = host_of(url)
                    && !self.framed.contains(&host)
                {
                    self.framed.push(host);
                }
            }
        }
    }

    /// Adds the page's own host when `page`'s probe read fewer frames of the page's origin than
    /// the frame tree lists: one of them is out of its reach (sandboxed, or the page is).
    fn add_unread_frames(&mut self, page: &PageText) {
        if page.frames < self.own_frames
            && let Some(host) = &self.host
            && !self.framed.contains(host)
        {
            self.framed.push(host.clone());
        }
    }
}

impl TypedSecrets {
    fn any(&self) -> bool {
        !self.values.is_empty() || !self.exposed.is_empty() || self.everywhere
    }

    /// Room for `value`, before it is typed.
    fn room_for(&self, value: &str) -> bool {
        let known =
            |list: &[Zeroizing<String>], text: &str| list.iter().any(|v| v.as_str() == text);
        let lines = lines_of(value)
            .into_iter()
            .filter(|line| !known(&self.lines, line))
            .count();
        (known(&self.values, value) || self.values.len() < TYPED_SECRETS_MAX)
            && self.lines.len() + lines <= TYPED_LINES_MAX
    }

    /// Records `value` as typed into `document` (`None`: a document that could not be told).
    fn record(&mut self, document: Option<&Document>, value: &str) {
        if !self.values.iter().any(|v| v.as_str() == value) {
            self.values.push(Zeroizing::new(value.to_owned()));
        }
        for line in lines_of(value) {
            if !self.lines.iter().any(|v| v.as_str() == line) {
                self.lines.push(Zeroizing::new(line.to_owned()));
            }
        }
        let Some(document) = document else {
            self.everywhere = true;
            return;
        };
        if !self
            .documents
            .iter()
            .any(|(d, v)| *d == document.loader && v.as_str() == value)
        {
            if self.documents.len() < TYPED_DOCUMENTS_MAX {
                self.documents
                    .push((document.loader.clone(), Zeroizing::new(value.to_owned())));
            } else {
                self.everywhere = true;
            }
        }
        if let Some(host) = &document.host
            && !remember(&mut self.hosts, host, TYPED_DOCUMENTS_MAX)
        {
            self.everywhere = true;
        }
    }

    /// Refuses every page of `host` from now on (`None`: every page of this browser).
    fn expose(&mut self, host: Option<&str>) {
        match host {
            Some(host) if remember(&mut self.exposed, host, TYPED_DOCUMENTS_MAX) => {}
            _ => self.everywhere = true,
        }
    }

    /// The values typed into `document`.
    fn typed_into(&self, document: &Document) -> Vec<Zeroizing<String>> {
        self.documents
            .iter()
            .filter(|(d, _)| *d == document.loader)
            .map(|(_, value)| value.clone())
            .collect()
    }

    /// Whether a screenshot of `page`, read from `document`, may show a secret, and whether its
    /// host is to be refused from now on. It may: on an exposed host; framing a host a value was
    /// typed into; when its text or text fields hold a typed value or line (exposing it) or, by
    /// `vault`, any secret Yulius hides; when the document or the page is unknown. A value gone
    /// from a page (a single-page sign-in) is no edit: edits are caught as they are typed
    /// ([`BrowserInstance::type_text`]).
    fn judge(
        &self,
        document: Option<&Document>,
        page: Option<&PageText>,
        vault: bool,
    ) -> (bool, bool) {
        let (Some(document), Some(page)) = (document, page) else {
            return (true, false);
        };
        let exposed = |host: &String| self.exposed.contains(host);
        if self.everywhere
            || document.host.as_ref().is_some_and(exposed)
            || document
                .framed
                .iter()
                .any(|host| exposed(host) || self.hosts.contains(host))
        {
            return (true, false);
        }
        let typed = self
            .values
            .iter()
            .chain(&self.lines)
            .any(|value| page.shows(value));
        (typed || vault, typed)
    }
}

/// What a page can show, as [`SECRET_PROBE_EXPRESSION`] read it.
struct PageText {
    /// Text and the values of fields drawn as text.
    shown: Vec<Zeroizing<String>>,
    /// The values of password fields (drawn as dots).
    masked: Vec<Zeroizing<String>>,
    /// The value of the focused element when it is a password field (`None`: it is not).
    focused_password: Option<Zeroizing<String>>,
    /// The focused element is one no list of the page's frames names (a fenced frame).
    focus_sealed: bool,
    /// The focus is in a text field of a document the probe read: the page's own, or a frame's
    /// of its origin. Anything else (a frame, an element that takes no text, the host of a
    /// closed shadow root, nothing, a kind this code does not know) is not.
    focus_in_page: bool,
    /// The frame documents at addresses of the page's own origin it read; none when not said.
    frames: usize,
}

impl PageText {
    fn parse(value: &Value) -> Option<Self> {
        let strings = |name: &str| -> Option<Vec<Zeroizing<String>>> {
            value
                .get(name)?
                .as_array()?
                .iter()
                .map(|item| item.as_str().map(|text| Zeroizing::new(text.to_owned())))
                .collect()
        };
        if value.get("over").and_then(Value::as_bool) != Some(false) {
            return None;
        }
        let focus = value.get("focus");
        let focused_password = focus
            .filter(|focus| focus.get("kind").and_then(Value::as_str) == Some("password"))
            .and_then(|focus| focus.get("value").and_then(Value::as_str))
            .map(|text| Zeroizing::new(text.to_owned()));
        let kind = focus
            .and_then(|focus| focus.get("kind"))
            .and_then(Value::as_str);
        let focus_sealed = kind == Some("sealed");
        let focus_in_page = matches!(kind, Some("field" | "password"));
        let frames = value
            .get("frames")
            .and_then(Value::as_u64)
            .map_or(0, |frames| usize::try_from(frames).unwrap_or(usize::MAX));
        Some(Self {
            shown: strings("shown")?,
            masked: strings("masked")?,
            focused_password,
            focus_sealed,
            focus_in_page,
            frames,
        })
    }

    fn shows(&self, value: &str) -> bool {
        self.shown.iter().any(|text| text.contains(value))
    }

    /// Whether `value` is whole in a password field and shown nowhere.
    fn confines(&self, value: &str) -> bool {
        self.masked.iter().any(|text| text.contains(value)) && !self.shows(value)
    }

    /// Whether `value`, just typed, went into the focused password field whole and is shown
    /// nowhere: another password field holding it says nothing of where this typing went.
    fn received(&self, value: &str) -> bool {
        self.focused_password
            .as_ref()
            .is_some_and(|text| text.contains(value))
            && !self.shows(value)
    }
}

/// Navigations to another document that Chrome announced and has not finished (SPEC-483 E9):
/// a secret typed meanwhile would land in the page that arrives.
#[derive(Default)]
pub(super) struct Leaving {
    /// By session (a tab's).
    sessions: HashMap<String, LeavingFrames>,
    /// Announcements of every session were lost (events skipped): for [`LEAVING_STANDS`] from
    /// then, where a frame is going is not known.
    lost: Option<Instant>,
}

/// One session's frames on their way.
#[derive(Default)]
struct LeavingFrames {
    /// By frame: where it is going, and since when. At most [`LEAVING_MAX`]; one older than
    /// [`LEAVING_STANDS`] no longer counts. Of an address too long to keep, its site is kept,
    /// or none (the empty one, which no secret is for).
    going: HashMap<String, (String, Instant)>,
    /// More frames were on their way than are kept: for [`LEAVING_STANDS`] from then, where
    /// this session's frames are going is not known.
    lost: Option<Instant>,
}

/// Where the frames of a page are going ([`Leaving::going`]).
#[derive(Debug, PartialEq, Eq)]
enum Going {
    /// To these addresses (none: nowhere).
    To(Vec<String>),
    /// Not known: announcements were lost.
    Unknown,
}

impl Leaving {
    /// Chrome announced that `frame` of `session` set out for `url`.
    pub(super) fn announce(&mut self, session: &str, frame: &str, url: &str, now: Instant) {
        let frames = self.sessions.entry(session.to_owned()).or_default();
        if !frames.going.contains_key(frame) && frames.going.len() >= LEAVING_MAX {
            frames
                .going
                .retain(|_, (_, since)| now.duration_since(*since) < LEAVING_STANDS);
        }
        if !frames.going.contains_key(frame) && frames.going.len() >= LEAVING_MAX {
            // More than are kept, in this tab: none of its frames is known from here.
            frames.going.clear();
            frames.lost = Some(now);
            return;
        }
        // A cut address can read as another site's (its end as the host, when what comes
        // before the host is long): of one too long its site is kept (sign-in redirects carry
        // long queries), and no address at all when that is too long as well.
        let kept = if url.len() > LEAVING_ADDRESS_MAX {
            origin_of(url)
                .filter(|origin| origin.len() < LEAVING_ADDRESS_MAX)
                .map(|origin| format!("{origin}/"))
                .unwrap_or_default()
        } else {
            url.to_owned()
        };
        frames.going.insert(frame.to_owned(), (kept, now));
    }

    /// `frame` of `session` arrived, stopped loading or is gone.
    pub(super) fn settled(&mut self, session: &str, frame: &str) {
        if let Some(frames) = self.sessions.get_mut(session) {
            frames.going.remove(frame);
        }
    }

    pub(super) fn session_ended(&mut self, session: &str) {
        self.sessions.remove(session);
    }

    /// Announcements were lost: nothing kept says where a frame is going now.
    pub(super) fn lose(&mut self, now: Instant) {
        self.sessions.clear();
        self.lost = Some(now);
    }

    /// Where `frames` of `session` are going.
    fn going(&self, session: &str, frames: &[String], now: Instant) -> Going {
        let recent =
            |at: Option<Instant>| at.is_some_and(|at| now.duration_since(at) < LEAVING_STANDS);
        let Some(of) = self.sessions.get(session) else {
            return if recent(self.lost) {
                Going::Unknown
            } else {
                Going::To(Vec::new())
            };
        };
        if recent(self.lost) || recent(of.lost) {
            return Going::Unknown;
        }
        Going::To(
            frames
                .iter()
                .filter_map(|frame| of.going.get(frame))
                .filter(|(_, since)| now.duration_since(*since) < LEAVING_STANDS)
                .map(|(url, _)| url.clone())
                .collect(),
        )
    }
}

/// How long a navigation Chrome announced and never finished keeps a secret from being typed
/// into its frame.
const LEAVING_STANDS: Duration = Duration::from_secs(30);
/// Frames on their way that are kept at once per tab; past it none of the tab's is known for
/// [`LEAVING_STANDS`].
const LEAVING_MAX: usize = 256;
/// The longest announced address that is kept, in bytes.
const LEAVING_ADDRESS_MAX: usize = 2048;
/// The site named when an address has no host (`about:srcdoc`, `data:`).
const UNKNOWN_SITE: &str = "an unknown site";

/// Whether a page at an address may get a secret typed into it
/// ([`BrowserInstance::tool_type_secret`]).
pub type PageRule<'r> = dyn for<'a> Fn(&'a str) -> bool + Send + Sync + 'r;

/// A document as an error names it: its host, or its address when it has none.
fn shown_as(document: &Document) -> String {
    document
        .host
        .clone()
        .unwrap_or_else(|| document.address.clone())
}

impl BrowserInstance {
    /// `browser_fill_secret`'s typing of the secret's value: as [`Self::tool_type`], only into
    /// what `allowed` says the secret may be typed into (the tab's page as read with the input
    /// lock held, the frames it holds when the focus is not in a field of the page, and where
    /// its frames are going), and the browser remembers the text and the document it went into,
    /// so that a screenshot that may show it is refused (SPEC-450).
    ///
    /// # Errors
    /// As [`Self::tool_type`]; [`BrowserError::SecretPageRefused`],
    /// [`BrowserError::SecretFrameRefused`] and [`BrowserError::SecretPageLeaving`] when
    /// `allowed` refuses, and [`BrowserError::InvalidInput`] when the text holds a tab or
    /// another control character (line ends apart), the tab's page cannot be told or read, it
    /// changed while its field was looked for or focused, or the browser remembers too many
    /// secrets or documents already (nothing is typed in any of
    /// these); [`BrowserError::SecretAstray`] and
    /// [`BrowserError::SecretFrameAstray`] when the page or the focus moved to where it may not
    /// go while it was typed.
    pub async fn tool_type_secret(
        &self,
        params: &TypeParams,
        allowed: &PageRule<'_>,
    ) -> Result<TypeResult, BrowserError> {
        self.type_text(params, Some((allowed, true))).await
    }

    /// `browser_fill_secret`'s typing of what belongs to a secret and is not hidden (its user
    /// name, a one-time code): under the page rule of [`Self::tool_type_secret`], and not
    /// remembered for screenshots.
    ///
    /// # Errors
    /// As [`Self::tool_type_secret`], without the bound on remembered secrets.
    pub async fn tool_type_beside_secret(
        &self,
        params: &TypeParams,
        allowed: &PageRule<'_>,
    ) -> Result<TypeResult, BrowserError> {
        self.type_text(params, Some((allowed, false))).await
    }

    /// Types `params`. With a `rule` (the page rule and whether the text is remembered as a
    /// typed secret), only where the rule allows: the page is checked before the keys
    /// ([`Self::secret_preflight`]), the secret recorded, the text typed, and where it went
    /// checked after ([`Self::secret_postflight`]).
    pub(super) async fn type_text(
        &self,
        params: &TypeParams,
        rule: Option<(&PageRule<'_>, bool)>,
    ) -> Result<TypeResult, BrowserError> {
        self.touch();
        params.validate()?;
        let session = self.session(&params.tab_id).await?;
        // A typed Enter on a focused file input opens the chooser too.
        self.agent_input().await;
        let Some((allowed, remember)) = rule else {
            self.focus_field(&session, params).await?;
            // Screenshots hold the same lock from their look at the page to the capture.
            let _input = self.input_lock.lock().await;
            let watched = self.watched_values(&session).await;
            return self.type_lines(&session, params, watched.as_ref()).await;
        };
        // A pressed Tab would move the focus in the middle of the secret, and other control
        // characters have no key, so the text typed would differ (SPEC-648 FSK-003).
        if params.text.split('\n').any(|line| {
            line.strip_suffix('\r')
                .unwrap_or(line)
                .chars()
                .any(char::is_control)
        }) {
            return Err(BrowserError::InvalidInput(
                "the text holds a tab or another control character, which cannot be typed as keys, so nothing was typed"
                    .into(),
            ));
        }
        // A secret's field is focused with the lock held too: nothing of Yulius's moves the
        // focus between that and the keys.
        let _input = self.input_lock.lock().await;
        let (before, watched) = self
            .secret_preflight(&session, params, allowed, remember)
            .await?;
        if remember {
            let mut typed = self.secrets.lock();
            if !typed.room_for(&params.text) {
                return Err(BrowserError::InvalidInput(format!(
                    "this browser holds {TYPED_SECRETS_MAX} secrets typed already; it forgets them when Yulius restarts"
                )));
            }
            typed.record(Some(&before), &params.text);
        }
        let typed = self.type_lines(&session, params, watched.as_ref()).await;
        let astray = self
            .secret_postflight(&session, params, allowed, remember, &before)
            .await;
        // Where it went is said whatever else the typing ran into.
        match astray {
            Some(astray) => Err(astray),
            None => typed,
        }
    }

    /// Focuses the element `params.selector` names, if it names one.
    async fn focus_field(&self, session: &str, params: &TypeParams) -> Result<(), BrowserError> {
        if let Some(selector) = &params.selector {
            let value = self
                .call_on_document(session, FOCUS_FUNCTION, selector)
                .await?;
            if value.get("found").and_then(Value::as_bool) != Some(true) {
                return Err(BrowserError::ElementNotFound);
            }
        }
        Ok(())
    }

    /// Before a secret's keys, with the input lock held: the tab's page and every frame or
    /// navigation the keys could reach must be allowed, and its field is focused. Returns the
    /// page typed into and, for a secret not remembered, the typed secrets it may edit.
    async fn secret_preflight(
        &self,
        session: &str,
        params: &TypeParams,
        allowed: &PageRule<'_>,
        remember: bool,
    ) -> Result<(Document, Option<(Document, Vec<Zeroizing<String>>)>), BrowserError> {
        let unknown = || UNKNOWN_SITE.to_owned();
        let Some(before) = self.document(session).await else {
            return Err(BrowserError::InvalidInput(
                "the tab's page cannot be identified, so the secret was not typed; try again"
                    .into(),
            ));
        };
        // The page as it is now, with the lock held: what the caller saw of the tab may be
        // from before a navigation, and Yulius's own navigations wait for this lock
        // (SPEC-483 E3).
        if !allowed(&before.address) {
            return Err(BrowserError::SecretPageRefused(shown_as(&before)));
        }
        if let Err(missing) = self.focus_field(session, params).await {
            // A navigation that arrived meanwhile took the field away with its page: said as
            // the page it went to, not as a missing field (#1604). Nothing was typed either way.
            if let Some(now) = self.document(session).await
                && (now.loader != before.loader || now.frame != before.frame)
            {
                return Err(if allowed(&now.address) {
                    BrowserError::InvalidInput(
                        "the tab's page changed while its field was looked for, so the secret was not typed; try again"
                            .into(),
                    )
                } else {
                    BrowserError::SecretPageRefused(shown_as(&now))
                });
            }
            return Err(missing);
        }
        // The keys go to the element with the focus, which need not be in this page: where
        // the focus is, is read after the field was focused (SPEC-483 E8).
        let Some(look) = self.read_page(session, &before.frame).await else {
            return Err(BrowserError::InvalidInput(
                "the tab's page cannot be read right now, so the secret was not typed; try again"
                    .into(),
            ));
        };
        // The document once more: its frames as they are now, and whether it still is the one
        // that was asked (a navigation may have arrived while the field was focused).
        let Some(mut framing) = self.document(session).await else {
            return Err(BrowserError::InvalidInput(
                "the tab's frames cannot be identified, so the secret was not typed; try again"
                    .into(),
            ));
        };
        if framing.loader != before.loader || framing.frame != before.frame {
            return Err(if allowed(&framing.address) {
                BrowserError::InvalidInput(
                    "the tab's page changed while its field was focused, so the secret was not typed; try again"
                        .into(),
                )
            } else {
                BrowserError::SecretPageRefused(shown_as(&framing))
            });
        }
        if look.focus_sealed {
            return Err(BrowserError::SecretFrameRefused(unknown()));
        }
        // Only a text field of a document the probe read is the page's own. Anything else can
        // be a document of another site (a frame, an object, an embed, a frame inside a closed
        // shadow root), and which one the page cannot say: every frame of another site the
        // page holds must then be one the secret may go to as well.
        if !look.focus_in_page {
            let targets = self.cdp.call("Target.getTargets", json!({})).await?;
            framing.add_frame_targets(&params.tab_id, &targets);
            if let Some(other) = framing
                .framed_addresses
                .iter()
                .find(|address| !allowed(address))
            {
                return Err(BrowserError::SecretFrameRefused(
                    host_of(other).unwrap_or_else(unknown),
                ));
            }
        }
        // As other typing, what is not remembered may edit a secret typed before.
        let watched = if remember {
            None
        } else {
            self.watched_values(session).await
        };
        // A navigation under way would put its page under the keys: where the page's frames
        // are going is asked too, last, as the announcement can come at any time (SPEC-483
        // E9). One Chrome never finished is forgotten after a while.
        let going = lock(&self.state)
            .leaving
            .going(session, &framing.frames, Instant::now());
        match going {
            Going::Unknown => {
                return Err(BrowserError::InvalidInput(
                    "the browser lost track of where its tabs are going, so the secret was not typed; try again in half a minute"
                        .into(),
                ));
            }
            Going::To(addresses) => {
                if let Some(url) = addresses.iter().find(|url| !allowed(url)) {
                    return Err(BrowserError::SecretPageLeaving(
                        host_of(url).unwrap_or_else(unknown),
                    ));
                }
            }
        }
        Ok((before, watched))
    }

    /// After a secret's keys: where the text went when it is not where it was allowed to go
    /// (a page navigated to, or a frame that took the focus), and, for a remembered secret,
    /// the sites it is now exposed on.
    async fn secret_postflight(
        &self,
        session: &str,
        params: &TypeParams,
        allowed: &PageRule<'_>,
        remember: bool,
        before: &Document,
    ) -> Option<BrowserError> {
        let unknown = || UNKNOWN_SITE.to_owned();
        let mut after = self.document(session).await;
        let page = match &after {
            Some(document) => self.read_page(session, &document.frame).await,
            None => None,
        };
        // The focus is not in a field of the page now (a frame took it, or it left the field):
        // as before the keys, the frames the page holds are where the text may have gone.
        let into_frame = page.as_ref().is_some_and(|page| !page.focus_in_page);
        let mut frames_known = true;
        if into_frame && let Some(document) = after.as_mut() {
            match self.cdp.call("Target.getTargets", json!({})).await {
                Ok(targets) => document.add_frame_targets(&params.tab_id, &targets),
                Err(_) => frames_known = false,
            }
        }
        // A navigation meanwhile (the page's own) may have put it into the next document.
        let moved = after.as_ref().map(|d| d.loader.as_str()) != Some(before.loader.as_str());
        // The page it moved to is asked too. One that cannot be identified is not called a
        // page it went astray to: every screenshot is refused from here on instead (below).
        let astray = after
            .as_ref()
            .filter(|document| moved && !allowed(&document.address))
            .map(|document| BrowserError::SecretAstray(shown_as(document)));
        // So are the frames, by the rule asked before the keys: then the focus was in a field
        // of the page or every frame was allowed, so a frame of another site took the focus
        // since (its script, as the page's field got it), or came since.
        let astray = astray.or_else(|| {
            let document = after.as_ref().filter(|_| into_frame)?;
            let sealed = page.as_ref().is_some_and(|page| page.focus_sealed);
            let frame = document
                .framed_addresses
                .iter()
                .find(|address| !allowed(address));
            match (frame, sealed) {
                (Some(address), _) => Some(host_of(address).unwrap_or_else(unknown)),
                (None, true) => Some(unknown()),
                (None, false) => None,
            }
            .map(BrowserError::SecretFrameAstray)
        });
        if remember {
            let mut secrets = self.secrets.lock();
            if moved {
                secrets.record(after.as_ref(), &params.text);
            }
            // Only a password field keeps it out of the pixels: anywhere else exposes the
            // site, the one it was typed into and the one shown since.
            if !page
                .as_ref()
                .is_some_and(|page| page.received(&params.text))
            {
                let after_host = after.as_ref().and_then(|d| d.host.as_ref());
                let framed: &[String] = match (&after, into_frame) {
                    (Some(document), true) => &document.framed,
                    _ => &[],
                };
                let mut exposed = false;
                for host in before.host.iter().chain(after_host).chain(framed) {
                    secrets.expose(Some(host));
                    exposed = true;
                }
                if page.is_none() || !exposed || !frames_known {
                    secrets.expose(None);
                }
            }
        }
        astray
    }

    /// Before other typing (`browser_type`, a user name): the secrets typed into this document
    /// that are whole in a password field now, which the typing may edit (a character into the
    /// middle of one); `None` when there are none. A document that cannot be told, with secrets
    /// typed in this browser, refuses every screenshot; a page that cannot be read, or that shows
    /// one of them (a password revealed), exposes its host, since an edit would go unseen.
    async fn watched_values(&self, session: &str) -> Option<(Document, Vec<Zeroizing<String>>)> {
        if self.secrets.lock().documents.is_empty() {
            return None;
        }
        let Some(document) = self.document(session).await else {
            self.secrets.lock().expose(None);
            return None;
        };
        let values = self.secrets.lock().typed_into(&document);
        if values.is_empty() {
            return None;
        }
        let Some(page) = self.read_page(session, &document.frame).await else {
            // A navigation committing meanwhile (its context gone): the typing goes into the
            // next document, which holds none of them, unless it is one a value went into (a
            // page restored from the back/forward cache keeps its loader id).
            match self.document(session).await {
                Some(now) if now.loader != document.loader => {
                    let mut secrets = self.secrets.lock();
                    if !secrets.typed_into(&now).is_empty() {
                        secrets.expose(now.host.as_deref());
                    }
                }
                Some(_) => self.secrets.lock().expose(document.host.as_deref()),
                None => self.secrets.lock().expose(None),
            }
            return None;
        };
        if values.iter().any(|value| page.shows(value)) {
            self.secrets.lock().expose(document.host.as_deref());
            return None;
        }
        let values: Vec<_> = values
            .into_iter()
            .filter(|value| page.confines(value))
            .collect();
        (!values.is_empty()).then_some((document, values))
    }

    /// After a line typed into `watched`'s document: a value no longer whole in a password field
    /// was edited, so its host is exposed.
    pub(super) async fn check_edits(
        &self,
        session: &str,
        watched: &(Document, Vec<Zeroizing<String>>),
    ) {
        let (document, values) = watched;
        let page = self.read_page(session, &document.frame).await;
        if !page
            .as_ref()
            .is_some_and(|page| values.iter().all(|value| page.confines(value)))
        {
            self.secrets.lock().expose(document.host.as_deref());
        }
    }

    /// The document the tab's main frame shows; `None` when unknown.
    async fn document(&self, session: &str) -> Option<Document> {
        let tree = self
            .cdp
            .call_session(session, "Page.getFrameTree", json!({}))
            .await
            .ok()?;
        Document::parse(&tree)
    }

    /// What the page in `frame` can show ([`SECRET_PROBE_EXPRESSION`], in an isolated world);
    /// `None` when it cannot be read.
    async fn read_page(&self, session: &str, frame: &str) -> Option<PageText> {
        let read = async {
            let world = self
                .cdp
                .call_session(
                    session,
                    "Page.createIsolatedWorld",
                    json!({"frameId": frame, "worldName": SECRET_PROBE_WORLD}),
                )
                .await?;
            let context = world
                .get("executionContextId")
                .and_then(Value::as_i64)
                .ok_or_else(|| {
                    malformed("Page.createIsolatedWorld", "missing executionContextId")
                })?;
            let result = self
                .cdp
                .call_session(
                    session,
                    "Runtime.evaluate",
                    json!({"expression": SECRET_PROBE_EXPRESSION, "contextId": context,
                           "returnByValue": true}),
                )
                .await?;
            if result.get("exceptionDetails").is_some() {
                return Err(malformed("Runtime.evaluate", "the secret probe threw"));
            }
            Ok::<_, BrowserError>(result.pointer("/result/value").and_then(PageText::parse))
        };
        match read.await {
            Ok(page) => page,
            Err(error) => {
                debug!(%error, "reading the page for typed secrets failed");
                None
            }
        }
    }

    /// Refuses a screenshot while the tab's page may show a secret (SPEC-450,
    /// [`TypedSecrets::judge`]); the caller holds `input_lock` until it has captured. `Ok(None)`:
    /// nothing to check; else the loader id of the document checked.
    pub(super) async fn check_page(
        &self,
        tab: &TabId,
        session: &str,
        vault: Option<SecretCheck<'_>>,
    ) -> Result<Option<String>, BrowserError> {
        if vault.is_none() && !self.secrets.lock().any() {
            return Ok(None);
        }
        let mut document = self.document(session).await;
        // Out-of-process frames are targets of their own; unknown, the document is unknown.
        if let Some(found) = document.as_mut() {
            match self.cdp.call("Target.getTargets", json!({})).await {
                Ok(targets) => found.add_frame_targets(tab, &targets),
                Err(error) => {
                    debug!(%error, "listing frame targets failed");
                    document = None;
                }
            }
        }
        let page = match &document {
            Some(document) => self.read_page(session, &document.frame).await,
            None => None,
        };
        if let (Some(document), Some(page)) = (document.as_mut(), page.as_ref()) {
            document.add_unread_frames(page);
        }
        // Searched outside the memory's lock: a page holds up to 4 000 000 characters.
        let shows_vault = page
            .as_ref()
            .zip(vault)
            .is_some_and(|(page, vault)| page.shown.iter().any(|text| vault(text)));
        let snapshot = self.secrets.lock().clone();
        let (refuse, expose) = snapshot.judge(document.as_ref(), page.as_ref(), shows_vault);
        if expose {
            self.secrets
                .lock()
                .expose(document.as_ref().and_then(|d| d.host.as_deref()));
        }
        if refuse {
            return Err(BrowserError::SecretOnPage);
        }
        Ok(document.map(|document| document.loader))
    }

    /// After a capture of a page [`Self::check_page`] passed: the same document must still pass
    /// (a navigation or a page script may have changed it meanwhile), else the image is dropped.
    pub(super) async fn check_again(
        &self,
        tab: &TabId,
        session: &str,
        vault: Option<SecretCheck<'_>>,
        checked: Option<String>,
    ) -> Result<(), BrowserError> {
        if let Some(loader) = checked
            && self.check_page(tab, session, vault).await? != Some(loader)
        {
            return Err(BrowserError::SecretOnPage);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn kept(leaving: &Leaving) -> usize {
        leaving.sessions.values().map(|of| of.going.len()).sum()
    }

    /// SPEC-483 E9: what Chrome announced stands until the frame settled, its session ended
    /// or [`LEAVING_STANDS`] passed, and only for the frames asked about.
    #[test]
    fn an_announced_navigation_stands_until_it_settled_or_is_old() {
        let now = Instant::now();
        let mut leaving = Leaving::default();
        leaving.announce("s1", "main", "https://evil.example/a", now);
        leaving.announce("s1", "child", "https://bank.example/b", now);
        leaving.announce("s2", "main", "https://other.example/c", now);
        let both = Going::To(vec![
            "https://evil.example/a".to_owned(),
            "https://bank.example/b".to_owned(),
        ]);
        assert_eq!(leaving.going("s1", &frames(&["main", "child"]), now), both);
        assert_eq!(
            leaving.going("s1", &frames(&["child"]), now),
            Going::To(vec!["https://bank.example/b".to_owned()])
        );
        // Just before the time is up it stands; at it, it does not.
        let late = now + LEAVING_STANDS;
        assert_eq!(
            leaving.going(
                "s1",
                &frames(&["main", "child"]),
                late - Duration::from_millis(1)
            ),
            both
        );
        assert_eq!(
            leaving.going("s1", &frames(&["main", "child"]), late),
            Going::To(Vec::new())
        );
        leaving.settled("s1", "main");
        assert_eq!(
            leaving.going("s1", &frames(&["main"]), now),
            Going::To(Vec::new())
        );
        leaving.session_ended("s2");
        assert_eq!(
            leaving.going("s2", &frames(&["main"]), now),
            Going::To(Vec::new())
        );
        assert_eq!(kept(&leaving), 1, "only s1's child is kept");
    }

    /// Bounded per tab: past [`LEAVING_MAX`] frames on their way, old ones go first; when none
    /// is old, nothing of that tab is known for [`LEAVING_STANDS`] (a fill is refused, not
    /// typed blind) while other tabs are. Skipped events lose every tab's.
    #[test]
    fn announcements_are_bounded_and_losing_them_is_not_knowing() {
        let start = Instant::now();
        let mut leaving = Leaving::default();
        for n in 0..LEAVING_MAX {
            leaving.announce("s1", &format!("f{n}"), "https://a.example/", start);
        }
        leaving.announce("s2", "main", "https://d.example/", start);
        // An announcement for a frame already kept replaces it at the bound.
        leaving.announce("s1", "f0", "https://b.example/", start);
        assert_eq!(
            leaving.going("s1", &frames(&["f0"]), start),
            Going::To(vec!["https://b.example/".to_owned()])
        );
        // The old ones make room.
        let later = start + LEAVING_STANDS;
        leaving.announce("s1", "new", "https://c.example/", later);
        assert_eq!(kept(&leaving), 2, "s1's new one and s2's");
        assert_eq!(
            leaving.going("s1", &frames(&["new"]), later),
            Going::To(vec!["https://c.example/".to_owned()])
        );
        // None is old: one more than are kept loses the tab's, and only that tab's.
        leaving.announce("s2", "main", "https://d.example/", later);
        for n in 0..LEAVING_MAX {
            leaving.announce("s1", &format!("g{n}"), "https://a.example/", later);
        }
        assert_eq!(kept(&leaving), 1, "s2's");
        assert_eq!(
            leaving.going("s1", &frames(&["new"]), later),
            Going::Unknown
        );
        assert_eq!(
            leaving.going(
                "s1",
                &frames(&["x"]),
                later + LEAVING_STANDS - Duration::from_millis(1)
            ),
            Going::Unknown
        );
        assert_eq!(
            leaving.going("s1", &frames(&["new"]), later + LEAVING_STANDS),
            Going::To(Vec::new())
        );
        assert_eq!(
            leaving.going("s2", &frames(&["main"]), later),
            Going::To(vec!["https://d.example/".to_owned()])
        );
        assert_eq!(
            leaving.going("s3", &frames(&["main"]), later),
            Going::To(Vec::new())
        );

        // Skipped events: no tab's is known, one heard of or not.
        leaving.lose(later);
        assert_eq!(kept(&leaving), 0);
        for session in ["s1", "s2", "s3"] {
            assert_eq!(
                leaving.going(session, &frames(&["main"]), later),
                Going::Unknown
            );
        }
        leaving.announce("s2", "main", "https://d.example/", later);
        assert_eq!(
            leaving.going("s2", &frames(&["main"]), later),
            Going::Unknown
        );
        assert_eq!(
            leaving.going("s2", &frames(&["main"]), later + LEAVING_STANDS),
            Going::To(Vec::new())
        );
    }

    /// An address is never kept cut: its end could read as the host. A link to
    /// `https://<long>.bank.example@evil.example/` cut inside what comes before the host would
    /// be an address of `*.bank.example`. Of one too long the site is kept (so a sign-in
    /// redirect with a long query to a site the secret is for does not refuse the fill), and
    /// no address when the site is too long as well: no secret is for that.
    #[test]
    fn an_address_too_long_to_keep_is_kept_by_its_site() {
        let now = Instant::now();
        let going = |url: &str| {
            let mut leaving = Leaving::default();
            leaving.announce("s1", "main", url, now);
            match leaving.going("s1", &frames(&["main"]), now) {
                Going::To(kept) => kept,
                Going::Unknown => panic!("known"),
            }
        };
        let filler = "a".repeat(LEAVING_ADDRESS_MAX - "https://.bank.example".len());
        let cut_reads_as_the_bank = format!("https://{filler}.bank.example@evil.example/");
        assert_eq!(
            host_of(&cut_reads_as_the_bank[..LEAVING_ADDRESS_MAX]),
            Some(format!("{filler}.bank.example")),
            "the cut address names a host of the bank"
        );
        assert_eq!(going(&cut_reads_as_the_bank), ["https://evil.example/"]);
        // A long query: the site stands for the address.
        let redirect = format!(
            "https://id.bank.example:8443/authorize?request={}",
            "a".repeat(LEAVING_ADDRESS_MAX)
        );
        assert_eq!(going(&redirect), ["https://id.bank.example:8443/"]);
        // The site itself too long, or none (`data:`): no address.
        let long_site = format!("https://{}.example/", "a".repeat(LEAVING_ADDRESS_MAX));
        assert_eq!(going(&long_site), [""]);
        let data = format!("data:text/html,{}", "a".repeat(LEAVING_ADDRESS_MAX));
        assert_eq!(going(&data), [""]);
        // One that fits is kept whole.
        let fits = format!(
            "https://evil.example/{}",
            "a".repeat(LEAVING_ADDRESS_MAX - 21)
        );
        assert_eq!(fits.len(), LEAVING_ADDRESS_MAX);
        assert_eq!(going(&fits), std::slice::from_ref(&fits));
    }
}
