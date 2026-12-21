//! Weave Office on the command line: create, read and change documents, spreadsheets,
//! presentations and PDFs without a window, from scripts and AI agents.
//!
//! The app's own executable runs it: `weave-office <verb> …` (see [`is_cli`]). Every verb
//! works on the same engines as the editors; `--json` wraps every answer in one envelope:
//! `{"ok":true,"data":…}` or `{"ok":false,"error":{"code","message","suggestion"}}`.

pub mod edit;
pub mod engines;
pub mod error;
mod input;
pub mod save;
pub mod suggest;
pub mod view;

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use weave_workspace::DiskVersion;

use engines::{Doc, Kind, Output, check_deferred_command};
use error::CliError;

/// The verbs the CLI answers. `weave-office <verb>` runs the CLI instead of the app.
pub const VERBS: &[&str] = &[
    "help", "create", "info", "view", "get", "set", "add", "remove", "commands", "run", "batch",
    "export",
];

/// The guide for AI agents (`weave-office help agent`).
pub const AGENT_GUIDE: &str = include_str!("../AGENT.md");

const USAGE: &str = "Weave Office command line

Usage: weave-office <command> [arguments] [--json]

Reading
  info     <file>                       File facts: kind, pages/sheets/slides, metadata
  view     <file> [outline|text|json]   Outline with paths (default), plain text, or the full structure
  view     <file> cells [path]          Populated cells only. Optional sheet or range path
  get      <file> <path>                One node: /body/p[3]  /Sheet1/A1:C5  /slide[2]/shape[1]  /page[4]

Changing
  create   <file> [--template NAME] [--force]   New blank document; the extension picks the kind
  set      <file> <path> key=value ...  Change a node: text, style, bold, value, layout … (help props)
  add      <file> <parent> --type T [key=value ...] [--after PATH|--before PATH|--index N]
                                        Add a paragraph, heading, table, sheet, slide, textbox, page …
  remove   <file> <path>                Remove a node (paragraph, table, sheet, cells, slide, shape, page)
  run      <file> <command> [key=value ...] [--params JSON]
                                        Run one editor command, then save the file
  batch    <file> [--input FILE | --commands JSON]
                                        Run a JSON list of commands (stdin by default); the file
                                        is written only if every command succeeds
  export   <file> <output> [--page N]   Save as another format: pdf, png, csv, html, md, txt, docx…

Discovering
  commands <kind|file> [keyword]        Every command with its parameters (kinds: word, sheet, slides, pdf)
  help [command|agent|paths|props]      This text, help on one command, the AI agent guide, path
                                        syntax, or the properties set/add take

