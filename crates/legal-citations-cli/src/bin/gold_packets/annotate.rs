use super::corpus::{load_doc, parse_csv_set, read_jsonl};
use super::place::{
    format_numbered_lines, merge_extra_mentions, numbered_lines, place_mentions, FailedMention,
    LineSpan, ModelOutput, RawHist, RawMention, EXTRACTION_SCHEMA,
};
use super::types::{CharText, DocGold, ManifestRow, Mention, MentionRole};
use super::AnnotateArgs;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(crate) const PROMPT_TEMPLATE: &str = "\
You are creating ground truth for a dataset of source citations in legal texts. The ground truth is meant to (1) mark every source/citation, (2) mark every cross-reference to a source/citation, and (3) mark every pinpoint to a source/citation.

EVERY source counts. Mark every cited source as a citation. This is not just about cases and legislation, literally anything that is CITED must be marked, because this is training gold for a CITATION detector/crossreferencer. Now, your clanker self might be thinking \"oh this cites an affidavit.. oh this cites an informal interlocutory order in the same litigation... that's not a real source\" SHUT THE FUCK UP!!! I said EVERY CITATION.

Include EVERY repeat, short, or partial/dangling reference that points to a cited source—never skip one for lacking a full name on that line. Illustrative examples (not a closed list): bare `Id.` / `Ibid.` / `supra` / `op. cit.`, short source names (`Smith` referring to a cited decision, `the Act`, `the statute`, or `the Agreement` when citing provisions of a party's contract—but NOT a defined term used merely to refer to a party, person, or defined event in the litigation, since those are not sources), and bare or dangling locators tied to a prior authority (`§ 546(e)`, `s 12`, `art. 6`, `rule 4`, `para. 18`, `at [14]`).

Do NOT mark the document's own header, caption, docket number, or running page title, and do NOT mark internal cross-references to the current document itself (e.g. `see Part II above`, `as noted at para 12 above`)—only sources cited by the document.

Return every citation on the numbered lines below for `{doc_id}` in strict left-to-right reading order using the required JSON schema (`{\"mentions\": [...]}`). Split parallel, compound, and procedural-history citations into separate mention objects.

Field guide:
- `line`: 1-based line number from `N | ...` below where the citation starts (copy strings verbatim from the document lines).
- `role`: `\"src\"` (full or parallel citation to a source), `\"ref\"` (cross-reference: `Id.`, `Ibid.`, `supra`, short reporter cite, bare name ref, or dangling pinpoint), or `\"toa\"` (entry inside a Table or List of Authorities).
- `auth`: integer ID shared by every mention of the same source (`src`, `ref`, and `toa`). Give every identifiable source an integer ID even if cited once; use `null` ONLY if a reference cannot be tied to any source. Separate decisions in a procedural-history chain get distinct integer IDs.
- `type`: emit ONCE on the first `src` object of each `auth` (`\"case\"` decisions, `\"leg\"` statutes/constitutions/regulations/rules/treaties/bills/practice directions, `\"sec\"` journals/books/reports/legislative debates & committee reports (e.g. `Cong. Rec.`, `S. Rep.`, Law Commission reports)/dictionaries/news/web, `\"rec\"` formal/evidentiary record citations—affidavits/exhibits/transcripts/pleadings/orders/expert reports, or contracts/deeds/wills/letters/diaries cited by date, exhibit tag, or specific clause/entry, NOT bare narrative mentions like `\"her Will\"` or `\"his diary\"`), otherwise `null`.
- `name`: exact style of cause or source title as written (`\"R v Jordan\"`, `\"Criminal Code\"`, `\"Canadian Charter of Rights and Freedoms\"`, `\"Jordan\"`, `\"Affidavit of Jane Doe\"`, `\"Ex. D1\"`); for authored articles or books, include the author before the title as written (e.g., `\"Orin S. Kerr, Cybercrime's Scope: ...\"`), or `null` if absent.
- `cite`: exact citation body INCLUDING court/date parentheticals (`\"2016 SCC 27\"`, `\"[2016] 1 SCR 631\"`, `\"2004 CanLII 12345 (ON CA)\"`, `\"410 U.S. 113, 153 (1973)\"`, `\"RSC 1985, c C-46\"`, `\"Id.\"`, `\"supra note 4\"`), or `null` if absent (leave `null` for statutes, treaties, record documents, or exhibit tags like `\"Ex. D1\"` cited by title/label alone without a reporter/volume code). Exclude leading signals (`See`, `Cf.`) and prose explanatory parentheticals (`(holding that ...)`).
- `pin`: exact pinpoint phrase directly attached to this citation (`\"at para 46\"`, `\"153\"`, `\"s 718\"`, `\"section 7\"`, `\"ss 7, 11(b)\"`, `\"§ 546(e)\"`), or `null`. Keep contiguous pinpoint lists in one `pin`; when a pinpoint sits before a court/date parenthetical (`410 U.S. 113, 153 (1973)`), keep the full citation in `cite` and put the pinpoint (`\"153\"`) in `pin`. If a pinpoint appears later after intervening prose or another citation, emit it as a separate `ref` mention with the same `auth` rather than attaching it here.
- `short`: exact explicit short-form definition attached to this citation (`\"[Jordan]\"`, `\"(\\\"the Code\\\")\"`), or `null`.
- `hist`: array of procedural-history links (`[{\"of\": 1, \"cue\": \"aff'd\"}]` on the history citation, or `[{\"of\": null, \"cue\": \"leave to appeal to SCC refused\"}]` on the principal row when a history tail has no citation of its own), or `[]`.
- `quoted`: `true` ONLY when this citation appears inside text quoted from another source, otherwise `false`.

Examples (inside `mentions`):
- `{\"line\":42,\"role\":\"src\",\"auth\":1,\"type\":\"case\",\"name\":\"R v Jordan\",\"cite\":\"2016 SCC 27\",\"pin\":\"at para 46\",\"short\":\"[Jordan]\",\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":1,\"type\":null,\"name\":null,\"cite\":\"[2016] 1 SCR 631\",\"pin\":null,\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":2,\"type\":\"case\",\"name\":null,\"cite\":\"2020 SCC 5\",\"pin\":null,\"short\":null,\"hist\":[{\"of\":1,\"cue\":\"aff'd\"}],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":3,\"type\":\"case\",\"name\":\"Roe v. Wade\",\"cite\":\"410 U.S. 113, 153 (1973)\",\"pin\":\"153\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":4,\"type\":\"leg\",\"name\":\"Criminal Code\",\"cite\":\"RSC 1985, c C-46\",\"pin\":\"s 718\",\"short\":\"(\\\"the Code\\\")\",\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":5,\"type\":\"leg\",\"name\":\"Canadian Charter of Rights and Freedoms\",\"cite\":null,\"pin\":\"section 7\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":6,\"type\":\"rec\",\"name\":\"Affidavit of Jane Doe\",\"cite\":null,\"pin\":\"at para 14\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":7,\"type\":\"case\",\"name\":null,\"cite\":\"2018 ONCA 12\",\"pin\":null,\"short\":null,\"hist\":[{\"of\":null,\"cue\":\"leave to appeal to SCC refused\"}],\"quoted\":false}`
- `{\"line\":42,\"role\":\"src\",\"auth\":8,\"type\":\"case\",\"name\":\"R v Morin\",\"cite\":\"[1992] 1 SCR 771\",\"pin\":null,\"short\":null,\"hist\":[],\"quoted\":true}`
- `{\"line\":42,\"role\":\"ref\",\"auth\":1,\"type\":null,\"name\":\"Jordan\",\"cite\":null,\"pin\":\"at para 12\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"ref\",\"auth\":1,\"type\":null,\"name\":\"Jordan\",\"cite\":\"supra note 4\",\"pin\":\"at 12\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"ref\",\"auth\":1,\"type\":null,\"name\":null,\"cite\":\"Id.\",\"pin\":\"at 45\",\"short\":null,\"hist\":[],\"quoted\":false}`
- `{\"line\":42,\"role\":\"ref\",\"auth\":4,\"type\":null,\"name\":null,\"cite\":null,\"pin\":\"§ 546(e)\",\"short\":null,\"hist\":[],\"quoted\":false}`

DOCUMENT LINES (`{doc_id}`):
{numbered_lines}";

pub(crate) const REPAIR_TEMPLATE: &str = "\
Fix ONLY the failed citation mentions below for `{doc_id}` so every field (`name`, `cite`, `pin`, `short`, `hist[].cue`) copies verbatim characters from the document lines below, `line` matches the numbered line where it appears, and `hist[].of` points to a valid `auth` ID. Return ONLY the repaired items in the `{\"mentions\": [...]}` JSON schema (or `{\"mentions\": []}` if a row is invalid/non-citation).

ALREADY-ASSIGNED AUTHORITIES:
{known_auths}

FAILED ITEMS AND REASONS:
{failed_items}

RELEVANT DOCUMENT LINES (`{doc_id}`):
{local_lines}";

pub(crate) const RECALL_AUDIT_TEMPLATE: &str = "\
You are performing a recall audit on pass-1 citation ground truth for `{doc_id}`. Review the numbered document lines and the existing pass-1 mentions below. Find EVERY missing citation, missing cross-reference (`Id.`, `Ibid.`, `supra`, bare case-name ref, short source name, dangling pinpoint), missing parallel citation, or missing procedural-history citation.

Return ONLY newly missed mentions in the `{\"mentions\": [...]}` JSON schema, reusing existing `auth` IDs from pass 1 or allocating new integers `{next_auth}+` for new authorities. If pass 1 missed nothing, return `{\"mentions\": []}`.

PASS-1 MENTIONS:
{existing_json}

DOCUMENT LINES (`{doc_id}`):
{numbered_lines}";

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn next_temp_dir(prefix: &str) -> Result<TempDirGuard, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("{prefix}_{}_{}_{id}", std::process::id(), nanos));
    fs::create_dir_all(&dir).map_err(|e| format!("create temp dir {}: {e}", dir.display()))?;
    Ok(TempDirGuard(dir))
}

