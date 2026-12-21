use std::ffi::OsString;
use std::path::Path;

use serde_json::{Value, json};

use super::*;

#[cfg(any(unix, windows))]
#[test]
fn invalid_unicode_arguments_cannot_target_a_different_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut name = OsString::from("draft-");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        name.push(OsString::from_vec(vec![0xff]));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        name.push(OsString::from_wide(&[0xd800]));
    }
    name.push(".txt");
    let bad = dir.path().join(name);
    let other = dir.path().join("draft-\u{fffd}.txt");
    std::fs::write(&other, b"unrelated").unwrap();
    let args = [
        "set".into(),
        bad.into_os_string(),
        "/body/p[1]".into(),
        "text=update".into(),
        "--json".into(),
    ];
    let outcome = run_os(&args, &mut std::io::empty());
    let reply: Value = serde_json::from_str(&outcome.stdout).unwrap();
    assert_eq!(outcome.code, 2);
    assert_eq!(reply["error"]["code"], "usage");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("argument 2")
    );
    assert_eq!(std::fs::read(other).unwrap(), b"unrelated");
}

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
    assert!(is_cli(&[
        OsString::from("--json"),
        OsString::from("view"),
        OsString::from("a.docx")
    ]));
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
fn an_out_file_changed_while_the_command_runs_is_never_adopted() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.txt");
    let output = directory.path().join("copy.txt");
    std::fs::write(&input, "source").unwrap();
    let options = Opts {
        out: Some(output.clone()),
        ..Default::default()
    };
    for (other, expected) in [("new", "exists"), ("changed", "file_changed")] {
        let (mut doc, target) = open_for_edit(&options, &input).unwrap();
        std::fs::write(&output, other).unwrap();
        doc.execute("text.insert", json!({"text":"local"})).unwrap();
        let error = finish(&options, &mut doc, &input, target).unwrap_err();
        assert_eq!(error.code, expected);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), other);
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "source");
        assert_eq!(directory.path().read_dir().unwrap().count(), 2);
    }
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

#[test]
fn path_edits_on_a_sparse_sheet_never_read_its_used_rectangle() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "wide.xlsx"]);
    ok(d, &["run", "wide.xlsx", "cell.set", "cell=A1", "input=9"]);
    ok(
        d,
        &["run", "wide.xlsx", "cell.set", "cell=Z50000", "input=99"],
    );
    // The whole sheet read is deliberately bounded. Single-cell operations must still work.
    assert!(
        err(d, &["get", "wide.xlsx", "/Sheet1"], "").1["message"]
            .as_str()
            .unwrap()
            .contains("1,000,000")
    );
    let items = r#"[{"set":"/sheet[1]/A1","props":{"value":42}},
        {"set":"/SHEET1","props":{"name":"New name"}},
        {"get":"/New name/Z50000"},
        {"set":"/sheet[1]/B1:C1","props":{"values":[["左","右"]]}},
        {"remove":"/New name/Z50000"}]"#;
    let (status, reply) = cli(d, &["batch", "wide.xlsx"], items);
    assert_eq!(status, 0, "{reply}");
    assert_eq!(reply["data"]["results"][2]["result"]["value"], 99.0);
    assert_eq!(
        ok(d, &["get", "wide.xlsx", "/new name/a1:c1"])["values"],
        json!([[42.0, "左", "右"]])
    );
    assert!(ok(d, &["get", "wide.xlsx", "/sheet[1]/Z50000"])["value"].is_null());
    assert_eq!(
        err(d, &["get", "wide.xlsx", "/Sheet1"], "").1["candidates"],
        json!(["New name"])
    );
}