Options
  --json          Answer in JSON: {\"ok\":true,\"data\":…} or {\"ok\":false,\"error\":{code,message,suggestion}}
  --out FILE      set/add/remove/run/batch: save to FILE instead of changing the original
  --dry-run       Run edits without saving. Check output paths and formats
  --keep-going    batch: run every command even after one fails (still writes nothing on failure)
  --save          run/batch: write the file even when the commands changed nothing
  --password PW   Open a password-protected file

Parameters: key=value gives numbers and true/false as such and everything else as text
(text, input, name, title, color and other text keys always stay text); key:=JSON passes any
JSON value. Paths and indexes are 1-based. Exit status: 0 success, 1 failure, 2 usage error.
";

const PATHS_HELP: &str = "Paths (1-based; / is the whole document)

  Documents      /body                 every block
                 /body/p[N]            the N-th paragraph (headings and list items included)
                 /body/table[N]        the N-th table
                 /body/block[N]        the N-th block of any kind
  Spreadsheets   /Sheet1               a sheet's summary and values (or /sheet[N])
                 /Sheet1/B2            one cell: value, formula, style
                 /Sheet1/A1:C10        a range's values
  Presentations  /slide[N]             a slide: layout, title, shapes, notes
                 /slide[N]/shape[M]    a shape (or shape[@id=ID], shape[@name=Title 1])
  PDF            /page[N]              a page: size, rotation, text

`weave-office view <file> outline` prints the path of every node.
";

/// Whether `args` (the command line after the program name) asks for the CLI rather than the
/// app: a verb or a global CLI switch. Existing file names still open in the app.
pub fn is_cli(args: &[OsString]) -> bool {
    args.first().and_then(|a| a.to_str()).is_some_and(|first| {
        (VERBS.contains(&first)
            || matches!(
                first,
                "--json" | "--dry-run" | "--keep-going" | "--force" | "--save"
            ))
            && !Path::new(first).is_file()
    })
}

/// What one run printed, and its exit status.
#[derive(Debug, Default)]
pub struct Outcome {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run the CLI on `args` (after the program name) and print what it says. Returns the exit
/// status.
pub fn main(args: &[OsString]) -> i32 {
    let out = run_os(args, &mut std::io::stdin());
    print!("{}", out.stdout);
    eprint!("{}", out.stderr);
    out.code
}

// Every engine command is represented as Unicode. A lossy conversion here
// can silently point at a *different* file whose name contains U+FFFD.
fn run_os(args: &[OsString], input: &mut dyn Read) -> Outcome {
    let mut parsed = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        let Some(text) = arg.to_str() else {
            return failure(
                &CliError::usage(format!("argument {} is not valid Unicode", index + 1)),
                args.iter().any(|a| a == "--json"),
            );
        };
        parsed.push(text.to_owned());
    }
    run(&parsed, input)
}

/// Run the CLI on `args`, reading stdin from `input` (for `batch`).
pub fn run(args: &[String], input: &mut dyn Read) -> Outcome {
    let opts = match Opts::parse(args) {
        Ok(o) => o,
        Err(e) => return failure(&e, args.iter().any(|a| a == "--json")),
    };
    let json_mode = opts.json;
    match dispatch(&opts, input) {
        Ok(reply) => success(reply, json_mode),
        Err(e) => failure(&e, json_mode),
    }
}

/// A finished command: its data, a line for people, and notes for stderr.
struct Reply {
    data: Value,
    /// Text mode: what to print instead of the data as JSON.
    text: Option<String>,
    notes: Vec<String>,
}

impl Reply {
    fn data(data: Value) -> Self {
        Self {
            data,
            text: None,
            notes: Vec::new(),
        }
    }
    fn text(data: Value, text: String) -> Self {
        Self {
            data,
            text: Some(text),
            notes: Vec::new(),
        }
    }
    fn note(mut self, n: impl Into<String>) -> Self {
        self.notes.push(n.into());
        self
    }
}

fn success(reply: Reply, json_mode: bool) -> Outcome {
    if json_mode {
        let mut env = json!({"ok": true});
        env["data"] = reply.data;
        if !reply.notes.is_empty() {
            env["notes"] = Value::Array(reply.notes.into_iter().map(Value::String).collect());
        }
        return Outcome {
            code: 0,
            stdout: json_line(&env),
            stderr: String::new(),
        };
    }
    let stdout = match reply.text {
        Some(t) if t.is_empty() => String::new(),
        Some(mut t) => {
            t.truncate(t.trim_end_matches('\n').len());
            t.push('\n');
            t
        }
        None => {
            let mut t = pretty(&reply.data);
            t.push('\n');
            t
        }
    };
    let stderr = reply.notes.iter().map(|n| format!("{n}\n")).collect();
    Outcome {
        code: 0,
        stdout,
        stderr,
    }
}

fn failure(e: &CliError, json_mode: bool) -> Outcome {
    if json_mode {
        let mut env = json!({"ok": false});
        env["error"] = e.to_json();
        Outcome {
            code: e.exit_code(),
            stdout: json_line(&env),
            stderr: String::new(),
        }
    } else {
        Outcome {
            code: e.exit_code(),
            stdout: String::new(),
            stderr: format!("{e}\n"),
        }
    }
}

fn json_line(v: &Value) -> String {
    let mut line = serde_json::to_string_pretty(v).unwrap_or_default();
    line.push('\n');
    line
}

fn pretty(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

// ------------------------------------------------------------------ options

#[derive(Debug, Default)]
struct Opts {
    positional: Vec<String>,
    /// `key=value` / `key:=json` parameters, in order.
    params: Map<String, Value>,
    json: bool,
    out: Option<PathBuf>,
    dry_run: bool,
    keep_going: bool,
    force: bool,
    save: bool,
    password: Option<String>,
    template: Option<String>,
    page: Option<u64>,
    params_json: Option<String>,
    input: Option<PathBuf>,
    commands: Option<String>,
    /// `add --type`.
    node_type: Option<String>,
    position: edit::Position,
}

/// Keys whose values stay text even when they look like numbers.
const TEXT_KEYS: &[&str] = &[
    "text",
    "input",
    "name",
    "title",
    "path",
    "find",
    "replace",
    "with",
    "label",
    "formula",
    "color",
    "colour",
    "fill",
    "style",
    "font",
    "family",
    "author",
    "value_text",
    "password",
    "url",
    "address",
    "sheet",
    "cell",
    "range",
    "template",
    "layout",
    "query",
    "search",
    "key",
    "comment",
    "note",
    "notes",
    "language",
    "value",
    "format",
    "code",
    "body",
    "type",
];

impl Opts {
    fn parse(args: &[String]) -> Result<Opts, CliError> {
        let mut o = Opts::default();
        let mut it = args.iter();
        // An omitted value must never consume another switch (especially --dry-run).
        // The inline form also lets callers pass a literal starting with "--".
        while let Some(arg) = it.next() {
            let (a, inline) = match arg.split_once('=') {
                Some((key, v)) if key.starts_with("--") || matches!(key, "-t" | "-i" | "-o") => {
                    (key, Some(v))
                }
                _ => (arg.as_str(), None),
            };
            let mut value = |present: bool| {
                if present {
                    return Err(CliError::usage(format!("give {a} only once")));
                }
                inline
                    .or_else(|| {
                        it.next().map(String::as_str).filter(|v| {
                            !v.starts_with("--") && !matches!(*v, "-h" | "-i" | "-o" | "-t")
                        })
                    })
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        CliError::usage(format!(
                            "{a} needs a value (use {a}=VALUE for a literal option)"
                        ))
                    })
            };
            match a {
                "--json" if inline.is_none() => o.json = true,
                "--dry-run" if inline.is_none() => o.dry_run = true,
                "--keep-going" if inline.is_none() => o.keep_going = true,
                "--force" if inline.is_none() => o.force = true,
                "--save" if inline.is_none() => o.save = true,
                "--out" | "-o" => o.out = Some(value(o.out.is_some())?.into()),
                "--password" => o.password = Some(value(o.password.is_some())?),
                "--template" => o.template = Some(value(o.template.is_some())?),
                "--params" => o.params_json = Some(value(o.params_json.is_some())?),
                "--input" | "-i" => o.input = Some(value(o.input.is_some())?.into()),
                "--commands" => o.commands = Some(value(o.commands.is_some())?),
                "--type" | "-t" => {
                    o.node_type = Some(value(o.node_type.is_some())?.to_ascii_lowercase())
                }
                "--after" | "--before" | "--index"
                    if !matches!(o.position, edit::Position::End) =>
                {
                    return Err(CliError::usage(
                        "use just one of --after, --before or --index",
                    ));
                }
                "--after" => o.position = edit::Position::After(value(false)?),
                "--before" => o.position = edit::Position::Before(value(false)?),
                "--index" => {
                    let v = value(false)?;
                    let n = v.parse().ok().filter(|n| *n >= 1).ok_or_else(|| {
                        CliError::usage(format!("--index: `{v}` is not a position (1, 2, …)"))
                    })?;
                    o.position = edit::Position::Index(n);
                }
                "--page" | "--slide" => {
                    let v = value(o.page.is_some())?;
                    o.page = Some(v.parse().ok().filter(|n| *n >= 1).ok_or_else(|| {
                        CliError::usage(format!("{a}: `{v}` is not a page number (1, 2, …)"))
                    })?);
                }
                "-h" | "--help" if inline.is_none() => o.positional.insert(0, "help".into()),
                flag if flag.starts_with("--") => {
                    return Err(CliError::usage(format!("unknown option `{flag}`")));
                }
                word if o.takes_params() && is_param(word) => {
                    let (k, v) = parse_param(word)?;
                    if o.params.insert(k.clone(), v).is_some() {
                        return Err(CliError::usage(format!("give parameter `{k}` only once")));
                    }
                }
                word => o.positional.push(word.to_string()),
            }
        }
        o.validate()?;
        Ok(o)
    }

    fn validate(&self) -> Result<(), CliError> {
        let verb = self
            .positional
            .first()
            .map(String::as_str)
            .unwrap_or("help");
        if verb == "help" {
            return Ok(());
        }
        if self.input.is_some() && self.commands.is_some() {
            return Err(CliError::usage("choose --input or --commands"));
        }
        let edits = matches!(verb, "add" | "set" | "remove" | "run" | "batch");
        let position = !matches!(self.position, edit::Position::End);
        for (used, valid, flag) in [
            (self.out.is_some(), edits, "--out"),
            (self.save, edits, "--save"),
            (self.force, verb == "create", "--force"),
            (self.template.is_some(), verb == "create", "--template"),
            (self.page.is_some(), verb == "export", "--page/--slide"),
            (self.node_type.is_some(), verb == "add", "--type"),
            (position, verb == "add", "--after/--before/--index"),
            (self.keep_going, verb == "batch", "--keep-going"),
            (self.input.is_some(), verb == "batch", "--input"),
            (self.commands.is_some(), verb == "batch", "--commands"),
            (
                self.params_json.is_some(),
                matches!(verb, "add" | "set" | "run"),
                "--params",
            ),
            (self.password.is_some(), verb != "create", "--password"),
        ] {
            if used && !valid {
                return Err(CliError::usage(format!(
                    "{flag} cannot be used with {verb}"
                )));
            }
        }
        Ok(())
    }

    /// `run <file> <id>`, `set <file> <path>` and `add <file> <parent>` have their target:
    /// what follows may be parameters.
    fn takes_params(&self) -> bool {
        matches!(
            self.positional.first().map(String::as_str),
            Some("run" | "set" | "add")
        ) && self.positional.len() >= 3
    }

    fn arg(&self, i: usize, what: &str) -> Result<&str, CliError> {
        self.positional
            .get(i)
            .map(String::as_str)
            .ok_or_else(|| CliError::usage(format!("missing {what}")))
    }

    fn no_more(&self, n: usize) -> Result<(), CliError> {
        match self.positional.get(n) {
            Some(x) => Err(CliError::usage(format!("unexpected argument `{x}`"))),
            None => Ok(()),
        }
    }
}