fn find_claude_exe() -> PathBuf {
    if let Ok(appdata) = env::var("APPDATA") {
        let exe = PathBuf::from(&appdata)
            .join("npm")
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("bin")
            .join(if cfg!(windows) { "claude.exe" } else { "claude" });
        if exe.is_file() {
            return exe;
        }
    }
    PathBuf::from(if cfg!(windows) { "claude.exe" } else { "claude" })
}

fn find_codex_exe() -> PathBuf {
    if let Ok(appdata) = env::var("APPDATA") {
        let exe = PathBuf::from(&appdata)
            .join("npm")
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64")
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");
        if exe.is_file() {
            return exe;
        }
    }
    PathBuf::from(if cfg!(windows) { "codex.exe" } else { "codex" })
}

fn find_agy_exe() -> PathBuf {
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let exe = PathBuf::from(&local)
            .join("agy")
            .join("bin")
            .join(if cfg!(windows) { "agy.exe" } else { "agy" });
        if exe.is_file() {
            return exe;
        }
    }
    PathBuf::from(if cfg!(windows) { "agy.exe" } else { "agy" })
}

fn parse_agy_stream_result(stdout: &str) -> Result<(ModelOutput, String), String> {
    let mut last_result: Option<serde_json::Value> = None;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if val.get("event").and_then(serde_json::Value::as_str) == Some("result") {
                last_result = val.get("result").cloned();
            }
        }
    }
    let res = last_result.ok_or_else(|| {
        format!(
            "agy stream-json output missing result event\nraw: {}",
            &stdout[..stdout.len().min(300)]
        )
    })?;
    let status = res
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("UNKNOWN");
    if status != "SUCCESS" {
        let msg = res
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(status);
        return Err(format!("agy returned status={status}: {msg}"));
    }
    let structured_val = match res.get("structured_output").filter(|v| !v.is_null()) {
        Some(v) => v.clone(),
        None => {
            let resp_str = res
                .get("response")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "agy result missing both structured_output and response".to_owned())?;
            serde_json::from_str(resp_str)
                .map_err(|e| format!("parse agy response JSON: {e}"))?
        }
    };
    let raw_json = serde_json::to_string_pretty(&structured_val).map_err(|e| e.to_string())?;
    let parsed: ModelOutput = serde_json::from_value(structured_val)
        .map_err(|e| format!("deserialize agy structured_output: {e}"))?;
    Ok((parsed, raw_json))
}

