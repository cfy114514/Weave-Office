use std::ffi::OsString;
use std::path::Path;

use serde_json::{Value, json};

use super::*;

/// Run the CLI with `--json` and stdin `input`; returns the exit code and the envelope.
fn cli(dir: &Path, args: &[&str], input: &str) -> (i32, Value) {
    let mut full: Vec<String> = args
        .iter()
        .map(|a| {
            // File arguments are relative to the test folder.
            if !a.starts_with('/') && !a.contains('=') && Kind::from_path(Path::new(a)).is_ok() {
                dir.join(a).to_string_lossy().into_owned()
            } else {
                a.to_string()
            }
        })
        .collect();
    full.push("--json".into());
    let out = run(&full, &mut input.as_bytes());
    let v: Value = serde_json::from_str(&out.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", out.stdout));
    (out.code, v)
}

fn ok(dir: &Path, args: &[&str]) -> Value {
    let (code, v) = cli(dir, args, "");
    assert_eq!(code, 0, "{args:?} failed: {v:#}");
    assert_eq!(v["ok"], true);
    v["data"].clone()
}

fn err(dir: &Path, args: &[&str], input: &str) -> (i32, Value) {
    let (code, v) = cli(dir, args, input);
    assert_ne!(code, 0, "{args:?} should fail: {v:#}");
    assert_eq!(v["ok"], false);
    (code, v["error"].clone())
}

#[test]
fn verbs_run_the_cli_but_files_named_like_verbs_open_the_app() {
    assert!(is_cli(&[OsString::from("view"), OsString::from("a.docx")]));
    assert!(!is_cli(&[OsString::from("a.docx")]));
    assert!(!is_cli(&[]));
    assert!(!is_cli(&[OsString::from("--smoke-startup")]));
}

#[test]
fn document_create_batch_view_and_get() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    let steps = r#"[{"command":"text.insert","params":{"text":"Quarterly report"}},
        {"command":"para.heading1"},
        {"command":"caret.docEnd"},{"command":"text.newParagraph"},{"command":"para.normal"},
        {"command":"text.insert","params":{"text":"Revenue grew 25%.\nCosts fell.","paragraphs":true}},
        {"command":"insert.table","params":{"rows":2,"cols":3}},
        {"get":"/body/p[1]"}]"#;
    let (code, v) = cli(d, &["batch", "r.docx"], steps);
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(v["data"]["results"][7]["result"]["style"], "Heading1");
    ok(
        d,
        &["run", "r.docx", "edit.replaceAll", "text=25%", "with=27%"],
    );
    let outline = ok(d, &["view", "r.docx", "outline"]);
    let lines: Vec<&str> = outline
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(lines[0], "/body/p[1] (Heading1) \"Quarterly report\"");
    assert_eq!(lines[1], "/body/p[2] (Normal) \"Revenue grew 27%.\"");
    assert!(lines.contains(&"/body/table[1] 2x3"), "{lines:?}");
    assert_eq!(
        ok(d, &["get", "r.docx", "/body/p[3]"])["text"],
        "Costs fell."
    );
    let text = ok(d, &["view", "r.docx", "text"]);
    assert!(
        text.as_str()
            .unwrap()
            .starts_with("Quarterly report\nRevenue grew 27%.")
    );
}

#[test]
fn a_failed_batch_leaves_the_file_untouched_and_reports_every_step() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    ok(d, &["run", "r.docx", "text.insert", "text=keep me"]);
    let before = std::fs::read(d.join("r.docx")).unwrap();
    let (code, e) = err(
        d,
        &["batch", "r.docx"],
        r#"[{"command":"text.insert","params":{"text":"X"}},{"command":"format.bols"},{"command":"format.bold"}]"#,
    );
    assert_eq!(code, 1);
    assert_eq!(e["code"], "batch_failed");
    let results = e["details"]["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "ok");
    assert_eq!(results[1]["status"], "failed");
    assert_eq!(results[1]["error"]["code"], "unknown_command");
    assert_eq!(results[2]["status"], "skipped");
    assert_eq!(
        std::fs::read(d.join("r.docx")).unwrap(),
        before,
        "a failed batch must not write"
    );
    assert!(
        std::fs::read_dir(d).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("weave-tmp")),
        "no temporary file is left"
    );
}

