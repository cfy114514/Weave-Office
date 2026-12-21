//! One adapter per document engine. Every engine is already a headless session driven by
//! "command id + JSON params → JSON"; the adapters only give them one shape.

use std::path::Path;
use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::error::CliError;

// Building all PDF JSON schemas is expensive. A batch only needs one catalog.
static PDF_TOOLS: LazyLock<Vec<pdfcraft_automation::ToolDef>> =
    LazyLock::new(pdfcraft_automation::tools);

/// Which engine handles a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Documents: .docx .doc .odt .rtf .md .txt .html …
    Word,
    /// Spreadsheets: .xlsx .xls .ods .csv …
    Sheet,
    /// Presentations: .pptx .ppt .odp
    Slides,
    Pdf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    Save,
    Export,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Word, Kind::Sheet, Kind::Slides, Kind::Pdf];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Word => "word",
            Kind::Sheet => "sheet",
            Kind::Slides => "slides",
            Kind::Pdf => "pdf",
        }
    }

    /// The engine for a file, from its extension.
    pub fn from_path(path: &Path) -> Result<Kind, CliError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        Self::from_extension(&ext).ok_or_else(|| {
            CliError::new("unsupported_format", format!("{}: unknown file type `.{ext}`", path.display()))
                .suggest("use .docx/.odt/.rtf/.md/.txt (documents), .xlsx/.ods/.csv (spreadsheets), .pptx/.odp (presentations) or .pdf")
        })
    }

    pub fn from_extension(ext: &str) -> Option<Kind> {
        Some(match ext {
            "docx" | "docm" | "dotx" | "doc" | "odt" | "rtf" | "md" | "markdown" | "txt"
            | "text" | "html" | "htm" | "tex" | "json" => Kind::Word,
            "xlsx" | "xlsm" | "xltx" | "xltm" | "xls" | "ods" | "csv" | "tsv" => Kind::Sheet,
            "pptx" | "pptm" | "potx" | "ppsx" | "deckcraft" | "ppt" | "odp" => Kind::Slides,
            "pdf" => Kind::Pdf,
            _ => return None,
        })
    }

    /// Some engines silently write their native format under an unknown extension.
    /// Check the requested operation before touching an existing destination.
    pub(crate) fn output_extension(self, path: &Path, mode: Output) -> Result<String, CliError> {
        use gridcraft_engine::io::FileKind;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let export = mode == Output::Export;
        let supported = match self {
            Kind::Word => {
                wordcraft_engine::io::SAVE_EXTS.contains(&ext.as_str())
                    || matches!(
                        ext.as_str(),
                        "text" | "markdown" | "htm" | "xhtml" | "latex" | "ltx"
                    )
            }
            Kind::Sheet => {
                ext == "pdf"
                    || matches!(
                        FileKind::from_path(&path.to_string_lossy()),
                        Some(
                            FileKind::Xlsx
                                | FileKind::Csv
                                | FileKind::Tsv
                                | FileKind::Json
                                | FileKind::Html
                        )
                    )
            }
            Kind::Slides => {
                match deckcraft_engine::cmd::file::writable_format_for_path(&path.to_string_lossy())
                {
                    Some("png" | "jpeg") => export,
                    Some(_) => true,
                    None => false,
                }
            }
            Kind::Pdf => {
                ext == "pdf"
                    || export
                        && matches!(
                            ext.as_str(),
                            "png"
                                | "txt"
                                | "text"
                                | "docx"
                                | "pptx"
                                | "rtf"
                                | "html"
                                | "htm"
                                | "md"
                                | "markdown"
                        )
            }
        };
        if supported {
            return Ok(ext);
        }
        Err(CliError::new(
            "unsupported_format",
            format!(
                "{}: unsupported {} output format",
                path.display(),
                self.name()
            ),
        )
        .suggest(match self {
            Kind::Word => "save as .docx, .odt, .rtf, .md, .txt, .html or .pdf",
            Kind::Sheet => "save as .xlsx, .csv, .tsv, .json, .html or .pdf",
            Kind::Slides => "save as .pptx or .pdf, or use export for .png and .jpg",
            Kind::Pdf => {
                "save as .pdf, or use export for .png, .txt, .docx, .pptx, .rtf, .html or .md"
            }
        }))
    }

    /// A kind named on the command line: `word`, `docx`, `excel`, `ppt`, …
    pub fn from_alias(name: &str) -> Option<Kind> {
        match name.to_ascii_lowercase().as_str() {
            "word" | "doc" | "document" | "text" | "writer" => Some(Kind::Word),
            "sheet" | "excel" | "spreadsheet" | "grid" | "calc" => Some(Kind::Sheet),
            "slides" | "ppt" | "powerpoint" | "presentation" | "deck" | "impress" => {
                Some(Kind::Slides)
            }
            "pdf" => Some(Kind::Pdf),
            other => Self::from_extension(other.trim_start_matches('.')),
        }
    }
}

