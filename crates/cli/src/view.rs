//! Reading documents: plain text, an outline with addressable paths, and `get` by path.
//!
//! Paths are 1-based and follow the document's own structure:
//! - documents: `/body/p[N]` (N-th paragraph), `/body/table[N]`, `/body/block[N]` (any block)
//! - spreadsheets: `/Sheet1`, `/Sheet1/B2`, `/Sheet1/A1:C10` (a sheet may also be `sheet[N]`)
//! - presentations: `/slide[N]`, `/slide[N]/shape[M]`, `/slide[N]/shape[@id=ID]`
//! - PDF: `/page[N]`
//!
//! `/` is the whole document.

pub(crate) mod sheet;
pub(crate) mod slides;
pub(crate) mod word;

use serde_json::{Value, json};

use crate::engines::{Doc, Kind};
use crate::error::CliError;

/// One step of a path: `name`, `name[3]` or `name[@id=7]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub name: String,
    pub index: Option<usize>,
    pub attr: Option<(String, String)>,
}

impl Step {
    fn is_plain(&self) -> bool {
        self.index.is_none() && self.attr.is_none()
    }

    pub(crate) fn is_literal(&self, name: &str) -> bool {
        self.name == name && self.is_plain()
    }
}

pub fn parse_path(path: &str) -> Result<Vec<Step>, CliError> {
    if !path.starts_with('/') {
        return Err(bad_path(path, "a path starts with `/`"));
    }
    if path == "/" {
        return Ok(Vec::new());
    }
    let mut steps = Vec::new();
    for part in path[1..].split('/') {
        if part.is_empty() {
            return Err(bad_path(path, "a path step cannot be empty"));
        }
        let (name, rest) = match part.find('[') {
            Some(i) if part.ends_with(']') => (&part[..i], Some(&part[i + 1..part.len() - 1])),
            Some(_) => return Err(bad_path(path, "unclosed `[`")),
            None => (part, None),
        };
        let mut step = Step {
            name: name.to_string(),
            index: None,
            attr: None,
        };
        match rest {
            None => {}
            Some(r) if r.starts_with('@') => {
                let (k, v) = r[1..]
                    .split_once('=')
                    .ok_or_else(|| bad_path(path, "write attributes as [@id=VALUE]"))?;
                step.attr = Some((k.to_string(), v.trim_matches(['"', '\'']).to_string()));
            }
            Some(r) => {
                let n: usize = r
                    .trim()
                    .parse()
                    .map_err(|_| bad_path(path, "an index is a whole number from 1"))?;
                if n == 0 {
                    return Err(bad_path(path, "indexes start at 1"));
                }
                step.index = Some(n);
            }
        }
        steps.push(step);
    }
    Ok(steps)
}

fn bad_path(path: &str, why: &str) -> CliError {
    CliError::new("invalid_path", format!("`{path}`: {why}"))
        .suggest("run `weave-office view <file> outline` to see the paths in a document")
}

pub(crate) fn out_of_range(what: &str, n: usize, count: usize) -> CliError {
    let range = if count == 0 {
        format!("there are no {what}s")
    } else {
        format!("valid {what} range: 1-{count}")
    };
    CliError::new("not_found", format!("no {what} {n}")).suggest(range)
}

/// The node at `path`.
pub fn get(doc: &mut Doc, path: &str) -> Result<Value, CliError> {
    let steps = parse_path(path)?;
    if steps.is_empty() {
        return doc.inspect();
    }
    match doc.kind() {
        Kind::Word => word::get(doc, path, &steps),
        Kind::Sheet => sheet::get(doc, path, &steps),
        Kind::Slides => slides::get(doc, path, &steps),
        Kind::Pdf => pdf_get(doc, path, &steps),
    }
}

/// Validate a single numbered child. Also used for insertion anchors so a
/// misplaced page/slide selector cannot silently change the insertion point.
pub(crate) fn numbered(
    path: &str,
    steps: &[Step],
    what: &str,
    count: usize,
) -> Result<usize, CliError> {
    let [s] = steps else {
        return Err(bad_path(path, &format!("expected /{what}[N]")));
    };
    let n = s
        .index
        .filter(|_| s.name == what)
        .ok_or_else(|| bad_path(path, &format!("expected /{what}[N]")))?;
    if n > count {
        return Err(out_of_range(what, n, count));
    }
    Ok(n)
}

// ------------------------------------------------------------------ PDF

pub(crate) fn page_count(doc: &Doc) -> Result<usize, CliError> {
    if let Doc::Pdf { automation, id } = doc
        && let Some(d) = automation.session().docs().iter().find(|d| d.id.0 == *id)
    {
        return Ok(d.info.pages.len());
    }
    Err(CliError::new("engine", "no PDF document"))
}

fn pdf_get(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
    let n = numbered(path, steps, "page", page_count(doc)?)?;
    let Doc::Pdf { automation, id } = doc else {
        return Err(CliError::new("engine", "no PDF document"));
    };
    let p = automation
        .session()
        .docs()
        .iter()
        .find(|d| d.id.0 == *id)
        .and_then(|d| d.info.pages.get(n - 1))
        .ok_or_else(|| CliError::new("engine", "no PDF page"))?;
    let mut page = json!({"page":n, "label":p.label, "width":p.width, "height":p.height,
                          "rotation":p.rotation, "path":format!("/page[{n}]")});
    let mut text = doc.execute("text_extract", json!({"pages":[n]}))?;
    page["text"] = text
        .get_mut("pages")
        .and_then(|p| p.get_mut(0))
        .and_then(|p| p.get_mut("text"))
        .map(Value::take)
        .unwrap_or_default();
    Ok(page)
}

