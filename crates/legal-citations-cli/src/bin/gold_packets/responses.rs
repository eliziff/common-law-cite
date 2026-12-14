use serde::Deserialize;
use serde_json::value::RawValue;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .map_err(|e| format!("save {}: {e}", path.display()))
}

pub(super) fn new_run(root: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|e| format!("create {}: {e}", root.display()))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    let dir = root.join(format!("{}-{}", stamp.as_nanos(), std::process::id()));
    fs::create_dir(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    dir.canonicalize()
        .map_err(|e| format!("open {}: {e}", dir.display()))
}

fn find_claude_exe() -> PathBuf {
    if let Ok(appdata) = env::var("APPDATA") {
        let exe = PathBuf::from(&appdata)
            .join("npm")
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("bin")
            .join(if cfg!(windows) {
                "claude.exe"
            } else {
                "claude"
            });
        if exe.is_file() {
            return exe;
        }
    }
    PathBuf::from(if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    })
}

#[allow(dead_code)]
fn find_codex_command() -> Command {
    if let Ok(appdata) = env::var("APPDATA") {
        let js = PathBuf::from(&appdata)
            .join("npm")
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("bin")
            .join("codex.js");
        if js.is_file() {
            let mut cmd = Command::new("node");
            cmd.arg(js);
            return cmd;
        }
    }
    Command::new("codex")
}

fn strip_null_optionals(raw: &str) -> Result<String, String> {
    let mut val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("parse Codex JSON: {e}"))?;
    if let Some(mentions) = val.get_mut("mentions").and_then(|v| v.as_array_mut()) {
        for m in mentions {
            if let Some(obj) = m.as_object_mut() {
                if obj.get("role").is_some_and(serde_json::Value::is_null) {
                    obj.remove("role");
                }
                for flag in ["internal", "quoted"] {
                    if obj.get(flag).is_some_and(|v| v.is_null() || v == false) {
                        obj.remove(flag);
                    }
                }
            }
        }
    }
    serde_json::to_string(&val).map_err(|e| format!("serialize Codex JSON: {e}"))
}

#[allow(dead_code)]
pub(super) fn codex<T>(
    prompt: &str,
    m: &str,
    eff: &str,
    schema_path: &Path,
    path: &Path,
    check: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let mut cmd = find_codex_command();
    cmd.args([
        "--no-daemon",
        "exec",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "-s",
        "read-only",
        "--skip-git-repo-check",
        "--json",
        "-m",
        m,
    ]);
    if !eff.is_empty() {
        cmd.args(["-c", &format!("model_reasoning_effort={eff}")]);
    }
    let schema_arg = schema_path
        .to_str()
        .ok_or_else(|| format!("non-UTF8 schema path: {}", schema_path.display()))?;
    cmd.args(["--output-schema", schema_arg, "-"]);
    let stdout = capture(cmd, prompt, &path.with_extension("provider.json"))?;
    let raw = payload(&stdout)?;
    let checked = check(&raw)?;
    save(path, raw.as_bytes())?;
    Ok(checked)
}

#[allow(dead_code)]
pub(super) fn claude<T>(
    prompt: &str,
    m: &str,
    eff: &str,
    schema: &str,
    path: &Path,
    check: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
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
        schema,
    ]);
    let stdout = capture(cmd, prompt, &path.with_extension("provider.json"))?;
    let raw = payload(&stdout)?;
    let checked = check(&raw)?;
    save(path, raw.as_bytes())?;
    Ok(checked)
}

// Redirect before spawning. Even an interrupted or rejected run leaves the
// bytes the CLI emitted, independently of validation or JSON decoding.
pub(super) fn capture(mut cmd: Command, prompt: &str, stdout: &Path) -> Result<Vec<u8>, String> {
    let stderr = stdout.with_extension("stderr");
    let create =
        |p: &Path| fs::File::create_new(p).map_err(|e| format!("create {}: {e}", p.display()));
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(create(stdout)?)
        .stderr(create(&stderr)?)
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", cmd.get_program().to_string_lossy()))?;
    let sent = child.stdin.take().unwrap().write_all(prompt.as_bytes());
    let program = cmd.get_program().to_string_lossy();
    let status = child
        .wait()
        .map_err(|e| format!("wait for {program}: {e}"))?;
    if !status.success() {
        return Err(format!(
            "{program} exited {status}, see {} and {}",
            stdout.display(),
            stderr.display()
        ));
    }
    sent.map_err(|e| format!("send prompt: {e}"))?;
    fs::read(stdout).map_err(|e| format!("read {}: {e}", stdout.display()))
}