fn parse_claude_envelope(stdout: &str) -> Result<(ModelOutput, String), String> {
    let val: serde_json::Value = serde_json::from_str(stdout)
        .map_err(|e| format!("parse claude JSON envelope: {e}\nraw: {}", &stdout[..stdout.len().min(300)]))?;
    if val.get("is_error").and_then(serde_json::Value::as_bool) == Some(true) {
        let msg = val
            .get("result")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown claude CLI error");
        return Err(format!("claude returned is_error=true: {msg}"));
    }
    let structured_val = match val.get("structured_output").filter(|v| !v.is_null()) {
        Some(v) => v.clone(),
        None => {
            let res_str = val
                .get("result")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "claude JSON envelope missing both structured_output and result".to_owned())?;
            serde_json::from_str(res_str)
                .map_err(|e| format!("parse claude result JSON: {e}"))?
        }
    };
    let raw_json = serde_json::to_string_pretty(&structured_val).map_err(|e| e.to_string())?;
    let parsed: ModelOutput = serde_json::from_value(structured_val)
        .map_err(|e| format!("deserialize claude structured_output: {e}"))?;
    Ok((parsed, raw_json))
}

fn invoke_structured(
    runner: &str,
    prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(ModelOutput, String, String), String> {
    match runner {
        "claude" => {
            let m = model.unwrap_or("opus");
            let eff = effort.unwrap_or("high");
            let claude = find_claude_exe();
            let mut cmd = Command::new(&claude);
            cmd.args(["-p", "--model", m]);
            if !eff.is_empty() {
                cmd.args(["--effort", eff]);
            }
            cmd.args([
                "--no-session-persistence",
                "--tools",
                "",
                "--output-format",
                "json",
                "--json-schema",
                EXTRACTION_SCHEMA,
            ]);
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("spawn {}: {e}", claude.display()))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(prompt.as_bytes())
                    .map_err(|e| format!("write prompt to claude stdin: {e}"))?;
            }
            let output = child
                .wait_with_output()
                .map_err(|e| format!("wait for claude: {e}"))?;
            let stdout = String::from_utf8(output.stdout)
                .map_err(|e| format!("claude non-utf8 stdout: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "claude exited {}: {}",
                    output.status,
                    if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() }
                ));
            }
            let (parsed, raw_json) = parse_claude_envelope(&stdout)?;
            Ok((parsed, raw_json, format!("claude:{m}")))
        }
        "codex" => {
            let guard = next_temp_dir("gp_codex")?;
            let schema_path = guard.0.join("schema.json");
            let out_path = guard.0.join("out.json");
            fs::write(&schema_path, EXTRACTION_SCHEMA)
                .map_err(|e| format!("write codex schema: {e}"))?;

            let codex = find_codex_exe();
            let mut cmd = Command::new(&codex);
            cmd.args([
                "exec",
                "--ephemeral",
                "--skip-git-repo-check",
                "--color",
                "never",
                "-s",
                "read-only",
                "--output-schema",
            ]);
            cmd.arg(&schema_path);
            cmd.arg("-o");
            cmd.arg(&out_path);
            if let Some(m) = model {
                cmd.args(["-m", m]);
            }
            if let Some(eff) = effort.filter(|s| !s.is_empty()) {
                cmd.args(["-c", &format!("model_reasoning_effort=\"{eff}\"")]);
            }
            cmd.arg("-");
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("spawn {}: {e}", codex.display()))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(prompt.as_bytes())
                    .map_err(|e| format!("write prompt to codex stdin: {e}"))?;
            }
            let output = child
                .wait_with_output()
                .map_err(|e| format!("wait for codex: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                return Err(format!(
                    "codex exited {}: {}",
                    output.status,
                    if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() }
                ));
            }
            let raw_json = fs::read_to_string(&out_path)
                .map_err(|e| format!("read codex output {}: {e}", out_path.display()))?;
            let parsed: ModelOutput = serde_json::from_str(&raw_json)
                .map_err(|e| format!("parse codex schema output: {e}"))?;
            let model_tag = match model {
                Some(m) => format!("codex:{m}"),
                None => "codex".to_owned(),
            };
            Ok((parsed, raw_json, model_tag))
        }
        "agy" => {
            let m = model.unwrap_or("gemini-4-hydrogen-xhigh");
            let guard = next_temp_dir("gp_agy")?;
            let schema_path = guard.0.join("schema.json");
            fs::write(&schema_path, EXTRACTION_SCHEMA)
                .map_err(|e| format!("write agy schema: {e}"))?;

            let agy = find_agy_exe();
            let mut cmd = Command::new(&agy);
            cmd.args([
                "--model",
                m,
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--disable-slash-commands",
                "--json-schema",
            ]);
            cmd.arg(&schema_path);
            if let Some(eff) = effort.filter(|s| !s.is_empty()) {
                cmd.args(["--effort", eff]);
            }
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("spawn {}: {e}", agy.display()))?;
            if let Some(mut stdin) = child.stdin.take() {
                let mut payload = serde_json::json!({
                    "event": "user",
                    "message": { "content": prompt }
                })
                .to_string();
                payload.push('\n');
                stdin
                    .write_all(payload.as_bytes())
                    .map_err(|e| format!("write prompt to agy stdin: {e}"))?;
            }
            let output = child
                .wait_with_output()
                .map_err(|e| format!("wait for agy: {e}"))?;
            let stdout = String::from_utf8(output.stdout)
                .map_err(|e| format!("agy non-utf8 stdout: {e}"))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "agy exited {}: {}",
                    output.status,
                    if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() }
                ));
            }
            let (parsed, raw_json) = parse_agy_stream_result(&stdout)?;
            Ok((parsed, raw_json, format!("agy:{m}")))
        }
        other => Err(format!("unknown --runner {other:?} (expected claude|codex|agy)")),
    }
}

