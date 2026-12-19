//! Measure the first design frame of an HTML article with forty local images.
//! Run with `cargo run --locked --release -p weave-rich-editor --example image_page_perf`.
//! Fixture creation and opening the source file are outside the frame timer.

use std::time::Instant;
use weave_rich_editor::RichApp;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let mut html = String::from("<html><body><p>Illustrated notes</p>");
    let first = tmp.path().join("pic-0.png");
    image::RgbaImage::from_pixel(1280, 960, image::Rgba([80, 130, 160, 255])).save(&first)?;
    for i in 0..40 {
        // Separate paths force forty independent cache entries.
        let name = format!("pic-{i}.png");
        if i != 0 {
            std::fs::copy(&first, tmp.path().join(&name))?;
        }
        html.push_str(&format!("<p><img src='{name}'></p>"));
    }
    html.push_str("</body></html>");
    let path = tmp.path().join("photo.html");
    std::fs::write(&path, &html)?;
    let mut app = RichApp::open(&path)?;
    let ctx = egui::Context::default();
    let start = Instant::now();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1024.0, 768.0),
        )),
        focused: true,
        ..Default::default()
    };
    let output = ctx.run_ui(input, |ui| app.hosted_ui(ui));
    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
    let visible = output
        .textures_delta
        .set
        .values()
        .flatten()
        .filter(|delta| delta.image.size() == [1280, 960])
        .count();
    assert!(
        (1..=6).contains(&visible),
        "unexpected visible image count {visible}"
    );
    assert_eq!(app.text(), html);
    assert!(!app.dirty());
    println!("{elapsed:.3} ms, {visible} visible full-resolution images");
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status")
        && let Some(peak) = status.lines().find_map(|line| line.strip_prefix("VmHWM:"))
    {
        println!("Peak resident memory {}", peak.trim());
    }
    output.drop_without_applying_deltas();
    Ok(())
}
