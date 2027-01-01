use super::corpus::{load_doc, parse_csv_set, read_file_str, read_jsonl};
use super::lines::{format_numbered_lines, numbered_lines, LineSpan};
use super::responses::{capture, claude, codex, new_run, save};
use super::types::{AuthorityType, CharText, ManifestRow};
use super::v3::{convert_v3, resolve_mention, V3Authority, V3Doc, V3Mention};
use super::AnnotateArgs;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const V3_PROMPT: &str = include_str!("v3_prompt.txt");
const V3_SCHEMA: &str = include_str!("v3_schema.json");
const V3_OPENAI_SCHEMA: &str = include_str!("v3_openai_schema.json");

const REPAIR_TEMPLATE: &str = "\
Fix ONLY the failed version3 citation mentions below for `{doc_id}` so removing inline tags yields an exact unique excerpt starting on `line`, every tag closes properly, and every `auth` / `history of=\"N\"` ID exists in `authorities`. Return `{\"authorities\": [...], \"mentions\": [...]}` containing the repaired mentions (and any newly referenced authorities; return `\"mentions\": []` if an item is invalid).

{local_rules}EXISTING AUTHORITIES:
{known_auths}

FAILED ITEMS AND REASONS:
{failed_items}

RELEVANT DOCUMENT LINES (`{doc_id}`):
{local_lines}";

const RECALL_AUDIT_TEMPLATE: &str = "\
You are performing a recall audit on pass-1 version3 citation ground truth for `{doc_id}`. Review the numbered document lines and the existing pass-1 mentions below. Find EVERY missing citation, cross-reference (`Id.`, `Ibid.`, `supra`, short name, dangling pinpoint), parallel citation, or procedural-history citation.

Return ONLY newly missed mentions in the version3 `{\"authorities\": [...], \"mentions\": [...]}` schema, reusing existing `auth` IDs from pass 1 or allocating new integers `{next_auth}+` in `authorities`. If pass 1 missed nothing, return `{\"authorities\": [], \"mentions\": []}`.

{local_rules}PASS-1 PACKET:
{existing_json}

DOCUMENT LINES (`{doc_id}`):
{numbered_lines}";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct V3Packet {
    authorities: Vec<V3Authority>,
    mentions: Vec<V3Mention>,
}

#[derive(Serialize)]
struct FailedV3Mention {
    mention: V3Mention,
    reason: String,
}

#[derive(Deserialize)]
struct DocIdOnly { doc: String }

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

fn next_temp_dir(prefix: &str) -> Result<TempDirGuard, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!("{prefix}_{}_{nanos}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir_all(&dir).map_err(|e| format!("create temp dir {}: {e}", dir.display()))?;
    Ok(TempDirGuard(dir))
}

fn write_schema_temp(prefix: &str, schema: &str) -> Result<(TempDirGuard, PathBuf), String> {
    let guard = next_temp_dir(prefix)?;
    let schema_path = guard.0.join("schema.json");
    fs::write(&schema_path, schema).map_err(|e| format!("write schema: {e}"))?;
    Ok((guard, schema_path))
}

fn find_agy_exe() -> PathBuf {
    let bin = if cfg!(windows) { "agy.exe" } else { "agy" };
    env::var("LOCALAPPDATA").ok().map(|l| PathBuf::from(l).join("agy").join("bin").join(bin))
        .filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(bin))
}

fn local_notes(jurisdiction: &str) -> &'static str {
    match jurisdiction {
        "carib" => "- For CCJ neutral citations (`[2009] CCJ 4 (AJ)`), keep `AJ`/`OJ` in `<division>`.\n",
        "hk" => "- `HKCFAR` uses continuous volumes; `HKLRD` uses annual volumes. Preserve subsidiary suffixes such as `Cap 232A`.\n",
        "ie" => "- `IR` uses annual volumes (keep year and volume, e.g. `[2012] 1 IR 281`).\n",
        "in" => "- `AIR` restarts pagination by court (`AIR 2005 Ker. 115`: keep court in `<court>`). `SCC` uses annual volumes (`(1969) 2 SCC 262`: keep year).\n",
        "ke" => "- `[2013] eKLR` has no assigned decision number; keep the printed case name with it.\n",
        "ng" => "- `NWLR` assigns continuous part numbers (`(1985) 1 NWLR (Pt. 3) 470`): keep part in `<issue>`.\n",
        "nz" => "- `NZLR` vols 1-5 require court; vols 6-34 use volume+page; 1916+ uses year (plus annual volume from 1973 except 1983).\n",
        "ph" => "- For `G.R.` citations, keep docket number and promulgation date in `<cite>`. When followed by a `Phil.` or `SCRA` report, split the `G.R.` citation and the reporter citation into separate parallel entries in `forms`.\n",
        "sg" => "- Preserve edition markers such as `SLR(R)` in `<series>`.\n",
        _ => "",
    }
}

