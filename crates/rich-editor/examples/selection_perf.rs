//! Time a real design-view pass with an HTML selection and the separate
//! clipboard conversion. Fixture creation, parsing and first layout are not timed.
//! Arguments: paragraph count, then number of redraws (0 skips UI for large copy tests).
//! cargo run --locked --release -p weave-rich-editor --example selection_perf

use egui::{Color32, Context, Pos2, RawInput, Rect, Shape, vec2};
use std::{fmt::Write, hint::black_box, time::Instant};
use weave_rich_editor::{RichApp, View};

fn frame(app: &mut RichApp, ctx: &Context) -> usize {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
        focused: true,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| app.hosted_ui(ui));
    let colors = [
        Color32::from_rgba_unmultiplied(40, 120, 255, 70),
        Color32::from_rgba_unmultiplied(120, 120, 120, 50),
    ];
    output.shapes.iter().filter(|s|matches!(&s.shape,Shape::Rect(r) if colors.contains(&r.fill) && s.clip_rect.intersects(r.rect))).count()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    let paragraphs = args.get(1).map_or(Ok(1500), |s| s.parse::<usize>())?;
    let frames = args.get(2).map_or(Ok(3), |s| s.parse::<usize>())?;
    assert!(paragraphs >= 2);
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("article.html");
    let mut article = String::from("<html><body>");
    for i in 1..=paragraphs {
        write!(
            article,
            "<p>Paragraph {i} • 中英混排 <strong>sample {i}</strong> — wrapped lines &amp; styled text. End {i}.</p>"
        )?;
    }
    article.push_str("</body></html>");
    std::fs::write(&path, &article)?;
    let mut app = RichApp::open(&path)?;
    assert_eq!(app.view(), View::Design);
    let ctx = Context::default();
    if frames > 0 {
        for _ in 0..4 {
            assert_eq!(frame(&mut app, &ctx), 0);
        }
    }
    let mut highlighted = 0;
    let mut first = None;
    let mut times = Vec::new();
    let t = Instant::now();
    app.select_all();
    if frames > 0 {
        highlighted = frame(&mut app, &ctx);
        first = Some(t.elapsed().as_secs_f64() * 1000.0);
        assert!(highlighted > 0);
        for _ in 0..frames {
            let t = Instant::now();
            let visible = black_box(frame(&mut app, &ctx));
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(visible, highlighted);
        }
    }
    let t = Instant::now();
    let (html, text) = black_box(app.copy_selection().expect("active selection"));
    let copy_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(text.lines().count(), paragraphs);
    for (i, line) in (1..=paragraphs).zip(text.lines()) {
        assert_eq!(
            line,
            format!("Paragraph {i} • 中英混排 sample {i} — wrapped lines & styled text. End {i}.")
        );
    }
    assert!(
        html == article[12..article.len() - 14],
        "copied markup changed"
    );
    let t = Instant::now();
    app.type_text("replacement");
    let replace_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert!(app.text().contains("replacement") && !app.text().contains("Paragraph"));
    app.command("edit.undo", serde_json::json!({})).unwrap();
    assert_eq!(app.text(), article);
    println!(
        "{}",
        serde_json::json!({
            "paragraphs":paragraphs,"select_and_paint_ms":first,"replace_ms":replace_ms,"frames_ms":times,"visible_highlights":highlighted,
            "copy_ms":copy_ms,"html_bytes":html.len(),"text_bytes":text.len()
        })
    );
    Ok(())
}