#[test]
fn mistakes_come_back_with_codes_and_suggestions() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    let (_, e) = err(d, &["run", "r.docx", "format.bols"], "");
    assert_eq!(e["code"], "unknown_command");
    assert_eq!(e["candidates"][0], "format.bold");
    let (_, e) = err(d, &["get", "r.docx", "/body/p[9]"], "");
    assert_eq!(e["code"], "not_found");
    assert_eq!(e["suggestion"], "valid paragraph range: 1-1");
    let (code, e) = err(d, &["veiw", "r.docx"], "");
    assert_eq!((code, e["code"].as_str()), (2, Some("usage")));
    assert!(e["suggestion"].as_str().unwrap().contains("view"));
    let (_, e) = err(d, &["view", "missing.docx"], "");
    assert_eq!(e["code"], "not_found");
    let (_, e) = err(d, &["create", "x.abc"], "");
    assert_eq!(e["code"], "unsupported_format");
    let (_, e) = err(d, &["create", "r.docx"], "");
    assert_eq!(e["code"], "exists");
    ok(d, &["create", "r.docx", "--force"]);
}

#[test]
fn spreadsheet_values_formulas_and_ranges() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "s.xlsx"]);
    ok(
        d,
        &[
            "run",
            "s.xlsx",
            "range.setValues",
            "range=A1",
            r#"values:=[["Region","Q1"],["North",120],["South",95],["Total","=SUM(B2:B3)"]]"#,
        ],
    );
    ok(d, &["run", "s.xlsx", "home.bold", "range=A1:B1"]);
    let cell = ok(d, &["get", "s.xlsx", "/Sheet1/B4"]);
    assert_eq!(cell["value"], json!(215.0));
    assert_eq!(cell["formula"], "=SUM(B2:B3)");
    assert_eq!(
        ok(d, &["get", "s.xlsx", "/Sheet1/A1"])["style"]["font"]["bold"],
        true
    );
    assert_eq!(
        ok(d, &["get", "s.xlsx", "/sheet[1]/A2:B2"])["values"],
        json!([["North", 120.0]])
    );
    // Text keys stay text even when they look like numbers.
    ok(d, &["run", "s.xlsx", "cell.set", "cell=C1", "input=007"]);
    assert_eq!(
        ok(d, &["view", "s.xlsx", "outline"]),
        json!(["/Sheet1 used=A1:C4 cells=9"])
    );
    let (_, e) = err(d, &["get", "s.xlsx", "/Nope/A1"], "");
    assert_eq!(e["candidates"], json!(["Sheet1"]));
    ok(d, &["export", "s.xlsx", "s.csv"]);
    assert!(
        std::fs::read_to_string(d.join("s.csv"))
            .unwrap()
            .starts_with("Region,Q1")
    );
}

#[test]
fn presentation_slides_shapes_and_text() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "p.pptx"]);
    ok(
        d,
        &[
            "run",
            "p.pptx",
            "slide.new",
            "layout=titleAndContent",
            "title=Q4 Report",
            "body=Revenue +25%",
        ],
    );
    let outline = ok(d, &["view", "p.pptx"]);
    let lines: Vec<&str> = outline
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        lines.iter().filter(|l| !l.contains("/shape[")).count(),
        2,
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("/slide[2]/shape[1]") && l.ends_with("\"Q4 Report\"")),
        "{lines:?}"
    );
    let title = ok(d, &["get", "p.pptx", "/slide[2]/shape[@name=Title 1]"]);
    assert_eq!(title["path"], "/slide[2]/shape[1]");
    let text = ok(d, &["view", "p.pptx", "text"]);
    assert!(
        text.as_str()
            .unwrap()
            .contains("## Slide 2\nQ4 Report\nRevenue +25%"),
        "{text}"
    );
    let (_, e) = err(d, &["get", "p.pptx", "/slide[5]"], "");
    assert_eq!(e["suggestion"], "valid slide range: 1-2");
}

