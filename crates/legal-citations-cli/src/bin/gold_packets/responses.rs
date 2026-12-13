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
        return Err("expected a Claude response object".into());
    }
    let envelope: Envelope<'_> =
        serde_json::from_slice(stdout).map_err(|e| format!("parse Claude response: {e}"))?;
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
    envelope
        .result
        .ok_or_else(|| "missing Claude output".into())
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
}