fn is_param(word: &str) -> bool {
    word.split_once('=').is_some_and(|(k, _)| {
        let k = k.trim_end_matches(':');
        !k.is_empty()
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    })
}

/// `key=value` (numbers and booleans typed, text otherwise) or `key:=json`.
fn parse_param(word: &str) -> Result<(String, Value), CliError> {
    let (k, v) = word
        .split_once('=')
        .ok_or_else(|| CliError::usage(format!("`{word}` is not key=value")))?;
    if let Some(k) = k.strip_suffix(':') {
        let v = input::parse(v).map_err(|e| {
            CliError::new("invalid_params", format!("{k}: `{v}` is not JSON: {e}"))
                .suggest("quote text as JSON, e.g. text:='\"2024\"'")
        })?;
        return Ok((k.to_string(), v));
    }
    let typed = if TEXT_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
        Value::String(v.to_string())
    } else {
        match v {
            "true" => json!(true),
            "false" => json!(false),
            "null" => Value::Null,
            _ => match v.parse::<i64>() {
                Ok(n) => json!(n),
                Err(_) => match v.parse::<f64>() {
                    Ok(f) if f.is_finite() && !v.starts_with('.') => json!(f),
                    _ if v.starts_with('[') || v.starts_with('{') => input::parse(v)
                        .map_err(|e| CliError::new("invalid_params", format!("{k}: {e}")))?,
                    _ => Value::String(v.to_string()),
                },
            },
        }
    };
    Ok((k.to_string(), typed))
}

