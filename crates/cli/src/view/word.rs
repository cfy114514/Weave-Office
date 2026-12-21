//! Path operations have to see the entire document, including the part beyond the
//! engine's bounded inspection preview. Keep the live model borrowed only until the
//! next command, since a command in a batch can change both order and block type.

use super::{CliError, Doc, Step, Value, bad_path, json, out_of_range};
use wordcraft_doc::{Block, Blocks};

pub(crate) fn blocks(doc: &Doc) -> Result<&Blocks, CliError> {
    match doc {
        Doc::Word(s) => Ok(&s.doc.body),
        _ => Err(CliError::new("engine", "no word processing document")),
    }
}

pub(crate) struct Target<'a> {
    pub index: usize,
    pub block: &'a Block,
    kind: &'static str,
    ordinal: usize,
}

/// Shared only by consecutive get commands. Extend both lists in one
/// forward pass up to the largest ordinal requested so far. Neither
/// list grows according to an untrusted path index.
#[derive(Default)]
pub(crate) struct Lookup {
    paragraphs: Vec<usize>,
    tables: Vec<usize>,
}

impl Lookup {
    fn locate(
        &mut self,
        blocks: &Blocks,
        is_para: bool,
        n: usize,
        what: &str,
    ) -> Result<usize, CliError> {
        let (wanted, other) = if is_para {
            (&mut self.paragraphs, &mut self.tables)
        } else {
            (&mut self.tables, &mut self.paragraphs)
        };
        let mut next = wanted.len() + other.len();
        while wanted.len() < n {
            let block = blocks
                .get(next)
                .ok_or_else(|| out_of_range(what, n, wanted.len()))?;
            if block.as_para().is_some() == is_para {
                wanted.push(next);
            } else {
                other.push(next);
            }
            next += 1;
        }
        Ok(wanted[n - 1])
    }
}

pub(crate) fn resolve<'a>(
    doc: &'a Doc,
    path: &str,
    steps: &[Step],
) -> Result<Target<'a>, CliError> {
    resolve_with(doc, path, steps, None)
}

fn resolve_with<'a>(
    doc: &'a Doc,
    path: &str,
    steps: &[Step],
    lookup: Option<&mut Lookup>,
) -> Result<Target<'a>, CliError> {
    let [body, step] = steps else {
        return Err(bad_path(path, "name one block, e.g. /body/p[2]"));
    };
    if !body.is_literal("body") {
        return Err(bad_path(path, "document paths start with /body"));
    }
    let n = step
        .index
        .ok_or_else(|| bad_path(path, "say which one, e.g. p[1]"))?;
    let blocks = blocks(doc)?;
    let (kind, what, is_para) = match step.name.as_str() {
        "block" => {
            let block = blocks
                .get(n - 1)
                .ok_or_else(|| out_of_range("block", n, blocks.len()))?;
            return Ok(Target {
                index: n - 1,
                block,
                kind: "block",
                ordinal: n,
            });
        }
        "p" | "paragraph" => ("p", "paragraph", true),
        "table" | "tbl" => ("table", "table", false),
        other => {
            return Err(bad_path(
                path,
                &format!("unknown element `{other}` (use p, table or block)"),
            ));
        }
    };
    if let Some(lookup) = lookup {
        let index = lookup.locate(blocks, is_para, n, what)?;
        return Ok(Target {
            index,
            block: &blocks[index],
            kind,
            ordinal: n,
        });
    }
    let mut count = 0;
    for (index, block) in blocks.iter().enumerate() {
        if block.as_para().is_some() == is_para {
            count += 1;
            if count == n {
                return Ok(Target {
                    index,
                    block,
                    kind,
                    ordinal: n,
                });
            }
        }
    }
    Err(out_of_range(what, n, count))
}

/// Match the engine's document.inspect block format without laying out every page.
/// A parity test exercises paragraphs, runs and tables against the engine.
pub(crate) fn describe(index: usize, block: &Block) -> Value {
    match block {
        Block::Para(p) => {
            let style = p.props.style.as_deref().unwrap_or("Normal");
            let mut node =
                json!({"index": index, "type":"paragraph", "style":style, "len":p.len()});
            node["text"] = Value::String(p.plain_text());
            if let Some(n) = p.props.numbering.filter(|n| n.num != 0) {
                node["list"] = json!({"num":n.num,"level":n.level});
            }
            if !p.props.is_empty() {
                node["props"] = serde_json::to_value(&p.props).unwrap_or_default();
            }
            let runs: Vec<_> = p
                .run_ranges()
                .filter(|(_, props)| !props.is_empty())
                .take(50)
                .map(|(r, props)| json!({"start":r.start,"end":r.end,"props":props}))
                .collect();
            if !runs.is_empty() {
                node["runs"] = Value::Array(runs);
            }
            if !p.objects.is_empty() {
                node["objects"] = serde_json::to_value(&p.objects).unwrap_or_default();
            }
            if p.section.is_some() {
                node["sectionBreak"] = Value::Bool(true);
            }
            node
        }
        Block::Table(t) => {
            let mut node = json!({"index":index, "type":"table", "rows":t.rows.len(), "cols":t.cols(), "style": t.props.style});
            node["cells"] = Value::Array(
                t.rows
                    .iter()
                    .map(|row| {
                        Value::Array(
                            row.cells
                                .iter()
                                .map(|c| {
                                    let paragraphs: Vec<_> = c
                                        .blocks
                                        .iter()
                                        .filter_map(|b| b.as_para().map(|p| p.plain_text()))
                                        .collect();
                                    Value::String(paragraphs.join("\n"))
                                })
                                .collect(),
                        )
                    })
                    .collect(),
            );
            node
        }
    }
}

pub(super) fn get(
    doc: &Doc,
    path: &str,
    steps: &[Step],
    lookup: Option<&mut Lookup>,
) -> Result<Value, CliError> {
    if let [body] = steps
        && body.is_literal("body")
    {
        let mut result = json!({"path":"/body"});
        result["blocks"] = Value::Array(
            blocks(doc)?
                .iter()
                .enumerate()
                .map(|(i, block)| describe(i, block))
                .collect(),
        );
        return Ok(result);
    }
    let target = resolve_with(doc, path, steps, lookup)?;
    let mut node = describe(target.index, target.block);
    node["path"] = Value::String(format!("/body/{}[{}]", target.kind, target.ordinal));
    Ok(node)
}