/// One command an engine understands, as `commands` lists it.
#[derive(Clone, Debug)]
pub struct CommandDesc {
    pub id: String,
    pub label: String,
    pub location: String,
    /// Parameter summary (`rows:int, cols:int`) or, for PDF tools, a JSON Schema.
    pub params: Value,
    pub description: String,
}

impl CommandDesc {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"id": self.id, "label": self.label, "params": self.params});
        if !self.location.is_empty() {
            v["location"] = json!(self.location);
        }
        if !self.description.is_empty() {
            v["description"] = json!(self.description);
        }
        v
    }
}

/// An open document in one engine.
pub enum Doc {
    Word(Box<wordcraft_engine::Session>),
    Sheet(Box<gridcraft_engine::Session>),
    Slides(Box<deckcraft_engine::Session>),
    Pdf {
        automation: Box<pdfcraft_automation::Automation>,
        id: u64,
    },
}

fn engine(e: impl std::fmt::Display) -> CliError {
    CliError::new("engine", e.to_string())
}

/// Plain paragraphs already hold the exact text we need. Don't build a
/// second rich document, clone each run, and then strip the formatting.
/// Fall back as a unit so lists, fields, tables, symbols, hidden text and
/// tracked deletions always go through the normal Word exporter.
fn unformatted_text(doc: &wordcraft_doc::Document) -> Option<String> {
    use wordcraft_doc::para::{COLUMN_BREAK, LINE_BREAK, OBJ, PAGE_BREAK};

    if !doc.numbering.nums.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(doc.body.len());
    for block in &doc.body {
        let p = block.as_para()?;
        match p.runs.as_slice() {
            [] if p.text.is_empty() => {}
            [run] if run.len == p.text.len() && run.props.is_empty() => {}
            _ => return None,
        }
        if !p.objects.is_empty() || p.text.contains([LINE_BREAK, PAGE_BREAK, COLUMN_BREAK, OBJ]) {
            return None;
        }
        lines.push(p.text.as_str());
    }
    Some(lines.join("\r\n"))
}

/// Retain Word's UTF-8 / CRLF buffer until the caller knows which line
/// endings it needs.
pub(crate) fn word_text(s: &wordcraft_engine::Session) -> Result<String, CliError> {
    if let Some(text) = unformatted_text(&s.doc) {
        return Ok(text);
    }
    let bytes = wordcraft_engine::io::save_bytes("out.txt", &s.doc).map_err(engine)?;
    String::from_utf8(bytes).map_err(engine)
}

/// Text from the command line goes in as given: AutoCorrect off for this session, so Enter
/// after "a" leaves "a" (not "A") and "(c)" stays "(c)". Only this headless session's
/// options change; the app's saved preferences are untouched.
fn literal_text(s: &mut wordcraft_engine::Session) -> Result<(), CliError> {
    s.run("tools.autocorrect", &json!({"enabled": false}))
        .map(drop)
        .map_err(engine)
}

fn word_region() -> wordcraft_engine::Region {
    wordcraft_engine::Region::from_locale_vars(|name| std::env::var(name).ok(), || None)
}

impl Doc {
    pub fn kind(&self) -> Kind {
        match self {
            Doc::Word(_) => Kind::Word,
            Doc::Sheet(_) => Kind::Sheet,
            Doc::Slides(_) => Kind::Slides,
            Doc::Pdf { .. } => Kind::Pdf,
        }
    }

