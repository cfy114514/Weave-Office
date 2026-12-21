//! Send real egui events to the focused text editor. A key repeat or a busy
//! window can deliver several complete keystrokes in the same frame.
use super::*;

fn replay(
    kind: Kind,
    name: &str,
    initial: &str,
    events: Vec<egui::Event>,
) -> (TextApp, egui::Context) {
    let mut app = TextApp::from_bytes(kind, name, initial.as_bytes()).unwrap();
    let ctx = egui::Context::default();
    app.select(Selection::caret(initial.len()));
    for _ in 0..3 {
        frame(&mut app, &ctx, 900.0, vec![]).drop_without_applying_deltas();
    }
    frame(&mut app, &ctx, 900.0, events).drop_without_applying_deltas();
    (app, ctx)
}

fn typed(text: &str) -> egui::Event {
    egui::Event::Text(text.into())
}

#[test]
fn mixed_native_deletion_and_undo_keep_later_typing() {
    let (app, _) = replay(
        Kind::PlainText,
        "a.txt",
        "A你🙂",
        vec![
            shortcut(Key::H, Modifiers::CTRL),
            shortcut(Key::Z, Modifiers::COMMAND),
            typed("甲"),
            shortcut(Key::ArrowLeft, Modifiers::NONE),
            typed("乙"),
        ],
    );
    assert_eq!(app.text(), "A你🙂乙甲");
    assert_eq!(app.selection(), Selection::caret("A你🙂乙".len()));
}

#[test]
fn text_and_repeated_enters_keep_every_character_in_order() {
    let enter = shortcut(Key::Enter, Modifiers::NONE);
    let events = vec![
        typed("n"),
        typed("e"),
        typed("w"),
        enter.clone(),
        typed("中文"),
        enter.clone(),
        enter,
        typed("end"),
    ];
    let (mut app, ctx) = replay(Kind::PlainText, "a.txt", "start\n", events);
    assert_eq!(app.text(), "start\nnew\n中文\n\nend");
    assert_eq!(app.selection(), Selection::caret(app.text().len()));
    assert_eq!(app.recovery_snapshot()().unwrap(), app.text().as_bytes());
    let undo = shortcut(Key::Z, Modifiers::COMMAND);
    frame(&mut app, &ctx, 900.0, vec![undo.clone(), undo]).drop_without_applying_deltas();
    assert_eq!(app.text(), "start\nnew\n中文\n");
    let redo = shortcut(Key::Y, Modifiers::COMMAND);
    frame(&mut app, &ctx, 900.0, vec![redo.clone(), redo]).drop_without_applying_deltas();
    assert_eq!(app.text(), "start\nnew\n中文\n\nend");
}

#[test]
fn pairs_tabs_and_markdown_lists_use_the_live_caret() {
    let enter = shortcut(Key::Enter, Modifiers::NONE);
    let (code, _) = replay(
        Kind::PlainText,
        "a.rs",
        "",
        vec![
            typed("f"),
            typed("n"),
            typed(" "),
            typed("f"),
            typed("("),
            typed("x"),
            typed(")"),
            typed(";"),
        ],
    );
    assert_eq!(code.text(), "fn f(x);");
    let (list, _) = replay(
        Kind::Markdown,
        "a.md",
        "- ",
        vec![
            typed("甲"),
            enter.clone(),
            typed("乙"),
            enter.clone(),
            enter.clone(),
            typed("完"),
        ],
    );
    assert_eq!(list.text(), "- 甲\n- 乙\n完");
    let (plain, _) = replay(
        Kind::PlainText,
        "a.txt",
        "",
        vec![
            typed("a"),
            shortcut(Key::Tab, Modifiers::NONE),
            typed("b"),
            enter,
            egui::Event::Paste("third\nfourth".into()),
            shortcut(Key::Enter, Modifiers::SHIFT),
        ],
    );
    let indent = if plain.indent == "\t" {
        "\t".to_string()
    } else {
        " ".repeat(plain.indent.len() - 1)
    };
    assert_eq!(plain.text(), format!("a{indent}b\nthird\nfourth\n"));
}

#[test]
fn input_does_not_depend_on_where_a_frame_ends() {
    let enter = shortcut(Key::Enter, Modifiers::NONE);
    let events = [
        typed("f"),
        typed("("),
        typed("测试"),
        typed(")"),
        typed(";"),
        enter.clone(),
        typed("g"),
        enter.clone(),
        enter.clone(),
        typed("end"),
    ];
    for cut in 0..=events.len() {
        let (mut app, ctx) = replay(Kind::PlainText, "a.rs", "", events[..cut].to_vec());
        frame(&mut app, &ctx, 900.0, events[cut..].to_vec()).drop_without_applying_deltas();
        assert_eq!(app.text(), "f(测试);\ng\n\nend", "frame split at {cut}");
        assert_eq!(app.selection(), Selection::caret(app.text().len()));
    }
    // The frame ends with no modifiers. Only the first Enter toggles the task.
    let (app, _) = replay(
        Kind::Markdown,
        "a.md",
        "- [ ] ",
        vec![
            typed("甲"),
            shortcut(Key::Enter, Modifiers::COMMAND),
            enter,
            typed("乙"),
        ],
    );
    assert_eq!(app.text(), "- [x] 甲\n- [ ] 乙");
}