#[test]
fn pdf_tools_get_the_open_document_filled_in() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "p.pdf"]);
    ok(
        d,
        &[
            "run",
            "p.pdf",
            "page_add_text",
            "page=1",
            "text=Hello PDF",
            "at:=[72,72]",
        ],
    );
    assert_eq!(ok(d, &["get", "p.pdf", "/page[1]"])["text"], "Hello PDF");
    assert_eq!(ok(d, &["info", "p.pdf"])["kind"], "pdf");
    // The schema shown hides `doc`, which the CLI fills in.
    let schema = ok(d, &["commands", "pdf", "page_insert_blank"]);
    assert!(schema["params"]["properties"].get("doc").is_none());
    assert_eq!(schema["params"]["required"], json!(["at"]));
}

#[test]
fn dry_run_and_out_leave_the_original_alone() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    let before = std::fs::read(d.join("r.docx")).unwrap();
    let v = ok(
        d,
        &["run", "r.docx", "text.insert", "text=draft", "--dry-run"],
    );
    assert_eq!(v["saved"], Value::Null);
    let out = d.join("copy.docx").to_string_lossy().into_owned();
    ok(
        d,
        &["run", "r.docx", "text.insert", "text=copy", "--out", &out],
    );
    assert_eq!(std::fs::read(d.join("r.docx")).unwrap(), before);
    assert_eq!(ok(d, &["get", "copy.docx", "/body/p[1]"])["text"], "copy");
    // A read-only command does not rewrite the file.
    ok(d, &["run", "r.docx", "document.selection"]);
    assert_eq!(std::fs::read(d.join("r.docx")).unwrap(), before);
}

#[test]
fn deferred_commands_allow_memory_edits_but_block_writes_across_engines() {
    for (kind, command) in [
        (Kind::Word, "file.save"),
        (Kind::Sheet, "file.exportCsv"),
        (Kind::Sheet, "file.exportPdf"),
        (Kind::Slides, "file.saveAs"),
        (Kind::Slides, "file.export"),
        (Kind::Pdf, "doc_save"),
        (Kind::Pdf, "doc_export_text"),
    ] {
        let error = check_deferred_command(kind, command, &json!({"path":"out"})).unwrap_err();
        assert_eq!(error.code, "invalid_params", "{command}");
    }
    let save = json!({"id":"file.save","params":{"doc":1,"path":"out.pdf"}});
    assert!(check_deferred_command(Kind::Pdf, "command_run", &save).is_err());
    assert!(
        check_deferred_command(
            Kind::Pdf,
            "command_batch",
            &json!({"steps":[{"id":"file.properties"}, save]})
        )
        .is_err()
    );
    for (kind, command) in [
        (Kind::Word, "text.insert"),
        (Kind::Sheet, "file.exportPdf"),
        (Kind::Slides, "file.saveBytes"),
        (Kind::Pdf, "page_add_text"),
    ] {
        check_deferred_command(kind, command, &json!({})).unwrap();
    }
}

#[test]
fn dry_runs_and_failed_batches_cannot_publish_engine_writes() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "input.docx", "--dry-run"]);
    assert!(!d.join("input.docx").exists());
    ok(d, &["create", "input.docx"]);
    let original = std::fs::read(d.join("input.docx")).unwrap();
    let output = d.join("out.docx");
    let params = json!({"path": output}).to_string();
    ok(d, &["export", "input.docx", "out.docx", "--dry-run"]);
    assert!(!output.exists());
    let (_, error) = err(
        d,
        &[
            "run",
            "input.docx",
            "file.save",
            "--params",
            &params,
            "--dry-run",
        ],
        "",
    );
    assert_eq!(error["code"], "invalid_params");
    assert!(!output.exists());
    let (_, error) = err(
        d,
        &[
            "run",
            "input.docx",
            "file.save",
            "--params",
            &params,
            "--out",
            "copy.docx",
        ],
        "",
    );
    assert_eq!(error["code"], "invalid_params");
    assert!(!output.exists() && !d.join("copy.docx").exists());
    let (_, error) = err(
        d,
        &[
            "run",
            "input.docx",
            "text.insert",
            "text=copy",
            "--out",
            "input.docx",
        ],
        "",
    );
    assert_eq!(error["code"], "invalid_path");
    let batch = json!([
        {"command":"text.insert","params":{"text":"draft"}},
        {"command":"file.save","params":{"path":d.join("input.docx")}},
        {"command":"file.exportPdf","params":{"path":d.join("escaped.pdf")}},
        {"command":"not.a.command"}
    ]);
    let (_, error) = err(
        d,
        &["batch", "input.docx", "--keep-going"],
        &batch.to_string(),
    );
    assert_eq!(error["code"], "batch_failed");
    assert_eq!(error["details"]["results"][1]["status"], "failed");
    assert!(!d.join("escaped.pdf").exists());
    assert_eq!(std::fs::read(d.join("input.docx")).unwrap(), original);
}