#[test]
fn path_edits_reach_the_real_end_of_long_word_documents() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let text = (1..=2030)
        .map(|i| format!("第 {i} 段"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(d.join("source.txt"), &text).unwrap();
    ok(d, &["export", "source.txt", "long.docx"]);
    assert_eq!(
        ok(d, &["get", "long.docx", "/body/p[2001]"])["text"],
        "第 2001 段"
    );
    let steps = r#"[{"set":"/body/block[2030]","props":{"text":"新结尾","bold":true}},
        {"add":"/body","type":"paragraph","props":{"text":"追加内容"}},
        {"add":"/body","type":"paragraph","before":"/body/p[2029]","props":{"text":"插入内容"}},
        {"remove":"/body/p[2003]"},
        {"get":"/body/paragraph[2031]"}]"#;
    let (status, value) = cli(d, &["batch", "long.docx"], steps);
    assert_eq!(status, 0, "{value}");
    let results = &value["data"]["results"];
    assert_eq!(results[1]["result"]["path"], "/body/p[2031]");
    assert_eq!(results[4]["result"]["text"], "追加内容");
    let full = ok(d, &["view", "long.docx", "json"]);
    let body = ok(d, &["get", "long.docx", "/body"]);
    assert_eq!(body["blocks"], full["blocks"]);
    let blocks = body["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 2031);
    for (index, expected) in [
        (1999, "第 2000 段"),
        (2002, "第 2004 段"),
        (2027, "插入内容"),
        (2028, "第 2029 段"),
        (2029, "新结尾"),
        (2030, "追加内容"),
    ] {
        assert_eq!(blocks[index]["text"], expected, "at {index}");
    }
    assert_eq!(blocks[2029]["runs"][0]["props"]["bold"], true);
    let lines = ok(d, &["view", "long.docx", "outline"]);
    assert_eq!(lines.as_array().unwrap().len(), 2031);
    assert!(lines[2030].as_str().unwrap().contains("追加内容"));
    assert_eq!(
        err(d, &["get", "long.docx", "/body/p[2032]"], "").1["code"],
        "not_found"
    );
}

#[test]
fn path_reads_keep_the_word_engine_block_schema() {
    let mut doc = Doc::blank(Kind::Word, None).unwrap();
    for (command, params) in [
        ("para.heading1", json!({})),
        ("text.insert", json!({"text":"有样式 • text"})),
        ("text.newParagraph", json!({})),
        ("format.bold", json!({"value":true})),
        ("text.insert", json!({"text":"Bold 🐈"})),
        ("insert.table", json!({"rows":2,"cols":3})),
    ] {
        doc.execute(command, params).unwrap();
    }
    let inspect = doc.execute("document.inspect", json!({})).unwrap();
    let body = view::get(&mut doc, "/body").unwrap();
    assert_eq!(body["blocks"], inspect["blocks"]);
    for (i, b) in inspect["blocks"].as_array().unwrap().iter().enumerate() {
        let path = format!("/body/block[{}]", i + 1);
        let mut got = view::get(&mut doc, &path).unwrap();
        assert_eq!(got.as_object_mut().unwrap().remove("path").unwrap(), path);
        assert_eq!(&got, b);
    }
}

#[test]
fn path_errors_do_not_silently_edit_a_different_node() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for file in ["s.xlsx", "r.docx", "p.pptx", "a.pdf"] {
        ok(d, &["create", file]);
        let before = std::fs::read(d.join(file)).unwrap();
        let error = err(d, &["set", file, "/", "value=1"], "").1;
        assert_eq!(error["code"], "invalid_path", "{file}: {error}");
        assert_eq!(before, std::fs::read(d.join(file)).unwrap());
    }
    ok(d, &["set", "s.xlsx", "/Sheet1/A1", "value=77"]);
    let before = std::fs::read(d.join("s.xlsx")).unwrap();
    for path in [
        "/Fake[1]/A1",
        "/Sheet1[@name=other]/A1",
        "/Sheet1/A1[3]",
        "/Sheet1/A1/ignored",
        "/Sheet1/A1:B2,C1",
        "/Sheet1/Sheet1!A1",
    ] {
        for args in [
            &["set", "s.xlsx", path, "value=42"][..],
            &["remove", "s.xlsx", path],
            &["get", "s.xlsx", path],
        ] {
            assert_eq!(err(d, args, "").1["code"], "invalid_path", "{args:?}");
            assert_eq!(before, std::fs::read(d.join("s.xlsx")).unwrap());
        }
    }
    let (_, fail) = err(
        d,
        &["batch", "s.xlsx"],
        r#"[{"set":"/Sheet1/A1","props":{"value":10}},{"remove":"/Sheet1/A1/extra"}]"#,
    );
    assert_eq!(fail["code"], "batch_failed");
    assert_eq!(before, std::fs::read(d.join("s.xlsx")).unwrap());
    for args in [
        &["get", "r.docx", "/body[2]/p[1]"][..],
        &[
            "add",
            "r.docx",
            "/body[2]",
            "--type",
            "paragraph",
            "text=Oops",
        ],
        &[
            "add",
            "a.pdf",
            "/",
            "--type",
            "page",
            "--after",
            "/slide[1]",
        ],
        &[
            "add",
            "p.pptx",
            "/",
            "--type",
            "slide",
            "--before",
            "/slide[1]/shape[1]",
        ],
    ] {
        assert_eq!(err(d, args, "").1["code"], "invalid_path", "{args:?}");
    }
}

#[test]
fn path_shape_detail_is_for_the_addressed_slide_and_keeps_selection() {
    let mut doc = Doc::blank(Kind::Slides, None).unwrap();
    doc.execute(
        "slide.new",
        json!({"layout":"titleAndContent","title":"Slide two"}),
    )
    .unwrap();
    doc.execute("slide.go", json!({"index":0})).unwrap();
    let selection = doc.inspect().unwrap()["selection"].clone();
    let summary = view::get(&mut doc, "/slide[2]/shape[1]").unwrap();
    assert_eq!(summary["text"], "Slide two");
    assert_eq!(summary["detail"]["id"], summary["id"]);
    assert_eq!(selection, doc.inspect().unwrap()["selection"]);
    let name = summary["name"].as_str().unwrap();
    let reply = edit::set(
        &mut doc,
        &format!("/slide[2]/shape[@name={name}]"),
        json!({"name":"Renamed"}).as_object().unwrap(),
    )
    .unwrap();
    assert_eq!(reply["node"]["name"], "Renamed");
    assert_eq!(reply["node"]["id"], summary["id"]);
}

