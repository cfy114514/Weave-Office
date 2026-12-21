//! Keep input in platform event order. A frame can contain several complete
//! keystrokes, including repeats of the same key. The widget owns ordinary
//! text, selection and IME state. Take text into a command batch only when
//! the widget would otherwise insert it out of order.

use super::*;
use egui::Event;
use std::mem;

enum Action {
    Command(&'static str),
    Heading(usize),
    Pair(char),
    Text(String),
    Newline,
    ToggleTask,
    ImeKey,
}

#[derive(Default)]
pub(super) struct Batch(Vec<Action>);

impl Batch {
    fn text(&mut self, text: &mut String) {
        if let Some(Action::Text(previous)) = self.0.last_mut() {
            previous.push_str(text);
        } else {
            self.0.push(Action::Text(std::mem::take(text)));
        }
    }

    pub(super) fn apply(self, app: &mut TextApp, ui: &Ui) {
        if self.0.is_empty() {
            return;
        }
        let time = ui.input(|i| i.time);
        for action in self.0 {
            match action {
                Action::Text(text) => {
                    let range = app.selection().range();
                    let selection = Selection::caret(range.start + text.len());
                    app.apply_typing(
                        edit::Edit {
                            range,
                            text,
                            selection,
                        },
                        time,
                    );
                }
                Action::Pair(c) => auto_pair(app, c),
                Action::Newline => {
                    let markdown = app.kind == Kind::Markdown;
                    app.apply(edit::newline(
                        &app.text,
                        app.selection(),
                        markdown,
                        &app.indent,
                    ));
                }
                Action::ToggleTask => toggle_task(app),
                Action::Command(id) => run(app, id, json!({})),
                Action::Heading(level) => run(app, "format.heading", json!({"level":level})),
                Action::ImeKey => {}
            }
        }
        ui.ctx().request_repaint();
    }
}

fn binding(key: Key, m: Modifiers, editable: bool, markdown: bool) -> Option<Action> {
    use Action::Command;
    use Key::*;
    let cmd = Modifiers::COMMAND;
    let shift = Modifiers::SHIFT;
    let alt = Modifiers::ALT;
    let is = |expected| m.matches_exact(expected);
    let action = match key {
        P if is(cmd | shift) => Command("palette.commands"),
        O if is(cmd | alt) => Command("palette.files"),
        F if is(cmd | shift) => Command("edit.searchFolder"),
        F if is(cmd | alt) => Command("edit.replace"),
        F if is(cmd) => Command("edit.find"),
        G if is(cmd | shift) => Command("edit.findPrevious"),
        G if is(cmd) => Command("edit.findNext"),
        F3 if is(shift) => Command("edit.findPrevious"),
        F3 if m.is_none() => Command("edit.findNext"),
        L if is(cmd) => Command("edit.goToLine"),
        _ if !editable => return None,
        Tab if is(shift) => Command("edit.outdent"),
        Tab if m.is_none() => Command("edit.indent"),
        Enter if m.is_none() || is(shift) => Action::Newline,
        Z if is(cmd | shift) => Command("edit.redo"),
        Y if is(cmd) => Command("edit.redo"),
        Z if is(cmd) => Command("edit.undo"),
        Slash if is(cmd) => Command("edit.toggleComment"),
        ArrowDown | ArrowUp if is(alt | shift) => Command("edit.duplicateLine"),
        ArrowUp if is(alt) => Command("edit.moveLineUp"),
        ArrowDown if is(alt) => Command("edit.moveLineDown"),
        K if is(cmd | shift) => Command("edit.deleteLine"),
        _ if !markdown => return None,
        X if is(cmd | shift) => Command("format.strike"),
        H if is(cmd | shift) => Command("format.highlight"),
        B if is(cmd) => Command("format.bold"),
        I if is(cmd) => Command("format.italic"),
        K if is(cmd) => Command("format.link"),
        E if is(cmd) => Command("format.code"),
        Enter if is(cmd) => Action::ToggleTask,
        _ if is(cmd) => Action::Heading(
            [Num0, Num1, Num2, Num3, Num4, Num5, Num6]
                .iter()
                .position(|&k| k == key)?,
        ),
        _ => return None,
    };
    Some(action)
}

fn bracket(text: &str) -> Option<Action> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c @ ('(' | '[' | '{' | '"' | '\'' | '`' | ')' | ']' | '}')), None) => {
            Some(Action::Pair(c))
        }
        _ => None,
    }
}