#[test]
fn output_formats_reject_silent_fallbacks_and_keep_existing_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for input in ["slides.pptx", "note.pdf", "book.xlsx", "word.docx"] {
        ok(d, &["create", input]);
    }
    for (source, output) in [
        ("slides.pptx", "vector.svg"),
        ("slides.pptx", "other.odp"),
        ("slides.pptx", "legacy.ppt"),
        ("slides.pptx", "report.docx"),
        ("note.pdf", "photo.jpg"),
        ("note.pdf", "data.csv"),
        ("note.pdf", "table.xlsx"),
        ("note.pdf", "no-extension"),
        ("book.xlsx", "import-only.ods"),
        ("word.docx", "legacy.doc"),
    ] {
        let path = d.join(output);
        std::fs::write(&path, b"keep this").unwrap();
        let name = path.to_str().unwrap();
        for args in [
            vec!["export", source, name],
            vec!["export", source, name, "--dry-run"],
        ] {
            let (_, error) = err(d, &args, "");
            assert_eq!(error["code"], "unsupported_format", "{args:?}: {error}");
            assert_eq!(std::fs::read(&path).unwrap(), b"keep this");
        }
    }
    for args in [
        &["create", "new.odp"][..],
        &["create", "new.pptm", "--dry-run"],
        &[
            "run",
            "note.pdf",
            "page_add_text",
            "text=test",
            "page=1",
            "at:=[72,72]",
            "--out",
            "wrong.txt",
        ],
        &[
            "run",
            "slides.pptx",
            "slide.new",
            "title=Example",
            "--out",
            "wrong.docx",
        ],
        &[
            "run",
            "slides.pptx",
            "slide.new",
            "--out",
            "wrong.jpg",
            "--dry-run",
        ],
    ] {
        assert_eq!(err(d, args, "").1["code"], "unsupported_format");
    }
    for name in ["new.odp", "new.pptm", "wrong.txt", "wrong.docx"] {
        assert!(!d.join(name).exists());
    }
}

#[test]
fn output_formats_reopen_exported_workbooks_and_presentations() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "book.xlsx"]);
    ok(d, &["run", "book.xlsx", "cell.set", "cell=A1", "input=42"]);
    ok(d, &["export", "book.xlsx", "template.XLTM"]);
    assert_eq!(
        ok(d, &["get", "template.XLTM", "/Sheet1/A1"])["value"],
        42.0
    );
    ok(d, &["create", "deck.pptx"]);
    ok(d, &["run", "deck.pptx", "slide.new", "title=Slides"]);
    for file in ["show.PPSX", "native.deckcraft"] {
        ok(d, &["export", "deck.pptx", file]);
        let text = ok(d, &["view", file, "text"]);
        assert!(text.as_str().unwrap().contains("Slides"));
    }
}