    /// A new, empty document. `template` picks a starting point where the engine has some.
    pub fn blank(kind: Kind, template: Option<&str>) -> Result<Doc, CliError> {
        Ok(match kind {
            Kind::Word => {
                let mut s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
                s.system_region = word_region();
                literal_text(&mut s)?;
                if let Some(t) = template {
                    // `file.new` opens beside the first document; keep only the new one.
                    let first = s.document_id();
                    s.run("file.new", &json!({"template": t})).map_err(engine)?;
                    s.close_document(first).map_err(engine)?;
                }
                Doc::Word(Box::new(s))
            }
            Kind::Sheet => {
                let mut s = gridcraft_engine::Session::new();
                s.new_workbook();
                Doc::Sheet(Box::new(s))
            }
            Kind::Slides => {
                let mut s = deckcraft_engine::Session::new();
                let params = template.map_or_else(|| json!({}), |t| json!({"template": t}));
                s.execute("file.new", &params).map_err(engine)?;
                Doc::Slides(Box::new(s))
            }
            Kind::Pdf => {
                let mut automation = Box::new(pdfcraft_automation::Automation::new());
                let reply = pdf_value(
                    automation
                        .call("doc_create", &json!({"from": "blank"}))
                        .map_err(pdf_error)?,
                );
                let id = reply
                    .get("doc")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| engine("the PDF engine gave no document id"))?;
                Doc::Pdf { automation, id }
            }
        })
    }

    pub fn open(path: &Path, password: Option<&str>) -> Result<Doc, CliError> {
        if !path.is_file() {
            return Err(
                CliError::new("not_found", format!("{}: no such file", path.display()))
                    .suggest("create it first with `weave-office create <file>`"),
            );
        }
        let kind = Kind::from_path(path)?;
        let text = path.to_string_lossy().into_owned();
        Ok(match kind {
            Kind::Word => {
                let (doc, encrypted) =
                    wordcraft_engine::io::open_path_in(path, password, &word_region())
                        .map_err(|e| password_or(e, password))?;
                let mut s = wordcraft_engine::Session::new(doc);
                s.system_region = word_region();
                literal_text(&mut s)?;
                s.path = Some(path.into());
                if encrypted {
                    s.password = password.map(wordcraft_engine::io::Password::new);
                }
                Doc::Word(Box::new(s))
            }
            Kind::Sheet => {
                let mut s = gridcraft_engine::Session::new();
                let mut params = json!({"path": text});
                if let Some(p) = password {
                    params["password"] = json!(p);
                }
                s.execute_headless("file.open", params)
                    .map_err(|e| password_or(e.to_string(), password))?;
                Doc::Sheet(Box::new(s))
            }
            Kind::Slides => {
                let mut s = deckcraft_engine::Session::new();
                let mut params = json!({"path": text});
                if let Some(p) = password {
                    params["password"] = json!(p);
                }
                s.execute("file.open", &params)
                    .map_err(|e| password_or(e.to_string(), password))?;
                Doc::Slides(Box::new(s))
            }
            Kind::Pdf => {
                let mut automation = Box::new(pdfcraft_automation::Automation::new());
                let mut params = json!({"path": text});
                if let Some(p) = password {
                    params["password"] = json!(p);
                }
                let reply = pdf_value(
                    automation
                        .call("doc_open", &params)
                        .map_err(|e| password_or(e.to_string(), password))?,
                );
                let id = reply
                    .get("doc")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| engine("the PDF engine gave no document id"))?;
                Doc::Pdf { automation, id }
            }
        })
    }

    /// Run one engine command (a PDF tool for PDFs). Unknown ids fail with `unknown_command`
    /// and the closest known ids as the suggestion.
    pub fn execute(&mut self, id: &str, params: Value) -> Result<Value, CliError> {
        let params = if params.is_null() { json!({}) } else { params };
        if !params.is_object() {
            return Err(CliError::new(
                "invalid_params",
                format!("{id}: params must be a JSON object"),
            ));
        }
        if !self.knows(id) {
            return Err(unknown_command(self.kind(), id));
        }
        match self {
            Doc::Word(s) => {
                if id == "text.insert"
                    && let Some(text) = params.get("text").and_then(Value::as_str)
                {
                    crate::save::plain::check_insert(s.path.as_deref(), text)?;
                }
                s.run(id, &params)
                    .map_err(|e| params_or_engine(id, e.to_string()))
            }
            Doc::Sheet(s) => s
                .execute_headless(id, params)
                .map_err(|e| params_or_engine(id, e.to_string())),
            Doc::Slides(s) => s
                .execute(id, &params)
                .map_err(|e| params_or_engine(id, e.to_string())),
            Doc::Pdf {
                automation,
                id: doc,
            } => {
                let mut params = params;
                if pdf_takes_doc(id)
                    && let Some(o) = params.as_object_mut()
                {
                    o.entry("doc").or_insert(json!(*doc));
                }
                let out = automation.call(id, &params).map_err(pdf_error)?;
                Ok(pdf_value(out))
            }
        }
    }

    fn knows(&self, id: &str) -> bool {
        match self {
            Doc::Word(s) => {
                s.registry.get(id).is_some() || matches!(id, "document.inspect" | "file.info")
            }
            Doc::Sheet(_) => gridcraft_engine::find_command(id).is_some(),
            Doc::Slides(s) => s.commands().iter().any(|c| c.id == id),
            Doc::Pdf { .. } => PDF_TOOLS.iter().any(|t| t.name == id),
        }
    }

    /// Whether the document has changes not yet on disk.
    pub fn dirty(&mut self) -> bool {
        match self {
            Doc::Word(s) => s.dirty,
            Doc::Sheet(s) => s.active().is_some_and(|d| d.is_dirty()),
            Doc::Slides(s) => s.active().is_some_and(|d| d.is_dirty()),
            Doc::Pdf { automation, id } => automation
                .session()
                .docs()
                .iter()
                .any(|d| d.id.0 == *id && d.dirty),
        }
    }

    /// Write the document to `path`, in the format its extension names. The caller makes the
    /// write atomic (`crate::save`).
    pub fn write(&mut self, path: &Path) -> Result<(), CliError> {
        self.kind().output_extension(path, Output::Save)?;
        let text = path.to_string_lossy().into_owned();
        match self {
            Doc::Word(s) => s
                .run("file.save", &json!({"path": text}))
                .map(drop)
                .map_err(engine),
            Doc::Sheet(s) => s
                .execute_headless("file.save", json!({"path": text}))
                .map(drop)
                .map_err(engine),
            Doc::Slides(s) => s
                .execute("file.saveAs", &json!({"path": text}))
                .map(drop)
                .map_err(engine),
            Doc::Pdf { automation, id } => automation
                .call("doc_save", &json!({"doc": *id, "path": text}))
                .map(drop)
                .map_err(pdf_error),
        }
    }

    /// Export to another format (PDF, PNG, CSV, HTML, Markdown …). `page` picks the page or
    /// slide of a picture export.
    pub fn export(&mut self, path: &Path, page: Option<u64>) -> Result<Value, CliError> {
        crate::save::target(path, true)?.export(self, page)
    }

    /// The caller owns the staging directory and publishes the result atomically.
    pub(crate) fn write_export(
        &mut self,
        path: &Path,
        page: Option<u64>,
    ) -> Result<Value, CliError> {
        let text = path.to_string_lossy().into_owned();
        let ext = self.kind().output_extension(path, Output::Export)?;
        match self {
            Doc::Word(s) if ext == "png" => s
                .run(
                    "file.exportPng",
                    &json!({"path": text, "page": page.unwrap_or(1), "scale": 2.0}),
                )
                .map_err(engine),
            Doc::Word(s) => s.run("file.save", &json!({"path": text})).map_err(engine),
            Doc::Sheet(s) => {
                let id = match ext.as_str() {
                    "pdf" => "file.exportPdf",
                    "csv" => "file.exportCsv",
                    "html" | "htm" => "file.exportHtml",
                    _ => "file.save",
                };
                s.execute_headless(id, json!({"path": text}))
                    .map_err(engine)
            }
            Doc::Slides(s) => {
                let mut params = json!({"path": text});
                let picture = matches!(ext.as_str(), "png" | "jpg" | "jpeg");
                if picture {
                    params["slide"] = json!(page.unwrap_or(1).saturating_sub(1));
                }
                if picture || ext == "pdf" {
                    s.execute("file.export", &params).map_err(engine)
                } else {
                    s.execute("file.saveAs", &params).map_err(engine)
                }
            }
            Doc::Pdf { automation, id } => {
                if ext == "png" {
                    let out = automation
                        .call(
                            "page_render",
                            &json!({"doc": *id, "page": page.unwrap_or(1), "dpi": 144}),
                        )
                        .map_err(pdf_error)?;
                    let png = out
                        .into_iter()
                        .find_map(|c| match c {
                            pdfcraft_automation::Content::Png { data, .. } => Some(data),
                            pdfcraft_automation::Content::Json(_) => None,
                        })
                        .ok_or_else(|| engine("the page did not render"))?;
                    std::fs::write(path, png)?;
                    Ok(json!({"path": text, "page": page.unwrap_or(1)}))
                } else if matches!(ext.as_str(), "txt" | "text") {
                    let v = pdf_value(
                        automation
                            .call("text_extract", &json!({"doc": *id}))
                            .map_err(pdf_error)?,
                    );
                    let body = pdf_text(&v);
                    std::fs::write(path, body)?;
                    Ok(json!({"path": text}))
                } else if ext != "pdf" {
                    let v = automation
                        .call("doc_export_office", &json!({"doc": *id, "path": text}))
                        .map_err(pdf_error)?;
                    Ok(pdf_value(v))
                } else {
                    automation
                        .call("doc_save", &json!({"doc": *id, "path": text}))
                        .map(pdf_value)
                        .map_err(pdf_error)
                }
            }
        }
    }

    /// The document's text: paragraphs (documents), tab-separated cells (spreadsheets), slide
    /// text (presentations) or page text (PDF).
    pub fn text(&mut self) -> Result<String, CliError> {
        match self {
            Doc::Word(s) => Ok(word_text(s)?.replace("\r\n", "\n")),
            Doc::Sheet(_) | Doc::Slides(_) => crate::view::text(self),
            Doc::Pdf { automation, id } => {
                let v = pdf_value(
                    automation
                        .call("text_extract", &json!({"doc": *id}))
                        .map_err(pdf_error)?,
                );
                Ok(pdf_text(&v))
            }
        }
    }

    /// The engine's full structure dump.
    pub fn inspect(&mut self) -> Result<Value, CliError> {
        match self {
            Doc::Word(s) => {
                let mut tree = s.run("document.inspect", &json!({})).map_err(engine)?;
                // Preserve layout and other metadata but complete the engine's bounded preview.
                if let Some(blocks) = tree["blocks"].as_array_mut() {
                    blocks.extend(
                        s.doc
                            .body
                            .iter()
                            .enumerate()
                            .skip(blocks.len())
                            .map(|(i, b)| crate::view::word::describe(i, b)),
                    );
                }
                Ok(tree)
            }
            Doc::Sheet(s) => s
                .execute_headless("document.inspect", json!({}))
                .map_err(engine),
            Doc::Slides(s) => s.execute("document.inspect", &json!({})).map_err(engine),
            Doc::Pdf { automation, id } => automation
                .call("doc_inspect", &json!({"doc": *id}))
                .map(pdf_value)
                .map_err(pdf_error),
        }
    }

    /// File-level facts: kind, size, counts, metadata.
    pub fn info(&mut self) -> Result<Value, CliError> {
        match self {
            Doc::Word(s) => s.run("file.info", &json!({})).map_err(engine),
            Doc::Sheet(s) => s
                .execute_headless("file.properties", json!({}))
                .map_err(engine),
            Doc::Slides(_) => {
                let tree = self.inspect()?;
                let mut info = json!({});
                for key in [
                    "title",
                    "path",
                    "slideCount",
                    "slide_count",
                    "size",
                    "slideSize",
                    "properties",
                ] {
                    if let Some(v) = tree.get(key) {
                        info[key] = v.clone();
                    }
                }
                if let Some(slides) = tree.get("slides").and_then(Value::as_array) {
                    info["slides"] = json!(slides.len());
                }
                Ok(info)
            }
            Doc::Pdf { automation, id } => automation
                .call("doc_info", &json!({"doc": *id}))
                .map(pdf_value)
                .map_err(pdf_error),
        }
    }
}