fn doc_context(row: &ManifestRow) -> String {
    let mut lines = Vec::new();
    for (label, value) in [
        ("jurisdiction", row.jurisdiction.as_str()),
        ("genre", row.bucket.as_str()),
        ("style", row.style.as_str()),
        ("era", row.era.as_str()),
        ("title", row.title.as_str()),
        ("cite", row.cite.as_str()),
    ] {
        let value = value.trim();
        if !value.is_empty() { lines.push(format!("- {label}: {value}")); }
    }
    if lines.is_empty() { String::new() } else { format!("DOCUMENT CONTEXT:\n{}\n\n", lines.join("\n")) }
}

fn render_prompt(row: &ManifestRow, numbered: &str) -> String {
    let extra = local_notes(row.jurisdiction.as_str());
    let tpl = V3_PROMPT.replace("{local_rules}", &format!("{{local_rules}}{extra}"));
    super::prompt::instructions(&tpl, row)
        .replace("{doc_context}", &doc_context(row))
        .replace("{numbered_lines}", numbered)
}

fn parse_agy_stream_result(stdout: &str) -> Result<(V3Packet, String), String> {
    let res = stdout.lines().rev().find_map(|line| {
        let val: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        (val["event"].as_str() == Some("result")).then(|| val["result"].clone())
    }).ok_or_else(|| format!("agy stream-json output missing result event\nraw: {}", &stdout[..stdout.len().min(300)]))?;
    let status = res["status"].as_str().unwrap_or("UNKNOWN");
    if status != "SUCCESS" {
        return Err(format!("agy returned status={status}: {}", res["error"].as_str().unwrap_or(status)));
    }
    let val = match res.get("structured_output").filter(|v| !v.is_null()) {
        Some(v) => v.clone(),
        None => serde_json::from_str(res["response"].as_str()
            .ok_or_else(|| "agy result missing both structured_output and response".to_owned())?)
            .map_err(|e| format!("parse agy response JSON: {e}"))?,
    };
    let raw_json = serde_json::to_string_pretty(&val).map_err(|e| e.to_string())?;
    Ok((serde_json::from_value(val).map_err(|e| format!("deserialize agy structured_output: {e}"))?, raw_json))
}

fn invoke_structured(
    runner: &str, prompt: &str, model: Option<&str>, effort: Option<&str>, path: &Path,
) -> Result<(V3Packet, String), String> {
    match runner {
        "claude" => {
            let (m, eff) = (model.unwrap_or("opus"), effort.unwrap_or("high"));
            let parsed = claude(prompt, m, eff, V3_SCHEMA, path, |raw| {
                serde_json::from_str(raw).map_err(|e| format!("deserialize claude v3 output: {e}"))
            })?;
            Ok((parsed, format!("claude:{m}")))
        }
        "codex" => {
            let (_guard, schema_path) = write_schema_temp("gp_codex", V3_OPENAI_SCHEMA)?;
            let (m, eff) = (model.unwrap_or("gpt-5.4"), effort.unwrap_or("high"));
            let parsed = codex(prompt, m, eff, &schema_path, path, |raw| {
                serde_json::from_str(raw).map_err(|e| format!("deserialize codex v3 output: {e}"))
            })?;
            Ok((parsed, format!("codex:{m}")))
        }
        "agy" => {
            let m = model.ok_or_else(|| "--runner agy requires --model <id>".to_owned())?;
            let (_guard, schema_path) = write_schema_temp("gp_agy", V3_SCHEMA)?;
            let mut cmd = Command::new(find_agy_exe());
            cmd.args(["--model", m, "--input-format", "stream-json", "--output-format", "stream-json",
                "--disable-slash-commands", "--json-schema"]).arg(&schema_path);
            if let Some(eff) = effort.filter(|s| !s.is_empty()) { cmd.args(["--effort", eff]); }
            let payload = serde_json::json!({ "event": "user", "message": { "content": prompt } });
            let bytes = capture(cmd, &format!("{payload}\n"), &path.with_extension("provider.json"))?;
            let text = String::from_utf8(bytes).map_err(|e| format!("agy non-utf8 stdout: {e}"))?;
            let (parsed, raw_json) = parse_agy_stream_result(&text)?;
            save(path, raw_json.as_bytes())?;
            Ok((parsed, format!("agy:{m}")))
        }
        other => Err(format!("unknown --runner {other:?} (expected claude|codex|agy)")),
    }
}