#[test]
fn partial_shape_moves_preserve_the_other_coordinates_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "p.pptx"]);
    let added = ok(
        d,
        &[
            "add",
            "p.pptx",
            "/slide[1]",
            "--type",
            "textbox",
            "text=原文",
            "x=100",
            "y=330",
            "w=250",
            "h=40",
        ],
    );
    let path = added["path"].as_str().unwrap();
    let mut expected = ok(d, &["get", "p.pptx", path])["box"].clone();
    assert!(
        expected
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v.as_f64().unwrap() > 0.0)
    );
    for (index, property) in ["x=120", "y=280", "w=190", "h=55"].iter().enumerate() {
        let new_value = property[2..].parse::<f64>().unwrap();
        expected[index] = json!(new_value);
        let result = ok(d, &["set", "p.pptx", path, property]);
        assert_eq!(result["node"]["box"], expected);
        let reopened = ok(d, &["get", "p.pptx", path]);
        assert_eq!(reopened["box"], expected);
        assert_eq!(reopened["text"], "原文");
    }
}

#[test]
fn paths_preserve_page_metadata_and_resolve_live_sheet_anchors() {
    let mut doc = Doc::blank(Kind::Pdf, None).unwrap();
    for _ in 0..2 {
        edit::add(
            &mut doc,
            "/",
            "page",
            &edit::Position::Before("/page[1]".into()),
            &serde_json::Map::new(),
        )
        .unwrap();
    }
    let expected = doc.inspect().unwrap()["pages"][2].clone();
    let mut single = view::get(&mut doc, "/page[3]").unwrap();
    assert_eq!(
        single.as_object_mut().unwrap().remove("path").unwrap(),
        "/page[3]"
    );
    assert!(single.as_object_mut().unwrap().remove("text").is_some());
    assert_eq!(single, expected);
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "s.xlsx"]);
    let batch = r#"[{"add":"/","type":"sheet","props":{"name":"Last"}},
        {"add":"/","type":"sheet","before":"/Last","props":{"name":"Mid"}},
        {"add":"/","type":"sheet","after":"/sheet[1]","props":{"name":"Next"}},
        {"add":"/","type":"sheet","index":1,"props":{"name":"First"}},
        {"add":"/","type":"sheet","props":{"name":"End"}}]"#;
    let (code, value) = cli(d, &["batch", "s.xlsx"], batch);
    assert_eq!(code, 0, "{value}");
    let root = ok(d, &["get", "s.xlsx", "/"]);
    let names: Vec<_> = root["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["First", "Sheet1", "Next", "Mid", "Last", "End"]);
    let before = std::fs::read(d.join("s.xlsx")).unwrap();
    for anchor in [
        "/First/A1",
        "/First/",
        "//sheet[1]",
        "/sheet[42]",
        "/sheet[1]/A1/extra",
    ] {
        err(
            d,
            &["add", "s.xlsx", "/", "--type", "sheet", "--before", anchor],
            "",
        );
        assert_eq!(before, std::fs::read(d.join("s.xlsx")).unwrap());
    }
}

#[test]
fn invalid_or_conflicting_batch_positions_do_not_default_to_append() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "s.xlsx"]);
    let before = std::fs::read(d.join("s.xlsx")).unwrap();
    for payload in [
        r#"[{"add":"/","type":"sheet","index":0}]"#,
        r#"[{"add":"/","type":"sheet","index":"bad"}]"#,
        r#"[{"add":"/","type":"sheet","index":2.5}]"#,
        r#"[{"add":"/","type":"sheet","before":1}]"#,
        r#"[{"add":"/","type":"sheet","after":null}]"#,
        r#"[{"add":"/","type":"sheet","after":"/Sheet1","index":1}]"#,
        r#"[{"remove":"/Sheet1/A1","set":"/Sheet1/B1","props":{"value":23}}]"#,
        r#"[{"set":"/Sheet1/B1","props":{"value":25},"command":"file.info"}]"#,
    ] {
        assert_eq!(
            err(d, &["batch", "s.xlsx"], payload).1["code"],
            "invalid_params",
            "{payload}"
        );
        assert_eq!(before, std::fs::read(d.join("s.xlsx")).unwrap());
    }
    assert_eq!(
        err(
            d,
            &[
                "add", "s.xlsx", "/", "--type", "sheet", "--after", "/Sheet1", "--index", "1"
            ],
            ""
        )
        .1["code"],
        "usage"
    );
    assert_eq!(before, std::fs::read(d.join("s.xlsx")).unwrap());
}

#[test]
fn text_batch_preview_stops_at_unicode_boundaries_without_changing_json() {
    assert_eq!(short_result(&Value::Null), "");
    for v in [
        json!(false),
        json!("🙂".repeat(118)),
        json!("你好".repeat(300)),
        json!({"cells":vec!["\n🐱";1024]}),
    ] {
        let line = v.to_string();
        let expected = if line.chars().count() > 120 {
            format!(": {}…", line.chars().take(120).collect::<String>())
        } else {
            format!(": {line}")
        };
        assert_eq!(short_result(&v), expected);
    }
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(d, &["create", "s.xlsx"]);
    let long = "a文🙂".repeat(100);
    let payload =
        json!([{"set":"/Sheet1/A1","props":{"value":long}},{"get":"/Sheet1/A1"}]).to_string();
    let args = [
        "batch".into(),
        d.join("s.xlsx").to_string_lossy().into_owned(),
        "--dry-run".into(),
    ];
    let out = run(&args, &mut payload.as_bytes());
    assert_eq!(out.code, 0);
    assert!(out.stdout.lines().all(|line| line.ends_with('…')));
    let (code, reply) = cli(d, &["batch", "s.xlsx", "--dry-run"], &payload);
    assert_eq!(code, 0);
    assert_eq!(reply["data"]["results"][1]["result"]["value"], long);
    assert_eq!(reply["notes"][0], "dry run: nothing written");
}

