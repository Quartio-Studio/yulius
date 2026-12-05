//! Viewer and agent input: mouse, keys, pastes and typed text, on the display or through CDP.

use super::*;

/// Reads the user's selection in the shown tab (the focused text field's, or the page's).
const SELECTION_EXPRESSION: &str = "(() => {
  let doc = document;
  let active = doc.activeElement;
  try { while (active && active.tagName === 'IFRAME' && active.contentDocument) { doc = active.contentDocument; active = doc.activeElement; } } catch (_) {}
  const field = active && (active.tagName === 'TEXTAREA' || (active.tagName === 'INPUT' && /^(text|search|url|tel|email|number)$/i.test(active.type)));
  if (field && typeof active.selectionStart === 'number') return active.value.slice(active.selectionStart, active.selectionEnd);
  const selection = doc.getSelection ? doc.getSelection() : null;
  return selection ? String(selection) : '';
})()";

/// How a started paste ends ([`BrowserInstance::start_paste`]): `Ok` once the page took it.
pub type PasteDelivery =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), BrowserError>> + Send>>;

/// Largest accepted absolute coordinate or wheel delta.
const COORDINATE_LIMIT: f64 = 1.0e6;
/// Largest accepted `key`/`code` text.
const KEY_FIELD_MAX_BYTES: usize = 64;
/// Largest accepted text of one key event or paste.
const KEY_TEXT_MAX_BYTES: usize = 32 * 1024;
/// `char` text up to this many characters is typed as real key presses on a display (in order
/// with other keys); longer composed text is inserted through CDP once the display settled. A
/// paste takes its own path ([`BrowserInstance::dispatch_paste`]).
const TYPED_TEXT_MAX_CHARS: usize = 64;
/// Presses closer than this in time and space count as a multi-click.
const MULTI_CLICK_WINDOW: Duration = Duration::from_millis(500);
const MULTI_CLICK_DISTANCE: f64 = 5.0;
/// Pointer input for [`BrowserInstance::dispatch_mouse`], in CSS pixels of the viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseInput {
    /// Event kind.
    pub event: MouseEventKind,
    /// Horizontal position.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
    /// Button (none for moves and wheel).
    pub button: MouseButton,
    /// Horizontal wheel delta.
    pub dx: f64,
    /// Vertical wheel delta.
    pub dy: f64,
    /// Modifier bit field (`MODIFIER_*`).
    pub modifiers: u8,
}

/// Keyboard input for [`BrowserInstance::dispatch_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    /// Event kind.
    pub event: KeyEventKind,
    /// DOM key.
    pub key: Option<String>,
    /// DOM code.
    pub code: Option<String>,
    /// Produced text.
    pub text: Option<String>,
    /// Modifier bit field (`MODIFIER_*`).
    pub modifiers: u8,
}

struct Press {
    at: Instant,
    button: MouseButton,
    x: f64,
    y: f64,
    count: u32,
}

#[derive(Default)]
pub(super) struct Pointer {
    buttons: u32,
    last_press: Option<Press>,
}

impl Pointer {
    fn bit(button: MouseButton) -> u32 {
        match button {
            MouseButton::None => 0,
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            MouseButton::Back => 8,
            MouseButton::Forward => 16,
        }
    }

    /// CDP event type, click count and pressed-buttons mask for an input.
    fn apply(&mut self, input: &MouseInput, now: Instant) -> (&'static str, u32, u32) {
        match input.event {
            MouseEventKind::Down => {
                let count = match &self.last_press {
                    Some(press)
                        if press.button == input.button
                            && now.duration_since(press.at) <= MULTI_CLICK_WINDOW
                            && (press.x - input.x).hypot(press.y - input.y)
                                <= MULTI_CLICK_DISTANCE =>
                    {
                        (press.count + 1).min(3)
                    }
                    _ => 1,
                };
                self.last_press = Some(Press {
                    at: now,
                    button: input.button,
                    x: input.x,
                    y: input.y,
                    count,
                });
                self.buttons |= Self::bit(input.button);
                ("mousePressed", count, self.buttons)
            }
            MouseEventKind::Up => {
                let count = match &self.last_press {
                    Some(press) if press.button == input.button => press.count,
                    _ => 1,
                };
                self.buttons &= !Self::bit(input.button);
                ("mouseReleased", count, self.buttons)
            }
            MouseEventKind::Move => ("mouseMoved", 0, self.buttons),
            MouseEventKind::Wheel => ("mouseWheel", 0, self.buttons),
        }
    }
}