// Going through Value first would erase duplicate keys before the packet
// reader can reject them. Keep the exact JSON fragment or decoded result.
pub(super) fn payload(stdout: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Envelope<'a> {
        is_error: bool,
        #[serde(borrow)]
        structured_output: Option<&'a RawValue>,
        result: Option<String>,
    }
    if !stdout.trim_ascii_start().starts_with(b"{") {
        return Err("expected a provider response object".into());
    }
    if let Ok(envelope) = serde_json::from_slice::<Envelope<'_>>(stdout) {
        if envelope.is_error {
            return Err(envelope
                .result
                .unwrap_or_else(|| "Claude returned is_error".into()));
        }
        if let Some(output) = envelope.structured_output {
            if let Some(result) = envelope.result.as_deref().map(str::trim) {
                if result.starts_with('{') && result != output.get() {
                    return Err(
                        "Claude result and structured output disagree, see archived response".into(),
                    );
                }
            }
            return Ok(output.get().to_owned());
        }
        return envelope
            .result
            .ok_or_else(|| "missing Claude output".into());
    }
    let text = std::str::from_utf8(stdout)
        .map_err(|e| format!("parse provider response as UTF-8: {e}"))?;
    let mut message: Option<String> = None;
    let mut error: Option<String> = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            return Err("expected a Claude response or Codex JSONL event stream".into());
        };
        match event.get("type").and_then(|v| v.as_str()) {
            Some("item.completed") => {
                let item = &event["item"];
                if item.get("type").and_then(|v| v.as_str()) == Some("agent_message") {
                    if let Some(s) = item.get("text").and_then(|v| v.as_str()) {
                        message = Some(s.to_owned());
                    }
                }
            }
            Some("turn.failed") => {
                if let Some(msg) = event["error"].get("message").and_then(|v| v.as_str()) {
                    error = Some(msg.to_owned());
                }
            }
            Some("error") => {
                if let Some(msg) = event.get("message").and_then(|v| v.as_str()) {
                    error = Some(msg.to_owned());
                }
            }
            _ => {}
        }
    }
    if let Some(msg) = message {
        return strip_null_optionals(&msg);
    }
    Err(error.unwrap_or_else(|| "missing Codex agent_message output".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_the_providers_json_even_when_invalid_as_gold() {
        let raw =
            r#"{"is_error":false,"structured_output":{ "auth": 1, "auth":2 },"result":"other"}"#;
        assert_eq!(
            payload(raw.as_bytes()).unwrap(),
            r#"{ "auth": 1, "auth":2 }"#
        );
        let raw = br#"{"is_error":false,"result":"{ \"mentions\" : [] }"}"#;
        assert_eq!(payload(raw).unwrap(), r#"{ "mentions" : [] }"#);
        for raw in [
            r#"{"is_error":true,"result":"bad"}"#,
            r#"{"is_error":false}"#,
            r#"{"is_error":false,"structured_output":{"auth":1},"result":"{\"auth\":2}"}"#,
            r#"[false,{"auth":1},null]"#,
            "",
        ] {
            assert!(payload(raw.as_bytes()).is_err());
        }
    }

    #[test]
    fn decodes_codex_jsonl_and_strips_null_optionals() {
        let jsonl = concat!(
            r#"{"type":"thread.started","thread_id":"t1"}"#, "\n",
            r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"{\"authorities\":[{\"id\":1,\"type\":\"case\"}],\"mentions\":[{\"auth\":1,\"role\":\"intro\",\"internal\":false,\"quoted\":null,\"line\":1,\"text\":\"<cite>2020 SCC 1</cite>\"},{\"auth\":null,\"role\":null,\"internal\":true,\"quoted\":true,\"line\":2,\"text\":\"<pin>at 4</pin>\"}]}"}}"#, "\n",
            r#"{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":20}}"#, "\n",
        );
        let decoded = payload(jsonl.as_bytes()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        let m0 = v["mentions"][0].as_object().unwrap();
        assert_eq!(m0.get("role").and_then(|x| x.as_str()), Some("intro"));
        assert!(!m0.contains_key("internal"));
        assert!(!m0.contains_key("quoted"));
        let m1 = v["mentions"][1].as_object().unwrap();
        assert!(m1.get("auth").is_some_and(|x| x.is_null()));
        assert!(!m1.contains_key("role"));
        assert_eq!(m1.get("internal").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(m1.get("quoted").and_then(|x| x.as_bool()), Some(true));
    }
}
