//! Shared, UI-only file menu and quick access controls for hosted editors.

use crate::icons::{self, Icon};
use crate::language::tr;
use eframe::egui;
use serde_json::Value;

pub type Command = (String, Value);

/// The host refreshes this before painting the active editor's header prefix. The editor's
/// modal keeps running; these controls must not start a competing document operation.
pub(crate) fn set_host_navigation_blocked(ctx: &egui::Context, blocked: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique("weave-host-navigation-blocked"), blocked)
    });
}

/// Draw the compact controls before an editor's ribbon tabs.
pub fn toolbar(ui: &mut egui::Ui, can_undo: bool, can_redo: bool) -> Vec<Command> {
    draw_toolbar(ui, true, can_undo, can_redo)
}

/// Draw the same controls on the start page, with document actions unavailable.
pub fn toolbar_for_home(ui: &mut egui::Ui) -> Vec<Command> {
    draw_toolbar(ui, false, false, false)
}

fn draw_toolbar(
    ui: &mut egui::Ui,
    has_document: bool,
    can_undo: bool,
    can_redo: bool,
) -> Vec<Command> {
    let navigation_enabled = !ui.ctx().data(|data| {
        data.get_temp::<bool>(egui::Id::unique("weave-host-navigation-blocked"))
            .unwrap_or(false)
    });
    ui.visuals_mut().button_frame = false;
    let mut commands = Vec::new();
    let mac = ui.ctx().os().is_mac();
    let key = |apple, other| if mac { apple } else { other };
    ui.menu_button(tr("文件"), |ui| {
        let mut item = |ui: &mut egui::Ui, label, shortcut, command, enabled| {
            let enabled = enabled && (navigation_enabled || command == "app.quit");
            menu_item(ui, &mut commands, label, shortcut, command, enabled);
        };
        item(ui, "新建", key("⌘N", "Ctrl+N"), "file.new", true);
        item(ui, "打开", key("⌘O", "Ctrl+O"), "file.open", true);
        ui.separator();
        item(ui, "保存", key("⌘S", "Ctrl+S"), "file.save", has_document);
        item(
            ui,
            "另存为",
            key("⇧⌘S / F12", "Ctrl+Shift+S / F12"),
            "file.save_as",
            has_document,
        );
        item(ui, "导出 PDF", "", "file.exportPdf", has_document);
        item(ui, "打印", key("⌘P", "Ctrl+P"), "file.print", has_document);
        ui.separator();
        item(
            ui,
            "关闭",
            key("⌘W / ⌘F4", "Ctrl+W / Ctrl+F4"),
            "file.close",
            has_document,
        );
        item(ui, "设置", key("⌘,", "Ctrl+,"), "file.options", true);
        item(ui, "关于", "", "app.about", true);
        ui.separator();
        item(ui, "退出", key("⌘Q", "Ctrl+Q"), "app.quit", true);
    });

    for (icon, label, command, enabled) in [
        (
            Icon::OpenFolder,
            key("打开 (⌘O)", "打开 (Ctrl+O)"),
            "file.open",
            true,
        ),
        (
            Icon::Save,
            key("保存 (⌘S)", "保存 (Ctrl+S)"),
            "file.save",
            has_document,
        ),
        (
            Icon::Print,
            key("打印 (⌘P)", "打印 (Ctrl+P)"),
            "file.print",
            has_document,
        ),
        (
            Icon::Undo,
            key("撤销 (⌘Z)", "撤销 (Ctrl+Z)"),
            "edit.undo",
            has_document && can_undo,
        ),
        (
            Icon::Redo,
            key("重做 (⇧⌘Z)", "重做 (Ctrl+Shift+Z)"),
            "edit.redo",
            has_document && can_redo,
        ),
    ] {
        if ui
            .add_enabled_ui(enabled && navigation_enabled, |ui| {
                icons::icon_button(ui, icon, tr(label), 28.0)
            })
            .inner
            .clicked()
        {
            commands.push((command.into(), Value::Null));
        }
    }
    commands
}

fn menu_item(
    ui: &mut egui::Ui,
    commands: &mut Vec<Command>,
    label: &str,
    shortcut: &str,
    command: &str,
    enabled: bool,
) {
    let label = tr(label);
    let icon = match command {
        "file.new" => Icon::New,
        "file.open" => Icon::OpenFolder,
        "file.save" => Icon::Save,
        "file.save_as" => Icon::SaveAs,
        "file.exportPdf" => Icon::ExportPdf,
        "file.print" => Icon::Print,
        "file.close" | "app.quit" => Icon::Close,
        "file.options" => Icon::Settings,
        _ => Icon::More,
    };
    let clicked = ui
        .add_enabled_ui(enabled, |ui| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(220.0, 28.0), egui::Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
            });
            if response.hovered() {
                ui.painter()
                    .rect_filled(rect, 3, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let color = ui.style().interact(&response).fg_stroke.color;
            icons::paint(
                ui.painter(),
                egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 16.0, rect.center().y),
                    egui::vec2(18.0, 18.0),
                ),
                icon,
                color,
            );
            ui.painter().text(
                egui::pos2(rect.left() + 34.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.0),
                color,
            );
            ui.painter().text(
                egui::pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                shortcut,
                egui::FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
            response.clicked()
        })
        .inner;
    if clicked {
        commands.push((command.into(), Value::Null));
        ui.close();
    }
}