/// Every command `kind`'s engine understands.
pub fn commands(kind: Kind) -> Vec<CommandDesc> {
    match kind {
        Kind::Word => {
            let s = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
            s.registry
                .all()
                .iter()
                .map(|c| CommandDesc {
                    id: c.id.into(),
                    label: c.label.into(),
                    location: c.location.into(),
                    params: json!(c.params),
                    description: String::new(),
                })
                .collect()
        }
        Kind::Sheet => {
            let mut s = gridcraft_engine::Session::new();
            s.new_workbook();
            s.commands()
                .into_iter()
                .map(|c| CommandDesc {
                    id: c.id.into(),
                    label: c.label.into(),
                    location: c.menu.join(" › "),
                    params: json!(c.params),
                    description: String::new(),
                })
                .collect()
        }
        Kind::Slides => {
            let mut s = deckcraft_engine::Session::new();
            let _ = s.execute("file.new", &json!({}));
            s.commands()
                .into_iter()
                .map(|c| CommandDesc {
                    id: c.id.into(),
                    label: c.label.into(),
                    location: c.menu.join(" › "),
                    params: json!(c.params),
                    description: String::new(),
                })
                .collect()
        }
        Kind::Pdf => PDF_TOOLS
            .iter()
            .map(|t| CommandDesc {
                id: t.name.into(),
                label: t.title.into(),
                location: String::new(),
                params: without_doc(t.input_schema.clone()),
                description: t.description.into(),
            })
            .collect(),
    }
}

