//! Resolve shapes on their own slide. The engine's shape.inspect command
//! addresses the current selection, which can be on a different slide.

use super::{CliError, Doc, Step, Value, bad_path, json, out_of_range};
use deckcraft_engine::model::{Presentation, Slide, resolve::Ctx};

pub(crate) fn deck(doc: &Doc) -> Result<&Presentation, CliError> {
    let Doc::Slides(s) = doc else {
        return Err(CliError::new("engine", "no presentation"));
    };
    let d = s
        .doc()
        .map_err(|e| CliError::new("engine", e.to_string()))?;
    Ok(&d.doc)
}

fn shape_index(slide: &Slide, step: &Step, path: &str, n: usize) -> Result<usize, CliError> {
    if step.name != "shape" {
        return Err(bad_path(
            path,
            "below a slide, address shape[M] or shape[@id=ID]",
        ));
    }
    let shapes = &slide.shapes;
    match (&step.attr, step.index) {
        (Some((key, val)), _) if key == "id" || key == "name" => {
            let mut matches = shapes.iter().enumerate().filter(|(_, sh)| {
                if key == "id" {
                    sh.id.to_string() == *val
                } else {
                    sh.name == *val
                }
            });
            let (index, _) = matches.next().ok_or_else(|| {
                CliError::new(
                    "not_found",
                    format!("no shape with {key}={val} on slide {n}"),
                )
            })?;
            if matches.next().is_some() {
                return Err(bad_path(
                    path,
                    "more than one matching shape, use a unique id or index",
                ));
            }
            Ok(index)
        }
        (_, Some(m)) if m <= shapes.len() => Ok(m - 1),
        (_, Some(m)) => Err(out_of_range("shape", m, shapes.len())),
        _ => Err(bad_path(
            path,
            "say which shape: shape[1] or shape[@id=258]",
        )),
    }
}

/// Zero-based slide and optional shape indices, valid until the next edit.
pub(crate) fn resolve(
    doc: &Doc,
    path: &str,
    steps: &[Step],
) -> Result<(usize, Option<usize>), CliError> {
    let deck = deck(doc)?;
    let (first, rest) = steps
        .split_first()
        .ok_or_else(|| bad_path(path, "presentation paths start with /slide[N]"))?;
    let n = super::numbered(
        path,
        std::slice::from_ref(first),
        "slide",
        deck.slides.len(),
    )?;
    let shape = match rest {
        [] => None,
        [step] => Some(shape_index(&deck.slides[n - 1], step, path, n)?),
        _ => {
            return Err(bad_path(
                path,
                "below a slide, address shape[M] or shape[@id=ID]",
            ));
        }
    };
    Ok((n - 1, shape))
}

pub(super) fn get(doc: &mut Doc, path: &str, steps: &[Step]) -> Result<Value, CliError> {
    let (i, shape) = resolve(doc, path, steps)?;
    let n = i + 1;
    if let Some(j) = shape {
        let deck = deck(doc)?;
        let slide = &deck.slides[i];
        let sh = &slide.shapes[j];
        let ctx = Ctx::for_slide(deck, slide);
        let mut node = deckcraft_engine::cmd::inspect::shape_summary(ctx.as_ref(), sh, 0);
        node["detail"] =
            serde_json::to_value(sh).map_err(|e| CliError::new("engine", e.to_string()))?;
        node["path"] = Value::String(format!("/slide[{n}]/shape[{}]", j + 1));
        Ok(node)
    } else {
        let mut slide = doc.execute("slide.inspect", json!({"index": i}))?;
        slide["path"] = Value::String(format!("/slide[{n}]"));
        Ok(slide)
    }
}