/// Real keyboard state of a virtual display: which keycode each viewer key pressed (so its
/// release matches even if the character changed meanwhile) and which Shift keys are down.
#[derive(Debug, Default)]
pub(super) struct Keyboard {
    pressed: HashMap<String, u8>,
    shift: Vec<u8>,
    /// Headless: modifier bits of the modifier keys a viewer holds (CDP needs them on every key
    /// event; a viewer mapping ⌘C to Ctrl+C sends the Control key and then a plain C).
    modifiers: u8,
}

impl Keyboard {
    /// Whether Ctrl, Alt or Meta is down: a shortcut, whose Shift state is the user's own
    /// (Ctrl+Shift+Z stays Ctrl+Shift+Z).
    fn shortcut(&self) -> bool {
        self.pressed
            .values()
            .any(|keycode| keys::SHORTCUT_KEYCODES.contains(keycode))
    }
}

pub(super) fn check_coordinate(name: &str, value: f64) -> Result<(), BrowserError> {
    if value.is_finite() && value.abs() <= COORDINATE_LIMIT {
        Ok(())
    } else {
        Err(BrowserError::InvalidInput(format!(
            "{name} must be a finite number within ±{COORDINATE_LIMIT}"
        )))
    }
}

/// A paste that went wrong on the way is a failed paste for the viewer (who is told), unless the
/// input locks refused it (they have their own notice).
fn paste_failed(error: BrowserError) -> BrowserError {
    match error {
        BrowserError::PasteFailed(_)
        | BrowserError::InputLocked
        | BrowserError::InputLockedUntilRestart => error,
        other => BrowserError::PasteFailed(other.to_string()),
    }
}

fn check_len(name: &str, value: Option<&str>, max: usize) -> Result<(), BrowserError> {
    match value {
        Some(text) if text.len() > max => Err(BrowserError::InvalidInput(format!(
            "{name} exceeds {max} bytes"
        ))),
        _ => Ok(()),
    }
}

impl BrowserInstance {
    /// Dispatches pointer input to a tab. Presses at the same spot within 500 ms count as
    /// double/triple clicks.
    ///
    /// # Errors
    /// [`BrowserError::InvalidInput`] for non-finite or huge values; tab or CDP failures.
    pub async fn dispatch_mouse(&self, tab: &TabId, input: MouseInput) -> Result<(), BrowserError> {
        self.dispatch_mouse_with_copy(tab, input, None).await
    }

    async fn dispatch_mouse_with_copy(
        &self,
        tab: &TabId,
        input: MouseInput,
        copy: Option<tokio::sync::oneshot::Sender<u32>>,
    ) -> Result<(), BrowserError> {
        self.touch();
        for (name, value) in [
            ("x", input.x),
            ("y", input.y),
            ("dx", input.dx),
            ("dy", input.dy),
        ] {
            check_coordinate(name, value)?;
        }
        if let Some(display) = &self.display {
            // A press is real X input wherever the pointer is, Chrome's own windows included
            // (ADR-0318); moving and scrolling open none, and a release always passes, as a
            // key's does.
            if input.event == MouseEventKind::Down && !self.viewer_input_allowed().await {
                return Err(self.input_locked());
            }
            // A late click may still reach the shared display after another viewer switched tabs.
            // Only associate a clipboard reply with a click on the tab the sender actually saw.
            let copy = copy.filter(|_| lock(&self.state).active.as_ref() == Some(tab));
            return self.display_mouse(display, input, copy).await;
        }
        let session = self.session(tab).await?;
        if input.event == MouseEventKind::Wheel {
            let buttons = lock(&self.state).pointer.apply(&input, Instant::now()).2;
            self.push_wheel(session, &input, buttons);
            return Ok(());
        }
        let _input = self.input_lock.lock().await;
        let (kind, click_count, buttons) = lock(&self.state).pointer.apply(&input, Instant::now());
        let params = json!({
            "type": kind,
            "x": input.x,
            "y": input.y,
            "button": input.button.as_cdp(),
            "buttons": buttons,
            "clickCount": click_count,
            "modifiers": input.modifiers & 0x0F,
        });
        self.cdp
            .call_session(&session, "Input.dispatchMouseEvent", params)
            .await?;
        Ok(())
    }

