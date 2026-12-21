//! Resolving a tab or cell must never read the entire used rectangle: two
//! far-apart values alone can put it over the engine's sheet.read limit.

use super::{CliError, Doc, Step, Value, bad_path, json, out_of_range};
use gridcraft_engine::{
    core::{CellRef, RangeRef},
    display::cell_text,
    model::{Sheet, Workbook},
};

pub(crate) fn workbook(doc: &Doc) -> Result<&Workbook, CliError> {
    let Doc::Sheet(s) = doc else {
        return Err(CliError::new("engine", "no spreadsheet"));
    };
    let d = s
        .doc()
        .map_err(|e| CliError::new("engine", e.to_string()))?;
    Ok(&d.wb)
}

pub(crate) struct Target {
    pub index: usize,
    pub name: String,
    pub address: Option<Address>,
}

/// Keep the distinction between a fill anchor (A1) and an explicit limit
/// (A1:A1). Both parse to the same RangeRef. Always use its normalized corners.
pub(crate) struct Address {
    pub bounds: RangeRef,
    pub explicit: bool,
}

impl Address {
    fn parse(text: &str) -> Option<Self> {
        Some(Self {
            bounds: RangeRef::parse(text)?,
            explicit: text.contains(':'),
        })
    }

    pub fn a1(&self) -> String {
        if self.explicit && self.bounds.is_single() {
            format!("{0}:{0}", self.bounds.start)
        } else {
            self.bounds.a1()
        }
    }
}

pub(crate) fn resolve(doc: &Doc, path: &str, steps: &[Step]) -> Result<Target, CliError> {
    let (sheet, address) = match steps {
        [sheet] => (sheet, None),
        [sheet, cell] if cell.is_plain() => {
            let address = Address::parse(&cell.name)
                .ok_or_else(|| bad_path(path, "use an A1 address such as B2 or A1:C3"))?;
            (sheet, Some(address))
        }
        _ => {
            return Err(bad_path(
                path,
                "spreadsheet paths are /Sheet, /Sheet/A1 or /Sheet/A1:C3",
            ));
        }
    };
    let wb = workbook(doc)?;
    let index = match (sheet.name.as_str(), sheet.index) {
        ("sheet", Some(n)) if n <= wb.sheets.len() => n - 1,
        ("sheet", Some(n)) => return Err(out_of_range("sheet", n, wb.sheets.len())),
        (name, None) if sheet.is_plain() => wb.sheet_index(name).ok_or_else(|| {
            let names: Vec<_> = wb.sheets.iter().map(|s| s.name.clone()).collect();
            CliError::new("not_found", format!("no sheet named `{name}`"))
                .suggest(format!("sheets: {}", names.join(", ")))
                .with_candidates(names)
        })?,
        _ => return Err(bad_path(path, "name a sheet as /Sheet1 or /sheet[1]")),
    };
    Ok(Target {
        index,
        name: wb.sheets[index].name.clone(),
        address,
    })
}

pub(super) fn get(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
    let Target {
        index,
        name,
        address,
    } = resolve(doc, path, steps)?;
    if let Some(address) = address {
        let a1 = address.a1();
        let mut node = if address.explicit {
            doc.execute("sheet.read", json!({"sheet":name,"range":a1}))?
        } else {
            doc.execute("cell.get", json!({"sheet":name,"cell":a1}))?
        };
        node["path"] = Value::String(format!("/{name}/{a1}"));
        return Ok(node);
    }
    let mut values = doc.execute("sheet.read", json!({"sheet":name}))?;
    let mut result = json!({"path":format!("/{name}")});
    result["sheet"] = doc.inspect()?["sheets"][index].take();
    result["values"] = values["values"].take();
    result["range"] = values["range"].take();
    Ok(result)
}