#[test]
fn output_formats_route_pdf_html_and_markdown_to_the_converter() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "input.pdf"]);
    ok(
        d,
        &[
            "run",
            "input.pdf",
            "page_add_text",
            "page=1",
            "text=Invoice",
            "at:=[72,72]",
        ],
    );
    for name in ["page.MD", "page.HTML", "page.markdown", "page.htm"] {
        let result = ok(d, &["export", "input.pdf", name]);
        assert_eq!(result["result"]["path"], result["output"]);
        let text = std::fs::read_to_string(d.join(name)).unwrap();
        assert!(text.contains("Invoice"), "{name}: {text}");
        assert!(!text.starts_with("%PDF-"));
    }
}

#[test]
fn workbook_links_are_relative_to_the_published_file_in_save_and_export() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::create_dir(d.join("reports")).unwrap();
    let src = d.join("book.xlsx");
    // A real workbook with an external reference to its neighbour. The engine must
    // calculate links relative to the final folder, never the private staging folder.
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const LINK: &str = "xl/externalLinks/_rels/externalLink1.xml.rels";
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&src).unwrap());
    for (part, xml) in [
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
            <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
            <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            <Override PartName="/xl/externalLinks/externalLink1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml"/>
        </Types>"#.to_owned()),
        ("_rels/.rels", format!(r#"<Relationships xmlns="{PKG}"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)),
        ("xl/workbook.xml", format!(r#"<workbook xmlns="{SHEET}" xmlns:r="{REL}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
            <externalReferences><externalReference r:id="rId2"/></externalReferences></workbook>"#)),
        ("xl/_rels/workbook.xml.rels", format!(r#"<Relationships xmlns="{PKG}">
            <Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/>
            <Relationship Id="rId2" Type="{REL}/externalLink" Target="externalLinks/externalLink1.xml"/></Relationships>"#)),
        ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{SHEET}"><sheetData>
            <row r="1"><c r="B1"><f>[1]Sheet1!A1</f><v>10</v></c></row></sheetData></worksheet>"#)),
        ("xl/externalLinks/externalLink1.xml", format!(r#"<externalLink xmlns="{SHEET}" xmlns:r="{REL}">
            <externalBook r:id="rId1"><sheetNames><sheetName val="Sheet1"/></sheetNames></externalBook></externalLink>"#)),
        (LINK, format!(r#"<Relationships xmlns="{PKG}"><Relationship Id="rId1" Type="{REL}/externalLinkPath" Target="Source.xlsx" TargetMode="External"/></Relationships>"#)),
    ] {
        zip.start_file(part, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    drop(zip.finish().unwrap());
    let target = |name: &str| {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(d.join(name)).unwrap()).unwrap();
        let mut rels = String::new();
        archive
            .by_name(LINK)
            .unwrap()
            .read_to_string(&mut rels)
            .unwrap();
        rels.split_once("Target=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let result = ok(d, &["export", "book.xlsx", "reports/copy.xlsx"]);
    assert_eq!(result["result"]["path"], result["output"]);
    assert_eq!(target("reports/copy.xlsx"), "../Source.xlsx");
    ok(
        d,
        &[
            "run",
            "book.xlsx",
            "cell.set",
            "cell=A1",
            "input=1",
            "--out",
            "copy.xlsx",
        ],
    );
    assert_eq!(target("copy.xlsx"), "Source.xlsx");
    ok(d, &["run", "book.xlsx", "cell.set", "cell=A1", "input=2"]);
    assert_eq!(target("book.xlsx"), "Source.xlsx");
    assert_eq!(ok(d, &["get", "book.xlsx", "/Sheet1/A1"])["value"], 2.0);
}

#[test]
fn export_protects_its_source_and_reports_the_published_path() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "input.docx"]);
    ok(d, &["run", "input.docx", "text.insert", "text=report"]);
    let original = std::fs::read(d.join("input.docx")).unwrap();
    let (_, error) = err(d, &["export", "input.docx", "input.docx"], "");
    assert_eq!(error["code"], "invalid_path");
    let result = ok(d, &["export", "input.docx", "output.txt"]);
    assert_eq!(result["output"], json!(d.join("output.txt")));
    assert_eq!(result["result"]["path"], result["output"]);
    assert_eq!(
        std::fs::read_to_string(d.join("output.txt"))
            .unwrap()
            .trim(),
        "report"
    );
    assert_eq!(std::fs::read(d.join("input.docx")).unwrap(), original);
    assert_eq!(std::fs::read_dir(d).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn aliased_destinations_and_read_only_files_are_protected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "input.docx"]);
    let source = d.join("input.docx");
    let original = std::fs::read(&source).unwrap();
    let alias = d.join("link.docx");
    symlink("input.docx", &alias).unwrap();
    err(d, &["export", "input.docx", "link.docx"], "");
    err(
        d,
        &[
            "run",
            "input.docx",
            "text.insert",
            "text=x",
            "--out",
            "link.docx",
        ],
        "",
    );
    assert_eq!(std::fs::read(&source).unwrap(), original);
    assert!(alias.is_symlink());
    let broken = d.join("broken.docx");
    symlink("missing.docx", &broken).unwrap();
    err(d, &["create", "broken.docx", "--force"], "");
    assert!(broken.is_symlink());
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o444)).unwrap();
    err(d, &["run", "input.docx", "text.insert", "text=x"], "");
    err(d, &["create", "input.docx", "--force"], "");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o640)).unwrap();
    ok(d, &["run", "link.docx", "text.insert", "text=updated"]);
    assert!(alias.is_symlink());
    assert_eq!(
        source.metadata().unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        ok(d, &["get", "input.docx", "/body/p[1]"])["text"],
        "updated"
    );
}

#[test]
fn commands_lists_and_explains() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    for kind in ["word", "sheet", "slides", "pdf", "docx", "excel", "ppt"] {
        assert!(
            ok(d, &["commands", kind]).as_array().unwrap().len() > 20,
            "{kind}"
        );
    }
    let one = ok(d, &["commands", "word", "format.bold"]);
    assert_eq!(one["id"], "format.bold");
    let found = ok(d, &["commands", "sheet", "rename"]);
    assert!(
        found
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "sheet.rename")
    );
    let help = run(&["help".into()], &mut "".as_bytes());
    assert!(help.stdout.contains("weave-office <command>"));
    let agent = run(&["help".into(), "agent".into()], &mut "".as_bytes());
    assert!(agent.stdout.contains("guide for AI agents"));
}

#[test]
fn parameters_parse_by_key() {
    let (_, v) = parse_param("rows=3").unwrap();
    assert_eq!(v, json!(3));
    let (_, v) = parse_param("text=2024").unwrap();
    assert_eq!(v, json!("2024"));
    let (_, v) = parse_param("color=000000").unwrap();
    assert_eq!(v, json!("000000"));
    let (_, v) = parse_param("on=true").unwrap();
    assert_eq!(v, json!(true));
    let (_, v) = parse_param("at:=[72,72]").unwrap();
    assert_eq!(v, json!([72, 72]));
    let (_, v) = parse_param("text:=\"x\"").unwrap();
    assert_eq!(v, json!("x"));
    assert_eq!(parse_param("at:=[oops").unwrap_err().code, "invalid_params");
}

#[test]
fn document_paths_set_add_and_remove() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    // The blank document's empty paragraph is filled, not left above the heading.
    assert_eq!(
        ok(
            d,
            &["add", "r.docx", "/body", "--type", "heading", "text=Report"]
        )["path"],
        "/body/p[1]"
    );
    ok(
        d,
        &[
            "add",
            "r.docx",
            "/body",
            "--type",
            "paragraph",
            "text=Second",
        ],
    );
    ok(
        d,
        &[
            "add",
            "r.docx",
            "/body",
            "--type",
            "paragraph",
            "text=First",
            "--before",
            "/body/p[2]",
        ],
    );
    let set = ok(
        d,
        &[
            "set",
            "r.docx",
            "/body/p[3]",
            "text=Last one",
            "bold=true",
            "color=#C00000",
            "align=center",
        ],
    );
    assert_eq!(set["node"]["text"], "Last one");
    let run = &set["node"]["runs"][0]["props"];
    assert_eq!(run["bold"], true);
    assert_eq!(run["color"], json!({"Rgb": [192, 0, 0]}));
    ok(
        d,
        &[
            "add", "r.docx", "/body", "--type", "table", "rows=2", "cols=3",
        ],
    );
    ok(
        d,
        &[
            "add",
            "r.docx",
            "/body",
            "--type",
            "paragraph",
            "text=After the table",
        ],
    );
    let outline = ok(d, &["view", "r.docx"]);
    assert_eq!(
        outline,
        json!([
            "/body/p[1] (Heading1) \"Report\"",
            "/body/p[2] (Normal) \"First\"",
            "/body/p[3] (Normal) \"Last one\"",
            "/body/table[1] 2x3",
            "/body/p[4] (Normal) \"After the table\""
        ])
    );
    ok(d, &["remove", "r.docx", "/body/p[2]"]);
    ok(d, &["remove", "r.docx", "/body/table[1]"]);
    let text = ok(d, &["view", "r.docx", "text"]);
    assert_eq!(
        text.as_str()
            .unwrap()
            .split('\n')
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>(),
        ["Report", "Last one", "After the table"]
    );
    let (_, e) = err(d, &["set", "r.docx", "/body/p[1]", "colour=red"], "");
    assert_eq!(e["candidates"], json!(["color"]));
}

#[test]
fn spreadsheet_paths_set_add_and_remove() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "s.xlsx"]);
    ok(
        d,
        &[
            "set",
            "s.xlsx",
            "/Sheet1/A1",
            r#"values:=[["Region","Q1"],["North",120],["South",95]]"#,
        ],
    );
    let total = ok(d, &["set", "s.xlsx", "/Sheet1/B4", "value==SUM(B2:B3)"]);
    assert_eq!(total["node"]["value"], json!(215.0));
    ok(
        d,
        &[
            "set",
            "s.xlsx",
            "/Sheet1/A1:B1",
            "bold=true",
            "fill=FFFF00",
            "align=center",
        ],
    );
    let b2 = ok(d, &["set", "s.xlsx", "/Sheet1/B2", "format=0.00"]);
    assert_eq!(b2["node"]["text"], "120.00");
    let a1 = ok(d, &["get", "s.xlsx", "/Sheet1/A1"]);
    assert_eq!(a1["style"]["font"]["bold"], true);
    assert_eq!(a1["style"]["align"]["h"], "Center");
    ok(d, &["set", "s.xlsx", "/Sheet1/C1", "value=007"]);
    assert_eq!(ok(d, &["get", "s.xlsx", "/Sheet1/C1"])["text"], "7");
    // Renaming and colouring in one call: the colour must not look up the old name.
    ok(
        d,
        &["set", "s.xlsx", "/Sheet1", "name=Sales", "tabColor=00B050"],
    );
    assert_eq!(
        ok(d, &["add", "s.xlsx", "/", "--type", "sheet", "name=Notes"])["path"],
        "/Notes"
    );
    ok(d, &["remove", "s.xlsx", "/Notes"]);
    ok(d, &["remove", "s.xlsx", "/Sales/A3:B3"]);
    assert_eq!(
        ok(d, &["get", "s.xlsx", "/Sales/B4"])["value"],
        json!(120.0)
    );
    assert_eq!(
        ok(d, &["view", "s.xlsx"]),
        json!(["/Sales used=A1:C4 cells=6"])
    );
}

