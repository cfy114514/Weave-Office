//! Timed inline edits on an HTML paragraph interleaving text and links,
//! as in a pasted index or list of citations. Parsing and checks are untimed.
//! cargo run --locked --release -p weave-rich-editor --example format_perf -- 3000

use serde_json::json;
use std::{fmt::Write, time::Instant};
use weave_rich_editor::RichApp;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count = std::env::args()
        .nth(1)
        .map_or(Ok(3000), |v| v.parse::<usize>())?;
    assert!(count > 0);
    let mut article = String::from("<p>");
    for n in 1..=count {
        write!(article, "参考 {n} <a href=\"#ref-{n}\">Chapter {n}</a>")?;
    }
    article.push_str("</p>");
    let mut app = RichApp::from_bytes("references.html", article.as_bytes())?;
    app.select_all();
    let expected = app.copy_selection().expect("selection").1;
    let start = Instant::now();
    app.command("format.color", json!({"value":"#004488"}))?;
    let set_ms = start.elapsed().as_secs_f64() * 1000.0;
    let styled = app.text().to_owned();
    assert_eq!(styled.matches("color: #004488").count(), count * 2);
    assert_eq!(styled.matches("<a href=").count(), count);
    assert_eq!(app.copy_selection().unwrap().1, expected);
    let start = Instant::now();
    app.command("format.clear", json!({}))?;
    let clear_ms = start.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(app.text(), article);
    assert_eq!(app.copy_selection().unwrap().1, expected);
    app.command("edit.undo", json!({}))?;
    assert_eq!(app.text(), styled);
    app.command("edit.redo", json!({}))?;
    assert_eq!(app.text(), article);
    assert_eq!(app.copy_selection().unwrap().1, expected);
    println!(
        "{}",
        json!({
            "links":count, "set_ms":set_ms, "clear_ms":clear_ms,
            "html_bytes":article.len(), "text_bytes":expected.len()
        })
    );
    Ok(())
}