fn uses_widget(event: &Event) -> bool {
    match event {
        Event::Copy | Event::Cut | Event::Ime(_) | Event::PointerButton { pressed: true, .. } => {
            true
        }
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            matches!(
                key,
                Key::ArrowLeft
                    | Key::ArrowRight
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::Backspace
                    | Key::Delete
                    | Key::Home
                    | Key::End
                    | Key::PageUp
                    | Key::PageDown
            ) || (*key == Key::A && modifiers.command)
                // TextEdit also handles control-key deletion and, on macOS,
                // the native control-key movement bindings.
                || (modifiers.ctrl && matches!(key,
                    Key::H | Key::K | Key::U | Key::W
                    | Key::P | Key::N | Key::B | Key::F | Key::A | Key::E))
        }
        _ => false,
    }
}

/// Most input needs one TextEdit pass. If a command separates two native
/// edits, let the widget process the prefix with its real layout and cursor
/// before applying that command. Only the final pass paints the document.
#[derive(Default)]
pub(super) struct Passes(Vec<Pass>);

#[derive(Default)]
struct Pass {
    events: Vec<Event>,
    commands: Batch,
}

impl Passes {
    pub(super) fn run(
        self,
        app: &mut TextApp,
        ui: &mut Ui,
        show: impl Fn(&mut TextApp, &mut Ui) -> egui::text_edit::TextEditOutput,
    ) {
        for mut pass in self.0 {
            let mut child = ui.new_child(egui::UiBuilder::new());
            child.set_clip_rect(Rect::NOTHING);
            ui.input_mut(|input| mem::swap(&mut input.events, &mut pass.events));
            let output = show(app, &mut child);
            ui.input_mut(|input| mem::swap(&mut input.events, &mut pass.events));
            if output.response.changed() {
                app.changed();
            }
            pass.commands.apply(app, ui);
        }
    }
}

pub(super) fn collect(app: &mut TextApp, ui: &Ui) -> (Passes, Batch) {
    if app.palette.is_some() {
        return Default::default();
    }
    let mut passes = Passes::default();
    let markdown = app.kind == Kind::Markdown;
    let editable =
        !(markdown && app.view == View::Reading) && ui.memory(|m| m.has_focus(app.text_id()));
    let code = editable && !markdown && !app.language.is_plain();
    if !editable {
        // Preedit in a search field must not suppress Return in the document.
        app.cache.composing = false;
    }
    let mut early = Batch::default();
    let mut late = Batch::default();
    ui.input_mut(|input| {
        let mut first_native = input.events.len();
        let mut last_native = 0;
        let mut actions = Vec::new();
        for (index, event) in input.events.iter_mut().enumerate() {
            let action = match event {
                Event::Paste(text) if editable => {
                    // The buffer always uses LF, including pastes from old Mac files.
                    if text.contains('\r') {
                        *text = text.replace("\r\n", "\n").replace('\r', "\n");
                    }
                    // TextEdit normally deletes a selection and inserts separately.
                    // Keep a multiline paste as one replacement so the old separators
                    // are still available when assigning the new rows.
                    (app.history.lines().is_some() && text.contains('\n'))
                        .then(|| Action::Text(mem::take(text)))
                }
                Event::Ime(ime) if editable => {
                    app.cache.composing =
                        matches!(ime, egui::ImeEvent::Preedit { text, .. } if !text.is_empty());
                    None
                }
                Event::Key {
                    key: Key::Enter | Key::Tab,
                    pressed: true,
                    ..
                } if editable && app.cache.composing => Some(Action::ImeKey),
                Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } => binding(*key, *modifiers, editable, markdown),
                Event::Text(text) if code && !app.cache.composing => bracket(text),
                _ => None,
            };
            if editable
                && (matches!(action, Some(Action::ImeKey))
                    || (action.is_none() && uses_widget(event)))
            {
                first_native = first_native.min(index);
                last_native = index;
            }
            if let Some(action) = action {
                actions.push((index, action));
            }
        }
        if actions.is_empty() {
            return;
        }
        // Leave the last stretch of navigation to the painted TextEdit.
        // Commands before it need a prefix pass only if navigation preceded
        // them too. Ordinary typing never clones an event or allocates a pass.
        let early_end = actions
            .iter()
            .rfind(|(i, _)| *i < first_native)
            .map_or(0, |&(i, _)| i + 1);
        let prefix_end = actions
            .iter()
            .rfind(|(i, action)| {
                *i >= first_native && *i < last_native && !matches!(action, Action::ImeKey)
            })
            .map_or(0, |&(i, _)| i + 1);
        let late_start = actions
            .iter()
            .find(|(i, _)| *i > last_native && *i >= first_native)
            .map_or(input.events.len(), |&(i, _)| i);

        let mut commands = actions.into_iter().peekable();
        let mut prefix = Pass::default();
        let mut position = 0;
        input.events.retain_mut(|event| {
            let index = position;
            position += 1;
            let action = commands.next_if(|(i, _)| *i == index).map(|(_, a)| a);
            if matches!(action, Some(Action::ImeKey)) {
                return false;
            }
            let target = if index < early_end {
                &mut early
            } else if index < prefix_end {
                if action.is_none() {
                    let native = uses_widget(event);
                    if native && !prefix.commands.0.is_empty() {
                        passes.0.push(mem::take(&mut prefix));
                    }
                    if native
                        || (prefix.commands.0.is_empty()
                            && matches!(event, Event::Text(_) | Event::Paste(_)))
                    {
                        // retain_mut drops the placeholder immediately. Move
                        // the original event, including any large paste.
                        prefix.events.push(mem::replace(event, Event::PointerGone));
                        return false;
                    }
                }
                &mut prefix.commands
            } else if index >= late_start {
                &mut late
            } else {
                return true;
            };
            if let Some(action) = action {
                target.0.push(action);
                return false;
            }
            if !editable {
                return true;
            }
            match event {
                Event::Text(text) if !text.is_empty() && text != "\n" && text != "\r" => {
                    target.text(text)
                }
                Event::Paste(text) if !text.is_empty() => target.text(text),
                _ => return true,
            }
            false
        });
        if !prefix.commands.0.is_empty() {
            passes.0.push(prefix);
        }
    });
    early.apply(app, ui);
    (passes, late)
}