fn mention_first_line(m: &V3Mention) -> usize {
    m.line
        .or_else(|| m.forms.as_ref().and_then(|f| f.first()).and_then(|p| p.first()).map(|e| e.line))
        .unwrap_or(1)
}

fn partition_mentions(
    mentions: Vec<V3Mention>,
    auths: &BTreeMap<usize, AuthorityType>,
    doc: &CharText,
    lines: &[LineSpan],
) -> (Vec<V3Mention>, Vec<FailedV3Mention>) {
    let (mut ok, mut failed) = (Vec::new(), Vec::new());
    for m in mentions {
        if let Some(id) = m.auth.filter(|id| !auths.contains_key(id)) {
            failed.push(FailedV3Mention { mention: m, reason: format!("unknown authority {id}") });
            continue;
        }
        match resolve_mention(&m, auths, doc, lines) {
            Ok(resolved) => {
                if let Some(bad) = resolved.iter().flat_map(|r| &r.hist).filter_map(|h| h.of).find(|id| !auths.contains_key(id)) {
                    failed.push(FailedV3Mention { mention: m, reason: format!("history of={bad} references missing authority") });
                } else {
                    ok.push(m);
                }
            }
            Err(reason) => failed.push(FailedV3Mention { mention: m, reason }),
        }
    }
    (ok, failed)
}

fn build_local_lines_context(doc: &CharText, lines: &[LineSpan], failed: &[FailedV3Mention]) -> String {
    let max_ln = lines.len();
    let want: BTreeSet<usize> = failed.iter()
        .flat_map(|f| {
            let ln = mention_first_line(&f.mention);
            ln.saturating_sub(2).max(1)..=(ln + 2).min(max_ln)
        })
        .collect();
    want.into_iter()
        .filter_map(|ln| { let ls = lines.get(ln - 1)?; doc.slice(ls.start, ls.end).map(|s| format!("{ln} | {s}")) })
        .collect::<Vec<_>>().join("\n")
}

#[derive(Default)]
struct DocRunStats { repaired: usize, audit_added: usize, secs: f64 }

