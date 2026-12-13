"""Run both raw-text extractors on the US gold documents. Rust scores both."""
import argparse
import json
import subprocess
from pathlib import Path

import eyecite
from eyecite.models import (
    FullLawCitation, IdCitation, ReferenceCitation, ShortCaseCitation, SupraCitation,
)

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = ROOT / "benchmarks/public"
GOLD = PUBLIC / "gold/version2/us.jsonl"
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--grader", type=Path, default=ROOT / "target/debug/gold-packets")
    grader = parser.parse_args().grader
    manifest = PUBLIC / "manifests/us.jsonl"
    paths = {row["id"]: PUBLIC / row["corpus_path"] for row in rows(manifest)}
    predictions = []
    for row in rows(GOLD):
        text = paths[row["doc"]].read_bytes().decode("utf-8")
        predictions.append(json.dumps({
            "doc": row["doc"], "text": text, "predictions": list(predict(text)),
        }))
    native = json.loads(subprocess.check_output(
        [grader, "score", "--gold", GOLD, "--manifest", manifest, "--corpus-root", PUBLIC]))
    external = json.loads(subprocess.check_output(
        [grader, "score-spans", "--gold", GOLD],
        input="\n".join(predictions).encode("utf-8")))
    print(json.dumps({"common-law-cite": native, "eyecite": external}))


if __name__ == "__main__":
    main()