// ------------------------------------------------------------------ text and outline

fn clip(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut remaining = n;
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space && remaining > 0 {
            out.push(' ');
            remaining -= 1;
            space = false;
        }
        if remaining == 0 {
            out.push('…');
            break;
        }
        out.push(c);
        remaining -= 1;
    }
    out
}

/// Plain text for spreadsheets (tab-separated, one section per sheet) and presentations (one
/// section per slide).
pub fn text(doc: &mut Doc) -> Result<String, CliError> {
    match doc.kind() {
        Kind::Sheet => {
            let mut out = Vec::new();
            let names: Vec<_> = sheet::workbook(doc)?
                .sheets
                .iter()
                .map(|s| s.name.clone())
                .collect();
            for name in names {
                let v = doc.execute("sheet.read", json!({"sheet": name, "formatted": true}))?;
                out.push(format!("## {name}"));
                for row in v
                    .get("values")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let cells: Vec<String> = row
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(cell_text)
                        .collect();
                    out.push(cells.join("\t"));
                }
            }
            Ok(out.join("\n"))
        }
        Kind::Slides => {
            let mut out = Vec::new();
            for i in 0..slides::deck(doc)?.slides.len() {
                let s = doc.execute("slide.inspect", json!({"index": i}))?;
                out.push(format!("## Slide {}", i + 1));
                collect_shape_text(s.get("shapes"), &mut out);
                if let Some(notes) = s
                    .get("notes")
                    .and_then(Value::as_str)
                    .filter(|n| !n.trim().is_empty())
                {
                    out.push(format!("Notes: {notes}"));
                }
            }
            Ok(out.join("\n"))
        }
        _ => doc.text(),
    }
}

fn collect_shape_text(shapes: Option<&Value>, out: &mut Vec<String>) {
    for sh in shapes.and_then(Value::as_array).into_iter().flatten() {
        if let Some(t) = sh
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
        {
            out.push(t.to_string());
        }
        collect_shape_text(sh.get("children"), out);
    }
}

fn cell_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// One line per addressable node, each starting with its path.
pub fn outline(doc: &mut Doc) -> Result<Vec<String>, CliError> {
    let mut lines = Vec::new();
    match doc.kind() {
        Kind::Word => {
            let (mut p, mut t) = (0, 0);
            for b in word::blocks(doc)? {
                match b.as_ref() {
                    wordcraft_doc::Block::Para(para) => {
                        p += 1;
                        let style = para.props.style.as_deref().unwrap_or("Normal");
                        lines.push(format!(
                            "/body/p[{p}] ({style}) \"{}\"",
                            clip(&para.plain_text(), 80)
                        ));
                    }
                    wordcraft_doc::Block::Table(table) => {
                        t += 1;
                        lines.push(format!(
                            "/body/table[{t}] {}x{}",
                            table.rows.len(),
                            table.cols()
                        ));
                    }
                }
            }
        }
        Kind::Sheet => {
            for s in &sheet::workbook(doc)?.sheets {
                let used = s
                    .used_range()
                    .map_or_else(|| "empty".to_string(), |r| r.a1());
                lines.push(format!("/{} used={used} cells={}", s.name, s.cells.len()));
            }
        }
        Kind::Slides => {
            for i in 0..slides::deck(doc)?.slides.len() {
                let s = doc.execute("slide.inspect", json!({"index": i}))?;
                let layout = s.get("layout").and_then(Value::as_str).unwrap_or("");
                let title = s.get("title").and_then(Value::as_str).unwrap_or("");
                lines.push(format!(
                    "/slide[{}] ({layout}) \"{}\"",
                    i + 1,
                    clip(title, 60)
                ));
                for (m, sh) in s
                    .get("shapes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let kind = sh.get("kind").and_then(Value::as_str).unwrap_or("");
                    let name = sh.get("name").and_then(Value::as_str).unwrap_or("");
                    let id = sh.get("id").cloned().unwrap_or_default();
                    let text = sh
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|t| format!(" \"{}\"", clip(t, 60)))
                        .unwrap_or_default();
                    lines.push(format!(
                        "/slide[{}]/shape[{}] id={id} {kind} \"{name}\"{text}",
                        i + 1,
                        m + 1
                    ));
                }
            }
        }
        Kind::Pdf => {
            let tree = doc.inspect()?;
            let texts = doc.execute("text_extract", json!({}))?;
            let texts = texts["pages"].as_array().map_or(&[][..], Vec::as_slice);
            for (i, p) in tree
                .get("pages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let (w, h) = (
                    p.get("width").and_then(Value::as_f64).unwrap_or(0.0),
                    p.get("height").and_then(Value::as_f64).unwrap_or(0.0),
                );
                let first = texts
                    .get(i)
                    .and_then(|t| t.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                lines.push(format!(
                    "/page[{}] {w:.0}x{h:.0}pt \"{}\"",
                    i + 1,
                    clip(first, 60)
                ));
            }
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_parse() {
        let s = parse_path("/slide[2]/shape[@id=258]").unwrap();
        assert_eq!(
            s[0],
            Step {
                name: "slide".into(),
                index: Some(2),
                attr: None
            }
        );
        assert_eq!(s[1].attr, Some(("id".into(), "258".into())));
        assert_eq!(parse_path("/").unwrap(), vec![]);
        assert_eq!(parse_path("/body/p[0]").unwrap_err().code, "invalid_path");
        assert_eq!(parse_path("body").unwrap_err().code, "invalid_path");
    }
}