    /// Real pointer input on the display: moves, presses and releases go through XTest wherever
    /// the pointer is (any window, any frame); the wheel scrolls the shown tab by CSS pixels
    /// (smooth for trackpads, which X wheel buttons are not).
    async fn display_mouse(
        &self,
        display: &VirtualDisplay,
        input: MouseInput,
        copy: Option<tokio::sync::oneshot::Sender<u32>>,
    ) -> Result<(), BrowserError> {
        match input.event {
            MouseEventKind::Move => display.pointer(input.x, input.y),
            MouseEventKind::Down | MouseEventKind::Up => {
                display.pointer(input.x, input.y)?;
                if input.event == MouseEventKind::Down
                    && input.button == MouseButton::Left
                    && let Some(result) = copy
                {
                    display.copy_press(result)
                } else {
                    display.button(input.button, input.event == MouseEventKind::Down)
                }
            }
            MouseEventKind::Wheel => {
                let Some(tab) = lock(&self.state).active.clone() else {
                    return Ok(());
                };
                let session = self.session(&tab).await?;
                self.push_wheel(session, &input, 0);
                Ok(())
            }
        }
    }

    /// Queues a wheel event without waiting for Chrome ([`WheelDispatcher`]): a fast trackpad
    /// is summed while dispatches are outstanding instead of queueing up.
    fn push_wheel(&self, session: String, input: &MouseInput, buttons: u32) {
        self.wheel.push(WheelEvent {
            session,
            x: input.x,
            y: input.y,
            dx: input.dx,
            dy: input.dy,
            modifiers: input.modifiers & 0x0F,
            buttons,
        });
    }

    /// Wheel events summed into others because Chrome had not answered yet.
    #[must_use]
    pub fn wheel_coalesced(&self) -> u64 {
        self.wheel.coalesced()
    }

    /// Inserts text in the shown tab's focused field (IME, emoji, non-ASCII letters; a paste
    /// takes `start_paste`).
    async fn insert_text(&self, text: &str) -> Result<(), BrowserError> {
        let Some(tab) = lock(&self.state).active.clone() else {
            return Ok(());
        };
        let session = self.session(&tab).await?;
        let _input = self.input_lock.lock().await;
        self.cdp
            .call_session(&session, "Input.insertText", json!({"text": text}))
            .await?;
        Ok(())
    }