/// A PDF tool's schema without `doc`: the CLI fills it in with the open document.
fn without_doc(mut schema: Value) -> Value {
    if let Some(p) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        p.remove("doc");
    }
    if let Some(r) = schema.get_mut("required").and_then(Value::as_array_mut) {
        r.retain(|k| k != "doc");
    }
    schema
}

/// `unknown_command`, with the closest ids as the suggestion.
pub fn unknown_command(kind: Kind, id: &str) -> CliError {
    let ids: Vec<String> = commands(kind).into_iter().map(|c| c.id).collect();
    let close = crate::suggest::closest(id, ids.iter().map(String::as_str), 5);
    let mut e = CliError::new(
        "unknown_command",
        format!("`{id}` is not a {} command", kind.name()),
    );
    e = if close.is_empty() {
        e.suggest(format!(
            "list them with `weave-office commands {}`",
            kind.name()
        ))
    } else {
        e.suggest(format!(
            "did you mean: {}? (`weave-office commands {} <keyword>` lists more)",
            close.join(", "),
            kind.name()
        ))
    };
    e.with_candidates(close)
}

fn params_or_engine(id: &str, message: String) -> CliError {
    let lower = message.to_ascii_lowercase();
    let code = if lower.contains("required")
        || lower.contains("param")
        || lower.contains("expected")
        || lower.contains("must be")
    {
        "invalid_params"
    } else {
        "engine"
    };
    let e = CliError::new(code, format!("{id}: {message}"));
    if code == "invalid_params" {
        e.suggest("see the parameters with `weave-office commands <kind> <id>`")
    } else {
        e
    }
}

