//! Reproducible, headless workloads. Run with
//! `cargo run --release -p weave-text-editor --example editor_perf --locked`.
//! Measures application work on the CPU, excluding file I/O, GPU rendering and startup.

use std::hint::black_box;
use std::time::{Duration, Instant};
use weave_text_editor::{Kind, TextApp, edit};

fn median(name: &str, mut run: impl FnMut()) {
    // Warm up fonts, layouts, and the allocator. Batch quick operations to keep
    // clock precision from dominating the results.
    for _ in 0..4 {
        run();
    }
    let mut samples = [0.0; 9];
    for sample in &mut samples {
        let mut n = 0;
        let start = Instant::now();
        loop {
            for _ in 0..(n + 1) {
                run();
            }
            n = 2 * n + 1;
            if start.elapsed() >= Duration::from_millis(15) {
                break;
            }
        }
        *sample = start.elapsed().as_secs_f64() * 1e6 / f64::from(n);
    }
    samples.sort_by(f64::total_cmp);
    println!("{name:38} {:>11.3} us", samples[samples.len() / 2]);
}

fn search(name: &str, body: &str, query: &str, expected: usize) {
    median(name, || {
        let found = edit::find_all(black_box(body), black_box(query), false, false);
        assert_eq!(black_box(found).len(), expected);
    });
}

fn frame(name: &str, body: &str, kind: Kind, file: &str) {
    let mut app = TextApp::from_bytes(kind, file, body.as_bytes()).unwrap();
    let ctx = egui::Context::default();
    if file == "outline.md" {
        ctx.run_ui(Default::default(), |ui| app.hosted_ui(ui))
            .drop_without_applying_deltas();
        app.command("view.outline", serde_json::json!({"value":true}))
            .unwrap();
    }
    median(name, || {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1024.0, 768.0),
            )),
            focused: true,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.hosted_ui(ui));
        assert!(!output.shapes.is_empty());
        let visible_label = match file {
            "items.md" => Some("Status"),
            "outline.md" => Some("Heading 2"),
            _ => None,
        };
        if let Some(label) = visible_label {
            assert!(
                output.shapes.iter().any(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == label)
                )
            );
        }
        black_box(output).drop_without_applying_deltas();
    });
    assert_eq!(app.text(), body);
}

fn edit_frame() {
    let code: String = (0..1_500)
        .map(|i| format!("let number_{i} = {i};\n"))
        .collect();
    let mut app = TextApp::from_bytes(Kind::PlainText, "numbers.rs", code.as_bytes()).unwrap();
    let ctx = egui::Context::default();
    let mut next = 'a';
    // Each edit follows an idle frame so this also exercises the lifetime
    // of egui's per-paragraph font/layout cache on non-repeating source.
    median("edit + idle / 1500 distinct lines", || {
        app.apply(edit::Edit {
            range: 4..5,
            text: next.to_string(),
            selection: edit::Selection::caret(5),
        });
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024.0, 768.0),
                )),
                focused: true,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| app.hosted_ui(ui));
            assert!(output.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == app.text())
            ));
            black_box(output).drop_without_applying_deltas();
        }
        assert_eq!(app.text().as_bytes()[4], next as u8);
        next = if next == 'a' { 'b' } else { 'a' };
    });
}

fn main() {
    let code = "fn add(a: i32, b: i32) -> i32 { a + b }\n".repeat(24_000);
    search("find / ASCII source", &code, "ADD(", 24_000);
    search(
        "find / mixed languages",
        &"项目 No. 12, Straße, 周报\n".repeat(32_000),
        "straße",
        32_000,
    );
    search(
        "find / repeated prefix",
        &"a".repeat(32_768),
        &format!("{}b", "a".repeat(64)),
        0,
    );
    let app = TextApp::from_bytes(Kind::PlainText, "app.rs", code.as_bytes()).unwrap();
    median("clean tab / dirty check", || {
        assert!(!black_box(&app).dirty());
    });
    let mut app = app;
    median("toggle word wrap / 24k lines", || {
        app.command("view.wrap", serde_json::Value::Null).unwrap();
    });
    median("append + undo / 24k lines", || {
        let end = code.len();
        app.apply(edit::Edit {
            range: end..end,
            text: "!".into(),
            selection: edit::Selection::caret(end + 1),
        });
        assert!(app.dirty());
        app.command("edit.undo", serde_json::Value::Null).unwrap();
        assert!(!app.dirty());
    });
    assert_eq!(app.text(), code);
    edit_frame();
    frame(
        "redraw / 3000 lines of code",
        &"let name = \"Weave\";\n".repeat(3_000),
        Kind::PlainText,
        "app.rs",
    );
    frame(
        "redraw / 2000 task boxes",
        &"- [ ] **Review** report\n".repeat(2_000),
        Kind::Markdown,
        "notes.md",
    );
    let table = format!(
        "# Overview\n\n| Name | Status |\n| --- | --- |\n{}",
        "| 项目 | **Pending** |\n".repeat(1_000)
    );
    frame(
        "redraw / 1000 table rows",
        &table,
        Kind::Markdown,
        "items.md",
    );
    let outline: String = (0..2_000).map(|i| format!("## Heading {i}\n")).collect();
    frame(
        "redraw / 2000 headings + outline",
        &outline,
        Kind::Markdown,
        "outline.md",
    );
}