// ------------------------------------------------------------------ commands

fn dispatch(o: &Opts, input: &mut dyn Read) -> Result<Reply, CliError> {
    let verb = o.positional.first().map(String::as_str).unwrap_or("help");
    match verb {
        "help" => help(o),
        "create" => create(o),
        "info" => {
            let mut doc = open(o, 1)?;
            o.no_more(2)?;
            let mut info = doc.info()?;
            if let Some(obj) = info.as_object_mut() {
                obj.insert("kind".into(), json!(doc.kind().name()));
            }
            Ok(Reply::data(info))
        }
        "view" => view_cmd(o),
        "get" => {
            let mut doc = open(o, 1)?;
            let path = o.arg(2, "path (e.g. /body/p[1]; `weave-office help paths`)")?;
            o.no_more(3)?;
            Ok(Reply::data(view::get(&mut doc, path)?))
        }
        "set" | "add" | "remove" => edit_cmd(o),
        "commands" => commands_cmd(o),
        "run" => run_cmd(o),
        "batch" => batch_cmd(o, input),
        "export" => {
            let source = Path::new(o.arg(1, "file")?);
            let out = PathBuf::from(o.arg(2, "output file")?);
            o.no_more(3)?;
            let target = save::check_copy(source, &out)?;
            let mut doc = open(o, 1)?;
            if o.dry_run {
                doc.kind().output_extension(&out, Output::Export)?;
                return Ok(
                    Reply::text(json!({"output":out, "dry_run":true}), String::new())
                        .note("dry run: checked paths and format, no export performed"),
                );
            }
            let r = target.export(&mut doc, o.page)?;
            Ok(
                Reply::text(json!({"output": out, "result": r}), String::new())
                    .note(format!("wrote {}", out.display())),
            )
        }
        other => {
            let close = suggest::closest(other, VERBS.iter().copied(), 3);
            let e = CliError::new("usage", format!("unknown command `{other}`"));
            Err(if close.is_empty() {
                e.suggest("run `weave-office help`")
            } else {
                e.suggest(format!("did you mean: {}?", close.join(", ")))
            })
        }
    }
}

fn open(o: &Opts, at: usize) -> Result<Doc, CliError> {
    let file = o.arg(at, "file")?;
    Doc::open(Path::new(file), o.password.as_deref())
}

fn help(o: &Opts) -> Result<Reply, CliError> {
    let topic = o.positional.get(1).map(String::as_str);
    let text = match topic {
        None => USAGE.to_string(),
        Some("agent" | "ai" | "skill") => AGENT_GUIDE.to_string(),
        Some("paths" | "path") => PATHS_HELP.to_string(),
        Some("props" | "properties" | "set" | "add") => edit::PROPS_HELP.to_string(),
        Some(verb) if VERBS.contains(&verb) => {
            let lines: Vec<&str> = USAGE
                .lines()
                .filter(|l| l.trim_start().starts_with(verb))
                .collect();
            format!(
                "{}\n\n{}",
                lines.join("\n"),
                "Run `weave-office help` for options and `weave-office help agent` for a worked guide."
            )
        }
        Some(other) => {
            return Err(CliError::usage(format!("no help on `{other}`"))
                .suggest("topics: a command name, `agent` or `paths`"));
        }
    };
    Ok(Reply::text(json!(text), text))
}

