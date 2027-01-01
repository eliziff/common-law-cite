#!/usr/bin/env python3
"""Programmatic admission gate & corpus.sqlite registrar for benchmarks/public."""

from __future__ import annotations

import datetime
import hashlib
import json
import os
import pathlib
import re
import shutil
import sqlite3
from collections import Counter

PUB_DIR = pathlib.Path(__file__).resolve().parent
CORPUS_ROOT = pathlib.Path(os.environ["LOCALAPPDATA"]) / "OpenLegalData" / "corpus"
DB_PATH = CORPUS_ROOT / "corpus.sqlite"

J_BUCKETS = {"judgment", "cjeu-judgment", "egc-judgment", "echr-judgment"}
NJ_BUCKETS = {"brief", "factum", "scholarship", "report", "ag-opinion", "advisory-opinion"}
COURT_LEVELS = {"apex", "appellate", "trial", "tribunal"}

MAX_J = 192
MAX_NJ = 64
MAX_PER_COURT_YEAR = 1
MAX_PER_NJ_SRC = 16
MAX_PER_NJ_SRC_YEAR = 1
MIN_CITATIONS = 20

PUA_RE = re.compile(r"[\ue000-\uf8ff]")
CTRL_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")
MOJIBAKE_RE = re.compile(r"â€|Ã[\x80-\xbf]|Â[\xa0-\xbf]")
DOT_LEADER_RE = re.compile(r"\.{5,}")
GLUED_SUP_RE = re.compile(r"[a-z]{3,}\d{1,3}[a-z]{2,}")
YEAR_RE = re.compile(r"^(19|20)\d\d$")

# Broad cross-jurisdiction legal citation signal counter (fast pre-gate)
CITE_RE = re.compile(
    r"\b(?:"
    r"\[\d{4}\]\s+(?:\d+\s+)?[A-Z][A-Za-z.]{1,12}(?:\s+[A-Z][A-Za-z.]{1,8})?\s+\d+"
    r"|\d{4}\s+(?:CSIH|CSOH|HCJAC|SAC|SC|SLT|SCLR|SCCR|GWD|JC|NICA|NIQB|NIKB|NICh|NIFam|TZCA|TZHC|MSCA|MWHC|MWSC|VUCA|VUSC|VUMC|SCC|FCA|UKSC|HCA|NZSC|ZACC)\s+\d+"
    r"|\d+\s+(?:U\.S\.|F\.\d[a-z]*|S\.Ct\.|L\.Ed\.|S\.C\.R\.|D\.L\.R\.|W\.L\.R\.|A\.C\.|Q\.B\.|Ch\.|All\s+E\.R\.|C\.L\.R\.|N\.Z\.L\.R\.|I\.R\.|S\.L\.R\.|M\.L\.J\.|C\.L\.J\.|Phil\.|SCRA|AIR|SCC|KLR|NWLR|BCLR|SA|SLT|SCLR|NI|Sri\s+L\.R\.|N\.L\.R\.|TLR|EA|MLR|DLR|BLD|BLC|SCOB|PLD)\s+\d+"
    r"|\bG\.R\.\s+No\.\s+\d+"
    r"|\b[A-Z][a-z]+\s+(?:v|vs)\.?\s+[A-Z][a-z]+"
    r"|\b(?:Section|Sec\.|s\.|ss\.|Article|Art\.|Rule|Regulation|Reg\.|Order|Cap\.)\s+\d+"
    r"|\bAct\s+(?:No\.\s+\d+\s+of\s+)?(?:19|20)\d\d"
    r"|\b(?:Id\.|Ibid\.|supra\s+note)"
    r"|\bCase\s+[CT]-\d+/\d+"
    r")\b"
)


def check_clean_text(text: str) -> str | None:
    if len(text) < 1000 or len(text) > 150000:
        return f"length {len(text)} out of range 1000..150000"
    if "\ufffd" in text:
        return "contains U+FFFD"
    if CTRL_RE.search(text):
        return "contains control chars"
    if PUA_RE.search(text):
        return "contains private-use Unicode"
    if MOJIBAKE_RE.search(text):
        return "contains mojibake"
    if len(DOT_LEADER_RE.findall(text)) >= 3:
        return "contains >=3 dot-leader runs"
    if len(GLUED_SUP_RE.findall(text)) >= 2:
        return "contains >=2 glued-sup artifacts"
    lines = [l for l in text.splitlines() if l.strip()]
    if not lines or sum(len(l) for l in lines) / len(lines) < 35:
        return "avg non-empty line length < 35"
    cites = len(CITE_RE.findall(text))
    if cites < MIN_CITATIONS:
        return f"only {cites} citation signals (< {MIN_CITATIONS})"
    return None


def _source_key(r: dict) -> str:
    s = (r.get("court") or r.get("reporter") or r.get("collection") or "").strip().lower()
    if s:
        return s
    parts = (r.get("source_url") or "").split("/")
    return parts[2].lower() if len(parts) > 2 else "unknown"