#[test]
fn matrix_edits_use_the_same_normalized_corners_as_reads_and_formatting() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "grid.xlsx"]);
    ok(
        d,
        &[
            "set",
            "grid.xlsx",
            "/Sheet1/A1",
            "values:=[[1,2,3],[4,5,6],[7,8,9]]",
        ],
    );
    for path in ["/sheet[1]/B2:A1", "/Sheet1/$B$1:$A$2", "/Sheet1/a2:b1"] {
        let reply = ok(
            d,
            &[
                "set",
                "grid.xlsx",
                path,
                "values:=[[11,12],[21,22]]",
                "bold=true",
            ],
        );
        assert_eq!(reply["node"]["path"], "/Sheet1/A1:B2");
        assert_eq!(reply["node"]["values"], json!([[11.0, 12.0], [21.0, 22.0]]));
        let reopened = ok(d, &["get", "grid.xlsx", "/Sheet1/A1:C3"]);
        assert_eq!(
            reopened["values"],
            json!([[11.0, 12.0, 3.0], [21.0, 22.0, 6.0], [7.0, 8.0, 9.0]])
        );
    }
    let one = ok(
        d,
        &["set", "grid.xlsx", "/Sheet1/B2:B2", "values:=[[false]]"],
    );
    assert_eq!(one["node"]["values"], json!([[false]]));
    ok(
        d,
        &[
            "set",
            "grid.xlsx",
            "/Sheet1/XFC1048575",
            "values:=[[1,2],[3,4]]",
        ],
    );
    let corner = ok(d, &["get", "grid.xlsx", "/Sheet1/XFD1048576"]);
    assert_eq!(corner["value"], 4.0);
}

#[test]
fn literal_cells_round_trip_without_guessing_types_or_evaluating_formulas() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "ids.xlsx"]);
    ok(
        d,
        &["set", "ids.xlsx", "/Sheet1/A1", "text=0000042", "bold=true"],
    );
    ok(d, &["set", "ids.xlsx", "/Sheet1/B1", "format=Text"]);
    ok(d, &["set", "ids.xlsx", "/Sheet1/B1", "text==A1+1"]);
    ok(d, &["set", "ids.xlsx", "/Sheet1/C1", "text=true"]);
    ok(d, &["set", "ids.xlsx", "/Sheet1/D1", "text=null"]);
    ok(d, &["set", "ids.xlsx", "/Sheet1/E3", "value=clear-me"]);
    let matrix = json!([
        [
            "6222000000001234567",
            "05.04.2026",
            "2.500",
            "TRUE",
            "单\n号"
        ],
        ["=1+2", "+A1", "'保留", true, null]
    ]);
    ok(
        d,
        &[
            "set",
            "ids.xlsx",
            "/Sheet1/E3:A2",
            &format!("values:={matrix}"),
            "literal=true",
        ],
    );
    let one = ok(d, &["get", "ids.xlsx", "/Sheet1/A1:D1"]);
    assert_eq!(one["values"], json!([["0000042", "=A1+1", "true", "null"]]));
    let many = ok(d, &["get", "ids.xlsx", "/Sheet1/A2:E3"]);
    assert_eq!(many["values"], matrix);
    for cell in ["B1", "A3", "B3"] {
        let node = ok(d, &["get", "ids.xlsx", &format!("/Sheet1/{cell}")]);
        assert!(node["formula"].is_null(), "{node}");
    }
    let steps = r#"[{"set":"/Sheet1/A4","props":{"text":"=3+4"}},
                    {"set":"/Sheet1/B4","props":{"literal":true,"values":[["001",3.5]]}},
                    {"set":"/Sheet1/D4","props":{"literal":false,"values":[["=C4*2","002"]]}}]"#;
    let (code, reply) = cli(d, &["batch", "ids.xlsx"], steps);
    assert_eq!(code, 0, "{reply}");
    let row = ok(d, &["get", "ids.xlsx", "/Sheet1/A4:E4"]);
    assert_eq!(row["values"], json!([["=3+4", "001", 3.5, 7.0, 2.0]]));
    let formula = ok(d, &["get", "ids.xlsx", "/Sheet1/D4"]);
    assert_eq!(formula["formula"], "=C4*2");
}

