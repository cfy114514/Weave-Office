//! Keep input in platform event order. A frame can contain several complete
//! keystrokes, including repeats of the same key. The widget owns ordinary
//! text, selection and IME state. Take text into a command batch only when
//! the widget would otherwise insert it out of order.

use super::*;
use egui::Event;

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
        }
        _ => false,
    }
}

// A single widget pass owns navigation, deletion and IME composition. Apply
// commands before this span immediately, and use the widget's updated caret
// for commands following it. Keep ordinary edits between two widget events
// inside TextEdit, where their order is already correct.
pub(super) fn collect(app: &mut TextApp, ui: &Ui) -> Batch {
    if app.palette.is_some() {
        return Batch::default();
    }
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
        for (index, event) in input.events.iter().enumerate() {
            let action = match event {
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
        // Text between these two positions is already in the right place
        // for TextEdit. A normal frame never moves or clones its strings.
        let early_end = actions
            .iter()
            .rfind(|(i, _)| *i < first_native)
            .map_or(0, |&(i, _)| i);
        let late_start = actions
            .iter()
            .find(|(i, _)| *i > last_native && *i >= first_native)
            .map_or(input.events.len(), |&(i, _)| i);
        let mut actions = actions.into_iter().peekable();
        let mut position = 0;
        input.events.retain_mut(|event| {
            let index = position;
            position += 1;
            let target = if index < first_native {
                &mut early
            } else {
                &mut late
            };
            if let Some((_, action)) = actions.next_if(|(i, _)| *i == index) {
                if matches!(action, Action::ImeKey) {
                    return false;
                }
                if index >= first_native
                    && index <= last_native
                    && matches!(
                        action,
                        Action::Newline
                            | Action::Pair(_)
                            | Action::Command("edit.indent" | "edit.outdent")
                    )
                {
                    return true;
                }
                target.0.push(action);
                return false;
            }
            if editable && (index < early_end || index > late_start) {
                match event {
                    Event::Text(text) if !text.is_empty() && text != "\n" && text != "\r" => {
                        target.text(text)
                    }
                    Event::Paste(text) if !text.is_empty() => target.text(text),
                    _ => return true,
                }
                return false;
            }
            true
        });
    });
    early.apply(app, ui);
    late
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