#[test]
fn cursor_input_and_ime_go_through_the_text_widget() {
    let enter = shortcut(Key::Enter, Modifiers::NONE);
    let (plain, _) = replay(
        Kind::PlainText,
        "a.txt",
        "abc",
        vec![
            shortcut(Key::ArrowLeft, Modifiers::NONE),
            typed("好"),
            enter.clone(),
            typed("x"),
        ],
    );
    assert_eq!(plain.text(), "ab好\nxc");
    let (plain, _) = replay(
        Kind::PlainText,
        "a.txt",
        "abc",
        vec![
            shortcut(Key::Backspace, Modifiers::NONE),
            enter.clone(),
            typed("d"),
        ],
    );
    assert_eq!(plain.text(), "ab\nd");
    let (ime, _) = replay(
        Kind::PlainText,
        "a.txt",
        "",
        vec![
            egui::Event::Ime(egui::ImeEvent::Preedit {
                text: "zhong".into(),
                active_range_chars: None,
            }),
            enter.clone(),
            egui::Event::Ime(egui::ImeEvent::Commit("中".into())),
            enter,
            typed("文"),
        ],
    );
    assert_eq!(ime.text(), "中\n文");
}

/// The entries are keystrokes, not the resulting text. Exercise native
/// selection, deletion and layout on both sides of editor commands.
#[test]
fn mixed_edits_match_one_keystroke_per_frame() {
    const CASES: &[(&str, &str, &[&str])] = &[
        ("a.txt", "abc", &["Left", "x", "Enter", "汉", "Enter", "文"]),
        ("a.txt", "abc", &["xx", "Enter", "Enter", "Backspace", "yz"]),
        ("a.txt", "abc", &["x", "Enter", "Undo", "y"]),
        (
            "a.txt",
            "abc",
            &["Backspace", "Enter", "y", "Backspace", "z"],
        ),
        (
            "a.txt",
            "abc",
            &["Backspace", "Delete", "Enter", "Enter", "x"],
        ),
        ("a.txt", "abc", &["Left", "Enter", "Paste", "Right"]),
        ("a.txt", "abc", &["Left", "Enter", "Right", "ab"]),
        ("a.txt", "abc", &["x", "Paste", "Enter", "Left"]),
        ("a.txt", "abc", &["Left", "Tab", "Right", "x"]),
        ("a.txt", "abc", &["SelectAll", "Enter", "SelectAll"]),
        ("a.txt", "abc", &["SelectAll", "Backspace", "Enter", "hi"]),
        ("a.txt", "abc", &["Left", "x", "Undo", "Right", "yz"]),
        ("a.txt", "abc", &["Backspace", "Undo", "y", "Delete"]),
        ("a.txt", "abc", &["Left", "Enter", "Tab", "Right", "x"]),
        ("a.txt", "abc", &["Enter", "Left", "Backspace", "z"]),
        ("a.rs", "abc", &["(a", "Backspace", "b);"]),
        ("a.rs", "abc", &["(x", "Backspace", "yz)"]),
        ("a.rs", "fn ", &["f(x", "Enter", ");"]),
        ("a.rs", "abc", &["()", "Left", "Backspace", "Z"]),
        ("a.rs", "fn ", &["f(x)", "Left", "Backspace", "z", "Right"]),
        ("a.rs", "abc", &["Backspace", "(x)", "Backspace"]),
        ("a.rs", "abc", &["Left", "x(y)", "Right"]),
        ("a.rs", "abc", &["Left", "x(y)", "Right", "a"]),
        ("a.rs", "abc", &["Backspace", "(", "Backspace", "x"]),
        ("a.rs", "fn", &["(好)", "Enter", "Left", "Tab", "x"]),
        (
            "a.md",
            "- 甲",
            &["Backspace", "乙", "Enter", "丙", "Backspace", "丁"],
        ),
        ("a.md", "- 甲", &["Left", "Enter", "Right"]),
        ("a.md", "- 甲", &["Enter", "Backspace", "abc", "Enter"]),
        ("a.md", "- 甲", &["Backspace", "乙", "Enter", "丙"]),
        ("a.md", "- 甲", &["Left", "Bold", "Right"]),
        (
            "a.md",
            "# hi",
            &["Enter", "你好", "Backspace", "Enter", "Backspace"],
        ),
        ("a.md", "## Hi", &["Enter", "### yyyy", "Enter"]),
        (
            "a.md",
            "- abc",
            &["Left", "Tab", "Backspace", "Right", "aa"],
        ),
        ("a.md", "- abc", &["Left", "Enter", "xy", "End"]),
        ("a.md", "- abc", &["SelectAll", "Enter", "Paste"]),
        ("a.txt", "abc", &["abc", "Undo", "Backspace"]),
        (
            "a.txt",
            "abc",
            &["xx", "Left", "Enter", "Undo", "Right", "ab"],
        ),
        (
            "a.txt",
            "abc",
            &["Enter", "xy", "Enter", "Left", "Undo", "Enter"],
        ),
        ("a.txt", "abc", &["Left", "Undo", "Backspace"]),
        (
            "a.txt",
            "abc",
            &["Paste", "Enter", "Backspace", "Right", "y"],
        ),
    ];
    for &(name, initial, keys) in CASES {
        let kind = if name.ends_with(".md") {
            Kind::Markdown
        } else {
            Kind::PlainText
        };
        let mut events = Vec::new();
        for &key in keys {
            let simple = |key| shortcut(key, Modifiers::NONE);
            let command = |key| shortcut(key, Modifiers::COMMAND);
            let event = match key {
                "Left" => simple(Key::ArrowLeft),
                "Right" => simple(Key::ArrowRight),
                "Backspace" => simple(Key::Backspace),
                "Delete" => simple(Key::Delete),
                "Enter" => simple(Key::Enter),
                "Tab" => simple(Key::Tab),
                "End" => simple(Key::End),
                "SelectAll" => command(Key::A),
                "Bold" => command(Key::B),
                "Undo" => command(Key::Z),
                "Paste" => egui::Event::Paste("new\ntext".into()),
                text => {
                    events.extend(text.chars().map(|ch| egui::Event::Text(ch.to_string())));
                    continue;
                }
            };
            events.push(event);
        }
        let (batch, _) = replay(kind, name, initial, events.clone());
        let (mut individual, ctx) = replay(kind, name, initial, Vec::new());
        for event in events {
            frame(&mut individual, &ctx, 900.0, vec![event]).drop_without_applying_deltas();
        }
        assert_eq!(batch.text(), individual.text(), "{name} {keys:?}");
        assert_eq!(batch.selection(), individual.selection(), "{name} {keys:?}");
    }
}