#[test]
fn ambiguous_literal_options_fail_without_publishing_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "ids.xlsx"]);
    let original = std::fs::read(d.join("ids.xlsx")).unwrap();
    for args in [
        &["A1", "text=001", "value=1"][..],
        &["A1", "values:=[[2]]", "text=abc"],
        &["A1", "text=abc", "literal=false"],
        &["A1", "value=1", "literal=true"],
        &["A1", "literal=true"],
        &["A1", "values:=[[1]]", "literal:=0"],
        &["A1", "values:=[[1]]", "literal=typo"],
        &["A1", "text:=123"],
        &["A1", "text:=null"],
        &["A1:A1", "text=one"],
        &["A1:B2", "text=abc"],
        &["XFD1", "values:=[[1,2]]", "literal=true"],
    ] {
        let path = format!("/Sheet1/{}", args[0]);
        let mut cmd = vec!["set", "ids.xlsx", &path, "--out", "bad.xlsx"];
        cmd.extend_from_slice(&args[1..]);
        let (_, error) = err(d, &cmd, "");
        assert_eq!(error["code"], "invalid_params", "{cmd:?}");
        assert!(!d.join("bad.xlsx").exists());
    }
    ok(
        d,
        &["set", "ids.xlsx", "/Sheet1/A1", "text=001", "--dry-run"],
    );
    assert_eq!(std::fs::read(d.join("ids.xlsx")).unwrap(), original);
}

#[test]
fn invalid_matrices_never_write_partial_cells_or_an_output_copy() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "grid.xlsx"]);
    let original = std::fs::read(d.join("grid.xlsx")).unwrap();
    for (address, values) in [
        ("A1:B1", "[[1,2,3]]"),
        ("B2:A1", "[[1],[2,3,4]]"),
        ("A1:A1", "[[1],[2]]"),
        ("XFD1", "[[1,2]]"),
        ("C1048576", "[[1],[2]]"),
        ("A1", "[1,2]"),
        ("A1", "[]"),
        ("A1", "[[]]"),
        ("A1", "[[{}]]"),
        ("A1", "[[[]]]"),
    ] {
        let (_, error) = err(
            d,
            &[
                "set",
                "grid.xlsx",
                &format!("/Sheet1/{address}"),
                &format!("values:={values}"),
            ],
            "",
        );
        assert_eq!(error["code"], "invalid_params");
    }
    err(
        d,
        &[
            "set",
            "grid.xlsx",
            "/Sheet1/A1",
            "value=first",
            "values:=[[1,2]]",
        ],
        "",
    );
    err(d, &["set", "grid.xlsx", "/Sheet1/A1", "value:=[1,2]"], "");
    let steps = r#"[{"set":"/Sheet1/C1","props":{"value":"edited"}},{"set":"/Sheet1/A1:B1","props":{"values":[[11,12,13]]}}]"#;
    let (_, error) = err(d, &["batch", "grid.xlsx", "--out", "copy.xlsx"], steps);
    assert_eq!(
        error["details"]["results"][1]["error"]["code"],
        "invalid_params"
    );
    assert!(!d.join("copy.xlsx").exists());
    assert_eq!(std::fs::read(d.join("grid.xlsx")).unwrap(), original);
}

#[test]
fn deleting_a_heading_keeps_its_neighbours_formatting_after_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "chapters.docx"]);
    let steps = r#"[{"add":"/body","type":"heading","props":{"text":"第一章","level":3}},
        {"add":"/body","type":"paragraph","props":{"text":"内容","bold":true,"align":"right"}},
        {"add":"/body","type":"heading","props":{"text":"第二章","level":2}}]"#;
    let (code, out) = cli(d, &["batch", "chapters.docx"], steps);
    assert_eq!(code, 0, "{out}");
    let before = ok(d, &["get", "chapters.docx", "/body/p[2]"]);
    ok(d, &["remove", "chapters.docx", "/body/p[1]"]);
    let after = ok(d, &["get", "chapters.docx", "/body/p[1]"]);
    assert_eq!(after["style"], "Normal");
    assert_eq!(after["text"], before["text"]);
    assert_eq!(after["runs"], before["runs"]);
    let Doc::Word(session) = Doc::open(&d.join("chapters.docx"), None).unwrap() else {
        unreachable!()
    };
    let align = session.doc.body[0].as_para().unwrap().props.align;
    assert_eq!(align, Some(wordcraft_doc::Align::Right));
    ok(d, &["remove", "chapters.docx", "/body/block[1]"]);
    let last = ok(d, &["get", "chapters.docx", "/body/p[1]"]);
    assert_eq!(last["style"], "Heading2");
    assert_eq!(last["text"], "第二章");
}

#[test]
fn unambiguous_switches_and_dry_runs_are_required_before_opening_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "grid.xlsx"]);
    let original = std::fs::read(d.join("grid.xlsx")).unwrap();
    for flags in [
        &["--password", "--dry-run"][..],
        &["--password", "--json"],
        &["--out", "-i", "steps.json"],
        &["--out", "copy.xlsx", "-o", "other.xlsx"],
        &["--force"],
        &["--type", "sheet"],
        &["--index", "1"],
        &["--commands", "[]"],
        &["value=overwritten"],
        &["--params", r#"{"value":false}"#],
        &["--params", "{}", "--params", "{}"],
    ] {
        let mut args = vec!["set", "grid.xlsx", "/Sheet1/A1", "value=edited"];
        args.extend_from_slice(flags);
        let (code, _) = err(d, &args, "");
        assert_eq!(code, 2, "{args:?}");
    }
    ok(
        d,
        &[
            "set",
            "grid.xlsx",
            "/Sheet1/A1",
            "value=safe",
            "--password=--literal",
            "--dry-run",
        ],
    );
    err(
        d,
        &[
            "batch",
            "grid.xlsx",
            "--commands",
            "[]",
            "--input",
            "steps.json",
        ],
        "",
    );
    assert_eq!(std::fs::read(d.join("grid.xlsx")).unwrap(), original);
    assert_eq!(std::fs::read_dir(d).unwrap().count(), 1);
}