fn password_or(message: String, password: Option<&str>) -> CliError {
    if password.is_none() && message.to_ascii_lowercase().contains("password") {
        CliError::new("password_required", message)
            .suggest("pass the password with --password <PASSWORD>")
    } else {
        CliError::new("open_failed", message)
    }
}

fn pdf_error(e: pdfcraft_automation::ToolError) -> CliError {
    let code = match e {
        pdfcraft_automation::ToolError::UnknownTool(_) => "unknown_command",
        pdfcraft_automation::ToolError::InvalidArgs(_) => "invalid_params",
        pdfcraft_automation::ToolError::Failed(_) => "engine",
    };
    let e = CliError::new(code, e.to_string());
    if code == "invalid_params" {
        e.suggest("see the tool's parameters with `weave-office commands pdf <tool>`")
    } else {
        e
    }
}

/// Whether a PDF tool's schema has a `doc` argument (filled in with the open document).
fn pdf_takes_doc(tool: &str) -> bool {
    PDF_TOOLS
        .iter()
        .find(|t| t.name == tool)
        .and_then(|t| t.input_schema.get("properties"))
        .is_some_and(|p| p.get("doc").is_some())
}

/// The CLI publishes deferred edits only after success. Engine commands
/// that write independently would bypass --dry-run, --out and batch rollback.
pub(crate) fn check_deferred_command(kind: Kind, id: &str, params: &Value) -> Result<(), CliError> {
    let writes = match kind {
        Kind::Pdf => match id {
            "command_run" => pdf_step_writes(params),
            "command_batch" => params["steps"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(pdf_step_writes)),
            _ => pdf_writes(id, params),
        },
        Kind::Sheet if matches!(id, "file.exportPdf" | "file.print") => params["path"].is_string(),
        _ => {
            matches!(
                id,
                "file.save"
                    | "file.saveAs"
                    | "file.saveTemplate"
                    | "file.rename"
                    | "file.print"
                    | "file.printPdf"
                    | "file.recovery.save"
                    | "file.recovery.discard"
            ) || id.starts_with("file.export")
                || (id == "mailings.finish" && params["path"].is_string())
        }
    };
    if writes {
        return Err(CliError::new("invalid_params", format!("{id} writes outside the deferred save"))
            .suggest("use --out for the final document, or run the export separately after the edits succeed"));
    }
    Ok(())
}