#[test]
fn deleting_one_selected_line_preserves_the_mixed_utf16_suffix() {
    let utf16 = |text: &str| -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    };
    let original = utf16("甲\r\nB\nC\rD\r\nend");
    let expected = utf16("甲\r\nC\rD\r\nend");
    let keys = [
        (Key::Home, Modifiers::COMMAND | Modifiers::CTRL),
        (Key::ArrowDown, Modifiers::NONE),
        (Key::Home, Modifiers::NONE),
        (Key::ArrowDown, Modifiers::SHIFT),
        (Key::Delete, Modifiers::NONE),
    ];
    // Every partition of these five keys into consecutive frames.
    for boundaries in 0..16 {
        let mut app = TextApp::from_bytes(Kind::PlainText, "a.txt", &original).unwrap();
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        app.select(Selection::caret(app.text().len()));
        for _ in 0..3 {
            frame(&mut app, &ctx, 900.0, vec![]).drop_without_applying_deltas();
        }
        let mut events = Vec::new();
        for (index, (key, modifiers)) in keys.into_iter().enumerate() {
            events.push(shortcut(key, modifiers));
            if boundaries & (1 << index) != 0 || index == keys.len() - 1 {
                frame(&mut app, &ctx, 900.0, std::mem::take(&mut events))
                    .drop_without_applying_deltas();
            }
        }
        assert_eq!(
            app.text(),
            "甲\nC\nD\nend",
            "frame boundaries {boundaries:b}"
        );
        assert_eq!(app.recovery_snapshot()().unwrap(), expected);
        app.save_with(std::path::Path::new("a.txt"), |_, bytes| {
            assert_eq!(bytes, expected);
            Ok(())
        })
        .unwrap();
        assert!(app.undo(false));
        assert_eq!(
            app.bytes().unwrap(),
            original,
            "frame boundaries {boundaries:b}"
        );
        let draft = app.recovery_snapshot();
        assert!(app.undo(true));
        assert_eq!(app.bytes().unwrap(), expected);
        assert!(!app.dirty());
        assert_eq!(draft().unwrap(), original);
    }
}

#[test]
fn pasting_over_a_mixed_selection_keeps_each_replaced_rows_own_separator() {
    for (paste, expected) in [
        ("B\nC\n", "A\r\nB\nC\rD\r\nend"),
        ("M\nN\n", "A\r\nM\nN\rD\r\nend"),
        ("M\rN\r\n", "A\r\nM\nN\rD\r\nend"),
        ("M\nN\nO\n", "A\r\nM\nN\rO\rD\r\nend"),
    ] {
        let original = "A\r\nB\nC\rD\r\nend";
        let (mut app, ctx) = replay(Kind::PlainText, "a.txt", original, vec![]);
        app.select(Selection::new(2, 6));
        frame(
            &mut app,
            &ctx,
            900.0,
            vec![egui::Event::Paste(paste.into())],
        )
        .drop_without_applying_deltas();
        assert_eq!(app.bytes().unwrap(), expected.as_bytes(), "{paste:?}");
        assert_eq!(app.dirty(), original != expected);
        assert_eq!(app.undo_redo_available().0, original != expected);
        if app.dirty() {
            assert!(app.undo(false));
            assert_eq!(app.bytes().unwrap(), original.as_bytes());
            assert!(app.undo(true));
            assert_eq!(app.bytes().unwrap(), expected.as_bytes());
        }
    }
}
