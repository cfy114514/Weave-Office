//! Copy a backward selection spanning three runs in a late paragraph.
//! Parsing, initial lookup, and setting the selection are outside the timer.
//! cargo run --release --locked -p weave-rich-editor --example fragment_perf -- 12000
use serde_json::json;
use std::{fmt::Write, hint::black_box, time::Instant};
use weave_rich_editor::{RichApp, Selection, edit::Pos};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count: usize = std::env::args().nth(1).map_or(Ok(12000), |v| v.parse())?;
    assert!(count >= 2);
    let mut article = String::from("<html><body>");
    for n in 1..=count {
        write!(
            article,
            "<p>Paragraph {n} <strong>起点{n}中英</strong> + <a href=\"#ref-{n}\">Weave {n} 终点</a> after</p>"
        )?;
    }
    article.push_str("</body></html>");
    let mut app = RichApp::from_bytes("report.html", article.as_bytes())?;
    let doc = app.document();
    let target = count - 1;
    let find = |text: &str| {
        (0..doc.nodes.len())
            .find(|&id| doc.text(id) == Some(text))
            .unwrap()
    };
    let left = format!("起点{target}");
    let right = format!("Weave {target}");
    let a = Pos::new(find(&format!("{left}中英")), left.len());
    let b = Pos::new(find(&format!("{right} 终点")), right.len());
    app.set_selection(Some(Selection {
        anchor: b,
        focus: a,
    }));
    let html = format!("<strong>中英</strong> + <a href=\"#ref-{target}\">{right}</a>");
    let plain = format!("中英 + {right}");
    let mut elapsed = 0.0;
    const COPIES: usize = 6;
    for _ in 0..COPIES {
        let start = Instant::now();
        let (markup, text) = black_box(app.copy_selection().unwrap());
        elapsed += start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            (markup.as_str(), text.as_str()),
            (html.as_str(), plain.as_str())
        );
    }
    assert_eq!(app.text(), article);
    println!(
        "{}",
        json!({
            "paragraphs":count, "copies":COPIES, "copy_ms":elapsed / COPIES as f64,
            "html_bytes":html.len(),"text_bytes":plain.len()
        })
    );
    Ok(())
}
