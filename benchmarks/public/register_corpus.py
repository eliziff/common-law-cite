#!/usr/bin/env python3
"""Fetch or ingest permissively licensed documents, register them in corpus.sqlite
via corpus_store.py, extract deterministic text/units (via legalpdf for PDFs),
and maintain common-law-cite/benchmarks/public/manifest.jsonl.

Respects all origin access controls: refuses CanLII URLs and skips any URL
that returns 401/403/429, CAPTCHA, or anti-bot challenge pages without retrying
or bypassing them.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from html.parser import HTMLParser
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
WORKSPACE_ROOT = REPO_ROOT.parent
CORPUS_STORE = WORKSPACE_ROOT / "experiments" / "legal_pdf_corpus" / "corpus_store.py"
DEFAULT_LEGALPDF = WORKSPACE_ROOT / "legal-pdf-parser" / "target" / "release" / (
    "legalpdf.exe" if os.name == "nt" else "legalpdf"
)
MANIFEST_PATH = HERE / "manifest.jsonl"
TEXT_DIR = HERE / "text"
UNITS_DIR = HERE / "units"

USER_AGENT = "common-law-cite-public-benchmark/0.1 (+https://github.com/eliziff/common-law-cite)"
BLOCKED_HOST_PATTERNS = ("canlii.org",)
BOT_GATE_MARKERS = (
    "cf-browser-verification",
    "challenge-platform",
    "just a moment...",
    "g-recaptcha",
    "hcaptcha",
    "verify you are human",
    "enable javascript and cookies to continue",
)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class _HtmlTextExtractor(HTMLParser):
    """Minimal block-aware HTML-to-UTF-8 text extractor using stdlib only."""

    SKIP_TAGS = {"script", "style", "noscript", "svg", "template"}
    BLOCK_TAGS = {
        "p", "div", "section", "article", "header", "footer", "aside",
        "h1", "h2", "h3", "h4", "h5", "h6", "li", "blockquote", "tr", "dt", "dd",
    }

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._skip_depth = 0
        self._blocks: list[str] = []
        self._current: list[str] = []

    def _flush(self) -> None:
        joined = re.sub(r"[ \t\r\f\v]+", " ", "".join(self._current)).strip()
        self._current.clear()
        if joined:
            self._blocks.append(joined)

    def handle_starttag(self, tag: str, attrs) -> None:
        low = tag.lower()
        if low in self.SKIP_TAGS:
            self._skip_depth += 1
        elif self._skip_depth == 0:
            if low == "br":
                self._current.append("\n")
            elif low in self.BLOCK_TAGS:
                self._flush()

    def handle_endtag(self, tag: str) -> None:
        low = tag.lower()
        if low in self.SKIP_TAGS and self._skip_depth > 0:
            self._skip_depth -= 1
        elif self._skip_depth == 0 and low in self.BLOCK_TAGS:
            self._flush()

    def handle_data(self, data: str) -> None:
        if self._skip_depth == 0:
            self._current.append(data)

    def blocks(self) -> list[str]:
        self._flush()
        out = []
        for block in self._blocks:
            cleaned = "\n".join(line.strip() for line in block.splitlines() if line.strip())
            if cleaned:
                out.append(cleaned)
        return out


class _MetaPdfFinder(HTMLParser):
    """Finds citation_pdf_url meta tags or judgment/download PDF links on landing pages."""

    def __init__(self) -> None:
        super().__init__()
        self.pdf_url: str | None = None
        self.fallback_pdf: str | None = None

    def handle_starttag(self, tag: str, attrs) -> None:
        low = tag.lower()
        attr_map = {k.lower(): (v or "") for k, v in attrs}
        if low == "meta" and not self.pdf_url:
            if attr_map.get("name", "").lower() in ("citation_pdf_url", "bepress_citation_pdf_url") and attr_map.get("content"):
                self.pdf_url = attr_map["content"].strip()
        elif low == "a" and not self.fallback_pdf:
            href = attr_map.get("href", "").strip()
            low_href = href.lower()
            if href and (low_href.endswith(".pdf") or "/article/download/" in low_href or "viewcontent.cgi" in low_href):
                if "judgment" in low_href or "download" in low_href or "viewcontent.cgi" in low_href or low_href.endswith(".pdf"):
                    self.fallback_pdf = href


def find_citation_pdf_url(html_bytes: bytes, base_url: str) -> str | None:
    parser = _MetaPdfFinder()
    parser.feed(html_bytes[:300_000].decode("utf-8", errors="ignore"))
    parser.close()
    target = parser.pdf_url or parser.fallback_pdf
    if not target:
        return None
    return urllib.parse.urljoin(base_url, target)


def is_blocked_url(url: str) -> bool:
    host = urllib.parse.urlparse(url).netloc.lower()
    return any(pattern in host for pattern in BLOCKED_HOST_PATTERNS)


def looks_like_bot_gate(raw: bytes, content_type: str) -> bool:
    if "pdf" in content_type.lower() or raw[:5] == b"%PDF-":
        return False
    head = raw[:16384].decode("utf-8", errors="ignore").lower()
    return any(marker in head for marker in BOT_GATE_MARKERS)


def fetch_bytes(url: str, timeout: int = 45) -> tuple[bytes, str, str]:
    if is_blocked_url(url):
        raise PermissionError(f"refusing blocked host URL: {url}")
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": "*/*"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            status = getattr(resp, "status", 200)
            if status in (401, 403, 429):
                raise PermissionError(f"HTTP {status} from {url}")
            ctype = resp.headers.get("Content-Type", "")
            final_url = resp.geturl() or url
            body = resp.read()
    except urllib.error.HTTPError as exc:
        raise PermissionError(f"HTTP {exc.code} from {url}") from exc
    if not body:
        raise ValueError(f"empty response from {url}")
    if looks_like_bot_gate(body, ctype):
        raise PermissionError(f"anti-bot or human-verification gate at {url}")
    return body, ctype, final_url


def resolve_local_corpus_file(path_str: str) -> Path:
    if path_str.startswith("corpus://"):
        rel = path_str[len("corpus://"):].lstrip("/")
        base = Path(os.environ["LOCALAPPDATA"]) / "OpenLegalData" / "corpus"
        return (base / rel).resolve()
    expanded = os.path.expandvars(path_str)
    path = Path(expanded)
    if path.is_absolute():
        return path
    return (WORKSPACE_ROOT / path).resolve()


def extract_pdf(pdf_path: Path, legalpdf_bin: Path) -> tuple[str, dict]:
    if not legalpdf_bin.is_file():
        raise FileNotFoundError(
            f"legalpdf CLI binary not found at {legalpdf_bin}; build it with "
            "`Push-Location legal-pdf-parser; cargo build --release --features cli --bin legalpdf`"
        )
    with tempfile.TemporaryDirectory(prefix="clc-legalpdf-") as tmpdir:
        out_json = Path(tmpdir) / "units.json"
        cache_dir = Path(tmpdir) / "cache"
        proc = subprocess.run(
            [str(legalpdf_bin), "extract-text", str(pdf_path), "--json-units",
             "--cache-dir", str(cache_dir), "--out", str(out_json)],
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(f"legalpdf failed ({proc.returncode}): {proc.stderr.strip()}")
        payload = json.loads(out_json.read_text(encoding="utf-8"))

    units = payload.get("units") or []
    unit_texts = [u["text"].strip() for u in units if u.get("text", "").strip()]
    if not unit_texts:
        unit_texts = [p.strip() for p in (payload.get("pages") or []) if p.strip()]
    text = ("\n\n".join(unit_texts) + "\n") if unit_texts else ""
    return text, payload


def extract_html(raw: bytes, sha256: str) -> tuple[str, dict]:
    html_text = raw.decode("utf-8", errors="replace")
    parser = _HtmlTextExtractor()
    parser.feed(html_text)
    parser.close()
    blocks = parser.blocks()
    units = [
        {
            "id": f"body:{idx}",
            "kind": "body",
            "ordinal": idx,
            "footnoteId": None,
            "pageNumbers": [],
            "text": block,
            "footnoteRefs": [],
        }
        for idx, block in enumerate(blocks)
    ]
    text = ("\n\n".join(blocks) + "\n") if blocks else ""
    payload = {"sourceSha256": sha256, "extractor": "stdlib-html", "units": units}
    return text, payload


def register_in_corpus_sqlite(
    raw_path: Path,
    *,
    collection: str,
    jurisdiction: str,
    kind: str,
    label: str,
    canonical_url: str | None,
    provenance: dict,
    no_text: bool = False,
) -> tuple[str, str]:
    cmd = [
        sys.executable,
        str(CORPUS_STORE),
        "add",
        str(raw_path),
        "--collection", collection,
        "--jurisdiction", jurisdiction,
        "--kind", kind,
        "--label", label,
        "--provenance", json.dumps(provenance, ensure_ascii=False),
    ]
    if canonical_url:
        cmd.extend(["--url", canonical_url])
    if no_text:
        cmd.append("--no-text")
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"corpus_store.py add failed: {proc.stderr.strip() or proc.stdout.strip()}")
    line = proc.stdout.strip().splitlines()[-1] if proc.stdout.strip() else ""
    return line, str(raw_path)


def load_manifest() -> dict[str, dict]:
    entries: dict[str, dict] = {}
    if MANIFEST_PATH.exists():
        for line in MANIFEST_PATH.read_text(encoding="utf-8").splitlines():
            if line.strip():
                row = json.loads(line)
                entries[row["id"]] = row
    return entries


def save_manifest(entries: dict[str, dict]) -> None:
    lines = [json.dumps(entries[key], ensure_ascii=False) for key in sorted(entries)]
    MANIFEST_PATH.write_text("\n".join(lines) + ("\n" if lines else ""), encoding="utf-8")


def process_spec(spec: dict, legalpdf_bin: Path, skip_sqlite: bool = False) -> tuple[dict | None, str | None]:
    doc_id = spec["id"]
    source_url = spec.get("source_url")
    local_file = spec.get("local_file")
    collection = spec.get("collection", "public-cite-bench")
    TEXT_DIR.mkdir(parents=True, exist_ok=True)
    UNITS_DIR.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="clc-fetch-") as tmpdir:
        tmp_path: Path
        content_type = ""
        final_url = source_url
        if local_file:
            src = resolve_local_corpus_file(local_file)
            if not src.is_file():
                return None, f"{doc_id}: missing local file {src}"
            raw = src.read_bytes()
            suffix = src.suffix or (".pdf" if raw[:5] == b"%PDF-" else ".html")
            tmp_path = Path(tmpdir) / f"{doc_id}{suffix}"
            tmp_path.write_bytes(raw)
        elif source_url:
            try:
                raw, content_type, final_url = fetch_bytes(source_url)
                if (
                    raw[:5] != b"%PDF-"
                    and "pdf" not in content_type.lower()
                    and spec.get("follow_pdf", spec.get("genre") == "scholarship")
                ):
                    pdf_url = find_citation_pdf_url(raw, final_url)
                    if pdf_url and pdf_url != final_url:
                        pdf_raw, pdf_ctype, pdf_final = fetch_bytes(pdf_url)
                        if pdf_raw[:5] == b"%PDF-" or "pdf" in pdf_ctype.lower():
                            raw, content_type, final_url = pdf_raw, pdf_ctype, pdf_final
            except (PermissionError, ValueError, urllib.error.URLError, TimeoutError, OSError) as exc:
                return None, f"{doc_id}: skipped ({exc})"
            is_pdf = raw[:5] == b"%PDF-" or "pdf" in content_type.lower()
            suffix = ".pdf" if is_pdf else ".html"
            tmp_path = Path(tmpdir) / f"{doc_id}{suffix}"
            tmp_path.write_bytes(raw)
        else:
            return None, f"{doc_id}: requires source_url or local_file"

        raw_sha256 = sha256_bytes(raw)
        is_pdf = raw[:5] == b"%PDF-"
        if is_pdf:
            text, units_payload = extract_pdf(tmp_path, legalpdf_bin)
            text_reader = "legal-pdf-parser"
        elif tmp_path.suffix.lower() == ".txt":
            text = raw.decode("utf-8", errors="replace")
            units_payload = {"sourceSha256": raw_sha256, "extractor": "utf8-txt", "units": []}
            text_reader = "utf8-txt"
        else:
            text, units_payload = extract_html(raw, raw_sha256)
            text_reader = "stdlib-html"

        if not text.strip():
            return None, f"{doc_id}: extracted empty text"
        if spec.get("verify_cc_by"):
            has_cc_by = bool(re.search(r"Creative Commons Attribution|CC[\s-]+BY", text, re.I))
            has_nc_nd = bool(re.search(r"NonCommercial|NoDerivat|BY-NC|BY-ND", text, re.I))
            if not has_cc_by or has_nc_nd:
                return None, f"{doc_id}: rejected license check (has_cc_by={has_cc_by}, nc_nd={has_nc_nd})"

        provenance = {
            "origin": "common-law-cite public benchmark",
            "id": doc_id,
            "style": spec["style"],
            "license": spec["license"],
            "license_url": spec.get("license_url"),
            "source_url": final_url or source_url,
            "split": spec.get("split", "public_dev"),
        }
        corpus_line = "skipped"
        if not skip_sqlite:
            corpus_line, _ = register_in_corpus_sqlite(
                tmp_path,
                collection=collection,
                jurisdiction=spec["jurisdiction"],
                kind=spec["genre"],
                label=spec["title"],
                canonical_url=final_url or source_url,
                provenance=provenance,
                no_text=is_pdf,
            )

    text_rel = f"text/{doc_id}.txt"
    units_rel = f"units/{doc_id}.json"
    text_bytes = text.encode("utf-8")
    (HERE / text_rel).write_bytes(text_bytes)
    (HERE / units_rel).write_text(json.dumps(units_payload, ensure_ascii=False), encoding="utf-8")

    entry = {
        "id": doc_id,
        "jurisdiction": spec["jurisdiction"],
        "style": spec["style"],
        "genre": spec["genre"],
        "title": spec["title"],
        "source_url": final_url or source_url,
        "sha256": raw_sha256,
        "raw_bytes": len(raw),
        "text_file": text_rel,
        "units_file": units_rel,
        "text_sha256": sha256_bytes(text_bytes),
        "text_bytes": len(text_bytes),
        "text_reader": text_reader,
        "license": spec["license"],
        "license_url": spec.get("license_url"),
        "accessed_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "corpus_collection": collection,
        "corpus_status": corpus_line,
        "split": spec.get("split", "public_dev"),
    }
    return entry, None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--specs", required=True, help="JSON or JSONL file of source specs")
    parser.add_argument("--legalpdf", default=str(DEFAULT_LEGALPDF), help="Path to legalpdf CLI binary")
    parser.add_argument("--ids", nargs="*", help="Optional subset of document IDs to process")
    parser.add_argument("--force", action="store_true", help="Re-fetch and re-register already-manifested specs")
    parser.add_argument("--skip-sqlite", action="store_true", help="Only update manifest/text without calling corpus_store.py")
    args = parser.parse_args()

    specs_path = Path(args.specs)
    raw_specs = specs_path.read_text(encoding="utf-8").strip()
    if raw_specs.startswith("["):
        specs = json.loads(raw_specs)
    else:
        specs = [json.loads(line) for line in raw_specs.splitlines() if line.strip()]
    if args.ids:
        want = set(args.ids)
        specs = [s for s in specs if s["id"] in want]

    entries = load_manifest()
    legalpdf_bin = Path(args.legalpdf)
    ok_count = 0
    skipped: list[str] = []

    for spec in specs:
        doc_id = spec["id"]
        if doc_id in entries and not args.force:
            print(f"[cached] {doc_id}")
            ok_count += 1
            continue
        entry, err = process_spec(spec, legalpdf_bin, skip_sqlite=args.skip_sqlite)
        if err:
            print(f"[skip]   {err}", file=sys.stderr)
            skipped.append(err)
            continue
        assert entry is not None
        entries[doc_id] = entry
        save_manifest(entries)
        ok_count += 1
        print(f"[ok]     {doc_id} ({entry['jurisdiction']}/{entry['genre']}) -> {entry['text_bytes']} bytes via {entry['text_reader']}")

    print(json.dumps({"registered": ok_count, "skipped": len(skipped), "skipped_reasons": skipped}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