fn mention_line(m: &Mention, lines: &[LineSpan]) -> usize {
    let (start, _) = m.primary_envelope();
    let idx = lines.partition_point(|l| l.end <= start);
    lines
        .get(idx)
        .or_else(|| lines.last())
        .map_or(1, |l| l.num)
}

fn docgold_to_raw_mentions(gold: &DocGold, doc: &CharText) -> Vec<RawMention> {
    let lines = numbered_lines(doc);
    let mut emitted_types: HashSet<usize> = HashSet::new();
    let mut out = Vec::with_capacity(gold.mentions.len());
    for m in &gold.mentions {
        let auth_type = if m.role == MentionRole::Src {
            m.auth
                .and_then(|a| gold.authorities.get(&a).copied())
                .filter(|_| m.auth.is_some_and(|a| emitted_types.insert(a)))
        } else {
            None
        };
        let norm_span = |s: &Option<super::types::TextSpan>| {
            s.as_ref()
                .map(|sp| sp.text.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        out.push(RawMention {
            line: mention_line(m, &lines),
            role: m.role,
            auth: m.auth,
            auth_type,
            name: norm_span(&m.name),
            cite: norm_span(&m.cite),
            pin: norm_span(&m.pin),
            short: norm_span(&m.short),
            hist: m
                .hist
                .iter()
                .map(|h| RawHist {
                    of: h.of,
                    cue: h.cue.text.split_whitespace().collect::<Vec<_>>().join(" "),
                })
                .collect(),
            quoted: m.quoted,
        });
    }
    out
}

fn summarize_known_auths(gold: &DocGold) -> (usize, String) {
    let mut by_auth: BTreeMap<usize, String> = BTreeMap::new();
    let mut max_auth = 0usize;
    for m in &gold.mentions {
        let Some(a) = m.auth else { continue };
        max_auth = max_auth.max(a);
        by_auth.entry(a).or_insert_with(|| {
            let name = m.name.as_ref().map_or("", |s| s.text.as_str());
            let cite = m.cite.as_ref().map_or("", |s| s.text.as_str());
            let desc = match (name.is_empty(), cite.is_empty()) {
                (false, false) => format!("{name}, {cite}"),
                (false, true) => name.to_owned(),
                (true, false) => cite.to_owned(),
                (true, true) => m.pin.as_ref().map_or_else(String::new, |s| s.text.clone()),
            };
            if let Some(ty) = gold.authorities.get(&a) {
                format!("[{}] {desc}", ty.as_str())
            } else {
                desc
            }
        });
    }
    let summary = if by_auth.is_empty() {
        "(none)".to_owned()
    } else {
        by_auth
            .into_iter()
            .map(|(id, desc)| format!("{id}: {desc}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    (max_auth + 1, summary)
}

fn build_local_lines_context(doc: &CharText, failed: &[FailedMention]) -> String {
    let lines = numbered_lines(doc);
    let max_ln = lines.len();
    let mut want: BTreeSet<usize> = BTreeSet::new();
    for f in failed {
        let start = f.raw.line.saturating_sub(2).max(1);
        let end = (f.raw.line + 2).min(max_ln);
        for ln in start..=end {
            want.insert(ln);
        }
    }
    let by_num: BTreeMap<usize, LineSpan> = lines.into_iter().map(|l| (l.num, l)).collect();
    want.into_iter()
        .filter_map(|ln| {
            let ls = by_num.get(&ln)?;
            doc.slice(ls.start, ls.end).map(|s| format!("{ln} | {s}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn write_raw_file(raw_dir: Option<&Path>, name: &str, content: &str) {
    let Some(dir) = raw_dir else { return };
    let _ = fs::create_dir_all(dir);
    let _ = fs::write(dir.join(name), content);
}

#[derive(Default)]
struct DocRunStats {
    repaired: usize,
    unplaced: usize,
    audit_added: usize,
    secs: f64,
}

#[allow(clippy::too_many_arguments)]
fn annotate_one(
    row: &ManifestRow,
    manifest_path: &Path,
    corpus_root: Option<&Path>,
    runner: &str,
    model: Option<&str>,
    effort: Option<&str>,
    max_retries: usize,
    audit_recall: bool,
    raw_dir: Option<&Path>,
) -> Result<(DocGold, DocRunStats), String> {
    let started = Instant::now();
    let loaded = load_doc(
        &row.corpus_path,
        row.units_file.as_deref(),
        corpus_root,
        manifest_path,
    )?;
    let numbered = format_numbered_lines(&loaded.text);
    let pass1_prompt = PROMPT_TEMPLATE
        .replace("{doc_id}", &row.id)
        .replace("{numbered_lines}", &numbered);

    let (pass1_out, pass1_json, model_tag) =
        invoke_structured(runner, &pass1_prompt, model, effort)?;
    write_raw_file(raw_dir, &format!("{}.pass1.json", row.id), &pass1_json);

    let initial = place_mentions(
        &row.id,
        &loaded.sha256,
        Some(model_tag),
        &loaded.text,
        &pass1_out.mentions,
    );
    let mut gold = initial.gold;
    let mut pending_failed = initial.failed;
    let mut stats = DocRunStats::default();

    // Surgical repair: keep all valid mentions, fix ONLY the failed items.
    for round in 1..=max_retries {
        if pending_failed.is_empty() {
            break;
        }
        let (_, known_auths) = summarize_known_auths(&gold);
        let failed_items = serde_json::to_string_pretty(&pending_failed).unwrap_or_default();
        let local_lines = build_local_lines_context(&loaded.text, &pending_failed);
        let repair_prompt = REPAIR_TEMPLATE
            .replace("{doc_id}", &row.id)
            .replace("{known_auths}", &known_auths)
            .replace("{failed_items}", &failed_items)
            .replace("{local_lines}", &local_lines);

        let (repair_out, repair_json, _) = invoke_structured(runner, &repair_prompt, model, effort)?;
        write_raw_file(
            raw_dir,
            &format!("{}.repair{round}.json", row.id),
            &repair_json,
        );
        let (merged, added, still_failed) =
            merge_extra_mentions(&gold, &loaded.text, &repair_out.mentions);
        gold = merged;
        stats.repaired += added;
        pending_failed = still_failed;
    }

    if !pending_failed.is_empty() {
        if gold.mentions.is_empty() {
            let summary = pending_failed
                .iter()
                .take(10)
                .map(|f| f.reason.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("{}: all mentions failed placement: {summary}", row.id));
        }
        stats.unplaced = pending_failed.len();
        eprintln!(
            "[warn] {}: {} mention(s) unplaced after surgical repair: {:?}",
            row.id,
            pending_failed.len(),
            pending_failed
                .iter()
                .take(5)
                .map(|f| &f.reason)
                .collect::<Vec<_>>()
        );
    }

    if audit_recall {
        let (next_auth, _) = summarize_known_auths(&gold);
        let existing_raw = ModelOutput {
            mentions: docgold_to_raw_mentions(&gold, &loaded.text),
        };
        let existing_json = serde_json::to_string(&existing_raw).unwrap_or_default();
        let audit_prompt = RECALL_AUDIT_TEMPLATE
            .replace("{doc_id}", &row.id)
            .replace("{next_auth}", &next_auth.to_string())
            .replace("{existing_json}", &existing_json)
            .replace("{numbered_lines}", &numbered);

        let (audit_out, audit_json, _) = invoke_structured(runner, &audit_prompt, model, effort)?;
        write_raw_file(raw_dir, &format!("{}.audit.json", row.id), &audit_json);
        let (merged, added, _) = merge_extra_mentions(&gold, &loaded.text, &audit_out.mentions);
        gold = merged;
        stats.audit_added = added;
    }

    stats.secs = started.elapsed().as_secs_f64();
    Ok((gold, stats))
}

pub(super) fn run(args: AnnotateArgs) -> Result<bool, String> {
    let manifest: Vec<ManifestRow> = read_jsonl(&args.manifest)?;
    let filter = parse_csv_set(args.docs.as_deref());

    let mut completed: HashSet<String> = HashSet::new();
    for path in &args.existing {
        if path.is_file() {
            let rows: Vec<DocGold> = read_jsonl(path)?;
            for r in rows {
                completed.insert(r.doc);
            }
        }
    }
    if args.out.is_file() {
        let rows: Vec<DocGold> = read_jsonl(&args.out)?;
        for r in rows {
            completed.insert(r.doc);
        }
    }

    let todo: Vec<ManifestRow> = manifest
        .into_iter()
        .filter(|m| filter.as_ref().is_none_or(|f| f.contains(&m.id)))
        .filter(|m| !completed.contains(&m.id))
        .collect();

    if todo.is_empty() {
        println!(
            "Nothing to annotate (all matching docs already present in {}).",
            args.out.display()
        );
        return Ok(true);
    }

    if let Some(parent) = args.out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
    }
    let out_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.out)
        .map_err(|e| format!("open {}: {e}", args.out.display()))?;
    let writer = Mutex::new(BufWriter::new(out_file));
    let queue = Mutex::new(VecDeque::from(todo));
    let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let workers = args.workers.max(1);

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let next = {
                    let mut q = queue.lock().unwrap();
                    q.pop_front()
                };
                let Some(row) = next else { break };
                match annotate_one(
                    &row,
                    &args.manifest,
                    args.corpus_root.as_deref(),
                    &args.runner,
                    args.model.as_deref(),
                    args.effort.as_deref(),
                    args.max_retries,
                    args.audit_recall,
                    args.raw_dir.as_deref(),
                ) {
                    Ok((gold, st)) => {
                        let n = gold.mentions.len();
                        let line = match serde_json::to_string(&gold) {
                            Ok(s) => s,
                            Err(e) => {
                                failures
                                    .lock()
                                    .unwrap()
                                    .push(format!("{}: serialize: {e}", row.id));
                                continue;
                            }
                        };
                        let mut w = writer.lock().unwrap();
                        if let Err(e) = writeln!(w, "{line}").and_then(|()| w.flush()) {
                            failures
                                .lock()
                                .unwrap()
                                .push(format!("{}: write: {e}", row.id));
                            continue;
                        }
                        println!(
                            "[ok] {} mentions={n} (repaired={}, unplaced={}, +{} audit) {:.1}s",
                            row.id, st.repaired, st.unplaced, st.audit_added, st.secs
                        );
                    }
                    Err(e) => {
                        eprintln!("[err] {e}");
                        failures.lock().unwrap().push(e);
                    }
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
