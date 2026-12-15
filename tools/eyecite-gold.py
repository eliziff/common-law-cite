"""Run both raw-text extractors on the US gold documents. Rust scores both."""
import argparse
import importlib.metadata
import json
import subprocess
import tempfile
import time
from pathlib import Path

import eyecite
from eyecite.models import (
    FullLawCitation, IdCitation, ReferenceCitation, ShortCaseCitation, SupraCitation,
)

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = ROOT / "benchmarks/public"
GOLD = PUBLIC / "gold/version3/us.jsonl"
REFS = (IdCitation, ReferenceCitation, ShortCaseCitation, SupraCitation)


def rows(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line]


def eyecite_fields(c, text):
    """Use only Eyecite's token and metadata within this occurrence."""
    lo, hi = c.full_span()
    start, end = c.token.start, c.token.end
    meta = c.metadata
    fields = {}
    if isinstance(c, REFS):
        fields["reference"] = (start, end)
    if isinstance(c, ReferenceCitation):
        # Eyecite tokenizes the name and its pinpoint together.
        for attr in c.name_fields:
            name = getattr(meta, attr)
            if name and text.startswith(name, start, end):
                fields["name"] = (start, start + len(name))
                break
    elif getattr(meta, "plaintiff", None) or getattr(meta, "defendant", None):
        name = text[lo:start].rstrip(" ,\t\r\n")
        if name:
            fields["name"] = (lo, lo + len(name))
    elif getattr(meta, "antecedent_guess", None):
        name = meta.antecedent_guess
        pos = text.rfind(name, lo, start)
        if pos >= 0:
            fields["name"] = (pos, pos + len(name))
    token = text[start:end]
    if isinstance(c, FullLawCitation) and c.groups.get("section"):
        # Eyecite puts the section in groups and any subdivision in metadata.
        section = c.groups["section"]
        reporter = c.groups.get("reporter")
        if reporter and reporter in token and token.endswith(section):
            body_end = start + token.index(reporter) + len(reporter)
            fields["reporter"] = (start, body_end)
            pin_start = end - len(text[body_end:end].lstrip())
            pin_end = end
            if meta.pin_cite and text.startswith(meta.pin_cite, end, hi):
                pin_end += len(meta.pin_cite)
            if pin_start < pin_end:
                fields["pin"] = (pin_start, pin_end)
                end = pin_end
    elif isinstance(c, ShortCaseCitation) and " at " in token:
        reporter, _, page = token.rpartition(" at ")
        fields["reporter"] = (start, start + len(reporter))
        if page == c.groups.get("page"):
            pin = meta.pin_cite or page
            page_start = end - len(page)
            if pin.startswith(page) and text.startswith(pin, page_start, hi):
                end = page_start + len(pin)
            fields["pin"] = (start + len(reporter) + 1, end)
    elif getattr(meta, "pin_cite", None):
        left, right = c.span_with_pincite()
        pos = text.rfind(meta.pin_cite, left, right)
        if pos >= 0:
            pin_end = pos + len(meta.pin_cite)
            pos = pin_end - len(text[pos:pin_end].lstrip(", \t\r\n"))
            if pos < pin_end:
                fields["pin"] = (pos, pin_end)
    if getattr(meta, "year", None):
        year = text.find(str(meta.year), end, hi)
        close = text.find(")", year, hi) if year >= 0 else -1
        if close >= 0:
            end = close + 1
            fields.pop("reporter", None)
    if not isinstance(c, ReferenceCitation):
        fields["cite"] = (start, end)
    return fields


def predict(text):
    citations = eyecite.get_citations(text)
    # Equality in Eyecite can conflate repeated strings. Use the objects
    # actually attached to each resolved resource, preserving each occurrence.
    links = {
        id(c): (resource.citation.token.start, resource.citation.token.end)
        for resource, group in eyecite.resolve_citations(citations).items()
        for c in group if isinstance(c, REFS)
    }
    for c in citations:
        fields = eyecite_fields(c, text)
        if id(c) in links:
            fields["target"] = links[id(c)]
        yield fields