fn create(o: &Opts) -> Result<Reply, CliError> {
    let file = PathBuf::from(o.arg(1, "file")?);
    o.no_more(2)?;
    let target = save::target(&file, o.force)?;
    let kind = Kind::from_path(&file)?;
    let mut doc = Doc::blank(kind, o.template.as_deref())?;
    if o.dry_run {
        kind.output_extension(&file, Output::Save)?;
        return Ok(Reply::text(
            json!({"file":file, "kind":kind.name(), "dry_run":true}),
            String::new(),
        )
        .note("dry run: nothing written"));
    }
    target.save(&mut doc)?;
    Ok(
        Reply::text(json!({"file": file, "kind": kind.name()}), String::new())
            .note(format!("created {}", file.display())),
    )
}

fn view_cmd(o: &Opts) -> Result<Reply, CliError> {
    let mut doc = open(o, 1)?;
    let mode = o.positional.get(2).map(String::as_str).unwrap_or("outline");
    if mode == "cells" {
        o.no_more(4)?;
        return Ok(Reply::data(view::sheet::cells(
            &doc,
            o.positional.get(3).map(String::as_str),
        )?));
    }
    o.no_more(3)?;
    match mode {
        "outline" => {
            let lines = view::outline(&mut doc)?;
            if o.json {
                return Ok(Reply::data(Value::Array(
                    lines.into_iter().map(Value::String).collect(),
                )));
            }
            let text = if lines.is_empty() {
                "(empty)".to_string()
            } else {
                lines.join("\n")
            };
            Ok(Reply::text(Value::Null, text))
        }
        "text" => {
            let t = view::text(&mut doc)?;
            Ok(if o.json {
                Reply::data(Value::String(t))
            } else {
                Reply::text(Value::Null, t)
            })
        }
        "json" | "inspect" | "tree" => Ok(Reply::data(doc.inspect()?)),
        other => Err(CliError::usage(format!("unknown view `{other}`"))
            .suggest("views: outline, text, json, cells")),
    }
}