    /// Real keyboard input on the display (see [`crate::keys`]): printable ASCII by character,
    /// pressing or lifting Shift around the key when the character needs another Shift state
    /// than the user's; other keys by code; text no key types through `Input.insertText`.
    async fn display_key(
        &self,
        display: &VirtualDisplay,
        input: KeyInput,
    ) -> Result<(), BrowserError> {
        let id = input
            .code
            .clone()
            .filter(|code| !code.is_empty())
            .or_else(|| input.key.clone())
            .unwrap_or_default();
        match input.event {
            KeyEventKind::Char => match input.text.as_deref().filter(|t| !t.is_empty()) {
                Some(text) if text.chars().count() <= TYPED_TEXT_MAX_CHARS => text
                    .chars()
                    .filter(|c| *c != '\r')
                    .try_for_each(|c| display.type_char(c)),
                Some(text) => {
                    display.settle().await;
                    self.insert_text(text).await
                }
                None => Err(BrowserError::InvalidInput("a char event needs text".into())),
            },
            KeyEventKind::Down => {
                match keys::display_key(input.key.as_deref(), input.code.as_deref()) {
                    DisplayKey::Char { keycode, shift } => {
                        let (held, shortcut) = {
                            let mut keyboard = lock(&self.keyboard);
                            let shortcut = keyboard.shortcut();
                            keyboard.pressed.insert(id, keycode);
                            (keyboard.shift.clone(), shortcut)
                        };
                        if shortcut {
                            return display.key(keycode, true);
                        }
                        match (shift, held.is_empty()) {
                            (true, true) => {
                                display.key(SHIFT_KEYCODES[0], true)?;
                                display.key(keycode, true)?;
                                display.key(SHIFT_KEYCODES[0], false)
                            }
                            (false, false) => {
                                for shift in &held {
                                    display.key(*shift, false)?;
                                }
                                display.key(keycode, true)?;
                                for shift in &held {
                                    display.key(*shift, true)?;
                                }
                                Ok(())
                            }
                            _ => display.key(keycode, true),
                        }
                    }
                    DisplayKey::Key(keycode) => {
                        {
                            let mut keyboard = lock(&self.keyboard);
                            if SHIFT_KEYCODES.contains(&keycode)
                                && !keyboard.shift.contains(&keycode)
                            {
                                keyboard.shift.push(keycode);
                            }
                            keyboard.pressed.insert(id, keycode);
                        }
                        display.key(keycode, true)
                    }
                    DisplayKey::Text(text) => text.chars().try_for_each(|c| display.type_char(c)),
                    DisplayKey::Ignore => Ok(()),
                }
            }
            KeyEventKind::Up => {
                let keycode = {
                    let mut keyboard = lock(&self.keyboard);
                    let keycode =
                        keyboard.pressed.remove(&id).or_else(|| {
                            match keys::display_key(input.key.as_deref(), input.code.as_deref()) {
                                DisplayKey::Key(keycode) | DisplayKey::Char { keycode, .. } => {
                                    Some(keycode)
                                }
                                DisplayKey::Text(_) | DisplayKey::Ignore => None,
                            }
                        });
                    if let Some(keycode) = keycode {
                        keyboard.shift.retain(|shift| *shift != keycode);
                    }
                    keycode
                };
                match keycode {
                    Some(keycode) => display.key(keycode, false),
                    None => Ok(()),
                }
            }
        }
    }

    /// Releases every key and button a viewer held (it left or reconnected).
    pub fn release_input(&self) {
        *lock(&self.keyboard) = Keyboard::default();
        if let Some(display) = &self.display {
            display.release_all();
        }
    }

    /// Reads an offered text selection after this viewer accepts it. A stale offer has no text.
    pub async fn accept_page_copy(&self, offer: u32) -> Option<String> {
        self.display.as_ref()?.accept_copy(offer).await
    }

