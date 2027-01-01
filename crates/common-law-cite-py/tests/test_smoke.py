"""Smoke tests for the Python binding and eyecite facade.

Behavioral coverage lives in conformance/ (`CONFORMANCE_BATCH="python conformance/batch.py" cargo test -p common-law-cite-cli --test conformance`);
these check the binding's own plumbing and the ``common_law_cite.eyecite`` API surface.
"""

import threading

import pytest

import common_law_cite
from common_law_cite import eyecite

TEXT = "See R v Jordan, 2016 SCC 27 at para 5; Roe v. Wade, 410 U.S. 113, 115 (1973)."


def test_version():
    info = common_law_cite.version()
    assert info["version"] == common_law_cite.__version__
    assert info["schemaVersion"] >= 1


def test_extract_offsets_are_python_indices():
    text = "Voilà — 😀 R c Jordan, 2016 CSC 27"
    citations = common_law_cite.extract(text)["citations"]
    assert citations, "expected a citation"
    span = citations[0]["cite"]
    assert text[span["start"] : span["end"]] == span["text"]
    utf16 = common_law_cite.extract(text, offset_unit="utf16")["citations"][0]["cite"]
    assert utf16["start"] == span["start"] + 1  # the emoji is two UTF-16 units


def test_unknown_option_is_rejected():
    with pytest.raises(common_law_cite.CommonLawCiteError):
        common_law_cite.extract("x", options={"resolv": True})
    with pytest.raises(common_law_cite.CommonLawCiteError) as error:
        common_law_cite.nope()
    assert error.value.code == "unknown_method"


def test_has_citation_and_registry():
    assert common_law_cite.has_citation(TEXT)["hasCitation"]
    assert not common_law_cite.has_citation("nothing to see")["hasCitation"]
    assert set(common_law_cite.registry()) >= {"courts", "reporters", "laws", "jurisdictions"}


def test_threads():
    results = []
    threads = [
        threading.Thread(target=lambda: results.append(len(common_law_cite.extract(TEXT)["citations"])))
        for _ in range(4)
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert len(set(results)) == 1


def test_eyecite_facade():
    sample = "Roe v. Wade, 410 U.S. 113, 115 (1973). Id. at 116. See 42 U.S.C. § 1983."
    cites = eyecite.get_citations(sample)
    assert any(isinstance(c, eyecite.FullCaseCitation) and c.groups.get("volume") == "410" for c in cites)
    assert any(isinstance(c, eyecite.IdCitation) for c in cites)
    assert any(isinstance(c, eyecite.FullLawCitation) for c in cites)
    resolved = eyecite.resolve_citations(cites)
    assert resolved
    roe_group = next(g for g in resolved.values() if any(isinstance(c, eyecite.FullCaseCitation) for c in g))
    assert any(isinstance(c, eyecite.IdCitation) for c in roe_group)
    uni = "Note — café: Roe v. Wade, 410 U.S. 113 (1973). Id. at 116."
    uni_cites = eyecite.get_citations(uni)
    assert uni[uni_cites[0].span()[0] : uni_cites[0].span()[1]] == "410 U.S. 113"
    assert eyecite.resolve_citations(uni_cites)
    annotated = eyecite.annotate_citations(sample, [(cites[0].span(), "<b>", "</b>")])
    assert "<b>" in annotated and "</b>" in annotated
    assert eyecite.clean_text("<p>410  U.S. 113</p>", ["html", "inline_whitespace"]) == "410 U.S. 113"
    # eyeciteCompat span/full_span alignment (supra, Id., parallel, short-case pin range)
    s_supra = "before Foo, supra, at 2 (overruling ...)"
    sup = eyecite.get_citations(s_supra)[0]
    assert isinstance(sup, eyecite.SupraCitation)
    assert s_supra[sup.span()[0] : sup.span()[1]] == "supra, at 2"
    assert s_supra[sup.full_span()[0] : sup.full_span()[1]] == "Foo, supra, at 2"
    s_id = "Id. at 2 (overruling ...)"
    idc = eyecite.get_citations(s_id)[0]
    assert s_id[idc.span()[0] : idc.span()[1]] == "Id. at 2"
    assert s_id[idc.full_span()[0] : idc.full_span()[1]] == "Id. at 2"


def test_citator_roundtrip(tmp_path):
    idx = tmp_path / "test.cites"
    docs = [
        {
            "id": "d1",
            "citation": "2020 ONCA 100",
            "court": "ONCA",
            "date": "2020-05-01",
            "own_citations": ["2020 ONCA 100"],
            "text": "See R. v. Jordan, 2016 SCC 27 at para. 46 [Jordan]. Smith v. Jones, 2021 ONCA 412, 155 O.R. (3d) 1. Later Jordan at para. 49.",
        },
        {
            "id": "d2",
            "citation": "2022 BCCA 50",
            "court": "BCCA",
            "date": "2022-06-01",
            "own_citations": ["2022 BCCA 50"],
            "text": "Contra [2016] 1 S.C.R. 631 at para. 46. Followed 155 O.R. (3d) 1.",
        },
    ]
    citator, stats = common_law_cite.Citator.build(docs, str(idx))
    assert stats["docs"] == 2
    assert citator.noteup("2021 ONCA 412")["totalDocs"] == 2
    neg = citator.noteup("2016 SCC 27", signal="negative")
    assert neg["totalDocs"] == 1
    assert neg["docs"][0]["docId"] == "d2"
    assert citator.metrics("2016 SCC 27")["citingDocs"] == 2
    assert citator.stats()["docs"] == 2

    aliases = common_law_cite.discover_aliases(docs, min_docs=1)
    assert aliases["targets"]["4:reporter:or:or3d:155:1"]["key"] == "4:neutral:2021:onca:412"
    extents = common_law_cite.harvest_extents(
        [
            {
                "id": "dec-1",
                "citation": "2021 ONCA 412",
                "court": "ONCA",
                "source": "decision",
                "own_citations": ["2021 ONCA 412", "155 O.R. (3d) 1"],
                "text": "\n".join(f"[{i}] Para {i}." for i in range(1, 26)) + "\nSee 155 O.R. (3d) 55 at 60.",
            },
            {
                "id": "dec-2",
                "court": "ONCA",
                "source": "decision",
                "text": "See 155 O.R. (3d) 55 at 62.",
            },
        ]
    )
    assert "N\tonca\t2021\t412:25" in extents["pack"]
    assert "V\treporter:or:or3d:155\t1:53:25" in extents["pack"]