def is_restricted_license(row):
    lic = (row.get("license") or "").lower()
    url = (row.get("source_url") or "").lower()
    return (
        "by-nc" in lic
        or "nc-nd" in lic
        or "non-commercial" in lic
        or "open justice" in lic
        or "caselaw.nationalarchives.gov.uk" in url
        or "catribunal.org.uk" in url
        or "alrc.gov.au" in url
    )


def main():
    default_grader = ROOT / ("target/release/gold-packets.exe" if (ROOT / "target/release/gold-packets.exe").exists() else "target/release/gold-packets")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--grader", type=Path, default=default_grader)
    parser.add_argument("--gold", type=Path, default=GOLD)
    parser.add_argument("--manifest", type=Path, default=PUBLIC / "manifests/us.jsonl")
    parser.add_argument("--scoped", action="store_true", help="Pass --scoped to gold-packets score")
    parser.add_argument("--exclude-restricted", action="store_true", help="Exclude NC/ND/restricted-license docs")
    parser.add_argument("--rounds", type=int, default=3, help="Timing rounds for eyecite extract+resolve")
    args = parser.parse_args()

    manifest_rows = {row["id"]: row for row in rows(args.manifest)}
    gold_rows = rows(args.gold)
    if args.exclude_restricted:
        gold_rows = [r for r in gold_rows if not is_restricted_license(manifest_rows[r["doc"]])]

    docs = []
    for row in gold_rows:
        text = (PUBLIC / manifest_rows[row["doc"]]["corpus_path"]).read_bytes().decode("utf-8")
        docs.append((row["doc"], text))
    total_bytes = sum(len(t.encode("utf-8")) for _, t in docs)

    # Warm once, then time median over --rounds runs of get_citations + resolve_citations
    def run_eyecite_all():
        out = []
        for doc_id, text in docs:
            out.append((doc_id, text, list(predict(text))))
        return out

    first_out = run_eyecite_all()
    times = []
    for _ in range(max(1, args.rounds)):
        t0 = time.perf_counter()
        for _, text in docs:
            cites = eyecite.get_citations(text)
            eyecite.resolve_citations(cites)
        times.append(time.perf_counter() - t0)
    times.sort()
    median_s = times[len(times) // 2]

    predictions = [
        json.dumps({"doc": doc_id, "text": text, "predictions": preds})
        for doc_id, text, preds in first_out
    ]

    with tempfile.TemporaryDirectory() as tmp:
        gold_path = Path(tmp) / "us.jsonl"
        gold_path.write_text("\n".join(json.dumps(r) for r in gold_rows) + "\n", encoding="utf-8")
        base_cmd = [str(args.grader), "score", "--gold", str(gold_path), "--manifest", str(args.manifest), "--corpus-root", str(PUBLIC)]
        if args.scoped:
            base_cmd.append("--scoped")
        native_safe = json.loads(subprocess.check_output(base_cmd))
        native_mod = json.loads(subprocess.check_output(base_cmd + ["--detection-tier", "moderate"]))
        external = json.loads(subprocess.check_output(
            [str(args.grader), "score-spans", "--gold", str(gold_path)],
            input="\n".join(predictions).encode("utf-8"),
        ))

    try:
        eyecite_ver = importlib.metadata.version("eyecite")
    except Exception:
        eyecite_ver = "unknown"

    print(json.dumps({
        "docs": len(docs),
        "bytes": total_bytes,
        "mb": round(total_bytes / 1e6, 3),
        "eyecite_version": eyecite_ver,
        "eyecite_speed": {
            "rounds": len(times),
            "median_secs": round(median_s, 4),
            "best_secs": round(times[0], 4),
            "mb_per_sec": round((total_bytes / 1e6) / median_s, 4),
        },
        "common_law_cite_safe": native_safe,
        "common_law_cite_moderate": native_mod,
        "eyecite": external,
    }))


if __name__ == "__main__":
    main()