def admit_document(jur: str, meta: dict, text: str, max_per_court_year: int | None = None) -> tuple[bool, str]:
    """Validate and admit one document into manifests/<jur>.jsonl, text/, and corpus.sqlite."""
    bucket = (meta.get("bucket") or "").strip().lower()
    is_j = bucket in J_BUCKETS
    if not is_j and bucket not in NJ_BUCKETS:
        return False, f"disallowed bucket {bucket!r}"
    era = str(meta.get("era") or "").strip()
    if not YEAR_RE.match(era):
        return False, f"invalid/missing 4-digit era {era!r}"
    subjurisdiction = (meta.get("subjurisdiction") or "").strip().lower()
    if not subjurisdiction:
        return False, "missing subjurisdiction"
    court_level = (meta.get("court_level") or "").strip().lower()
    if is_j and court_level not in COURT_LEVELS:
        return False, f"invalid/missing court_level {court_level!r} (expected {sorted(COURT_LEVELS)})"
    if not (meta.get("court") or meta.get("reporter")):
        return False, "missing court or reporter"
    if not meta.get("source_url") or not meta.get("license") or not meta.get("text_reader"):
        return False, "missing source_url, license, or text_reader"

    err = check_clean_text(text)
    if err:
        return False, err

    mf = PUB_DIR / "manifests" / f"{jur}.jsonl"
    rows = [json.loads(l) for l in mf.read_text(encoding="utf-8").splitlines() if l.strip()] if mf.is_file() else []
    h = hashlib.sha256(text.encode("utf-8")).hexdigest()
    did = meta["id"]
    if any(r["id"] == did or r.get("sha256") == h for r in rows):
        return False, "duplicate id or sha256"

    same_side = [r for r in rows if ((r.get("bucket") or "").lower() in J_BUCKETS) == is_j]
    cap_total = MAX_J if is_j else MAX_NJ
    if len(same_side) >= cap_total:
        return False, f"{'judgment' if is_j else 'non-judgment'} cap reached ({cap_total})"

    src = _source_key(meta)
    if not is_j and sum(1 for r in same_side if _source_key(r) == src) >= MAX_PER_NJ_SRC:
        return False, f"per-source cap reached for {src!r} ({MAX_PER_NJ_SRC})"

    src_year_cap = (max_per_court_year or MAX_PER_COURT_YEAR) if is_j else MAX_PER_NJ_SRC_YEAR
    if sum(1 for r in same_side if _source_key(r) == src and str(r.get("era") or "").strip() == era) >= src_year_cap:
        return False, f"per-(source, year) cap reached for ({src!r}, {era}) ({src_year_cap})"

    # Write text file
    txt_rel = f"text/{did}.txt"
    txt_path = PUB_DIR / txt_rel
    txt_path.write_text(text.replace("\r\n", "\n").replace("\r", "\n"), encoding="utf-8", newline="\n")

    rec = {k: v for k, v in meta.items() if k != "genre"}
    rec["jurisdiction"] = jur
    rec["bucket"] = bucket
    rec["era"] = era
    rec["subjurisdiction"] = subjurisdiction
    if is_j:
        rec["court_level"] = court_level
    rec["corpus_path"] = txt_rel
    rec["sha256"] = h

    rows.append(rec)
    rows.sort(key=lambda x: x["id"])
    mf.write_text("\n".join(json.dumps(x, ensure_ascii=False) for x in rows) + "\n", encoding="utf-8")

    # Register in corpus.sqlite
    now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat()
    rel_store = f"corpus/common-law-cite-v2/{jur}/{h}.txt"
    dst = CORPUS_ROOT.parent / rel_store
    if not dst.is_file():
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(txt_path, dst)
    con = sqlite3.connect(str(DB_PATH), timeout=30.0)
    cur = con.cursor()
    cur.execute(
        "INSERT OR IGNORE INTO files(sha256, path, bytes, content_type, pages, text_sha256, indexed_at, text_reader) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        (h, rel_store, txt_path.stat().st_size, "text/plain; charset=utf-8", 1, h, now, rec["text_reader"]),
    )
    cur.execute(
        "INSERT INTO benchmark_files(sha256, benchmark, jurisdiction, kind, label, url, fetched_at, provenance) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        (h, "common-law-cite-public-v2", jur, bucket, did, rec["source_url"], now, rec["license"]),
    )
    con.commit()
    con.close()
    return True, "admitted"


def status() -> None:
    tot = 0
    mfs = sorted((PUB_DIR / "manifests").glob("*.jsonl"))
    for mf in mfs:
        rows = [json.loads(l) for l in mf.read_text(encoding="utf-8").splitlines() if l.strip()]
        j_rows = [r for r in rows if (r.get("bucket") or "").lower() in J_BUCKETS]
        j = len(j_rows)
        nj = len(rows) - j
        tot += len(rows)
        courts = len({_source_key(r) for r in j_rows})
        years = len({str(r.get("era") or "").strip() for r in rows if str(r.get("era") or "").strip()})
        subjs = len({(r.get("subjurisdiction") or "").strip().lower() for r in rows if (r.get("subjurisdiction") or "").strip()})
        lvls = Counter((r.get("court_level") or "unset").strip().lower() for r in j_rows)
        lvl_str = ",".join(f"{k}:{lvls[k]}" for k in ("apex", "appellate", "trial", "tribunal", "unset") if lvls[k])
        print(
            f"{mf.stem:6s}: {len(rows):3d}/256 (J={j:3d}/192, NJ={nj:2d}/64) "
            f"| need J={MAX_J-j:3d}, NJ={MAX_NJ-nj:2d} "
            f"| courts={courts:2d} yrs={years:2d} subj={subjs:2d} levels=[{lvl_str}]"
        )
    print(f"TOTAL: {tot} / {len(mfs) * (MAX_J + MAX_NJ)}")


if __name__ == "__main__":
    status()
