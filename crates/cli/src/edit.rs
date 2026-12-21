//! Changing documents by path: `set` properties on a node, `add` a node, `remove` a node.
//! Each verb is a short run of the engines' own commands (place the caret, select, format …),
//! so a change made here is exactly what the same clicks in the editor would make.

use serde_json::{Map, Value, json};

use crate::engines::{Doc, Kind};
use crate::error::CliError;
use crate::view::{self, Step};

/// Where `add` puts the new node.
#[derive(Clone, Debug, Default)]
pub enum Position {
    #[default]
    End,
    After(String),
    Before(String),
    /// 1-based position among the parent's children.
    Index(usize),
}

impl Position {
    /// Zero-based insertion point among a fixed number of children. The anchor
    /// resolver checks the complete path, including its kind, depth and bounds.
    fn insertion_index(
        &self,
        count: usize,
        resolve: impl FnOnce(&str) -> Result<usize, CliError>,
    ) -> Result<usize, CliError> {
        match self {
            Self::End => Ok(count),
            Self::Index(n) if (1..=count + 1).contains(n) => Ok(n - 1),
            Self::Index(n) => Err(view::out_of_range("insertion position", *n, count + 1)),
            Self::Before(path) => resolve(path),
            Self::After(path) => resolve(path).map(|i| i + 1),
        }
    }

    fn numbered_index(&self, count: usize, kind: &str) -> Result<usize, CliError> {
        self.insertion_index(count, |path| {
            let n = view::numbered(path, &view::parse_path(path)?, kind, count)?;
            Ok(n - 1)
        })
    }
}

/// What a change did: the engine commands it ran, for the reply.
struct Log<'a> {
    doc: &'a mut Doc,
    steps: Vec<String>,
}

impl<'a> Log<'a> {
    fn new(doc: &'a mut Doc) -> Self {
        Self {
            doc,
            steps: Vec::new(),
        }
    }
    fn run(&mut self, id: &str, params: Value) -> Result<Value, CliError> {
        self.steps.push(id.to_string());
        self.doc.execute(id, params)
    }
}

fn unsupported(kind: &str, prop: &str, known: &[&str]) -> CliError {
    if known.is_empty() {
        return CliError::new(
            "invalid_params",
            format!("{kind} takes no properties (got `{prop}`)"),
        );
    }
    CliError::new("invalid_params", format!("{kind} has no property `{prop}`"))
        .suggest(format!("properties: {}", known.join(", ")))
        .with_candidates(crate::suggest::closest(prop, known.iter().copied(), 3))
}

fn check_props(kind: &str, props: &Map<String, Value>, known: &[&str]) -> Result<(), CliError> {
    if let Some(k) = props.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(unsupported(kind, k, known));
    }
    Ok(())
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn as_bool(key: &str, v: &Value) -> Result<bool, CliError> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) if s == "true" || s == "on" || s == "yes" => Ok(true),
        Value::String(s) if s == "false" || s == "off" || s == "no" => Ok(false),
        _ => Err(CliError::new(
            "invalid_params",
            format!("{key}: give true or false"),
        )),
    }
}

fn as_num(key: &str, v: &Value) -> Result<f64, CliError> {
    v.as_f64()
        .or_else(|| {
            v.as_str()
                .and_then(|s| s.strip_suffix("pt").unwrap_or(s).parse().ok())
        })
        .filter(|n| n.is_finite())
        .ok_or_else(|| CliError::new("invalid_params", format!("{key}: give a finite number")))
}

/// The insert commands silently clamp out-of-range counts. Report the
/// requested edit as invalid instead of creating a differently sized object.
fn count_prop(
    key: &str,
    value: Option<&Value>,
    default: usize,
    max: usize,
) -> Result<usize, CliError> {
    let Some(value) = value else {
        return Ok(default);
    };
    let n = value.as_f64().or_else(|| value.as_str()?.parse().ok());
    match n {
        Some(n) if n.fract() == 0.0 && (1.0..=max as f64).contains(&n) => Ok(n as usize),
        _ => Err(CliError::new(
            "invalid_params",
            format!("{key}: give a whole number from 1 to {max}"),
        )),
    }
}

/// `#RRGGBB` → `RRGGBB` (document engine) or the other way round.
fn hex(v: &Value, with_hash: bool) -> String {
    let s = as_text(v);
    let bare = s.trim_start_matches('#');
    let is_hex = bare.len() == 6 && bare.chars().all(|c| c.is_ascii_hexdigit());
    match (is_hex, with_hash) {
        (true, true) => format!("#{}", bare.to_ascii_uppercase()),
        (true, false) => bare.to_ascii_uppercase(),
        _ => s,
    }
}

fn reply(path: &str, log: Log, node: Option<Value>) -> Value {
    let mut v = json!({"path": path, "commands": log.steps});
    if let Some(node) = node {
        v["node"] = node;
    }
    v
}