#[test]
fn rejects_ignored_fields_and_unintended_removals_in_batches() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    ok(d, &["create", "grid.xlsx"]);
    ok(d, &["set", "grid.xlsx", "/Sheet1/A1", "value=keep"]);
    let original = std::fs::read(d.join("grid.xlsx")).unwrap();
    for batch in [
        r#"[{"remove":"/Sheet1/A1","if":false}]"#,
        r#"[{"remove":"/Sheet1/B2","remove":"/Sheet1/A1"}]"#,
        r#"[{"set":"/Sheet1/A1","props":{"value":"first","val\u0075e":"second"}}]"#,
        r#"{"commands":[{"remove":"/Sheet1/A1"}],"dry_run":true}"#,
        r#"[{"add":"/","type":"sheet","prosp":{"name":"ignored"}}]"#,
        r#"[{"get":"/Sheet1","props":{}}]"#,
        r#"[{"command":"cell.set","params":{"cell":"A1","input":"no"},"args":{}}]"#,
        r#"[{"op":"cell.set","args":null}]"#,
        r#"[{"set":"/Sheet1/A1","props":{"value":"no"},"before":"/Sheet1"}]"#,
    ] {
        let (_, error) = err(d, &["batch", "grid.xlsx", "--keep-going"], batch);
        assert_eq!(error["code"], "invalid_params", "{batch}");
    }
    assert_eq!(std::fs::read(d.join("grid.xlsx")).unwrap(), original);
    let batch = r#"{"commands":[{"op":"cell.set","args":{"cell":"A1","input":"yes"}}]}"#;
    assert_eq!(cli(d, &["batch", "grid.xlsx"], batch).0, 0);
    assert_eq!(ok(d, &["get", "grid.xlsx", "/Sheet1/A1"])["value"], "yes");
}

#[test]
fn insertion_positions_sizes_and_properties_are_checked_instead_of_clamped() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    for (name, parent, kind, property) in [
        ("doc.docx", "/body", "heading", "level=0"),
        ("doc.docx", "/body", "heading", "level=10"),
        ("doc.docx", "/body", "heading", "level=NaN"),
        ("doc.docx", "/body", "paragraph", "size=inf"),
        ("doc.docx", "/body", "table", "rows=1.2"),
        ("doc.docx", "/body", "table", "cols=64"),
        ("doc.docx", "/body", "table", "row=2"),
        ("doc.docx", "/body", "pagebreak", "text=lost"),
        ("grid.xlsx", "/", "sheet", "nmae=lost"),
        ("grid.xlsx", "/", "sheet", "--index=3"),
        ("doc.docx", "/body", "paragraph", "--index=3"),
        ("slides.pptx", "/", "slide", "--index=99"),
        ("file.pdf", "/", "page", "--index=99"),
    ] {
        let path = d.join(name);
        if !path.exists() {
            ok(d, &["create", name]);
        }
        let original = std::fs::read(&path).unwrap();
        err(d, &["add", name, parent, "--type", kind, property], "");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
    ok(
        d,
        &[
            "add",
            "grid.xlsx",
            "/",
            "--type=sheet",
            "name=end",
            "--index=2",
        ],
    );
    err(d, &["set", "file.pdf", "/page[1]", "rotate=90.5"], "");
    err(
        d,
        &[
            "add",
            "file.pdf",
            "/page[1]",
            "--type=text",
            "text=oops",
            "x=1",
            "at:=[2,3]",
        ],
        "",
    );
}

#[cfg(unix)]
#[test]
fn output_links_cannot_disguise_other_formats_even_with_force() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let notes = d.join("notes.txt");
    std::fs::write(&notes, "重要记录").unwrap();
    symlink("notes.txt", d.join("alias.xlsx")).unwrap();
    ok(d, &["create", "input.xlsx"]);
    for args in [
        &["create", "alias.xlsx", "--force"][..],
        &["export", "input.xlsx", "alias.xlsx"],
        &[
            "set",
            "input.xlsx",
            "/Sheet1/A1",
            "value=1",
            "--out",
            "alias.xlsx",
        ],
        &[
            "set",
            "input.xlsx",
            "/Sheet1/A1",
            "value=1",
            "--out",
            "alias.xlsx",
            "--dry-run",
        ],
    ] {
        assert_eq!(err(d, args, "").1["code"], "invalid_path");
        assert_eq!(std::fs::read_to_string(&notes).unwrap(), "重要记录");
        assert!(d.join("alias.xlsx").is_symlink());
    }
}

#[test]
fn mixed_line_endings_in_unchanged_tail_follow_inserted_and_removed_rows() {
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let file = d.join("notes.txt");
    let before = b"A\r\nB\nC\rD\r\n";
    std::fs::write(&file, before).unwrap();
    ok(d, &["remove", "notes.txt", "/body/p[2]"]);
    assert_eq!(std::fs::read(&file).unwrap(), b"A\r\nC\rD\r\n");
    std::fs::write(&file, before).unwrap();
    ok(d, &["set", "notes.txt", "/body/p[2]", "text=first\nsecond"]);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"A\r\nfirst\nsecond\nC\rD\r\n"
    );
}