fn annotate_one(row: &ManifestRow, args: &AnnotateArgs, dir: &Path) -> Result<(V3Doc, DocRunStats), String> {
    let started = Instant::now();
    let loaded = load_doc(&row.corpus_path, row.units_file.as_deref(), args.corpus_root.as_deref(), &args.manifest)?;
    if row.id.is_empty() || row.id.contains(['/', '\\', ':']) {
        return Err(format!("invalid document identifier {:?}", row.id));
    }
    let source = dir.join(format!("{}.sha256", row.id));
    if args.replay_dir.is_none() {
        save(&source, loaded.sha256.as_bytes())?;
    } else if source.exists() {
        let expected = read_file_str(&source)?;
        if expected.trim() != loaded.sha256 { return Err(format!("{}: replay source hash differs", row.id)); }
    }
    let invoke = |stage: &str, prompt: &str| -> Result<(V3Packet, String), String> {
        let path = dir.join(format!("{}.{stage}.json", row.id));
        if args.replay_dir.is_some() {
            let data = fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let output = serde_json::from_slice(&data).map_err(|e| format!("parse {}: {e}", path.display()))?;
            return Ok((output, "replay".into()));
        }
        save(&path.with_extension("prompt.txt"), prompt.as_bytes())?;
        invoke_structured(&args.runner, prompt, args.model.as_deref(), args.effort.as_deref(), &path)
    };

    let numbered = format_numbered_lines(&loaded.text);
    let lines = numbered_lines(&loaded.text);
    let pass1_prompt = render_prompt(row, &numbered);
    let (pass1_out, model_tag) = invoke("pass1", &pass1_prompt)?;

    let mut auths: BTreeMap<usize, AuthorityType> = BTreeMap::new();
    for a in pass1_out.authorities { auths.entry(a.id).or_insert(a.kind); }
    let (mut valid, mut pending_failed) = partition_mentions(pass1_out.mentions, &auths, &loaded.text, &lines);
    let mut stats = DocRunStats::default();

    for round in 1..=args.max_retries {
        if pending_failed.is_empty() { break; }
        let known_auths = serde_json::to_string(
            &auths.iter().map(|(&id, &kind)| V3Authority { id, kind }).collect::<Vec<_>>()
        ).unwrap_or_default();
        let failed_items = serde_json::to_string_pretty(&pending_failed).unwrap_or_default();
        let local_lines = build_local_lines_context(&loaded.text, &lines, &pending_failed);
        let repair_prompt = super::prompt::instructions(REPAIR_TEMPLATE, row)
            .replace("{known_auths}", &known_auths)
            .replace("{failed_items}", &failed_items)
            .replace("{local_lines}", &local_lines);
        let (repair_out, _) = invoke(&format!("repair{round}"), &repair_prompt)?;
        for a in repair_out.authorities { auths.entry(a.id).or_insert(a.kind); }
        let (added, still_failed) = partition_mentions(repair_out.mentions, &auths, &loaded.text, &lines);
        stats.repaired += added.len();
        valid.extend(added);
        pending_failed = still_failed;
    }

    if args.audit_recall {
        let next_auth = auths.keys().next_back().copied().unwrap_or(0) + 1;
        let existing_pkt = V3Packet {
            authorities: auths.iter().map(|(&id, &kind)| V3Authority { id, kind }).collect(),
            mentions: valid.clone(),
        };
        let existing_json = serde_json::to_string(&existing_pkt).unwrap_or_default();
        let audit_prompt = super::prompt::instructions(RECALL_AUDIT_TEMPLATE, row)
            .replace("{next_auth}", &next_auth.to_string())
            .replace("{existing_json}", &existing_json)
            .replace("{numbered_lines}", &numbered);
        let (audit_out, _) = invoke("audit", &audit_prompt)?;
        for a in audit_out.authorities { auths.entry(a.id).or_insert(a.kind); }
        let (added, failed) = partition_mentions(audit_out.mentions, &auths, &loaded.text, &lines);
        stats.audit_added = added.len();
        valid.extend(added);
        pending_failed.extend(failed);
    }

    valid.sort_by_key(mention_first_line);
    let v3_doc = V3Doc {
        doc: row.id.clone(),
        sha256: loaded.sha256.clone(),
        model: Some(model_tag),
        authorities: auths.into_iter().map(|(id, kind)| V3Authority { id, kind }).collect(),
        mentions: valid,
    };

    if !pending_failed.is_empty() {
        if args.replay_dir.is_none() {
            let partial = serde_json::to_string(&v3_doc).map_err(|e| e.to_string())?;
            save(&dir.join(format!("{}.partial.json", row.id)), partial.as_bytes())?;
        }
        return Err(format!("{}: {} invalid mentions, first failure: {}",
            row.id, pending_failed.len(), pending_failed[0].reason));
    }

    let checked = convert_v3(v3_doc.clone(), &loaded.text, &loaded.sha256)?;
    checked.check_source(&loaded.text, &loaded.sha256)?;
    stats.secs = started.elapsed().as_secs_f64();
    Ok((v3_doc, stats))
}