pub fn set(doc: &mut Doc, path: &str, props: &Map<String, Value>) -> Result<Value, CliError> {
    if props.is_empty() {
        return Err(CliError::usage("say what to change: key=value …").suggest(
            "e.g. text=\"New text\" bold=true; `weave-office help set` lists properties",
        ));
    }
    let steps = view::parse_path(path)?;
    if steps.is_empty() {
        return Err(CliError::new(
            "invalid_path",
            "set needs a node, e.g. /Sheet1/A1",
        ));
    }
    match doc.kind() {
        Kind::Word => word::set(doc, path, &steps, props),
        Kind::Sheet => sheet::set(doc, path, &steps, props),
        Kind::Slides => slides::set(doc, path, &steps, props),
        Kind::Pdf => pdf::set(doc, path, &steps, props),
    }
}

pub fn add(
    doc: &mut Doc,
    parent: &str,
    kind: &str,
    at: &Position,
    props: &Map<String, Value>,
) -> Result<Value, CliError> {
    if matches!(at, Position::Index(0)) {
        return Err(CliError::new("invalid_params", "positions start at 1"));
    }
    let steps = view::parse_path(parent)?;
    if !matches!(at, Position::End)
        && !steps.is_empty()
        && matches!(doc.kind(), Kind::Pdf | Kind::Slides)
    {
        return Err(CliError::new(
            "invalid_params",
            "position applies to pages or slides, use x and y for text",
        ));
    }
    match doc.kind() {
        Kind::Word => word::add(doc, parent, &steps, kind, at, props),
        Kind::Sheet => sheet::add(doc, parent, &steps, kind, at, props),
        Kind::Slides => slides::add(doc, parent, &steps, kind, at, props),
        Kind::Pdf => pdf::add(doc, parent, &steps, kind, at, props),
    }
}

pub fn remove(doc: &mut Doc, path: &str) -> Result<Value, CliError> {
    let steps = view::parse_path(path)?;
    if steps.is_empty() {
        return Err(CliError::new(
            "invalid_path",
            "remove needs a node, not the whole document",
        ));
    }
    match doc.kind() {
        Kind::Word => word::remove(doc, path, &steps),
        Kind::Sheet => sheet::remove(doc, path, &steps),
        Kind::Slides => slides::remove(doc, path, &steps),
        Kind::Pdf => pdf::remove(doc, path, &steps),
    }
}

/// The properties each kind of node takes (for help and errors).
pub const PROPS_HELP: &str = "Properties for set/add (key=value; key:=JSON for lists)

Documents     /body/p[N]       text style (Heading1, Normal, Title …) align (left|center|right|justify)
                               bold italic underline strike (true|false) font size color (RRGGBB) highlight
              add /body --type paragraph|heading|table|pagebreak
                               heading: level=1..9 · table: rows cols