fn pdf_step_writes(step: &Value) -> bool {
    step["id"]
        .as_str()
        .and_then(|id| PDF_TOOLS.iter().find(|tool| tool.command == Some(id)))
        .is_some_and(|tool| pdf_writes(tool.name, &step["params"]))
}

fn pdf_writes(id: &str, params: &Value) -> bool {
    id.starts_with("doc_export_")
        || matches!(
            id,
            "doc_save"
                | "doc_batch"
                | "doc_split"
                | "doc_print"
                | "measure_export"
                | "sign_id_create"
                | "sign_document"
                | "accessibility_report"
                | "accessibility_review_record"
                | "accessibility_review_save"
                | "accessibility_review_html"
                | "form_merge_data"
                | "action_run"
                | "doc_compare_report"
                | "ocr_recognize_files"
                | "doc_reduce"
                | "image_save"
                | "doc_optimize"
        )
        || (matches!(
            id,
            "doc_combine" | "doc_create_multiple" | "page_extract" | "comments_summarize"
        ) && (params["out"].is_string() || params["out_dir"].is_string()))
}

/// A PDF tool's reply as one JSON value; pictures are summarised (use `export` for files).
fn pdf_value(content: Vec<pdfcraft_automation::Content>) -> Value {
    let mut parts: Vec<Value> = content
        .into_iter()
        .map(|c| match c {
            pdfcraft_automation::Content::Json(v) => v,
            pdfcraft_automation::Content::Png { data, width, height } => {
                json!({"image": {"format": "png", "width": width, "height": height, "bytes": data.len(), "note": "use `weave-office export <file.pdf> <out.png> --page N` to write it"}})
            }
        })
        .collect();
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        Value::Array(parts)
    }
}

/// The text of a `text_extract` reply.
fn pdf_text(v: &Value) -> String {
    if let Some(pages) = v.get("pages").and_then(Value::as_array) {
        return pages
            .iter()
            .map(|p| {
                p.get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n\u{c}\n");
    }
    v.get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::{Block, CharProps, Document, ListKind, Paragraph, Table, para_block};

    #[test]
    fn unformatted_paragraphs_match_the_word_exporter_byte_for_byte() {
        for text in [
            "",
            "\n\n",
            "中文🐦\tÄ\n\n \t \nfin\n",
            "word\u{2028}line\n\nend",
        ] {
            let doc = Document::from_text(text);
            let expected = wordcraft_engine::io::save_bytes("out.txt", &doc).unwrap();
            assert_eq!(unformatted_text(&doc).unwrap().into_bytes(), expected);
        }
    }

    #[test]
    fn unformatted_export_defers_non_literal_paragraphs_to_word() {
        let check = |doc: Document| {
            assert!(unformatted_text(&doc).is_none());
            let expected = wordcraft_engine::io::save_bytes("out.txt", &doc).unwrap();
            let session = wordcraft_engine::Session::new(doc);
            assert_eq!(word_text(&session).unwrap().as_bytes(), expected);
        };
        for props in [
            CharProps {
                hidden: Some(true),
                ..Default::default()
            },
            CharProps {
                del: Some(0),
                ..Default::default()
            },
            CharProps {
                font: Some("Symbol".into()),
                ..Default::default()
            },
        ] {
            let mut doc = Document::from_text("unchanged");
            doc.body
                .push(para_block(Paragraph::with_text("abc", props)));
            check(doc);
        }
        for separator in ['\n', '\u{000c}', '\u{000e}'] {
            let mut doc = Document::new();
            doc.body = vec![para_block(Paragraph::with_text(
                &format!("one{separator}two"),
                CharProps::default(),
            ))];
            check(doc);
        }
        let mut list = Document::from_text("list");
        list.numbering.add_list(ListKind::Numbered);
        check(list);
        let mut table = Document::from_text("first");
        table
            .body
            .insert(0, Block::Table(Table::new(1, 2, 256.)).into());
        check(table);
    }
}