fn commands_cmd(o: &Opts) -> Result<Reply, CliError> {
    let which = o.arg(1, "kind (word, sheet, slides, pdf) or a file")?;
    let kind = Kind::from_alias(which)
        .or_else(|| Kind::from_path(Path::new(which)).ok())
        .ok_or_else(|| {
            CliError::usage(format!("`{which}` is not a kind of document"))
                .suggest(format!("kinds: {}", Kind::ALL.map(Kind::name).join(", ")))
        })?;
    let keyword = o.positional.get(2).map(|k| k.to_ascii_lowercase());
    o.no_more(3)?;
    let all = engines::commands(kind);
    // An exact id gives that command alone, with its full description.
    if let Some(k) = &keyword
        && let Some(c) = all.iter().find(|c| c.id.eq_ignore_ascii_case(k))
    {
        let text = format!(
            "{}  {}\n  params: {}\n{}{}",
            c.id,
            c.label,
            pretty(&c.params),
            if c.location.is_empty() {
                String::new()
            } else {
                format!("  where: {}\n", c.location)
            },
            c.description
        );
        return Ok(Reply::text(c.to_json(), text));
    }
    let list: Vec<_> = all
        .into_iter()
        .filter(|c| {
            keyword.as_ref().is_none_or(|k| {
                c.id.to_ascii_lowercase().contains(k.as_str())
                    || c.label.to_ascii_lowercase().contains(k.as_str())
                    || c.location.to_ascii_lowercase().contains(k.as_str())
            })
        })
        .collect();
    if list.is_empty() {
        return Err(CliError::new(
            "not_found",
            format!(
                "no {} command matches `{}`",
                kind.name(),
                keyword.unwrap_or_default()
            ),
        )
        .suggest(format!(
            "list them all with `weave-office commands {}`",
            kind.name()
        )));
    }
    let text = list
        .iter()
        .map(|c| {
            let params = match &c.params {
                Value::String(s) => s.clone(),
                Value::Object(schema) => schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|p| {
                        p.keys()
                            .filter(|k| *k != "doc")
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
                other => other.to_string(),
            };
            format!("{:<34} {:<30} {}", c.id, c.label, params)
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Reply::text(
        json!(
            list.iter()
                .map(engines::CommandDesc::to_json)
                .collect::<Vec<_>>()
        ),
        text,
    ))
}

/// Merge `--params JSON` under the `key=value` parameters.
fn params_of(o: &Opts) -> Result<Value, CliError> {
    let mut base = match &o.params_json {
        Some(text) => match input::parse(text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => {
                return Err(CliError::new(
                    "invalid_params",
                    "--params must be a JSON object",
                ));
            }
            Err(e) => {
                return Err(CliError::new(
                    "invalid_params",
                    format!("--params is not JSON: {e}"),
                ));
            }
        },
        None => Map::new(),
    };
    for (k, v) in &o.params {
        if base.insert(k.clone(), v.clone()).is_some() {
            return Err(CliError::usage(format!(
                "parameter `{k}` is already in --params"
            )));
        }
    }
    Ok(Value::Object(base))
}

/// Observe the output before opening or editing a potentially large document.
/// In particular, a long batch must not adopt a newer --out file at the end.
enum EditTarget<'a> {
    InPlace(Option<DiskVersion>),
    Copy(save::Target<'a>),
}

fn open_for_edit<'a>(o: &'a Opts, file: &'a Path) -> Result<(Doc, EditTarget<'a>), CliError> {
    let target = if let Some(out) = &o.out {
        EditTarget::Copy(save::check_copy(file, out)?)
    } else if !o.dry_run && file.is_file() {
        let version = DiskVersion::read(file)
            .map_err(|e| CliError::new("io", format!("{}: {e}", file.display())))?;
        EditTarget::InPlace(Some(version))
    } else {
        EditTarget::InPlace(None)
    };
    Ok((Doc::open(file, o.password.as_deref())?, target))
}

fn run_cmd(o: &Opts) -> Result<Reply, CliError> {
    let file = PathBuf::from(o.arg(1, "file")?);
    let id = o
        .arg(
            2,
            "command id (list them with `weave-office commands <kind>`)",
        )?
        .to_string();
    o.no_more(3)?;
    let params = params_of(o)?;
    let (mut doc, destination) = open_for_edit(o, &file)?;
    if o.dry_run || o.out.is_some() {
        check_deferred_command(doc.kind(), &id, &params)?;
    }
    let result = doc.execute(&id, params)?;
    let saved = finish(o, &mut doc, &file, destination)?;
    let reply = if o.json {
        let mut data = json!({"command": id, "saved": saved});
        data["result"] = result;
        Reply::data(data)
    } else {
        Reply::text(Value::Null, pretty(&result))
    };
    Ok(match &saved {
        Some(p) => reply.note(format!("saved {}", p.display())),
        None if o.dry_run => reply.note("dry run: nothing written"),
        None => reply,
    })
}

/// Save after `run`/`batch`: to `--out`, or in place when something changed (or `--save`).
fn finish(
    o: &Opts,
    doc: &mut Doc,
    file: &Path,
    target: EditTarget<'_>,
) -> Result<Option<PathBuf>, CliError> {
    match target {
        EditTarget::Copy(copy) => {
            let out = copy.requested();
            if o.dry_run {
                doc.kind().output_extension(out, Output::Save)?;
                return Ok(None);
            }
            copy.save(doc)?;
            Ok(Some(out.to_owned()))
        }
        EditTarget::InPlace(original) if !o.dry_run && (o.save || doc.dirty()) => {
            save::replace(doc, file, original)?;
            Ok(Some(file.to_path_buf()))
        }
        EditTarget::InPlace(_) => Ok(None),
    }
}

fn batch_cmd(o: &Opts, input: &mut dyn Read) -> Result<Reply, CliError> {
    let file = PathBuf::from(o.arg(1, "file")?);
    o.no_more(2)?;
    let text = match (&o.commands, &o.input) {
        (Some(c), _) => c.clone(),
        (None, Some(p)) => std::fs::read_to_string(p)
            .map_err(|e| CliError::new("io", format!("{}: {e}", p.display())))?,
        (None, None) => {
            let mut s = String::new();
            input.read_to_string(&mut s)?;
            s
        }
    };
    let items = parse_batch(&text)?;
    drop(text);
    let (mut doc, destination) = open_for_edit(o, &file)?;
    let count = items.len();
    let mut results = Vec::new();
    let mut lines = Vec::new();
    let mut failed = 0usize;
    let mut first_failure = None;
    let mut lookup = view::word::Lookup::default();
    for (n, item) in items.into_iter().enumerate() {
        let index = n + 1;
        let label = item.label();
        if failed > 0 && !o.keep_going {
            if o.json {
                results.push(json!({"index":index,"command":label,"status":"skipped"}));
            }
            continue;
        }
        match item.apply(&mut doc, &mut lookup) {
            Ok(v) if o.json => {
                let mut row = json!({"index":index,"command":label,"status":"ok"});
                row["result"] = v;
                results.push(row);
            }
            Ok(v) => lines.push(format!("{index}. {label} ok{}", short_result(&v))),
            Err(e) => {
                failed += 1;
                if o.json {
                    let mut row = json!({"index":index,"command":label,"status":"failed"});
                    row["error"] = e.to_json();
                    results.push(row);
                }
                first_failure.get_or_insert((index, label, e));
            }
        }
    }
    if let Some((index, label, first)) = first_failure {
        let msg = format!(
            "{failed} of {count} commands failed; {} was not changed (first failure: command {index} `{label}`: {})",
            file.display(),
            first.message
        );
        let mut e = CliError::new("batch_failed", msg);
        e.suggestion = first.suggestion;
        if o.json {
            let mut details = json!({});
            details["results"] = Value::Array(results);
            e.details = Some(details);
        }
        return Err(e);
    }
    let saved = finish(o, &mut doc, &file, destination)?;
    let mut reply = if o.json {
        let mut data = json!({"saved":saved});
        data["results"] = Value::Array(results);
        Reply::data(data)
    } else {
        Reply::text(Value::Null, lines.join("\n"))
    };
    if let Some(p) = &saved {
        reply = reply.note(format!("saved {}", p.display()));
    } else if o.dry_run {
        reply = reply.note("dry run: nothing written");
    }
    Ok(reply)
}

/// Text-mode batch replies show at most 120 Unicode characters per result.
/// Stop serialization as soon as the preview is full, even for a huge sheet.
fn short_result(v: &Value) -> String {
    use std::fmt::{self, Write};
    if v.is_null() {
        return String::new();
    }
    struct Preview {
        line: String,
        left: usize,
    }
    impl Write for Preview {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            for c in s.chars() {
                if self.left == 0 {
                    return Err(fmt::Error);
                }
                self.line.push(c);
                self.left -= 1;
            }
            Ok(())
        }
    }
    let mut out = Preview {
        line: ": ".into(),
        left: 120,
    };
    if write!(out, "{v}").is_err() {
        out.line.push('…');
    }
    out.line
}

