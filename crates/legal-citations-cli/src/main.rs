//! `legal-citations`: the JSON API on the command line. `legal-citations <method> [files]` calls any API method
//! (`legal_citations::api::call`) with `--request`, once, or once per input text as the request's `text`;
//! `legal-citations batch` serves calls as JSON Lines. The CLI, the Python package and the npm package return identical JSON for equivalent options.

// The citation engine's data (legal-citations-data): this program runs the citation engine, whose data the program supplies.
use legal_citations_data as _;
use clap::Parser;
use legal_citations::api::{self, ApiError};
use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "legal-citations", version, about = "Find, key, format and link legal citations (JSON out)")]
struct Cli {
    /// An API method (extract, resolve, keyForText, format, url, annotate, clean, registry, version, …), or `batch`:
    /// read `{"id"?, "method", "request"}` lines from stdin and answer each with an `{"id", "result"}` or
    /// `{"id", "error"}` line.
    method: String,
    /// Input files (`-` for stdin), each text the request's `text`; none, the request is sent once as it is.
    files: Vec<PathBuf>,
    /// The request, a JSON object.
    #[arg(long, default_value = "{}")]
    request: String,
    /// Each input is JSON Lines, one `{"text": …}` object or JSON string per line, answered line by line.
    #[arg(long)]
    jsonl: bool,
    /// Print a `{text}` response's text itself (annotate, clean).
    #[arg(long)]
    raw: bool,
    #[arg(long)]
    pretty: bool,
}

enum Failure {
    Io(String),
    Api(ApiError),
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self { Self::Api(error) }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self { Self::Io(error.to_string()) }
}

fn main() -> ExitCode {
    let code = match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Io(message)) if message.contains("Broken pipe") => ExitCode::SUCCESS,
        Err(Failure::Io(message)) => {
            eprintln!("{}", json!({"error": {"code": "io", "message": message}}));
            ExitCode::from(1)
        }
        Err(Failure::Api(error)) => {
            eprintln!("{}", json!({"error": error}));
            ExitCode::from(2)
        }
    };
    legal_citations::dump_profile();
    code
}

fn cli_request(method: &str, mut request: Value) -> Value {
    let Some(fields) = request.as_object_mut() else { return request };
    let extracts = match method {
        "extract" | "keyForText" | "splitSources" => true,
        "format" | "url" => fields.get("text").is_some_and(|v| !v.is_null()),
        "annotate" => fields.get("annotations").is_none_or(Value::is_null),
        _ => false,
    };
    if extracts && !fields.contains_key("jurisdictionPriority")
        && fields.get("options").and_then(|o| o.get("jurisdictionPriority")).is_none()
    {
        fields.insert("jurisdictionPriority".into(), json!([]));
    }
    request
}

fn run(cli: Cli) -> Result<(), Failure> {
    if cli.method == "batch" { return batch(); }
    let Value::Object(request) = serde_json::from_str(&cli.request)
        .map_err(|error| Failure::Io(format!("--request is not JSON: {error}")))? else {
        return Err(Failure::Io("--request must be a JSON object".into()));
    };
    let mut out = io::stdout().lock();
    if cli.files.is_empty() { return emit(&mut out, &api::call_value(&cli.method, cli_request(&cli.method, Value::Object(request)))?, &cli); }
    let texts = texts(&cli)?;
    let mut results = Vec::new();
    for (meta, text) in &texts {
        let mut call = request.clone();
        call.insert("text".into(), json!(text));
        let response = api::call_value(&cli.method, cli_request(&cli.method, Value::Object(call)))?;
        if cli.raw || (!cli.jsonl && texts.len() == 1) { emit(&mut out, &response, &cli)?; continue; }
        let mut labelled = meta.clone();
        if let Value::Object(fields) = response { labelled.extend(fields); }
        if cli.jsonl { writeln!(out, "{}", Value::Object(labelled))?; } else { results.push(Value::Object(labelled)); }
    }
    if !cli.raw && !cli.jsonl && texts.len() > 1 { emit(&mut out, &Value::Array(results), &cli)?; }
    Ok(())
}