    /// The text selected in a tab (the focused field's selection or the page's), at most
    /// [`CLIPBOARD_MAX_BYTES`]: what the user copied.
    ///
    /// # Errors
    /// Tab or CDP failures.
    pub async fn copy_selection(&self, tab: &TabId) -> Result<String, BrowserError> {
        self.touch();
        let session = self.session(tab).await?;
        let result = self
            .cdp
            .call_session(
                &session,
                "Runtime.evaluate",
                json!({"expression": SELECTION_EXPRESSION, "returnByValue": true}),
            )
            .await?;
        let mut text = result
            .pointer("/result/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        snapshot::truncate_utf8(&mut text, CLIPBOARD_MAX_BYTES);
        Ok(text)
    }

    /// Dispatches keyboard input to a tab, adding the virtual key code Chromium needs for
    /// non-text keys and `\r` text for Enter.
    ///
    /// # Errors
    /// [`BrowserError::InvalidInput`] for oversized fields, invalid modifiers or a `char`
    /// event without text; tab or CDP failures.
    pub async fn dispatch_key(&self, tab: &TabId, input: KeyInput) -> Result<(), BrowserError> {
        self.touch();
        check_len("key", input.key.as_deref(), KEY_FIELD_MAX_BYTES)?;
        check_len("code", input.code.as_deref(), KEY_FIELD_MAX_BYTES)?;
        check_len("text", input.text.as_deref(), KEY_TEXT_MAX_BYTES)?;
        if input.modifiers > 0x0F {
            return Err(BrowserError::InvalidInput(
                "modifiers must be a 4-bit field".into(),
            ));
        }
        if let Some(display) = &self.display {
            // A release always passes: a key held when the answer changed must not stay down.
            if input.event != KeyEventKind::Up && !self.viewer_input_allowed().await {
                return Err(self.input_locked());
            }
            return self.display_key(display, input).await;
        }
        let bit = match input.key.as_deref() {
            Some("Control") => MODIFIER_CTRL,
            Some("Shift") => MODIFIER_SHIFT,
            Some("Alt") => MODIFIER_ALT,
            Some("Meta") => MODIFIER_META,
            _ => 0,
        };
        let held = {
            let mut keyboard = lock(&self.keyboard);
            match input.event {
                KeyEventKind::Down => keyboard.modifiers |= bit,
                KeyEventKind::Up => keyboard.modifiers &= !bit,
                KeyEventKind::Char => {}
            }
            keyboard.modifiers
        };
        let input = KeyInput {
            modifiers: input.modifiers | held | bit,
            ..input
        };
        // Text without a key (IME): a key event carries at most four characters.
        if input.event == KeyEventKind::Char
            && let Some(text) = input.text.as_deref().filter(|t| t.chars().count() > 1)
        {
            let session = self.session(tab).await?;
            let _input = self.input_lock.lock().await;
            self.cdp
                .call_session(&session, "Input.insertText", json!({"text": text}))
                .await?;
            return Ok(());
        }
        let text = match input.event {
            KeyEventKind::Up => None,
            KeyEventKind::Down | KeyEventKind::Char => input
                .text
                .clone()
                .filter(|text| !text.is_empty())
                .or_else(|| keys::implied_text(input.key.as_deref()).map(str::to_owned))
                // A printable key without Ctrl/Meta types its character (viewers send no text).
                .or_else(|| {
                    let printable = input.key.as_deref().filter(|key| {
                        key.chars().count() == 1 && !key.chars().any(char::is_control)
                    });
                    let shortcut = input.modifiers & (MODIFIER_CTRL | MODIFIER_META) != 0;
                    printable.filter(|_| !shortcut).map(str::to_owned)
                }),
        };
        let kind = match (input.event, &text) {
            (KeyEventKind::Down, Some(_)) => "keyDown",
            (KeyEventKind::Down, None) => "rawKeyDown",
            (KeyEventKind::Up, _) => "keyUp",
            (KeyEventKind::Char, Some(_)) => "char",
            (KeyEventKind::Char, None) => {
                return Err(BrowserError::InvalidInput("a char event needs text".into()));
            }
        };
        let mut params = json!({"type": kind, "modifiers": input.modifiers});
        if let Some(key) = &input.key {
            params["key"] = json!(key);
        }
        if let Some(code) = &input.code {
            params["code"] = json!(code);
        }
        if let Some(text) = &text {
            params["text"] = json!(text);
            params["unmodifiedText"] = json!(text);
        }
        if let Some(code) = keys::virtual_key_code(input.key.as_deref(), input.code.as_deref()) {
            params["windowsVirtualKeyCode"] = json!(code);
            params["nativeVirtualKeyCode"] = json!(code);
        }
        let session = self.session(tab).await?;
        let _input = self.input_lock.lock().await;
        self.cdp
            .call_session(&session, "Input.dispatchKeyEvent", params)
            .await?;
        Ok(())
    }

    /// A viewer's paste (SPEC-639): on a display the text becomes the display's CLIPBOARD and
    /// Shift+Insert (the paste key) is pressed, in order with the viewer's other keys, so the
    /// page gets a real paste (typed as key presses when the CLIPBOARD cannot be taken); without
    /// a display it is typed as key presses through CDP. Never through `Input.insertText`,
    /// which terminals ignore. Returns once the paste is in order with the input before it; the
    /// returned [`PasteDelivery`] says how it ended (the page fetched the text, or not within
    /// the paste window), so the caller need not wait for that to take the next input.
    ///
    /// # Errors
    /// [`BrowserError::InvalidInput`] for text over 32 KiB; the input locks;
    /// [`BrowserError::PasteFailed`] when it could not be delivered (also from the delivery,
    /// when the page did not take it).
    pub async fn start_paste(
        &self,
        tab: &TabId,
        text: &str,
    ) -> Result<PasteDelivery, BrowserError> {
        self.touch();
        check_len("text", Some(text), KEY_TEXT_MAX_BYTES)?;
        if text.is_empty() {
            return Ok(Box::pin(async { Ok(()) }));
        }
        let Some(display) = &self.display else {
            let session = self.session(tab).await.map_err(paste_failed)?;
            let _input = self.input_lock.lock().await;
            self.type_keys(&session, text).await.map_err(paste_failed)?;
            return Ok(Box::pin(async { Ok(()) }));
        };
        if !self.viewer_input_allowed().await {
            return Err(self.input_locked());
        }
        let outcome = display
            .queue_paste(Zeroizing::new(text.to_owned()))
            .map_err(paste_failed)?;
        Ok(Box::pin(async move {
            match outcome.await {
                Ok(PasteOutcome::Read | PasteOutcome::Typed) => Ok(()),
                Ok(PasteOutcome::Unread) => Err(BrowserError::PasteFailed(
                    "the page did not take it. Click where the text goes and paste again".into(),
                )),
                Err(error) => Err(paste_failed(error)),
            }
        }))
    }

    /// [`Self::start_paste`] and its delivery.
    ///
    /// # Errors
    /// As [`Self::start_paste`].
    pub async fn dispatch_paste(&self, tab: &TabId, text: &str) -> Result<(), BrowserError> {
        self.start_paste(tab, text).await?.await
    }

    /// Types `text` as real key presses through CDP, so pages that read key events (terminals)
    /// get it: each character a key down carrying its text and a key up; `\n` presses Enter and
    /// `\t` Tab, `\r` and other control characters are left out. Returns how many characters
    /// it typed. The caller holds the input lock.
    async fn type_keys(&self, session: &str, text: &str) -> Result<usize, BrowserError> {
        let mut buffer = [0_u8; 4];
        let mut typed_chars = 0;
        for c in text.chars() {
            let (key, code, typed) = match c {
                '\n' => ("Enter", Some("Enter"), "\r"),
                '\t' => ("Tab", Some("Tab"), "\t"),
                c if c.is_control() => continue,
                c => {
                    let typed: &str = c.encode_utf8(&mut buffer);
                    (typed, None, typed)
                }
            };
            for kind in ["keyDown", "keyUp"] {
                let mut params = json!({"type": kind, "key": key, "modifiers": 0});
                if let Some(code) = code {
                    params["code"] = json!(code);
                }
                if kind == "keyDown" {
                    params["text"] = json!(typed);
                    params["unmodifiedText"] = json!(typed);
                }
                if let Some(virtual_key) = keys::virtual_key_code(Some(key), code) {
                    params["windowsVirtualKeyCode"] = json!(virtual_key);
                    params["nativeVirtualKeyCode"] = json!(virtual_key);
                }
                self.cdp
                    .call_session(session, "Input.dispatchKeyEvent", params)
                    .await?;
            }
            typed_chars += 1;
        }
        Ok(typed_chars)
    }

    /// Applies one viewer WebSocket message; returns the new tab for `open`.
    ///
    /// # Errors
    /// The failure of the underlying operation; map it with [`BrowserError::viewer_code`].
    pub async fn apply_viewer_msg(
        &self,
        message: ViewerClientMsg,
    ) -> Result<Option<TabId>, BrowserError> {
        self.apply_viewer_msg_with_copy(message, None).await
    }

    /// Applies viewer input with an optional recipient for a clipboard offer following a primary click.
    ///
    /// # Errors
    /// The same validation and input failures as [`Self::apply_viewer_msg`].
    pub async fn apply_viewer_msg_with_copy(
        &self,
        message: ViewerClientMsg,
        copy: Option<tokio::sync::oneshot::Sender<u32>>,
    ) -> Result<Option<TabId>, BrowserError> {
        match message {
            ViewerClientMsg::Open { url } => self.open(&url).await.map(Some),
            ViewerClientMsg::Navigate { tab_id, url } => {
                self.navigate(&tab_id, &url).await.map(|()| None)
            }
            ViewerClientMsg::Activate { tab_id } => self.activate(&tab_id).await.map(|()| None),
            ViewerClientMsg::Close { tab_id } => self.close(&tab_id).await.map(|()| None),
            ViewerClientMsg::History { tab_id, delta } => {
                self.history(&tab_id, delta).await.map(|()| None)
            }
            ViewerClientMsg::Reload { tab_id } => self.reload(&tab_id).await.map(|()| None),
            ViewerClientMsg::Mouse {
                tab_id,
                event,
                x,
                y,
                button,
                dx,
                dy,
                modifiers,
            } => {
                let input = MouseInput {
                    event,
                    x,
                    y,
                    button: button.unwrap_or_default(),
                    dx: dx.unwrap_or(0.0),
                    dy: dy.unwrap_or(0.0),
                    modifiers: modifiers.unwrap_or(0) & 0x0F,
                };
                self.dispatch_mouse_with_copy(&tab_id, input, copy)
                    .await
                    .map(|()| None)
            }
            ViewerClientMsg::Key {
                tab_id,
                event,
                key,
                code,
                text,
                modifiers,
            } => {
                let input = KeyInput {
                    event,
                    key,
                    code,
                    text,
                    modifiers: modifiers.unwrap_or(0),
                };
                self.dispatch_key(&tab_id, input).await.map(|()| None)
            }
            ViewerClientMsg::Paste { tab_id, text } => {
                self.dispatch_paste(&tab_id, &text).await.map(|()| None)
            }
            ViewerClientMsg::Viewport { width, height } => {
                self.set_viewport(width, height).await.map(|()| None)
            }
            // Per-connection choices and answers, handled by the viewer connection.
            ViewerClientMsg::View { .. }
            | ViewerClientMsg::Copy { .. }
            | ViewerClientMsg::AcceptPageCopy { .. }
            | ViewerClientMsg::Watch { .. }
            | ViewerClientMsg::Ack { .. }
            | ViewerClientMsg::Keyframe => Ok(None),
            ViewerClientMsg::ClearAction { tab_id } => {
                self.clear_action(&tab_id);
                Ok(None)
            }
        }
    }

    async fn press_enter(&self, session: &str) -> Result<(), BrowserError> {
        for kind in ["keyDown", "keyUp"] {
            let mut params = json!({"type": kind, "key": "Enter", "code": "Enter",
                "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13, "modifiers": 0});
            if kind == "keyDown" {
                params["text"] = json!("\r");
                params["unmodifiedText"] = json!("\r");
            }
            self.cdp
                .call_session(session, "Input.dispatchKeyEvent", params)
                .await?;
        }
        Ok(())
    }

    /// Types `params.text` line by line as real key presses ([`Self::type_keys`]: pages that
    /// read key events, such as terminals, get it; SPEC-639, SPEC-648), pressing Enter for each
    /// `\n`; with `watched`, checks for edits after each line, before its Enter may submit the
    /// form ([`Self::check_edits`]).
    pub(super) async fn type_lines(
        &self,
        session: &str,
        params: &TypeParams,
        watched: Option<&(Document, Vec<Zeroizing<String>>)>,
    ) -> Result<TypeResult, BrowserError> {
        let mut chars = 0;
        for (index, line) in params.text.split('\n').enumerate() {
            if index > 0 {
                self.press_enter(session).await?;
                chars += 1;
            }
            let line = line.strip_suffix('\r').unwrap_or(line);
            if !line.is_empty() {
                let typed = self.type_keys(session, line).await;
                if let Some(watched) = watched {
                    self.check_edits(session, watched).await;
                }
                chars += typed?;
            }
        }
        Ok(TypeResult { chars })
    }
}