/// One step of a batch.
enum Item {
    Command(String, Value),
    Get(String),
    Set(String, Map<String, Value>),
    Add {
        parent: String,
        kind: String,
        at: edit::Position,
        props: Map<String, Value>,
    },
    Remove(String),
}

impl Item {
    fn label(&self) -> String {
        match self {
            Item::Command(id, _) => id.clone(),
            Item::Get(p) => format!("get {p}"),
            Item::Set(p, _) => format!("set {p}"),
            Item::Add { parent, kind, .. } => format!("add {kind} to {parent}"),
            Item::Remove(p) => format!("remove {p}"),
        }
    }
    fn apply(self, doc: &mut Doc, lookup: &mut view::word::Lookup) -> Result<Value, CliError> {
        // Commands (including undo), edits and even a failed step can
        // reorder or replace blocks. Never reuse ordinals across one.
        if !matches!(self, Self::Get(_)) {
            *lookup = view::word::Lookup::default();
        }
        match self {
            Item::Command(id, params) => {
                check_deferred_command(doc.kind(), &id, &params)?;
                doc.execute(&id, params)
            }
            Item::Get(p) => view::get_with(doc, &p, Some(lookup)),
            Item::Set(p, props) => edit::set(doc, &p, &props),
            Item::Add {
                parent,
                kind,
                at,
                props,
            } => edit::add(doc, &parent, &kind, &at, &props),
            Item::Remove(p) => edit::remove(doc, &p),
        }
    }
}