#[test]
fn presentation_paths_set_add_and_remove() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "p.pptx"]);
    let title = ok(
        d,
        &[
            "set",
            "p.pptx",
            "/slide[1]/shape[1]",
            "text=Annual review",
            "bold=true",
        ],
    );
    assert_eq!(title["node"]["text"], "Annual review");
    ok(
        d,
        &["set", "p.pptx", "/slide[1]/shape[2]", "text=First\nSecond"],
    );
    ok(
        d,
        &[
            "set",
            "p.pptx",
            "/slide[1]/shape[1]",
            "text=Annual review 2026",
        ],
    );
    assert_eq!(
        ok(
            d,
            &[
                "add",
                "p.pptx",
                "/",
                "--type",
                "slide",
                "layout=titleAndContent",
                "title=Q4",
                "body=Revenue +25%"
            ]
        )["path"],
        "/slide[2]"
    );
    let tb = ok(
        d,
        &[
            "add",
            "p.pptx",
            "/slide[2]",
            "--type",
            "textbox",
            "text=Note",
            "x=100",
            "y=400",
            "w=300",
            "h=40",
            "fill=FFF2CC",
        ],
    );
    assert_eq!(tb["path"], "/slide[2]/shape[3]");
    ok(d, &["set", "p.pptx", "/slide[2]", "notes=Speaker notes"]);
    assert_eq!(
        ok(
            d,
            &[
                "add",
                "p.pptx",
                "/",
                "--type",
                "slide",
                "layout=blank",
                "--index",
                "1"
            ]
        )["path"],
        "/slide[1]"
    );
    ok(d, &["remove", "p.pptx", "/slide[1]"]);
    ok(d, &["remove", "p.pptx", "/slide[2]/shape[3]"]);
    let text = ok(d, &["view", "p.pptx", "text"]);
    assert_eq!(
        text,
        json!(
            "## Slide 1\nAnnual review 2026\nFirst\nSecond\n## Slide 2\nQ4\nRevenue +25%\nNotes: Speaker notes"
        )
    );
}

