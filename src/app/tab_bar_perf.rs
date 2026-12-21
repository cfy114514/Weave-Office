//! Compare the shell on the same machine with the same Cargo test profile.
//! Run with cargo test --workspace --lib tab_bar_benchmark -- --ignored --nocapture.
//! To repeat on an older revision, copy this file and its module declaration.

use super::*;

#[test]
#[ignore = "manual CPU timing of complete title bar frames at three tab counts"]
fn tab_bar_benchmark() {
    let mut host = Host::default();
    let ctx = egui::Context::default();
    for count in [4, 36, 240] {
        for index in host.workspace.tabs().len()..count {
            let title = format!("Quarterly report {index:03}.md");
            host.workspace
                .add(
                    DocumentKind::Markdown,
                    title.clone(),
                    Some(PathBuf::from(title)),
                )
                .unwrap();
        }
        let mut app = tests::test_app(host);
        app.reveal_tab = app.host.workspace.active();
        let draw = |app: &mut WeaveApp| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 860.0),
                )),
                focused: true,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.shell(ui);
            });
            assert!(!out.shapes.is_empty());
            out.textures_delta.clear();
            std::hint::black_box(out);
        };
        for _ in 0..12 {
            draw(&mut app);
        }
        let start = std::time::Instant::now();
        let frames = 100;
        for _ in 0..frames {
            draw(&mut app);
        }
        println!(
            "tabs {count} us {:.4}",
            start.elapsed().as_secs_f64() * 1_000_000.0 / f64::from(frames)
        );
        host = app.host;
    }
}