fn toggle_task(app: &mut TextApp) {
    let selection = app.selection();
    let start = edit::line_start(&app.text, selection.head);
    let line = &app.text[start..edit::line_end(&app.text, selection.head)];
    let indent = line.len() - line.trim_start().len();
    let rest = &line[indent..];
    let marker = ["- [", "* [", "+ ["]
        .iter()
        .find(|p| rest.starts_with(**p))
        .map(|_| start + indent + 2);
    match marker.and_then(|m| edit::toggle_task(&app.text, m)) {
        Some(mut toggle) => {
            toggle.selection = selection;
            app.apply(toggle);
        }
        None => run(app, "format.task", json!({})),
    }
}

fn auto_pair(app: &mut TextApp, c: char) {
    let selection = app.selection();
    let range = selection.range();
    let next = app.text[range.end..].chars().next();
    let close = match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        other => other,
    };
    // Typing a closer that is already there steps over it.
    if matches!(c, ')' | ']' | '}' | '"' | '\'' | '`') && range.is_empty() && next == Some(c) {
        app.select(Selection::caret(range.end + c.len_utf8()));
        return;
    }
    let opener = matches!(c, '(' | '[' | '{' | '"' | '\'' | '`');
    let before = app.text[..range.start].chars().next_back();
    let quote_inside_word =
        matches!(c, '"' | '\'' | '`') && before.is_some_and(|b| b.is_alphanumeric());
    let next_is_word = next.is_some_and(|n| n.is_alphanumeric() || n == '_');
    let edit = if opener && !range.is_empty() {
        let inner = app.text[range.clone()].to_owned();
        let start = range.start + 1;
        edit::Edit {
            range: range.clone(),
            text: format!("{c}{inner}{close}"),
            selection: Selection::new(start, start + inner.len()),
        }
    } else if opener && !quote_inside_word && !next_is_word {
        edit::Edit {
            range: range.clone(),
            text: format!("{c}{close}"),
            selection: Selection::caret(range.start + 1),
        }
    } else {
        edit::Edit {
            range: range.clone(),
            text: c.to_string(),
            selection: Selection::caret(range.start + c.len_utf8()),
        }
    };
    app.apply(edit);
}