Spreadsheets  /Sheet1/A1       value (typed input or =formula) or text (literal, e.g. text=00123)
              /Sheet1/A1:C3    values:=[[…],[…]] (from the range's top-left cell)
                               literal=true with values preserves every string, even =formulas
              cell or range    bold italic underline (true|false) color fill (#RRGGBB) font size
                               format (General|Number|Currency|Percentage|Short Date|… or a code like 0.00)
                               align (left|center|right) wrap (true|false) merge (true|false)
              /Sheet1          name tabColor
              add / --type sheet name=…      remove /Sheet2  ·  remove /Sheet1/A1:B2 clears the cells
Presentations /slide[N]        layout notes hidden
              /slide[N]/shape[M]  text (\\n starts a paragraph) bold italic underline font size color
                               align fill (#RRGGBB) x y w h (points) name
              add / --type slide layout title body · add /slide[N] --type textbox text x y w h
PDF           /page[N]         rotate (90|180|270)
              add / --type page width height · add /page[N] --type text text x y (and page_add_text options)

Position for add: --after PATH, --before PATH or --index N (1-based); default: at the end.
";

// ------------------------------------------------------------------ documents

mod word {
    use super::*;

    pub(super) const PROPS: &[&str] = &[
        "text",
        "style",
        "align",
        "bold",
        "italic",
        "underline",
        "strike",
        "font",
        "size",
        "color",
        "highlight",
    ];

    fn pos(block: u64, off: u64) -> Value {
        json!({"story": "body", "path": [block], "off": off})
    }

    /// (engine block index, text length) of `/body/p[N]`, `/body/table[N]` or `/body/block[N]`.
    fn block(doc: &Doc, path: &str, steps: &[Step]) -> Result<(u64, u64, bool), CliError> {
        let target = view::word::resolve(doc, path, steps)?;
        let para = target.block.as_para();
        Ok((
            target.index as u64,
            para.map_or(0, |p| p.len() as u64),
            para.is_none(),
        ))
    }

    fn select_all(log: &mut Log, i: u64, len: u64) -> Result<(), CliError> {
        log.run(
            "select.range",
            json!({"anchor": pos(i, 0), "focus": pos(i, len)}),
        )
        .map(drop)
    }

    fn para_len(log: &Log, i: u64) -> Result<u64, CliError> {
        view::word::blocks(log.doc)?
            .get(i as usize)
            .and_then(|b| b.as_para())
            .map(|p| p.len() as u64)
            .ok_or_else(|| CliError::new("engine", "no paragraph at the edit position"))
    }

    /// Apply `props` to the paragraph at engine block `i`.
    pub(super) fn apply(log: &mut Log, i: u64, props: &Map<String, Value>) -> Result<(), CliError> {
        check_props("a paragraph", props, PROPS)?;
        if let Some(t) = props.get("text") {
            let len = para_len(log, i)?;
            select_all(log, i, len)?;
            let t = as_text(t);
            if t.is_empty() {
                if len > 0 {
                    log.run("text.delete", json!({}))?;
                }
            } else {
                // `raw`: the text as given, without AutoCorrect (which would capitalise "a" to "A").
                log.run(
                    "text.insert",
                    json!({"text": t, "paragraphs": true, "raw": true}),
                )?;
            }
        }
        log.run("caret.set", json!({"pos": pos(i, 0)}))?;
        if let Some(s) = props.get("style") {
            log.run("para.style", json!({"style": as_text(s)}))?;
        }
        if let Some(a) = props.get("align") {
            log.run("para.align", json!({"value": as_text(a)}))?;
        }
        let chars: Vec<(&str, Value)> = props
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "text" | "style" | "align"))
            .map(|(k, v)| -> Result<(&str, Value), CliError> {
                Ok(match k.as_str() {
                    "bold" => ("format.bold", json!({"value": as_bool(k, v)?})),
                    "italic" => ("format.italic", json!({"value": as_bool(k, v)?})),
                    "underline" => ("format.underline", json!({"value": as_bool(k, v)?})),
                    "strike" => ("format.strikethrough", json!({"value": as_bool(k, v)?})),
                    "font" => ("format.font", json!({"name": as_text(v)})),
                    "size" => ("format.size", json!({"size": as_num(k, v)?})),
                    "color" => ("format.color", json!({"color": hex(v, false)})),
                    _ => ("format.highlight", json!({"color": as_text(v)})),
                })
            })
            .collect::<Result<_, _>>()?;
        if !chars.is_empty() {
            let len = para_len(log, i)?;
            select_all(log, i, len)?;
            for (id, p) in chars {
                log.run(id, p)?;
            }
        }
        Ok(())
    }

    pub(super) fn set(
        doc: &mut Doc,
        path: &str,
        steps: &[Step],
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        let (i, _, table) = block(doc, path, steps)?;
        if table {
            return Err(CliError::new(
                "invalid_path",
                "tables are changed with `run` (table.* commands) for now",
            )
            .suggest("weave-office commands word table"));
        }
        let mut log = Log::new(doc);
        apply(&mut log, i, props)?;
        let node = view::get(log.doc, path)?;
        Ok(reply(path, log, Some(node)))
    }

    pub(super) fn add(
        doc: &mut Doc,
        _parent: &str,
        steps: &[Step],
        kind: &str,
        at: &Position,
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        if steps.len() != 1 || !steps[0].is_literal("body") {
            return Err(CliError::new(
                "invalid_path",
                "documents add blocks to /body",
            ));
        }
        let mut props = props.clone();
        match kind {
            "paragraph" | "p" | "para" => {}
            "heading" => {
                let level = count_prop("level", props.remove("level").as_ref(), 1, 9)?;
                props
                    .entry("style")
                    .or_insert_with(|| json!(format!("Heading{level}")));
            }
            "title" => {
                props.entry("style").or_insert(json!("Title"));
            }
            "table" => check_props("a table", &props, &["rows", "cols"])?,
            "pagebreak" | "break" => check_props("a page break", &props, &[])?,
            other => {
                return Err(CliError::new(
                    "invalid_params",
                    format!("documents can't add `{other}`"),
                )
                .suggest("types: paragraph, heading, table, pagebreak"));
            }
        }
        if !matches!(kind, "table" | "pagebreak" | "break") {
            check_props("a paragraph", &props, PROPS)?;
        }
        let blocks = view::word::blocks(doc)?;
        // Resolve anchors before taking a mutable borrow for the edit.
        let find = |p: &str| -> Result<(u64, u64), CliError> {
            let steps = view::parse_path(p)?;
            let (i, len, table) = block(doc, p, &steps)?;
            if table {
                return Err(CliError::new(
                    "invalid_path",
                    "place new blocks next to a paragraph, not a table",
                ));
            }
            Ok((i, len))
        };
        let tail = blocks.last().and_then(|b| b.as_para());
        let last = (
            blocks.len().saturating_sub(1) as u64,
            tail.map_or(0, |p| p.len() as u64),
        );
        // Reuse the blank paragraph left at the end of a new document or after a table.
        let only_empty = tail.is_some() && last.1 == 0;
        let (target, before) = match at {
            Position::End => (last, false),
            Position::After(p) => (find(p)?, false),
            Position::Before(p) => (find(p)?, true),
            Position::Index(n) => {
                let mut paras = blocks
                    .iter()
                    .enumerate()
                    .filter_map(|(i, b)| b.as_para().map(|p| (i as u64, p.len() as u64)));
                match paras.nth(n - 1) {
                    Some(para) => (para, true),
                    None => {
                        let end = blocks.iter().filter(|b| b.as_para().is_some()).count() + 1;
                        if *n != end {
                            return Err(view::out_of_range("paragraph position", *n, end));
                        }
                        (last, false)
                    }
                }
            }
        };
        let mut log = Log::new(doc);
        let new_index = if only_empty && matches!(at, Position::End) {
            log.run("caret.set", json!({"pos": pos(last.0, 0)}))?;
            last.0
        } else if before {
            log.run("caret.set", json!({"pos": pos(target.0, 0)}))?;
            log.run("text.newParagraph", json!({}))?;
            log.run("caret.set", json!({"pos": pos(target.0, 0)}))?;
            target.0
        } else {
            log.run("caret.set", json!({"pos": pos(target.0, target.1)}))?;
            log.run("text.newParagraph", json!({}))?;
            target.0 + 1
        };
        match kind {
            "table" => {
                let rows = count_prop("rows", props.get("rows"), 2, 1000)?;
                let cols =
                    count_prop("cols", props.get("cols"), 2, wordcraft_doc::table::MAX_COLS)?;
                log.run("para.normal", json!({}))?;
                log.run("insert.table", json!({"rows": rows, "cols": cols}))?;
            }
            "pagebreak" | "break" => {
                log.run("text.pageBreak", json!({}))?;
            }
            _ => {
                props.entry("style").or_insert(json!("Normal"));
                apply(&mut log, new_index, &props)?;
            }
        }
        let path = new_path(log.doc, new_index)?;
        let node = match &path {
            Some(p) => view::get(log.doc, p)?,
            None => Value::Null,
        };
        Ok(reply(path.as_deref().unwrap_or("/body"), log, Some(node)))
    }

    /// The `/body/p[N]` or `/body/table[N]` path of engine block `index`.
    fn new_path(doc: &Doc, index: u64) -> Result<Option<String>, CliError> {
        let blocks = view::word::blocks(doc)?;
        let Some(prefix) = blocks.get(..=index as usize) else {
            return Ok(None);
        };
        let paras = prefix.iter().filter(|b| b.as_para().is_some()).count();
        Ok(Some(if blocks[index as usize].as_para().is_some() {
            format!("/body/p[{paras}]")
        } else {
            format!("/body/table[{}]", prefix.len() - paras)
        }))
    }

    pub(super) fn remove(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
        let (i, len, table) = block(doc, path, steps)?;
        let blocks = view::word::blocks(doc)?;
        let at = i as usize;
        // The engine joins paragraphs like a keyboard Delete and keeps the
        // first mark's formatting. Removing a whole block by path must retain
        // the surviving neighbour's style, list, alignment and typing mark.
        let count = blocks.len();
        let next = blocks
            .get(at + 1)
            .and_then(|b| b.as_para())
            .map(|p| (p.props.clone(), p.mark.clone()));
        let prev_len = at
            .checked_sub(1)
            .and_then(|j| blocks[j].as_para())
            .map(|p| p.len() as u64);
        let mut log = Log::new(doc);
        if table {
            log.run(
                "caret.set",
                json!({"pos": {"story": "body", "path": [i, 0, 0, 0], "off": 0}}),
            )?;
            log.run("table.deleteTable", json!({}))?;
        } else if let Some((props, mark)) = next {
            log.run(
                "select.range",
                json!({"anchor": pos(i, 0), "focus": pos(i + 1, 0)}),
            )?;
            log.run("text.delete", json!({}))?;
            // Track Changes can retain the paragraph as a marked deletion.
            if let Doc::Word(session) = &mut *log.doc
                && session.doc.body.len() == count - 1
            {
                let survivor = session
                    .doc
                    .para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(at))
                    .map_err(|e| CliError::new("engine", e.to_string()))?;
                if survivor.props != props || survivor.mark != mark {
                    survivor.props = props;
                    survivor.mark = mark;
                    survivor.touch();
                    session.relayout();
                }
            }
        } else if let Some(pl) = prev_len {
            let pi = i - 1;
            log.run(
                "select.range",
                json!({"anchor": pos(pi, pl), "focus": pos(i, len)}),
            )?;
            log.run("text.delete", json!({}))?;
        } else if len > 0 {
            // The only paragraph (or one between tables): a document keeps it, emptied.
            log.run(
                "select.range",
                json!({"anchor": pos(i, 0), "focus": pos(i, len)}),
            )?;
            log.run("text.delete", json!({}))?;
        }
        Ok(reply(path, log, None))
    }
}

