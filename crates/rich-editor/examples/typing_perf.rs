//! Round-trip a keystroke and Backspace with design-view paint on each change.
//! Initial parsing and layout are outside the timer. See scripts/bench-rich.py.
use egui::{Context, Pos2, RawInput, Rect, vec2};
use std::{fmt::Write, hint::black_box, time::Instant};
use weave_rich_editor::{RichApp, Selection, edit::Pos};

fn frame(app: &mut RichApp, ctx: &Context) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
        focused: true,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| app.hosted_ui(ui));
    assert!(!black_box(output.shapes).is_empty());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count = std::env::args()
        .nth(1)
        .map_or(Ok(1500), |s| s.parse::<usize>())?;
    assert!(count >= 2);
    let mut article = String::from("<html><body>");
    for i in 1..=count {
        write!(
            article,
            "<p>Line {i} <strong>中文 {i}</strong> &amp; Weave.</p>"
        )?;
    }
    article.push_str("</body></html>");
    let expected = article.replacen("中文 2", "中好文 2", 1);
    let mut app = RichApp::from_bytes("typing.html", article.as_bytes())?;
    let ctx = Context::default();
    for _ in 0..4 {
        frame(&mut app, &ctx);
    }
    let doc = app.document();
    let node = (0..doc.nodes.len())
        .find(|&i| doc.text(i) == Some("中文 2"))
        .unwrap();
    let start = Pos::new(node, "中".len());
    app.set_selection(Some(Selection::caret(start)));
    let mut insert_ms = Vec::new();
    let mut delete_ms = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        app.type_text("好");
        frame(&mut app, &ctx);
        insert_ms.push(t.elapsed().as_secs_f64() * 1000.);
        assert_eq!(app.text(), expected);
        assert_eq!(
            app.selection(),
            Some(Selection::caret(Pos::new(node, "中好".len())))
        );
        let t = Instant::now();
        app.delete(false);
        frame(&mut app, &ctx);
        delete_ms.push(t.elapsed().as_secs_f64() * 1000.);
        assert_eq!(app.selection(), Some(Selection::caret(start)));
        assert_eq!(app.text(), article);
        assert!(!app.dirty());
    }
    println!(
        "{}",
        serde_json::json!({"paragraphs":count,"insert_ms":insert_ms,
        "delete_ms":delete_ms,"html_bytes":article.len(),"text_bytes":"好".len()})
    );
    Ok(())
}
