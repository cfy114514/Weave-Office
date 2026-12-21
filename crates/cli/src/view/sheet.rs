//! Resolving a tab or cell must never read the entire used rectangle: two
//! far-apart values alone can put it over the engine's sheet.read limit.

use super::{CliError, Doc, Step, Value, bad_path, json, out_of_range};
use gridcraft_engine::{core::RangeRef, model::Workbook};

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