// ------------------------------------------------------------------ spreadsheets

mod sheet {
    use super::*;
    use gridcraft_engine::core::{MAX_COLS, MAX_ROWS};

    const CELL_PROPS: &[&str] = &[
        "value",
        "text",
        "values",
        "literal",
        "bold",
        "italic",
        "underline",
        "color",
        "fill",
        "font",
        "size",
        "format",
        "align",
        "wrap",
        "merge",
    ];
    const SHEET_PROPS: &[&str] = &["name", "tabColor"];

    fn scalar(value: &Value) -> bool {
        !matches!(value, Value::Object(_) | Value::Array(_))
    }

    /// The engine takes only a starting cell. Check the user's explicit
    /// rectangle as well as the sheet boundaries before dispatch.
    fn check_values(address: &view::sheet::Address, values: &Value) -> Result<(), CliError> {
        let bad = || {
            CliError::new(
                "invalid_params",
                "values must be a nonempty list of nonempty rows of strings, numbers, booleans or null",
            )
        };
        let range = address.bounds;
        let (height, width) = if address.explicit {
            (range.height(), range.width())
        } else {
            (MAX_ROWS - range.start.row, MAX_COLS - range.start.col)
        };
        let rows = values
            .as_array()
            .filter(|r| !r.is_empty())
            .ok_or_else(bad)?;
        let overflow = || {
            CliError::new(
                "invalid_params",
                format!(
                    "values exceed {} (at most {height} rows and {width} columns)",
                    address.a1()
                ),
            )
            .suggest("choose a larger range or a single starting cell with room for every value")
        };
        if rows.len() > height as usize {
            return Err(overflow());
        }
        for row in rows {
            let cells = row.as_array().filter(|r| !r.is_empty()).ok_or_else(bad)?;
            if cells.len() > width as usize {
                return Err(overflow());
            }
            if !cells.iter().all(scalar) {
                return Err(bad());
            }
        }
        Ok(())
    }

