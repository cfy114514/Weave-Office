//! Host-owned interface language. Editors receive a projection, never a preference of their own.
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiLanguage {
    #[serde(rename = "en")]
    En,
    #[default]
    #[serde(rename = "zh-hans", other)]
    ZhHans,
}
impl UiLanguage {
    pub const ALL: [Self; 2] = [Self::ZhHans, Self::En];
    pub fn code(self) -> &'static str {
        match self {
            Self::ZhHans => "zh-hans",
            Self::En => "en",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::ZhHans => "简体中文",
            Self::En => "English",
        }
    }
    /// Only aliases for the shared languages; do not silently map Traditional Chinese to Simplified.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "zh" | "zh-hans" | "zh-cn" | "zh-sg" => Some(Self::ZhHans),
            "en" | "en-us" | "en-gb" => Some(Self::En),
            _ => None,
        }
    }
}
// A render-thread projection for callbacks that do not receive the app (toolbars/native menus).
// Only the shared shell publishes it; it is never persisted or restored with a document's Memory.
thread_local! { static CURRENT: Cell<UiLanguage> = const { Cell::new(UiLanguage::ZhHans) }; }
pub fn set_current(language: UiLanguage) {
    CURRENT.set(language);
}
pub fn current() -> UiLanguage {
    CURRENT.get()
}
pub fn tr(text: &str) -> &str {
    if current() == UiLanguage::ZhHans {
        return text;
    }
    match text {
        "文件" => "File",
        "新建" => "New",
        "打开" => "Open",
        "保存" => "Save",
        "另存为" => "Save As",
        "导出 PDF" => "Export PDF",
        "打印" => "Print",
        "关闭" => "Close",
        "设置" => "Settings",
        "关于" => "About",
        "退出" => "Quit",
        "打开 (⌘O)" => "Open (⌘O)",
        "保存 (⌘S)" => "Save (⌘S)",
        "打印 (⌘P)" => "Print (⌘P)",
        "撤销 (⌘Z)" => "Undo (⌘Z)",
        "重做 (⇧⌘Z)" => "Redo (⇧⌘Z)",
        "打开 (Ctrl+O)" => "Open (Ctrl+O)",
        "保存 (Ctrl+S)" => "Save (Ctrl+S)",
        "打印 (Ctrl+P)" => "Print (Ctrl+P)",
        "撤销 (Ctrl+Z)" => "Undo (Ctrl+Z)",
        "重做 (Ctrl+Shift+Z)" => "Redo (Ctrl+Shift+Z)",
        "退出 Weave Office" => "Quit Weave Office",
        "剪切" => "Cut",
        "复制" => "Copy",
        "粘贴" => "Paste",
        "全选" => "Select All",
        "编辑" => "Edit",
        "最小化窗口" => "Minimize window",
        "还原窗口" => "Restore window",
        "最大化窗口" => "Maximize window",
        "关闭窗口" => "Close window",
        "导出 PDF 副本" => "Export PDF Copy",
        "选择文件" => "Choose File",
        "保存文件" => "Save File",
        "选择文件夹" => "Choose Folder",
        "打开文件" => "Open File",
        "无法打开文件" => "Could not open file",
        "办公文件" => "Office files",
        "搜索标签 (Ctrl+Shift+O)" => "Search Tabs (Ctrl+Shift+O)",
        "搜索标签 (⇧⌘O)" => "Search Tabs (⇧⌘O)",
        "搜索已打开的文件名或目录…" => "Find open tabs by name or folder…",
        "清除搜索" => "Clear Search",
        "没有匹配的标签" => "No matching tabs",
        "↑ ↓ 选择    Enter 切换    Esc 取消" => {
            "↑ ↓ Select    Enter Switch    Esc Cancel"
        }
        "关闭其他标签" => "Close Other Tabs",
        "关闭标签" => "Close Tab",
        "新建文件" => "New File",
        "最近文件" => "Recent Files",
        "打开或新建文件，开始办公" => "Open or create a file to get started",
        "外观" => "Appearance",
        "浅色" => "Light",
        "深色" => "Dark",
        "跟随系统" => "System",
        "界面缩放" => "Interface scale",
        "关于 Weave Office" => "About Weave Office",
        "文字 · 表格 · 演示 · PDF" => "Documents · Spreadsheets · Presentations · PDF",
        "编辑引擎基于 WordCraft、GridCraft、DeckCraft 和 PdfCraft。" => {
            "Powered by WordCraft, GridCraft, DeckCraft and PdfCraft."
        }
        "操作未完成" => "Action could not be completed",
        "确定" => "OK",
        "保存更改？" => "Save changes?",
        "文件已在外部修改" => "File changed on disk",
        "磁盘上的版本已更改。另存副本可以保留两个版本。" => {
            "Another app changed this file. Save a copy to keep both versions."
        }
        "磁盘上的文件已更改，请另存为副本。" => {
            "The file changed on disk. Save a copy to keep your edits."
        }
        "保存时文件再次变化，请核对原路径及以下目录中的副本。" => {
            "The file changed again while saving. Check the original path and the copies kept in this folder."
        }
        "文件正由其他程序写入，请稍后重试或另存为副本。" => {
            "Another program is writing to this file. Try again later or save a copy."
        }
        "未能确认保存结果，请重试。" => {
            "Could not confirm the save. Please try again."
        }
        "找不到原文件" => "Original file missing",
        "原文件可能已被移动或删除。你可以另存副本，或在原位置重新创建文件。" => {
            "The file may have been moved or deleted. Save a copy or recreate the file in its original location."
        }
        "原路径已指向其他文件" => "File location changed",
        "保存会影响另一个文件。请为当前修改选择新位置。" => {
            "This path now points to a different file. Choose a new location to keep your changes."
        }
        "覆盖磁盘版本" => "Overwrite",
        "重新创建" => "Recreate",
        "另存副本" => "Save a Copy",
        "{stem} - 副本" => "{stem} - Copy",
        "恢复未保存的文档？" => "Recover unsaved documents?",
        "自动恢复不可用，请及时手动保存。" => {
            "Auto recovery is off. Save your work manually."
        }
        "恢复副本写入失败，请及时手动保存。" => {
            "Could not update recovery copies. Save your work manually."
        }
        "查看详情" => "Details",
        "恢复副本不会改动原件。未勾选的副本下次启动时再提醒。" => {
            "Recovery opens unsaved copies and leaves the originals alone. Unchecked copies will be offered again next time."
        }
        "恢复" => "Recover",
        "恢复所选" => "Recover Selected",
        "下次再说" => "Remind Me Later",
        "删除所选…" => "Delete Selected…",
        "删除所选的 {count} 份恢复副本？" => {
            "Delete selected recovery copies ({count})?"
        }
        "删除后无法撤销。原件和未勾选的副本不会被删除。" => {
            "You cannot undo this deletion. Originals and unchecked copies will be kept."
        }
        "删除副本" => "Delete Copies",
        "部分恢复副本未能删除。" => "Some recovery copies could not be deleted.",
        "恢复副本已改变，已保留。请重新启动后核对。" => {
            "The recovery copy changed and was kept. Restart the app to review it."
        }
        "恢复副本已改变，已跳过 {title}。" => {
            "The recovery copy changed. Skipped {title}."
        }
        "无法恢复 {title}：{error}" => "Could not recover {title}: {error}",
        "已打开 {title}，但无法转存恢复副本。原副本已保留。{error}" => {
            "Opened {title} but could not transfer the recovery copy. The original was kept. {error}"
        }
        "不保存" => "Don’t Save",
        "取消" => "Cancel",
        "文字文档" => "Document",
        "文字" => "Document",
        "Office 文档" => "Office documents",
        "电子表格" => "Spreadsheet",
        "演示文稿" => "Presentation",
        "文档" => "Document",
        "表格" => "Spreadsheet",
        "演示" => "Presentation",
        "正在读取打印机…" => "Finding printers…",
        "暂无可用打印机" => "No printers available",
        "份数" => "Copies",
        "双面打印（长边翻转）" => "Print on both sides (long edge)",
        "正在提交打印任务…" => "Submitting print job…",
        "已提交到打印队列" => "Sent to print queue",
        "常规" => "General",
        "语言" => "Language",
        "界面语言" => "Interface language",
        "应用于所有文档窗口，不改变文档校对语言。" => {
            "Applies to all document windows. Document proofing languages stay unchanged."
        }
        "校对语言" => "Proofing language",
        "无法读取系统打印机" => "Could not read system printers",
        "打印任务未返回结果" => "The print job did not return a result",
        "“{title}”有未保存的修改。" => "“{title}” has unsaved changes.",
        "关闭 {title}" => "Close {title}",
        "{kind}图标" => "{kind} icon",
        "未命名{kind}{number}" => "Untitled {kind} {number}",
        "再次选择…" => "Choose Again…",
        "选择导出文件夹" => "Choose Export Folder",
        "导出演示" => "Export Presentation",
        "选择图片" => "Choose Image",
        "图片" => "Images",
        "{extension} 文件" => "{extension} files",
        "{stem}-导出.pdf" => "{stem}-export.pdf",
        "笔记" => "Note",
        "文本" => "Text",
        "文本与网页" => "Text & web",
        "代码与数据" => "Code & data",
        "纯文本" => "Plain Text",
        "富文本" => "Rich Text",
        "分屏" => "Split",
        "左右分屏" => "Split Left/Right",
        "上下分屏" => "Split Top/Bottom",
        "关闭窗格" => "Close Pane",
        "在右侧打开" => "Open to the Right",
        "在下方打开" => "Open Below",
        "选择文档" => "Choose a Document",
        "此窗格没有文档" => "This pane has no document",
        "在此显示 {title}" => "Show {title} here",
        "在当前窗口拆分查看" => "View documents side by side in this window",
        _ => text,
    }
}
