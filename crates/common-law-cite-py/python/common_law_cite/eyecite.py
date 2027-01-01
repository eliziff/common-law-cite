"""Drop-in ``eyecite``-compatible API backed by the ``common_law_cite`` Rust engine.

All extraction, resolution, annotation, and text cleaning run in Rust via
:mod:`common_law_cite`; this module only adapts requests and response objects to
match Free Law Project's ``eyecite`` classes and function signatures:

- ``get_citations(plain_text, ...)``
- ``resolve_citations(citations, ...)``
- ``annotate_citations(plain_text, annotations, ...)``
- ``clean_text(text, steps)``

Because ``eyecite`` is US-only, calls here default to
``jurisdiction_priority=["us"]`` unless overridden via ``options``.
Every returned citation also exposes ``.raw`` containing the full
``common-law-cite`` JSON dictionary (keys, parallel groups, pinpoints, courts,
history, etc.).
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Iterable, Mapping, Sequence

import common_law_cite


@dataclass
class Metadata:
    """Eyecite-compatible citation metadata subset."""

    pin_cite: str | None = None
    parenthetical: str | None = None
    year: str | None = None
    court: str | None = None
    plaintiff: str | None = None
    defendant: str | None = None
    antecedent_guess: str | None = None
    extra: dict[str, Any] = field(default_factory=dict)


@dataclass
class CitationBase:
    """Base class wrapping a single ``common-law-cite`` citation dictionary."""

    raw: dict[str, Any]
    groups: dict[str, Any]
    metadata: Metadata
    _span: tuple[int, int]
    _full_span: tuple[int, int]
    _text: str
    _source_text: str | None = field(default=None, repr=False, compare=False)

    def span(self) -> tuple[int, int]:
        return self._span

    def full_span(self) -> tuple[int, int]:
        return self._full_span

    def matched_text(self) -> str:
        return self._text

    def corrected_text(self) -> str:
        return self._text

    def corrected_reporter(self) -> str | None:
        return self.raw.get("fields", {}).get("reporterCanonical") or self.groups.get("reporter")

    def corrected_citation(self) -> str:
        return self._text

    def hash(self) -> Any:
        return self.raw.get("key") or (self._span, self._text)

    def __hash__(self) -> int:
        return hash(self.raw.get("key") or (self.__class__, self._text))

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, CitationBase):
            return NotImplemented
        if self.raw.get("key") and other.raw.get("key"):
            return self.raw["key"] == other.raw["key"]
        return type(self) is type(other) and self._span == other._span and self._text == other._text


class FullCitation(CitationBase):
    pass


class FullCaseCitation(FullCitation):
    pass


class ShortCaseCitation(CitationBase):
    pass


class FullLawCitation(FullCitation):
    pass


class FullJournalCitation(FullCitation):
    pass


class IdCitation(CitationBase):
    pass


class SupraCitation(CitationBase):
    pass


class ReferenceCitation(CitationBase):
    pass


class UnknownCitation(CitationBase):
    pass


@dataclass(frozen=True)
class Resource:
    """Grouping key returned by :func:`resolve_citations`."""

    citation: CitationBase
    key: str | None = None

    def __hash__(self) -> int:
        return hash(self.key if self.key is not None else self.citation._span)

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, Resource):
            return NotImplemented
        if self.key is not None and other.key is not None:
            return self.key == other.key
        return self.citation._span == other.citation._span


def _wrap(raw: dict[str, Any], source_text: str | None = None) -> CitationBase:
    form = raw.get("form")
    authority = raw.get("authority")
    fields = raw.get("fields") or {}
    parties = raw.get("parties") or {}
    pinpoints = raw.get("pinpoints") or []
    parentheticals = raw.get("parentheticals") or []
    court = raw.get("court") or {}

    full_obj = raw["extent"]
    span_obj = raw.get("cite") or raw.get("name") or raw.get("pin") or full_obj
    span = (span_obj["start"], span_obj["end"])
    full_span = (full_obj["start"], full_obj["end"])

    if form == "ibid":
        cls: type[CitationBase] = IdCitation
    elif form == "supra":
        cls = SupraCitation
    elif form == "reference":
        cls = ReferenceCitation
        span = full_span
    elif form == "short" and authority == "case":
        cls = ShortCaseCitation
    elif form == "full" and authority == "case":
        cls = FullCaseCitation
    elif form == "full" and authority == "journal":
        cls = FullJournalCitation
    elif form == "full" and authority in {
        "statute",
        "regulation",
        "constitution",
        "court_rule",
        "bill",
        "treaty",
    }:
        cls = FullLawCitation
    else:
        cls = UnknownCitation

    groups: dict[str, Any] = {
        k: v
        for k, v in {
            "volume": fields.get("volume"),
            "reporter": fields.get("series") if cls is FullLawCitation else fields.get("reporter"),
            "page": fields.get("page"),
            "chapter": fields.get("chapter"),
            "section": fields.get("section"),
            "year": fields.get("year"),
        }.items()
        if v is not None
    }

    pin_cite = pinpoints[0]["span"]["text"] if pinpoints else None
    explanatory = [p.get("content") for p in parentheticals if p.get("kind") == "explanatory" and p.get("content")]
    antecedent_guess = raw.get("shortName") or (
        fields.get("antecedentGuess") if isinstance(fields.get("antecedentGuess"), str) else None
    )

    meta = Metadata(
        pin_cite=pin_cite,
        parenthetical=explanatory[0] if explanatory else None,
        year=fields.get("year"),
        court=court.get("id") if court else None,
        plaintiff=parties.get("plaintiff"),
        defendant=parties.get("defendant"),
        antecedent_guess=antecedent_guess,
    )
    return cls(
        raw=raw,
        groups=groups,
        metadata=meta,
        _span=span,
        _full_span=full_span,
        _text=full_obj["text"] if cls is ReferenceCitation else span_obj["text"],
        _source_text=source_text,
    )


def clean_text(text: str, steps: Sequence[str]) -> str:
    """Clean ``text`` using the named steps (matching ``eyecite.clean_text``)."""
    return common_law_cite.clean(text, steps=list(steps))["text"]


def get_citations(
    plain_text: str = "",
    remove_ambiguous: bool = False,
    clean_steps: Sequence[str] | None = None,
    markup_text: str = "",
    *,
    options: Mapping[str, Any] | None = None,
) -> list[CitationBase]:
    """Extract citations from text as ``eyecite``-compatible objects."""
    text = plain_text or markup_text
    if clean_steps:
        text = clean_text(text, clean_steps)
    opts: dict[str, Any] = {"jurisdictionPriority": ["us"], "resolve": False, "eyeciteCompat": True}
    if options:
        opts.update(options)
    resp = common_law_cite.extract(text, options=opts, offset_unit="char")
    items = [_wrap(c, text) for c in resp["citations"]]
    if remove_ambiguous:
        items = [c for c in items if not c.raw.get("ambiguous")]
    return items


def resolve_citations(
    citations: Sequence[CitationBase],
    *,
    resolution_tier: str = "safe",
    text: str | None = None,
) -> dict[Resource, list[CitationBase]]:
    """Resolve references to their target :class:`Resource` groups."""
    if not citations:
        return {}
    raw_cites = [c.raw for c in citations]
    src = text if text is not None else next((c._source_text for c in citations if c._source_text is not None), None)
    body: dict[str, Any] = {"citations": raw_cites, "resolutionTier": resolution_tier}
    if src is not None:
        body["text"] = src
        body["offsetUnit"] = "char"
    resp = common_law_cite.call("resolve", body)
    wrapped = [_wrap(c, src) for c in resp["citations"]]
    by_idx = {c.raw.get("index", i): c for i, c in enumerate(wrapped)}

    out: dict[Resource, list[CitationBase]] = {}
    assigned: set[int] = set()
    for group in resp.get("authorities") or []:
        members = [by_idx[i] for i in group if i in by_idx]
        if not members:
            continue
        rep = next((m for m in members if isinstance(m, FullCitation)), members[0])
        res = Resource(citation=rep, key=rep.raw.get("key"))
        out.setdefault(res, []).extend(members)
        for i in group:
            assigned.add(i)
    for idx, cite in by_idx.items():
        if idx not in assigned:
            out.setdefault(Resource(citation=cite, key=cite.raw.get("key")), []).append(cite)
    return out


def annotate_citations(
    plain_text: str,
    annotations: Iterable[Any],
    source_text: str | None = None,
    unbalanced_tags: str = "skip",
    *,
    clean_steps: Sequence[str] | None = None,
) -> str:
    """Insert annotation markup using ``eyecite``'s ``((start, end), before, after)`` tuples or dicts."""
    ann_list = []
    for item in annotations:
        if isinstance(item, Mapping):
            ann_list.append(dict(item))
        else:
            (start, end), before, after = item
            ann_list.append({"start": start, "end": end, "before": before, "after": after})
    body: dict[str, Any] = {
        "text": plain_text,
        "annotations": ann_list,
        "unbalancedTags": unbalanced_tags,
        "offsetUnit": "char",
    }
    if source_text is not None:
        body["source"] = source_text
    if clean_steps:
        body["cleanSteps"] = list(clean_steps)
    return common_law_cite.call("annotate", body)["text"]


__all__ = [
    "CitationBase",
    "FullCaseCitation",
    "FullCitation",
    "FullJournalCitation",
    "FullLawCitation",
    "IdCitation",
    "Metadata",
    "ReferenceCitation",
    "Resource",
    "ShortCaseCitation",
    "SupraCitation",
    "UnknownCitation",
    "annotate_citations",
    "clean_text",
    "get_citations",
    "resolve_citations",
]