#[test]
fn pdf_paths_set_add_and_remove() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "p.pdf"]);
    ok(
        d,
        &["add", "p.pdf", "/page[1]", "--type", "text", "text=Hello"],
    );
    assert_eq!(
        ok(d, &["add", "p.pdf", "/", "--type", "page"])["path"],
        "/page[2]"
    );
    ok(d, &["set", "p.pdf", "/page[2]", "rotate=90"]);
    assert_eq!(ok(d, &["get", "p.pdf", "/page[2]"])["rotation"], 90);
    ok(d, &["remove", "p.pdf", "/page[1]"]);
    assert_eq!(
        ok(d, &["view", "p.pdf"]),
        json!(["/page[1] 792x612pt \"\""])
    );
}

#[test]
fn batches_mix_path_edits_and_commands_and_stay_atomic() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "r.docx"]);
    let steps = r#"[{"add":"/body","type":"heading","props":{"text":"Plan"}},
        {"add":"/body","type":"paragraph","props":{"text":"Step one"}},
        {"set":"/body/p[2]","props":{"italic":true}},
        {"command":"edit.replaceAll","params":{"text":"one","with":"1"}},
        {"get":"/body/p[2]"}]"#;
    let (code, v) = cli(d, &["batch", "r.docx"], steps);
    assert_eq!(code, 0, "{v:#}");
    assert_eq!(v["data"]["results"][4]["result"]["text"], "Step 1");
    let before = std::fs::read(d.join("r.docx")).unwrap();
    let (_, e) = err(
        d,
        &["batch", "r.docx"],
        r#"[{"remove":"/body/p[1]"},{"set":"/body/p[9]","props":{"text":"x"}}]"#,
    );
    assert_eq!(e["details"]["results"][1]["error"]["code"], "not_found");
    assert_eq!(std::fs::read(d.join("r.docx")).unwrap(), before);
}

#[test]
fn document_text_goes_in_as_typed() {
    // AutoCorrect would capitalise "a" and turn "(c)" into a symbol once the next paragraph starts.
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(d, &["create", "t.docx"]);
    ok(
        d,
        &["add", "t.docx", "/body", "--type", "paragraph", "text=a"],
    );
    ok(
        d,
        &[
            "add",
            "t.docx",
            "/body",
            "--type",
            "paragraph",
            "text=teh (c) b",
        ],
    );
    ok(
        d,
        &["add", "t.docx", "/body", "--type", "paragraph", "text=end"],
    );
    let text = ok(d, &["view", "t.docx", "text"]).to_string();
    assert!(text.contains("teh (c) b"), "{text}");
    let first = ok(d, &["get", "t.docx", "/body/p[1]"]);
    let second = ok(d, &["get", "t.docx", "/body/p[2]"]);
    assert!(
        [first["text"].clone(), second["text"].clone()].contains(&json!("a")),
        "{first:#} {second:#}"
    );
}