#[test]
fn in_place_text_edits_keep_bom_endianness_and_line_endings() {
    use weave_text_format::{Format, LineEnding, TextEncoding, encode};
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let file = d.join("notes.txt");
    for (encoding, bom) in [
        (TextEncoding::Utf8, false),
        (TextEncoding::Utf8, true),
        (TextEncoding::Utf16Le, true),
        (TextEncoding::Utf16Be, true),
        (TextEncoding::Utf16Le, false),
        (TextEncoding::Utf16Be, false),
    ] {
        let format = Format {
            encoding,
            bom,
            line_ending: LineEnding::Lf,
        };
        for ending in ["\n", "\r\n", "\r"] {
            let before = ["long first line with ascii", "第二行🚀", "last line", ""].join(ending);
            let after = before.replace("第二行🚀", "编辑完成");
            std::fs::write(&file, encode(&before, format).unwrap()).unwrap();
            ok(d, &["set", "notes.txt", "/body/p[2]", "text=编辑完成"]);
            assert_eq!(
                std::fs::read(&file).unwrap(),
                encode(&after, format).unwrap(),
                "{format:?} {ending:?}"
            );
        }
    }
    std::fs::write(&file, b"one\rtwo\r\nthree\n").unwrap();
    ok(d, &["set", "notes.txt", "/body/p[2]", "text=2"]);
    assert_eq!(std::fs::read(&file).unwrap(), b"one\r2\r\nthree\n");
}

#[test]
fn text_edits_reject_object_markers_and_filtered_controls_without_losing_data() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for name in ["notes.txt", "notes.TeXt"] {
        let file = dir.join(name);
        for marker in ['\u{fffc}', '\u{1b}', '\u{000c}', '\u{000e}', '\u{0085}'] {
            let codepoint = format!("U+{:04X}", marker as u32);
            let before = format!("first\r\nretain{marker}this\r\n");
            std::fs::write(&file, &before).unwrap();
            let e = err(dir, &["set", name, "/body/p[1]", "text=edited"], "").1;
            assert_eq!(e["code"], "encoding");
            assert!(e["message"].as_str().unwrap().contains(&codepoint));
            assert_eq!(std::fs::read(&file).unwrap(), before.as_bytes());

            std::fs::write(&file, "old").unwrap();
            let input = format!("text=ab{marker}cd");
            for args in [
                ["set", name, "/body/p[1]", &input],
                ["run", name, "text.insert", &input],
            ] {
                let e = err(dir, &args, "").1;
                assert_eq!(e["code"], "invalid_params");
                assert!(e["message"].as_str().unwrap().contains(&codepoint));
                assert_eq!(std::fs::read(&file).unwrap(), b"old");
            }
        }
        let batch = json!([
            {"set":"/body/p[1]", "props":{"text":"edited"}},
            {"add":"/body","type":"paragraph","props":{"text":"a\u{fffc}b"}}
        ]);
        assert_eq!(
            err(dir, &["batch", name], &batch.to_string()).1["code"],
            "batch_failed"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        ok(dir, &["set", name, "/body/p[1]", "text=合法\t\u{fffd}🐦"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "合法\t\u{fffd}🐦");
    }
}

#[test]
fn legacy_text_either_round_trips_or_keeps_the_original_bytes() {
    use weave_text_format::{Format, LineEnding, TextEncoding, encode};
    let temp = tempfile::tempdir().unwrap();
    let d = temp.path();
    let file = d.join("notes.txt");
    let format = Format {
        encoding: TextEncoding::from_label("gbk").unwrap(),
        bom: false,
        line_ending: LineEnding::Lf,
    };
    let text = "简体中文第一行，这是测试文档。\n需要修改\n保持原始编码和换行。\n";
    std::fs::write(&file, encode(text, format).unwrap()).unwrap();
    ok(d, &["set", "notes.txt", "/body/p[2]", "text=完成"]);
    let expected = encode(&text.replace("需要修改", "完成"), format).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), expected);
    let command = ["set", "notes.txt", "/body/p[2]", "text=🚀"];
    assert_eq!(err(d, &command, "").1["code"], "encoding");
    let mut copy = command.to_vec();
    copy.extend(["--out", "other.txt"]);
    ok(d, &copy);
    assert_eq!(std::fs::read(&file).unwrap(), expected);
    assert!(
        std::fs::read_to_string(d.join("other.txt"))
            .unwrap()
            .contains("🚀")
    );
    std::fs::write(&file, b"one\ncontains\x1bliteral").unwrap();
    err(d, &command, "");
    assert_eq!(std::fs::read(&file).unwrap(), b"one\ncontains\x1bliteral");
}