/// A batch: a JSON list (or `{"commands": [...]}`) of steps, each one of
/// `{"command": id, "params": {...}}` (`op`/`args` also accepted), `{"get": path}`,
/// `{"set": path, "props": {...}}`, `{"add": parent, "type": T, "props": {...}, "after"|"before"|"index": …}`
/// or `{"remove": path}`.
fn parse_batch(text: &str) -> Result<Vec<Item>, CliError> {
    let v: Value = input::parse(text).map_err(|e| {
        CliError::new("invalid_params", format!("the batch is not JSON: {e}"))
            .suggest(r#"give a list like [{"command":"text.insert","params":{"text":"Hi"}}]"#)
    })?;
    let list = match v {
        Value::Array(a) => a,
        Value::Object(mut m) => match m.remove("commands") {
            Some(Value::Array(a)) if m.is_empty() => a,
            Some(Value::Array(_)) => {
                return Err(CliError::new(
                    "invalid_params",
                    "the batch wrapper accepts only `commands`",
                ));
            }
            _ => {
                return Err(CliError::new(
                    "invalid_params",
                    "a batch is a JSON list of commands",
                ));
            }
        },
        _ => {
            return Err(CliError::new(
                "invalid_params",
                "a batch is a JSON list of commands",
            ));
        }
    };
    if list.is_empty() {
        return Err(CliError::new("invalid_params", "the batch is empty"));
    }
    list.into_iter()
        .enumerate()
        .map(|(n, item)| {
            let bad = |what: &str| {
                CliError::new("invalid_params", format!("batch item {}: {what}", n + 1))
            };
            let Value::Object(mut item) = item else {
                return Err(bad("expected an object with one command"));
            };
            let mut operations = ["command", "op", "get", "set", "remove", "add"]
                .into_iter()
                .filter(|key| item.contains_key(*key));
            let Some(op) = operations.next().filter(|_| operations.next().is_none()) else {
                return Err(bad(
                    "give exactly one of `command`, `get`, `set`, `add` or `remove`",
                ));
            };
            let allowed: &[&str] = match op {
                "add" => &["type", "props", "after", "before", "index"],
                "set" => &["props"],
                "command" | "op" => &["params", "args"],
                _ => &[],
            };
            if let Some(key) = item
                .keys()
                .find(|k| k.as_str() != op && !allowed.contains(&k.as_str()))
            {
                return Err(bad(&format!("unexpected field `{key}` for `{op}`")));
            }
            let props = |mut item: Map<String, Value>| -> Result<Map<String, Value>, CliError> {
                match item.remove("props") {
                    None => Ok(Map::new()),
                    Some(Value::Object(m)) => Ok(m),
                    Some(_) => Err(bad("`props` must be an object")),
                }
            };
            if let Some(p) = item.get("get").and_then(Value::as_str) {
                return Ok(Item::Get(p.into()));
            }
            if let Some(p) = item.get("set").and_then(Value::as_str) {
                return Ok(Item::Set(p.into(), props(item)?));
            }
            if let Some(p) = item.get("remove").and_then(Value::as_str) {
                return Ok(Item::Remove(p.into()));
            }
            if let Some(p) = item.get("add").and_then(Value::as_str) {
                let kind = item
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| bad("`add` needs a `type`"))?
                    .to_ascii_lowercase();
                let at = match (item.get("after"), item.get("before"), item.get("index")) {
                    (None, None, None) => edit::Position::End,
                    (Some(Value::String(a)), None, None) => edit::Position::After(a.clone()),
                    (None, Some(Value::String(b)), None) => edit::Position::Before(b.clone()),
                    (None, None, Some(i)) => {
                        let n = i
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|n| *n > 0)
                            .ok_or_else(|| bad("`index` must be a positive whole number"))?;
                        edit::Position::Index(n)
                    }
                    _ => {
                        return Err(bad(
                            "use one `after` or `before` path, or a positive `index`",
                        ));
                    }
                };
                return Ok(Item::Add {
                    parent: p.into(),
                    kind,
                    at,
                    props: props(item)?,
                });
            }
            let Some(Value::String(id)) = item.remove("command").or_else(|| item.remove("op"))
            else {
                return Err(bad(
                    "give `command`, `get`, `set`, `add` or `remove` as text",
                ));
            };
            if item.contains_key("params") && item.contains_key("args") {
                return Err(bad("use either `params` or `args`"));
            }
            let params = item
                .remove("params")
                .or_else(|| item.remove("args"))
                .unwrap_or_else(|| json!({}));
            if !params.is_object() {
                return Err(bad("`params` must be an object"));
            }
            Ok(Item::Command(id, params))
        })
        .collect()
}

/// `set`, `add` and `remove`: change one node, then save like `run`.
fn edit_cmd(o: &Opts) -> Result<Reply, CliError> {
    let verb = o.positional[0].as_str();
    let file = PathBuf::from(o.arg(1, "file")?);
    let path = o
        .arg(
            2,
            if verb == "add" {
                "parent path (/body, /, /slide[1] …)"
            } else {
                "path (see `weave-office view <file> outline`)"
            },
        )?
        .to_string();
    o.no_more(3)?;
    let props = match params_of(o)? {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let (mut doc, destination) = open_for_edit(o, &file)?;
    let result = match verb {
        "set" => edit::set(&mut doc, &path, &props)?,
        "add" => {
            let kind = o.node_type.as_deref().ok_or_else(|| CliError::usage("add needs --type (paragraph, heading, table, sheet, slide, textbox, page, text …)"))?;
            edit::add(&mut doc, &path, kind, &o.position, &props)?
        }
        _ => {
            if !props.is_empty() {
                return Err(CliError::usage("remove takes no properties"));
            }
            edit::remove(&mut doc, &path)?
        }
    };
    let saved = finish(o, &mut doc, &file, destination)?;
    let mut data = result;
    data["saved"] = json!(saved);
    let text = format!("{} {}", verb, data["path"].as_str().unwrap_or(&path));
    let mut reply = Reply::text(data, text);
    if let Some(p) = &saved {
        reply = reply.note(format!("saved {}", p.display()));
    } else if o.dry_run {
        reply = reply.note("dry run: nothing written");
    }
    Ok(reply)
}

#[cfg(test)]
mod tests;