    fn write_cells(
        log: &mut Log<'_>,
        sheet: &str,
        address: &view::sheet::Address,
        props: &Map<String, Value>,
    ) -> Result<(), CliError> {
        let start = address.bounds.start.a1();
        if props.contains_key("literal") && !props.contains_key("values") {
            return Err(CliError::new(
                "invalid_params",
                "literal needs values:=[[…]]; use text= for one literal string",
            ));
        }
        match (props.get("value"), props.get("text"), props.get("values")) {
            (None, None, None) => {}
            (Some(v), None, None) if !address.explicit && scalar(v) => {
                log.run(
                    "cell.set",
                    json!({"sheet": sheet, "cell": start, "input": as_text(v)}),
                )?;
            }
            (None, Some(Value::String(text)), None) if !address.explicit => {
                log.run(
                    "range.setValues",
                    json!({
                        "sheet": sheet, "range": start, "values": [[text]], "parse": "literal",
                    }),
                )?;
            }
            (None, None, Some(values)) => {
                check_values(address, values)?;
                let literal = props
                    .get("literal")
                    .map(|v| as_bool("literal", v))
                    .transpose()?
                    .unwrap_or(false);
                let mut params = json!({"sheet": sheet, "range": start, "values": values});
                if literal {
                    params["parse"] = json!("literal");
                }
                log.run("range.setValues", params)?;
            }
            _ => {
                return Err(CliError::new(
                    "invalid_params",
                    "choose exactly one: value= for one scalar, text= for one literal string, or values:=[[…]] for a range",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn set(
        doc: &mut Doc,
        path: &str,
        steps: &[Step],
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        let view::sheet::Target { name, address, .. } = view::sheet::resolve(doc, path, steps)?;
        let mut log = Log::new(doc);
        let Some(address) = address else {
            check_props("a sheet", props, SHEET_PROPS)?;
            // The tab colour first: renaming changes the name the sheet is found by.
            if let Some(v) = props.get("tabColor") {
                log.run(
                    "sheet.tabColor",
                    json!({"sheet": name, "color": hex(v, true)}),
                )?;
            }
            if let Some(v) = props.get("name") {
                log.run("sheet.rename", json!({"sheet": name, "name": as_text(v)}))?;
            }
            return Ok(reply(path, log, None));
        };
        check_props("a cell", props, CELL_PROPS)?;
        write_cells(&mut log, &name, &address, props)?;
        let range = address.a1();
        let formats: Vec<(&String, &Value)> = props
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "value" | "text" | "values" | "literal"))
            .collect();
        if !formats.is_empty() {
            log.run("sheet.activate", json!({"sheet": name}))?;
            for (k, v) in formats {
                let r = json!(range);
                let (id, p) = match k.as_str() {
                    "bold" => ("home.bold", json!({"range": r, "on": as_bool(k, v)?})),
                    "italic" => ("home.italic", json!({"range": r, "on": as_bool(k, v)?})),
                    "underline" => ("home.underline", json!({"range": r, "on": as_bool(k, v)?})),
                    "color" => ("home.fontColor", json!({"range": r, "color": hex(v, true)})),
                    "fill" => ("home.fillColor", json!({"range": r, "color": hex(v, true)})),
                    "font" => ("home.fontName", json!({"range": r, "name": as_text(v)})),
                    "size" => ("home.fontSize", json!({"range": r, "size": as_num(k, v)?})),
                    "format" => {
                        let f = as_text(v);
                        let named = [
                            "General",
                            "Number",
                            "Currency",
                            "Accounting",
                            "Short Date",
                            "Long Date",
                            "Time",
                            "Percentage",
                            "Fraction",
                            "Scientific",
                            "Text",
                        ];
                        if named.iter().any(|n| n.eq_ignore_ascii_case(&f)) {
                            ("home.numberFormat", json!({"range": r, "format": f}))
                        } else {
                            ("home.numberFormat", json!({"range": r, "code": f}))
                        }
                    }
                    "align" => match as_text(v).as_str() {
                        "left" => ("home.alignLeft", json!({"range": r})),
                        "center" | "centre" => ("home.alignCenter", json!({"range": r})),
                        "right" => ("home.alignRight", json!({"range": r})),
                        other => {
                            return Err(CliError::new(
                                "invalid_params",
                                format!("align: `{other}` (use left, center or right)"),
                            ));
                        }
                    },
                    "wrap" => ("home.wrapText", json!({"range": r, "on": as_bool(k, v)?})),
                    _ => {
                        if as_bool(k, v)? {
                            ("home.mergeCells", json!({"range": r}))
                        } else {
                            ("home.unmergeCells", json!({"range": r}))
                        }
                    }
                };
                log.run(id, p)?;
            }
        }
        let node = view::get(log.doc, &format!("/{name}/{range}"))?;
        Ok(reply(path, log, Some(node)))
    }

    pub(super) fn add(
        doc: &mut Doc,
        _parent: &str,
        steps: &[Step],
        kind: &str,
        at: &Position,
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        if kind != "sheet" || !steps.is_empty() {
            return Err(CliError::new(
                "invalid_params",
                "spreadsheets add sheets: add <file> / --type sheet name=…",
            )
            .suggest("cells already exist: change them with set /Sheet1/A1 value=…"));
        }
        check_props("a new sheet", props, &["name"])?;
        let mut p = json!({});
        if let Some(n) = props.get("name") {
            p["name"] = json!(as_text(n));
        }
        let count = view::sheet::workbook(doc)?.sheets.len();
        let before = at.insertion_index(count, |path| {
            let anchor = view::sheet::resolve(doc, path, &view::parse_path(path)?)?;
            if anchor.address.is_some() {
                return Err(CliError::new(
                    "invalid_path",
                    "anchor a sheet as /Sheet1 or /sheet[N]",
                ));
            }
            Ok(anchor.index)
        })?;
        p["before"] = json!(before);
        let mut log = Log::new(doc);
        let result = log.run("home.insertSheet", p)?;
        let name = result["name"]
            .as_str()
            .ok_or_else(|| CliError::new("engine", "the new sheet has no name"))?;
        Ok(reply(&format!("/{name}"), log, None))
    }

    pub(super) fn remove(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
        let view::sheet::Target { name, address, .. } = view::sheet::resolve(doc, path, steps)?;
        let mut log = Log::new(doc);
        match address {
            None => log.run("home.deleteSheet", json!({"sheet": name}))?,
            Some(cells) => {
                log.run("sheet.activate", json!({"sheet": name}))?;
                log.run("edit.clearContents", json!({"range": cells.a1()}))?
            }
        };
        Ok(reply(path, log, None))
    }
}

// ------------------------------------------------------------------ presentations

mod slides {
    use super::*;

    const SLIDE_PROPS: &[&str] = &["layout", "notes", "hidden"];
    const SHAPE_PROPS: &[&str] = &[
        "text",
        "bold",
        "italic",
        "underline",
        "font",
        "size",
        "color",
        "align",
        "fill",
        "x",
        "y",
        "w",
        "h",
        "name",
    ];

    /// (0-based slide index, shape id) of `/slide[N]` or `/slide[N]/shape[M]`.
    fn target(doc: &Doc, path: &str, steps: &[Step]) -> Result<(usize, Option<Value>), CliError> {
        let (slide, shape) = view::slides::resolve(doc, path, steps)?;
        let deck = view::slides::deck(doc)?;
        Ok((slide, shape.map(|j| json!(deck.slides[slide].shapes[j].id))))
    }

    /// Replace a shape's text: enter it, select everything, type, leave.
    fn set_text(log: &mut Log, id: &Value, text: &str) -> Result<(), CliError> {
        log.run("text.edit", json!({"id": id}))?;
        let current = log.run("text.get", json!({"id": id}))?;
        let paras = current["paragraphs"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let last = paras.len().saturating_sub(1);
        let last_len = paras.last().map_or(0, |p| {
            p.get("text")
                .and_then(Value::as_str)
                .or(p.as_str())
                .map_or(0, |t| t.chars().count())
        });
        log.run(
            "text.select",
            json!({"anchor": [0, 0], "caret": [last, last_len]}),
        )?;
        if text.is_empty() {
            log.run("text.delete", json!({}))?;
        } else {
            log.run("text.insert", json!({"text": text}))?;
        }
        log.run("text.exit", json!({})).map(drop)
    }

    fn apply_shape(log: &mut Log, id: &Value, props: &Map<String, Value>) -> Result<(), CliError> {
        if let Some(p) = props.keys().find(|k| !SHAPE_PROPS.contains(&k.as_str())) {
            return Err(unsupported("a shape", p, SHAPE_PROPS));
        }
        if let Some(t) = props.get("text") {
            set_text(log, id, &as_text(t))?;
        }
        let ids = json!([id]);
        let mut bounds = json!({"ids":ids});
        let mut moved = false;
        for key in ["x", "y", "w", "h"] {
            if let Some(value) = props.get(key) {
                bounds[key] = json!(as_num(key, value)?);
                moved = true;
            }
        }
        // The engine preserves unspecified dimensions, including inherited placeholder geometry.
        if moved {
            log.run("shape.setBounds", bounds)?;
        }
        if let Some(n) = props.get("name") {
            log.run("shape.rename", json!({"name": as_text(n), "id": id}))?;
        }
        if let Some(f) = props.get("fill") {
            let s = as_text(f);
            let p = if s == "none" {
                json!({"none": true, "ids": ids})
            } else {
                json!({"color": hex(f, true), "ids": ids})
            };
            log.run("shape.fill", p)?;
        }
        let text_props: Vec<(&String, &Value)> = props
            .iter()
            .filter(|(k, _)| {
                matches!(
                    k.as_str(),
                    "bold" | "italic" | "underline" | "font" | "size" | "color" | "align"
                )
            })
            .collect();
        if !text_props.is_empty() {
            // Formatting a selected shape formats all of its text.
            log.run("edit.select", json!({"ids": ids}))?;
            for (k, v) in text_props {
                let (cmd, p) = match k.as_str() {
                    "bold" => ("format.bold", json!({"on": as_bool(k, v)?})),
                    "italic" => ("format.italic", json!({"on": as_bool(k, v)?})),
                    "underline" => ("format.underline", json!({"on": as_bool(k, v)?})),
                    "font" => ("format.font", json!({"family": as_text(v)})),
                    "size" => ("format.size", json!({"size": as_num(k, v)?})),
                    "color" => ("format.color", json!({"color": hex(v, true)})),
                    _ => ("format.align", json!({"align": as_text(v)})),
                };
                log.run(cmd, p)?;
            }
        }
        Ok(())
    }

    pub(super) fn set(
        doc: &mut Doc,
        path: &str,
        steps: &[Step],
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        let (slide, shape) = target(doc, path, steps)?;
        let mut log = Log::new(doc);
        log.run("slide.go", json!({"index": slide}))?;
        let node = match shape {
            None => {
                for (k, v) in props {
                    match k.as_str() {
                        "layout" => log.run(
                            "slide.layout",
                            json!({"layout": as_text(v), "index": slide}),
                        )?,
                        "notes" => {
                            log.run("slide.notes", json!({"text": as_text(v), "index": slide}))?
                        }
                        "hidden" => log.run(
                            "slide.hide",
                            json!({"index": slide, "hidden": as_bool(k, v)?}),
                        )?,
                        other => return Err(unsupported("a slide", other, SLIDE_PROPS)),
                    };
                }
                view::get(log.doc, path)?
            }
            Some(id) => {
                apply_shape(&mut log, &id, props)?;
                // A rename can invalidate the name used in the original selector.
                view::get(log.doc, &format!("/slide[{}]/shape[@id={id}]", slide + 1))?
            }
        };
        Ok(reply(path, log, Some(node)))
    }

    pub(super) fn add(
        doc: &mut Doc,
        parent: &str,
        steps: &[Step],
        kind: &str,
        at: &Position,
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        match (kind, steps.len()) {
            ("slide", 0) => {
                let count = view::slides::deck(doc)?.slides.len();
                let at = at.numbered_index(count, "slide")?;
                let mut p = json!({"at": at});
                for (k, v) in props {
                    match k.as_str() {
                        "layout" | "title" | "body" => p[k] = json!(as_text(v)),
                        other => {
                            return Err(unsupported(
                                "a new slide",
                                other,
                                &["layout", "title", "body"],
                            ));
                        }
                    }
                }
                let mut log = Log::new(doc);
                log.run("slide.new", p)?;
                Ok(reply(&format!("/slide[{}]", at + 1), log, None))
            }
            ("textbox" | "text" | "shape", 1) if steps[0].name == "slide" => {
                check_props("a text box", props, SHAPE_PROPS)?;
                let (slide, _) = target(doc, parent, steps)?;
                let mut log = Log::new(doc);
                log.run("slide.go", json!({"index": slide}))?;
                let num = |k: &str, d: f64| {
                    props
                        .get(k)
                        .map(|v| as_num(k, v))
                        .transpose()
                        .map(|v| v.unwrap_or(d))
                };
                let rect = json!([
                    num("x", 72.0)?,
                    num("y", 72.0)?,
                    num("w", 400.0)?,
                    num("h", 60.0)?
                ]);
                let text = props.get("text").map(as_text).unwrap_or_default();
                let result = log.run("insert.textBox", json!({"rect": rect, "text": text}))?;
                let id = &result["id"];
                let added = view::slides::deck(log.doc)?.slides[slide]
                    .shapes
                    .iter()
                    .position(|sh| *id == sh.id.0)
                    .ok_or_else(|| {
                        CliError::new("engine", "the new text box could not be located")
                    })?;
                let path = format!("{parent}/shape[{}]", added + 1);
                let rest: Map<String, Value> = props
                    .iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "text" | "x" | "y" | "w" | "h"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !rest.is_empty() {
                    apply_shape(&mut log, id, &rest)?;
                }
                Ok(reply(&path, log, None))
            }
            _ => Err(CliError::new(
                "invalid_params",
                format!("can't add `{kind}` under `{parent}`"),
            )
            .suggest("add <file> / --type slide …, or add <file> /slide[N] --type textbox …")),
        }
    }

    pub(super) fn remove(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
        let (slide, shape) = target(doc, path, steps)?;
        let mut log = Log::new(doc);
        match shape {
            None => log.run("slide.delete", json!({"index": slide}))?,
            Some(id) => {
                log.run("slide.go", json!({"index": slide}))?;
                log.run("edit.delete", json!({"ids": [id]}))?
            }
        };
        Ok(reply(path, log, None))
    }
}

// ------------------------------------------------------------------ PDF

mod pdf {
    use super::*;

    fn page(doc: &Doc, path: &str, steps: &[Step]) -> Result<usize, CliError> {
        view::numbered(path, steps, "page", view::page_count(doc)?)
    }

    pub(super) fn set(
        doc: &mut Doc,
        path: &str,
        steps: &[Step],
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        let n = page(doc, path, steps)?;
        let mut log = Log::new(doc);
        for (k, v) in props {
            match k.as_str() {
                "rotate" | "rotation" => {
                    let degrees = as_num(k, v)?;
                    if props.len() != 1 || degrees % 90.0 != 0.0 || degrees.abs() > i32::MAX as f64
                    {
                        return Err(CliError::new(
                            "invalid_params",
                            "give one rotation in multiples of 90 degrees",
                        ));
                    }
                    log.run(
                        "page_rotate",
                        json!({"pages":[n], "degrees":degrees as i32}),
                    )?
                }
                other => return Err(unsupported("a page", other, &["rotate"])),
            };
        }
        let node = view::get(log.doc, path)?;
        Ok(reply(path, log, Some(node)))
    }

    pub(super) fn add(
        doc: &mut Doc,
        parent: &str,
        steps: &[Step],
        kind: &str,
        at: &Position,
        props: &Map<String, Value>,
    ) -> Result<Value, CliError> {
        match (kind, steps.len()) {
            ("page", 0) => {
                let at = at.numbered_index(view::page_count(doc)?, "page")? + 1;
                let mut p = json!({"at": at});
                for (k, v) in props {
                    match k.as_str() {
                        "width" | "height" => p[k] = json!(as_num(k, v)?),
                        other => {
                            return Err(unsupported("a new page", other, &["width", "height"]));
                        }
                    }
                }
                let mut log = Log::new(doc);
                log.run("page_insert_blank", p)?;
                Ok(reply(&format!("/page[{at}]"), log, None))
            }
            ("text", 1) if steps[0].name == "page" => {
                check_props(
                    "PDF text",
                    props,
                    &[
                        "text",
                        "x",
                        "y",
                        "at",
                        "rect",
                        "width",
                        "size",
                        "font",
                        "bold",
                        "italic",
                        "color",
                        "align",
                        "aligns",
                        "char_spacing",
                    ],
                )?;
                let xy = props.contains_key("x") || props.contains_key("y");
                let rect = props.contains_key("rect");
                if (xy && props.contains_key("at"))
                    || (rect && (xy || props.contains_key("at") || props.contains_key("width")))
                {
                    return Err(CliError::new(
                        "invalid_params",
                        "choose x/y, at or rect for PDF text placement",
                    ));
                }
                let n = page(doc, parent, steps)?;
                let mut p: Map<String, Value> = props
                    .iter()
                    .filter(|(k, _)| !matches!(k.as_str(), "x" | "y"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                p.insert("page".into(), json!(n));
                if !props.contains_key("at") && !props.contains_key("rect") {
                    let x = props
                        .get("x")
                        .map(|v| as_num("x", v))
                        .transpose()?
                        .unwrap_or(72.0);
                    let y = props
                        .get("y")
                        .map(|v| as_num("y", v))
                        .transpose()?
                        .unwrap_or(72.0);
                    p.insert("at".into(), json!([x, y]));
                }
                let mut log = Log::new(doc);
                log.run("page_add_text", Value::Object(p))?;
                Ok(reply(parent, log, None))
            }
            _ => Err(CliError::new(
                "invalid_params",
                format!("can't add `{kind}` under `{parent}`"),
            )
            .suggest(
                "add <file> / --type page, or add <file> /page[N] --type text text=… x=… y=…",
            )),
        }
    }

    pub(super) fn remove(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
        let n = page(doc, path, steps)?;
        let mut log = Log::new(doc);
        log.run("page_delete", json!({"pages": [n]}))?;
        Ok(reply(path, log, None))
    }
}