#[test]
fn cells_view_lists_extreme_coordinates_without_allocating_the_rectangle() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    ok(d, &["create", "huge.xlsx"]);
    let batch = json!([
        {"set":"/Sheet1/A1","props":{"value":9}},
        {"set":"/Sheet1/C1","props":{"value":"=A1+2"}},
        {"set":"/Sheet1/B3","props":{"value":true}},
        {"set":"/Sheet1/XFD1048576","props":{"value":"最后"}}
    ]);
    let (status, reply) = cli(d, &["batch", "huge.xlsx"], &batch.to_string());
    assert_eq!(status, 0, "{reply}");
    let original = std::fs::read(d.join("huge.xlsx")).unwrap();
    let reply = ok(d, &["view", "huge.xlsx", "cells"]);
    assert_eq!(reply["count"], 4, "{reply}");
    let sheet = &reply["sheets"][0];
    assert_eq!(sheet["range"], "A1:XFD1048576");
    let cells = sheet["cells"].as_array().unwrap();
    assert_eq!(
        cells
            .iter()
            .map(|c| c["cell"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["A1", "C1", "B3", "XFD1048576"]
    );
    for cell in cells {
        let path = cell["path"].as_str().unwrap();
        let expected = ok(d, &["get", "huge.xlsx", path]);
        for key in ["cell", "text", "value", "formula"] {
            assert_eq!(cell[key], expected[key], "{path} {key}");
        }
    }
    assert_eq!(cells[1]["formula"], "=A1+2");
    assert_eq!(cells[1]["value"], 11.0);
    assert_eq!(cells[2]["value"], true);
    assert_eq!(cells[3]["value"], "最后");
    let part = ok(d, &["view", "huge.xlsx", "cells", "/sheet[1]/C4:B1"]);
    assert_eq!(part["count"], 2);
    assert_eq!(part["sheets"][0]["cells"], json!(&cells[1..3]));
    assert_eq!(
        ok(d, &["view", "huge.xlsx", "cells", "/Sheet1/D4:D9"])["count"],
        0
    );
    let error = err(d, &["view", "huge.xlsx", "text"], "").1;
    assert!(error["suggestion"].as_str().unwrap().contains("cells"));
    assert_eq!(
        err(d, &["view", "huge.xlsx", "cells", "/Sheet1/typo"], "").1["code"],
        "invalid_path"
    );
    assert_eq!(original, std::fs::read(d.join("huge.xlsx")).unwrap());
}

#[test]
fn sparse_text_matches_formatted_engine_rows_including_blanks_and_dynamic_arrays() {
    let mut doc = Doc::blank(Kind::Sheet, None).unwrap();
    for (cell, input) in [
        ("C3", "中文"),
        ("F4", "12.5%"),
        ("D5", "=SEQUENCE(3,2)"),
        ("E11", "=1/0"),
        ("H13", "TRUE"),
    ] {
        doc.execute("cell.set", json!({"cell":cell,"input":input}))
            .unwrap();
    }
    doc.execute("home.bold", json!({"range":"B2:E6"})).unwrap();
    doc.execute("home.insertSheet", json!({"name":"Blank tab"}))
        .unwrap();
    let wb = view::sheet::workbook(&doc).unwrap();
    let names = wb.sheets.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    let mut rows = Vec::new();
    for name in names {
        rows.push(format!("## {name}"));
        let read = doc
            .execute("sheet.read", json!({"sheet":name,"formatted":true}))
            .unwrap();
        for row in read["values"].as_array().unwrap() {
            rows.push(
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join("\t"),
            );
        }
    }
    assert_eq!(view::text(&mut doc).unwrap(), rows.join("\n"));
    let snapshot = view::sheet::cells(&doc, Some("/Sheet1/D5:E7")).unwrap();
    assert_eq!(snapshot["count"], 6, "{snapshot}");
    let data = &snapshot["sheets"][0]["cells"];
    assert_eq!(data[0]["formula"], "=SEQUENCE(3,2)");
    assert_eq!(data[5]["value"], 6.0);
    let all = view::sheet::cells(&doc, None).unwrap();
    assert_eq!(all["count"], 10, "{all}");
    assert_eq!(all["sheets"].as_array().unwrap().len(), 2);
    let word = Doc::blank(Kind::Word, None).unwrap();
    assert_eq!(view::sheet::cells(&word, None).unwrap_err().code, "usage");
}

#[test]
fn batch_paragraph_and_table_ordinals_follow_every_edit_and_undo() {
    let mut doc = Doc::blank(Kind::Word, None).unwrap();
    let mut lookup = view::word::Lookup::default();
    for (id, args) in [
        ("text.insert", json!({"text":"a"})),
        ("text.newParagraph", json!({})),
        ("text.insert", json!({"text":"b"})),
        ("text.newParagraph", json!({})),
        ("text.insert", json!({"text":"c"})),
        ("insert.table", json!({"rows":2,"cols":3})),
    ] {
        doc.execute(id, args).unwrap();
    }
    for op in [
        None,
        Some(Item::Remove("/body/p[1]".into())),
        Some(Item::Command("edit.undo".into(), json!({}))),
        Some(Item::Command("edit.redo".into(), json!({}))),
        Some(Item::Remove("/body/table[1]".into())),
    ] {
        if let Some(item) = op {
            item.apply(&mut doc, &mut lookup).unwrap();
        }
        for path in [
            "/body/table[1]",
            "/body/p[3]",
            "/body/block[1]",
            "/body/p[1]",
            "/body/paragraph[2]",
            "/body/tbl[1]",
            "/body/p[9999999]",
            "/body",
            "/body/p[1]",
        ] {
            let want = view::get(&mut doc, path);
            let got = Item::Get(path.to_owned()).apply(&mut doc, &mut lookup);
            assert_eq!(got, want, "{path}");
        }
    }
}
