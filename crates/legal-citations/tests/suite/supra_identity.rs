use legal_citations_data as _;
use legal_citations::api::call_value;
use serde_json::{json, Value};

fn extract(notes: &[(u32, u32, &str)]) -> (Value, Value) {
    let mut off = 0;
    let ranges: Vec<_> = notes.iter().map(|&(number, sequence, text)| {
        let start = off;
        off += text.len() + 2;
        json!({"number": number, "sequence": sequence, "start": start, "end": start + text.len()})
    }).collect();
    let text = notes.iter().map(|n| n.2).collect::<Vec<_>>().join("\n\n");
    let ranges = json!(ranges);
    (call_value("extract", json!({"text": text, "options": {"resolve": false, "notes": ranges}})).unwrap(), ranges)
}
fn resolve(ext: &Value, notes: &Value, parts: bool, mode: &str) -> Value {
    call_value("resolve", json!({"citations": ext["citations"], "notes": notes,
        "sourceParts": if parts { ext["sourceParts"].clone() } else { json!([]) },
        "resolutionTier": match mode { "named" => "moderate", other => other }})).unwrap()
}

#[test]
fn reference_occurrences_and_recognized_sources() {
    let refs = legal_citations::find::find_references("Ibid at 17; Kestrel, supra note 4 at 42.");
    assert_eq!((refs.len(), refs[1].full_span.text.as_str(),
        refs[1].fields.inline_reference.as_ref().unwrap().span.text.as_str(), refs[1].pinpoints[0].span.text.as_str()),
        (2, "Kestrel, supra note 4 at 42", "supra note 4", "42"));
    for (src, name) in [
        ("Polder Council v Mere Holdings, 2036 WL 671823.", "Mere Holdings"),
        ("Wetland Corridors Act, SC 2034, c 18.", "Wetland Corridors Act"),
        ("Wetland Corridor Regulations, SOR/2034-118.", "Wetland Corridor Regulations"),
        ("Milo Kestrel, Riparian Licences, 3rd ed (Halifax: Marsh Press, 2034).", "Kestrel"),
        ("Nessa Wren, \"Riverbank Licensing\" (2034) 18:2 Harbour LJ 1.", "Wren"),
    ] {
        for r in ["Supra note 4 at 9.".to_owned(), format!("{name}, supra note 4 at 9.")] {
            let (e, n) = extract(&[(4, 0, src), (8, 0, &r)]);
            for (parts, mode) in [(false, "safe"), (false, "aggressive"), (true, "safe"), (true, "aggressive")] {
                let res = resolve(&e, &n, parts, mode);
                assert_eq!((&res["resolutions"][0]["antecedent"], &res["authorities"]),
                    (&json!(0), &json!([[0, 1]])), "{src}; {r}; {parts}; {mode}");
                assert!(res["resolutions"][0]["url"].is_null(), "{res}");
            }
        }
    }
}

#[test]
fn note_chains_order_and_url_isolation() {
    let (e1, n1) = extract(&[(4, 0, "Lena Tern, Shore Access (Reed Press, 2036)."),
        (8, 0, "Ibid at 54."), (12, 0, "Ibid at 58.")]);
    let (e2, n2) = extract(&[(4, 0, "Basin Agency v Cedar Weir, 287 F.3d 618 (9th Cir. 2017)."),
        (8, 0, "287 F.3d at 622."), (12, 0, "Ibid at 625.")]);
    let (e3, n3) = extract(&[(8, 0, "Ibid at 72."), (4, 0, "Lena Tern, Shore Access (Reed Press, 2036).")]);
    for parts in [false, true] {
        let r1 = resolve(&e1, &n1, parts, "safe");
        assert_eq!(r1["authorities"], json!([[0, 1, 2]]), "{r1}");
        assert!(r1["resolutions"].as_array().unwrap().iter().all(|x| x["antecedent"] == 0 && x["url"].is_null()));
        let r2 = resolve(&e2, &n2, parts, "safe");
        assert_eq!((&r2["authorities"], &r2["resolutions"][1]["antecedent"]), (&json!([[0, 1, 2]]), &json!(0)));
        let r3 = resolve(&e3, &n3, parts, "safe");
        assert_eq!((&r3["resolutions"][0]["antecedent"], &r3["authorities"]), (&json!(1), &json!([[0, 1]])));
    }
    for mid in ["Kestrel, supra note 4 at 19.", "Ibid at 19."] {
        let (e, n) = extract(&[(4, 0, "Milo Kestrel, Riparian Licences (Halifax: Marsh Press, 2034)."),
            (8, 0, mid), (12, 0, "Kestrel, supra note 8 at 42.")]);
        for parts in [false, true] {
            let res = resolve(&e, &n, parts, "safe");
            assert_eq!((&res["resolutions"][0]["antecedent"], &res["resolutions"][1]["antecedent"]),
                (&json!(0), &json!(0)), "{parts}; {mid}");
            if parts { assert_eq!(res["resolutions"][1]["sourcePart"], 0); }
        }
    }
    let (mut eu, nu) = extract(&[(4, 0, "Milo Kestrel, Riparian Licences (Halifax: Marsh Press, 2034)."),
        (8, 0, "Kestrel, supra note 4 at 42.")]);
    let unlinked = resolve(&eu, &nu, true, "safe");
    eu["sourceParts"][0]["resolvedUrl"] = json!("https://example.test/library/riparian");
    let linked = resolve(&eu, &nu, true, "safe");
    assert_eq!((&linked["authorities"], &linked["resolutions"][0]["antecedent"],
        &linked["resolutions"][0]["sourcePart"], &linked["resolutions"][0]["url"]),
        (&unlinked["authorities"], &unlinked["resolutions"][0]["antecedent"],
        &unlinked["resolutions"][0]["sourcePart"], &json!("https://example.test/library/riparian")));
    let (mut es, ns) = extract(&[
        (4, 0, "Lena Tern, \"Shore Access\" (2036) 22:1 Harbour LJ 31."),
        (8, 0, "Ivo Gull, \"Reed Routes\" (2036) 22:1 Harbour LJ 65."),
        (12, 0, "Tern, supra note 4 at 54."), (16, 0, "Gull, supra note 8 at 68.")]);
    for p in es["sourceParts"].as_array_mut().unwrap() {
        p["resolvedUrl"] = json!("https://example.test/journal/2036/issue-1.pdf");
    }
    let rs = resolve(&es, &ns, true, "safe");
    assert_eq!((&rs["authorities"], &rs["resolutions"][0]["antecedent"], &rs["resolutions"][1]["antecedent"]),
        (&json!([[0, 2], [1, 3]]), &json!(0), &json!(1)));
    let src = "Wetland Board, Advisory Memorandum, File WB-62 (2036).";
    let (mut ec, nc) = extract(&[(4, 0, src), (8, 0, "Advisory Memorandum, supra note 4 at 7.")]);
    ec["sourceParts"] = json!([{"start": 0, "end": src.len(), "text": src, "anchors": ["document"]}]);
    let rc = resolve(&ec, &nc, true, "safe");
    assert!(rc["resolutions"][0]["antecedent"].is_null() && rc["resolutions"][0]["url"].is_null());
    assert_eq!((&rc["resolutions"][0]["sourcePart"], &rc["authorities"]), (&json!(0), &json!([[0]])));
}
