use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[test]
fn cli_defaults_to_neutral_and_respects_explicit_priorities() {
    let text = "Mabo v Queensland (No 2) (1992) 175 CLR 1 at 42.";
    let mut child = Command::new(env!("CARGO_BIN_EXE_legal-citations"))
        .arg("batch").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut responses = BufReader::new(child.stdout.take().unwrap()).lines();
    for (request, expected) in [
        (json!({"text": text}), "au"),
        (json!({"text": text, "jurisdictionPriority": ["ca"]}), "ca"),
        (json!({"text": text, "options": {"jurisdictionPriority": ["ca"]}}), "ca"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_legal-citations"))
            .args(["extract", "--request", &request.to_string()]).output().unwrap();
        let direct: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(direct["citations"][0]["jurisdiction"], expected);
        writeln!(input, "{}", json!({"method": "extract", "request": request})).unwrap();
        let batch: Value = serde_json::from_str(&responses.next().unwrap().unwrap()).unwrap();
        assert_eq!(batch["result"], direct);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn batch_preserves_order_and_applies_extents_only_to_later_calls() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_legal-citations"))
        .arg("batch")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut responses = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || serde_json::from_str::<Value>(&responses.next().unwrap().unwrap()).unwrap();

    // An interactive client can wait for a reply with stdin still open.
    writeln!(input, "\n{{\"id\":0,\"method\":\"version\"}}").unwrap();
    assert_eq!(next()["id"], 0);

    let text = "Alpha Co. v. Beta Co., 324 U.S. 515 (1945). Gamma Co. v. Delta Co., 324 U.S. 581 (1945). See 324 U.S. at 604.";
    let extract = |id: usize| json!({"id":id,"method":"extract","request":{"text":text}});
    let register = json!({"id":2,"method":"registerExtents","request":{"pack":"V\treporter:us:us:324\t515:65:0"}});
    writeln!(
        input,
        "{}\ninvalid\n{register}\n{}\n{}",
        extract(1),
        extract(3),
        extract(4)
    )
    .unwrap();
    drop(input);
    let before = next();
    assert_eq!(before["id"], 1);
    assert_eq!(
        before["result"]["resolutions"][0]["reason"],
        "short_ambiguous"
    );
    assert_eq!(next()["error"]["code"], "invalid_request");
    assert_eq!(next(), json!({"id":2,"result":null}));
    for id in [3, 4] {
        let after = next();
        assert_eq!(after["id"], id);
        assert_eq!(after["result"]["resolutions"][0]["antecedent"], 1);
    }
    assert!(child.wait().unwrap().success());
}