/// Both iterators are row-major. A dynamic array can spill into a
/// styled, otherwise empty cell, so merge equal coordinates only once.
fn populated(sheet: &Sheet, range: RangeRef) -> impl Iterator<Item = CellRef> + '_ {
    let mut stored = sheet
        .cells
        .iter_range(range)
        .filter(|(_, cell)| cell.formula.is_some() || !cell.value.is_empty())
        .map(|(c, _)| c)
        .peekable();
    let mut spill = sheet
        .spill
        .range(range.start..=range.end)
        .filter(move |(c, value)| range.contains(**c) && !value.is_empty())
        .map(|(c, _)| *c)
        .peekable();
    std::iter::from_fn(move || match (stored.peek(), spill.peek()) {
        (Some(a), Some(b)) if a == b => {
            spill.next();
            stored.next()
        }
        (Some(a), Some(b)) if b < a => spill.next(),
        (Some(_), _) => stored.next(),
        (None, _) => spill.next(),
    })
}

/// Keep the exact TSV rectangle, including empty leading/trailing cells.
/// Only populated positions need the engine's number and formula formatter.
pub(super) fn text(doc: &Doc) -> Result<String, CliError> {
    let wb = workbook(doc)?;
    let mut out = String::new();
    for (index, sheet) in wb.sheets.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str("## ");
        out.push_str(&sheet.name);
        let Some(bounds) = sheet.used_range() else {
            continue;
        };
        if bounds.count() > 1_000_000 {
            return Err(CliError::new("engine", format!("sheet '{}': range larger than 1,000,000 cells", sheet.name))
                .suggest("use `view FILE cells` to read populated cells or `get FILE /sheet[1]/A1:C10` for a smaller range"));
        }
        let width = bounds.width();
        let mut next = 0;
        let mut delimit = |out: &mut String, end| {
            out.extend((next..end).map(|i| if i % width == 0 { '\n' } else { '\t' }));
            next = end;
        };
        for c in populated(sheet, bounds) {
            let index = (c.row - bounds.start.row) * width + (c.col - bounds.start.col);
            delimit(&mut out, index + 1);
            out.push_str(&cell_text(wb, sheet, c));
        }
        delimit(&mut out, bounds.count() as u32);
    }
    Ok(out)
}

/// Structured values that do not expand the rectangle between distant
/// cells. Limit the number of records, not the sheet dimensions, and
/// let callers select a window without ever silently truncating a result.
pub(crate) fn cells(doc: &Doc, path: Option<&str>) -> Result<Value, CliError> {
    if !matches!(doc, Doc::Sheet(_)) {
        return Err(CliError::usage("the cells view needs a spreadsheet"));
    }
    let target = path
        .map(|p| resolve(doc, p, &super::parse_path(p)?))
        .transpose()?;
    let wb = workbook(doc)?;
    let mut sheets = Vec::new();
    let mut count = 0;
    for (index, sheet) in wb.sheets.iter().enumerate() {
        if target.as_ref().is_some_and(|t| t.index != index) {
            continue;
        }
        let mut records = Vec::new();
        let bounds = target
            .as_ref()
            .and_then(|t| t.address.as_ref().map(|a| a.bounds))
            .or_else(|| sheet.used_range());
        if let Some(bounds) = bounds {
            for c in populated(sheet, bounds) {
                count += 1;
                if count > 100_000 {
                    return Err(CliError::new(
                        "range_too_large",
                        "cells view exceeds 100,000 populated cells",
                    )
                    .suggest(
                        "request a smaller range, for example `view FILE cells /sheet[1]/A1:Z1000`",
                    ));
                }
                let formula = sheet
                    .cell(c)
                    .and_then(|cell| cell.formula.as_ref())
                    .map(|f| format!("={}", f.text));
                let raw = sheet
                    .value_ref(c)
                    .map(gridcraft_engine::cmd::inspect::value_json);
                records.push(json!({
                    "path":format!("/sheet[{}]/{c}",index+1),
                    "cell":c.a1(),
                    "text":cell_text(wb,sheet,c),
                    "value":raw,
                    "formula":formula
                }));
            }
        }
        let mut entry = json!({"name":sheet.name,"path":format!("/sheet[{}]",index+1),"range":bounds.map(|r|r.a1())});
        entry["cells"] = Value::Array(records);
        sheets.push(entry);
    }
    let mut result = json!({"count":count});
    result["sheets"] = Value::Array(sheets);
    Ok(result)
}