type Call = serde_json::Result<Value>;

fn answer(call: Call) -> String {
    let response = match call {
        Err(error) => json!({"id": null, "error": {"code": "invalid_request", "message": format!("line is not JSON: {error}")}}),
        Ok(mut call) => {
            let request = call.get_mut("request").map(Value::take).unwrap_or_else(|| json!({}));
            let id = &call["id"];
            match call.get("method").and_then(Value::as_str) {
                None => json!({"id": id, "error": {"code": "invalid_request", "message": "missing \"method\""}}),
                Some(method) => match api::call_json(method, cli_request(method, request)) {
                    Ok(result) => return format!("{{\"id\":{id},\"result\":{result}}}"),
                    Err(error) => json!({"id": id, "error": error}),
                },
            }
        }
    };
    response.to_string()
}

fn batch() -> Result<(), Failure> {
    use std::sync::mpsc::sync_channel;
    type Reply = Box<dyn FnOnce() -> String + Send>;
    // Bound both queued documents and completed responses behind a slow read.
    let (send, replies) = sync_channel::<Reply>(12);
    let input = std::thread::spawn(move || -> io::Result<()> {
        for line in io::stdin().lock().lines() {
            let line = line?;
            if line.trim().is_empty() { continue; }
            let call = serde_json::from_str::<Value>(&line);
            if call.as_ref().is_ok_and(|v| v["method"] == "registerExtents") {
                // Run the update in output order. Later reads must see the new table.
                let (done, wait) = sync_channel(0);
                let update = move || {
                    let reply = answer(call);
                    let _ = done.send(());
                    reply
                };
                if send.send(Box::new(update)).is_err() || wait.recv().is_err() { break; }
            } else {
                let reply = legal_citations::submit_read(move || answer(call));
                if send.send(Box::new(reply)).is_err() { break; }
            }
        }
        Ok(())
    });
    let mut out = io::stdout().lock();
    for finish in replies {
        writeln!(out, "{}", finish())?;
        out.flush()?;
    }
    input.join().expect("batch input thread")?;
    Ok(())
}

type InputEntry = (Map<String, Value>, String);

/// Each text with where it came from: one per file (`-` stdin), or one per line with `--jsonl`.
fn texts(cli: &Cli) -> Result<Vec<InputEntry>, Failure> {
    let mut texts = Vec::new();
    for path in &cli.files {
        let label = path.display().to_string();
        let source = if label == "-" {
            let mut source = String::new();
            io::stdin().read_to_string(&mut source)?;
            source
        } else {
            std::fs::read_to_string(path).map_err(|error| Failure::Io(format!("{label}: {error}")))?
        };
        if !cli.jsonl {
            texts.push((Map::from_iter([("file".to_owned(), json!(label))]), source));
            continue;
        }
        for (number, line) in source.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
            let unreadable = || Failure::Io(format!("{label}:{}: expected a JSON string or an object with a \"text\" string", number + 1));
            let (mut meta, text) = match serde_json::from_str(line).map_err(|_| unreadable())? {
                Value::String(text) => (Map::new(), text),
                Value::Object(mut object) => match object.remove("text") {
                    Some(Value::String(text)) => (object, text),
                    _ => return Err(unreadable()),
                },
                _ => return Err(unreadable()),
            };
            meta.insert("file".into(), json!(label));
            meta.insert("line".into(), json!(number + 1));
            texts.push((meta, text));
        }
    }
    Ok(texts)
}

fn emit(out: &mut impl Write, value: &Value, cli: &Cli) -> Result<(), Failure> {
    let written = match value["text"].as_str().filter(|_| cli.raw) {
        Some(text) => out.write_all(text.as_bytes()),
        None if cli.pretty => writeln!(out, "{}", serde_json::to_string_pretty(value).expect("JSON serializes")),
        None => writeln!(out, "{value}"),
    };
    match written {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}