pub(super) fn run(args: AnnotateArgs) -> Result<bool, String> {
    let manifest: Vec<ManifestRow> = read_jsonl(&args.manifest)?;
    let filter = parse_csv_set(args.docs.as_deref());

    let mut completed: HashSet<String> = HashSet::new();
    for path in args.existing.iter().chain(std::iter::once(&args.out)).filter(|p| p.is_file()) {
        for r in read_jsonl::<DocIdOnly>(path)? { completed.insert(r.doc); }
    }

    let todo: Vec<ManifestRow> = manifest.into_iter()
        .filter(|m| filter.as_ref().is_none_or(|f| f.contains(&m.id)) && !completed.contains(&m.id))
        .collect();
    if todo.is_empty() {
        println!("Nothing to annotate (all matching docs already present in {}).", args.out.display());
        return Ok(true);
    }

    let dir = match &args.replay_dir {
        Some(dir) => dir.clone(),
        None => {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/local-data/gold-responses");
            let dir = new_run(&root)?;
            let config = serde_json::json!({
                "runner": args.runner, "model": args.model, "effort": args.effort,
                "max_retries": args.max_retries, "audit_recall": args.audit_recall
            });
            save(&dir.join("run.json"), config.to_string().as_bytes())?;
            eprintln!("Saving responses in {}", dir.display());
            dir
        }
    };

    super::corpus::ensure_parent(&args.out)?;
    let out_file = OpenOptions::new().create(true).append(true).open(&args.out)
        .map_err(|e| format!("open {}: {e}", args.out.display()))?;
    let (writer, queue, failures) = (Mutex::new(BufWriter::new(out_file)), Mutex::new(VecDeque::from(todo)), Mutex::new(Vec::new()));
    let workers = args.workers.max(1);

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let Some(row) = queue.lock().unwrap().pop_front() else { break };
                match annotate_one(&row, &args, &dir) {
                    Ok((gold, st)) => {
                        let line = match serde_json::to_string(&gold) {
                            Ok(s) => s,
                            Err(e) => { failures.lock().unwrap().push(format!("{}: serialize: {e}", row.id)); continue; }
                        };
                        let mut w = writer.lock().unwrap();
                        if let Err(e) = writeln!(w, "{line}").and_then(|()| w.flush()) {
                            failures.lock().unwrap().push(format!("{}: write: {e}", row.id));
                            continue;
                        }
                        println!("[ok] {} mentions={} (repaired={}, +{} audit) {:.1}s", row.id, gold.mentions.len(), st.repaired, st.audit_added, st.secs);
                    }
                    Err(e) => { eprintln!("[err] {e}"); failures.lock().unwrap().push(e); }
                }
            });
        }
    });

    let failed = failures.into_inner().unwrap();
    if !failed.is_empty() {
        eprintln!("{} document(s) failed annotation.", failed.len());
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_commands_keep_their_diagnostics() {
        let tmp = next_temp_dir("gp_test").unwrap();
        let out = tmp.0.join("pass1.provider.jsonl");
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.arg("--invalid-test-argument");
        assert!(capture(cmd, "", &out).is_err());
        assert!(out.is_file());
        assert!(!fs::read(out.with_extension("stderr")).unwrap().is_empty());
    }

    #[test]
    fn archives_are_write_once_and_replay_validates_v3_packets() {
        let tmp = next_temp_dir("gp_test").unwrap();
        let dir = new_run(&tmp.0).unwrap();
        let src = tmp.0.join("case.txt");
        fs::write(&src, "See Jordan, 2016 SCC 27.").unwrap();
        let row: ManifestRow = serde_json::from_value(serde_json::json!({
            "id":"case", "corpus_path":src
        })).unwrap();
        let args = AnnotateArgs {
            manifest: tmp.0.join("manifest.jsonl"), out: tmp.0.join("gold.jsonl"),
            docs: None, corpus_root: None, existing: vec![], replay_dir: Some(dir.clone()),
            runner: "offline".into(), model: None, effort: None, workers: 1,
            max_retries: 0, audit_recall: false,
        };
        let sha = super::super::corpus::sha256_hex(b"See Jordan, 2016 SCC 27.");
        save(&dir.join("case.sha256"), sha.as_bytes()).unwrap();
        assert!(annotate_one(&row, &args, &dir).err().unwrap().contains("case.pass1.json"));
        let response = dir.join("case.pass1.json");
        save(&response, br#"{"authorities":[{"id":1,"type":"case"}],"mentions":[{"auth":1,"role":"intro","line":1,"text":"See <name>Jordan</name>, <cite><date>2016</date> <court>SCC</court> <number>27</number></cite>."}]}"#).unwrap();
        assert!(save(&response, b"").is_err());
        let (v3_doc, _) = annotate_one(&row, &args, &dir).unwrap();
        assert_eq!(v3_doc.authorities.len(), 1);
        assert_eq!(v3_doc.mentions.len(), 1);
        fs::write(src, "Different source").unwrap();
        assert!(annotate_one(&row, &args, &dir).err().unwrap().contains("hash differs"));
    }
}
