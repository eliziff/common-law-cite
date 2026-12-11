#!/usr/bin/env python3
"""Generate 18 synthetic "messy draft" documents (3 per guide x 6 guides:
mcgill, coal, oscola, aglc, nzlsg, bluebook) modeled on the 7 author-error
categories observed in unedited-vs-published ALR manuscripts.

Each generated draft emits:
- benchmarks/public/synth/<doc_id>.txt        plain text (UTF-8)
- benchmarks/public/synth/<doc_id>.units.json structured body + footnote units
- benchmarks/public/synth/gold.jsonl          exact char-offset full + resolution truth
"""

from __future__ import annotations

import json
import re
from pathlib import Path

HERE = Path(__file__).resolve().parent
SYNTH_DIR = HERE / "synth"


class DraftBuilder:
    """Builds a structured multi-unit draft while computing exact UTF-8 char offsets."""

    def __init__(self, doc_id: str, jurisdiction: str, style: str, draft_variant: str) -> None:
        self.doc_id = doc_id
        self.jurisdiction = jurisdiction
        self.style = style
        self.draft_variant = draft_variant
        self.units: list[dict] = []
        self.gold_records: list[dict] = []
        self.anchors_by_work: dict[str, dict] = {}
        self._note_seq = 0
        self._unit_seq = 0

    def add_body(self, text: str, note_nums: list[int] | None = None) -> None:
        refs: list[tuple[int, int]] = []
        if note_nums:
            ends = [m.end() for m in re.finditer(r"[,;.](?=\s|$)", text)]
            for idx, num in enumerate(note_nums):
                pos = ends[idx] if idx < len(ends) else len(text)
                refs.append((num, pos))
        self.units.append({
            "id": f"body:{self._unit_seq}",
            "kind": "body",
            "ordinal": self._unit_seq,
            "footnoteId": None,
            "noteNumber": None,
            "text": text,
            "footnoteRefs": refs,
        })
        self._unit_seq += 1

    def new_note(self, note_number: int | None = None) -> "NoteBuilder":
        self._note_seq += 1
        num = note_number if note_number is not None else self._note_seq
        return NoteBuilder(self, ordinal=self._unit_seq, note_id=self._note_seq, note_number=num)


class NoteBuilder:
    def __init__(self, doc: DraftBuilder, ordinal: int, note_id: int, note_number: int) -> None:
        self.doc = doc
        self.ordinal = ordinal
        self.note_id = note_id
        self.note_number = note_number
        self._parts: list[str] = []
        self._len = 0
        self._pending: list[dict] = []

    def raw(self, s: str) -> "NoteBuilder":
        self._parts.append(s)
        self._len += len(s)
        return self

    def cite(
        self,
        full_text: str,
        *,
        core_text: str | None = None,
        form: str = "full",
        authority: str = "case",
        work: str,
        target_work: str | None = None,
        mistakes: list[str] | None = None,
    ) -> "NoteBuilder":
        full_start = self._len
        self.raw(full_text)
        full_end = self._len

        if core_text is None:
            core_start, core_end, core = full_start, full_end, full_text
        else:
            rel = full_text.find(core_text)
            if rel < 0:
                raise ValueError(f"{self.doc.doc_id}: core_text {core_text!r} not in {full_text!r}")
            core_start = full_start + rel
            core_end = core_start + len(core_text)
            core = core_text

        rec = {
            "set": "public-synth",
            "doc": self.doc.doc_id,
            "jurisdiction": self.doc.jurisdiction,
            "style": self.doc.style,
            "variant": self.doc.draft_variant,
            "unit": self.ordinal,
            "note": self.note_number,
            "note_id": self.note_id,
            "start": core_start,
            "end": core_end,
            "full_start": full_start,
            "full_end": full_end,
            "text": core,
            "full_text": full_text,
            "form": form,
            "authority": authority,
            "identity": work,
            "scored": form != "full",
            "mistakes": mistakes or [],
        }

        if form == "full" and work not in self.doc.anchors_by_work:
            self.doc.anchors_by_work[work] = {
                "unit": self.ordinal,
                "note": self.note_number,
                "note_id": self.note_id,
                "start": full_start,
                "end": full_end,
                "text": full_text,
                "identity": work,
            }

        tgt_id = target_work or work
        if form != "full":
            anchor = self.doc.anchors_by_work.get(tgt_id)
            if anchor is None:
                raise ValueError(f"{self.doc.doc_id}: unresolved target {tgt_id!r} for {full_text!r}")
            rec["target"] = anchor
            rec["status"] = "resolved"
        else:
            rec["target"] = self.doc.anchors_by_work[work]
            rec["status"] = "resolved"

        self._pending.append(rec)
        return self

    def commit(self) -> None:
        text = "".join(self._parts)
        self.doc.units.append({
            "id": f"footnote:{self.note_id}",
            "kind": "footnote",
            "ordinal": self.ordinal,
            "footnoteId": self.note_id,
            "noteNumber": self.note_number,
            "restartSequence": 0,
            "text": text,
            "footnoteRefs": [],
        })
        self.doc._unit_seq += 1
        self.doc.gold_records.extend(self._pending)


def build_all_drafts() -> list[DraftBuilder]:
    drafts: list[DraftBuilder] = []

    # ------------------------------------------------------------------
    # 1. McGill (Canada - Bilingual EN/FR academic & judicial footnotes)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-mcgill-01-punct", "ca", "mcgill", "period_nbsp_brackets")
    d.add_body("Judicial review after Vavilov reshaped deference in Canada. Other provinces followed suit.", [1, 2])
    n = d.new_note()
    n.raw("See ").cite(
        "Canada (Minister of Citizenship and Immigration) v. Vavilov, 2019 SCC 65 [Vavilov] at para 23",
        core_text="2019 SCC 65", form="full", authority="case", work="vavilov",
        mistakes=["period_drift", "bracket_placement", "comma_drift"]
    ).raw("; compare ").cite(
        "R. v. Jordan, 2016 SCC 27\u00a0at para\u00a0105-106",
        core_text="2016 SCC 27", form="full", authority="case", work="jordan",
        mistakes=["period_drift", "nbsp", "uncondensed_range"]
    ).raw(" and ").cite(
        "«\u202fSociété Radio-Canada\u202f» c\u00a0Vavilov, [2022] S.C.J. No 36 (CanLII)",
        core_text="[2022] S.C.J. No 36", form="full", authority="case", work="src_scj",
        mistakes=["french_thin_space", "period_drift", "platform_tag"]
    ).raw(".").commit()
    n = d.new_note()
    n.cite("2019 SCC 65[Vavilov], at paras 109-110", core_text="2019 SCC 65", form="short", authority="case", work="vavilov",
           mistakes=["glued_bracket", "uncondensed_range"]
    ).raw("; see also ").cite(
        "Bhasin v Hrynew, 2014 SCC 71, [2014] 3 S.C.R. 494", core_text="2014 SCC 71", form="full", authority="case", work="bhasin",
        mistakes=["period_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-mcgill-02-chains", "ca", "mcgill", "supra_ibid_inversions")
    d.add_body("Archibald argued labour law encompasses employment standards, though statutory limits apply.", [1, 2])
    n = d.new_note()
    n.cite(
        'Bruce P. Archibald, "Labour Law as a Subset of Employment Law?" (2020) 43:2 Dal LJ 445 at 450',
        core_text="43:2 Dal LJ 445", form="full", authority="journal", work="archibald_dal",
        mistakes=[]
    ).raw("; ").cite(
        "Criminal Code, R.S.C. 1985, c. C-46, S. 24(2)",
        core_text="R.S.C. 1985, c. C-46, S. 24(2)", form="full", authority="statute", work="crim_code",
        mistakes=["period_drift", "capital_section"]
    ).raw(".").commit()
    n = d.new_note()
    n.cite("Supra Archibald note 1 at 452–454", core_text="Supra Archibald note 1", form="supra", authority="journal", work="archibald_dal",
           mistakes=["supra_inversion", "endash_uncondensed"]
    ).raw("; ").cite("Ibid.", core_text="Ibid.", form="ibid", authority="journal", work="archibald_dal",
           mistakes=["period_drift"]
    ).raw("; see ").cite(
        "Archibald et al note 1, at 455", core_text="Archibald et al note 1", form="supra", authority="journal", work="archibald_dal",
        mistakes=["missing_comma_supra"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-mcgill-03-online-partial", "ca", "mcgill", "online_urls_partial")
    d.add_body("Tribunal guidance and administrative decisions appear in draft submissions. Penalty rulings illustrate this.", [1, 2])
    n = d.new_note()
    n.cite(
        "Smith, Jane. “Administrative Transparency” (October 7, 2021), online: https://example.ca/report [perma.cc/AAAA-BBBB] perma.cc/CCCC-DDDD at 13",
        core_text="https://example.ca/report", form="full", authority="government_document", work="smith_rep",
        mistakes=["surname_first", "us_date", "unbracketed_url", "double_perma", "pin_after_online"]
    ).raw("; and ").cite(
        "Law Society of Alberta v Madu, 2025 ABLS 11 (CanLII)",
        core_text="2025 ABLS 11", form="full", authority="case", work="madu",
        mistakes=["platform_tag"]
    ).raw(".").commit()
    n = d.new_note()
    n.raw("For penalty reasoning, see penalty at ").cite(
        "2025 ABLS 11 at para 4", core_text="2025 ABLS 11", form="short", authority="case", work="madu",
        mistakes=["missing_style_bare_neutral"]
    ).raw("; ").cite(
        "Ibid, at para 7", core_text="Ibid", form="ibid", authority="case", work="madu",
        mistakes=["trailing_comma_drift"]
    ).raw(".").commit()
    drafts.append(d)

    # ------------------------------------------------------------------
    # 2. COAL (Canadian Open Access Legal Citation Guide - McGill minimal-period cousin)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-coal-01-punct", "ca", "coal", "period_drift_and_brackets")
    d.add_body("Charter jurisprudence continues to evolve under COAL citation conventions.", [1])
    n = d.new_note()
    n.cite(
        "R. v. Grant, 2009 SCC 32, [2009] 2 S.C.R. 353\u00a0at para 71",
        core_text="2009 SCC 32", form="full", authority="case", work="grant",
        mistakes=["period_drift", "nbsp"]
    ).raw("; ").cite(
        "Grant, 2009 SCC 32 [Grant] at paras 72-73",
        core_text="2009 SCC 32", form="short", authority="case", work="grant",
        mistakes=["bracket_placement", "uncondensed_range"]
    ).raw("; ").cite(
        "Ibid., at para 75",
        core_text="Ibid.", form="ibid", authority="case", work="grant",
        mistakes=["period_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-coal-02-chains", "ca", "coal", "supra_legislation")
    d.add_body("Statutory duties and regulatory orders govern appeals. Administrative standards apply.", [1, 2])
    n = d.new_note()
    n.cite(
        "Dunsmuir v New Brunswick, 2008 SCC 9 (CanLII)",
        core_text="2008 SCC 9", form="full", authority="case", work="dunsmuir",
        mistakes=["platform_tag"]
    ).raw("; ").cite(
        "Canadian Charter of Rights and Freedoms, s. 7, Part I of the Constitution Act, 1982",
        core_text="s. 7", form="full", authority="constitution", work="charter_s7",
        mistakes=["period_drift"]
    ).raw(".").commit()
    n = d.new_note()
    n.cite("Supra Dunsmuir note 1 at para 47", core_text="Supra Dunsmuir note 1", form="supra", authority="case", work="dunsmuir",
           mistakes=["supra_inversion"]
    ).raw("; ").cite(
        "S. 7", core_text="S. 7", form="reference", authority="constitution", work="charter_s7",
        mistakes=["capital_section", "period_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-coal-03-bilingual-online", "ca", "coal", "fr_dates_urls")
    d.add_body("Open-access repositories preserve bilingual commentary.", [1])
    n = d.new_note()
    n.cite(
        "Gagnon, Marc. “La norme de contrôle” (January 15, 2023), CanLII Connects, online: https://canliiconnects.org/fr/commentaires/1 at 2–3",
        core_text="https://canliiconnects.org/fr/commentaires/1", form="full", authority="webpage", work="gagnon_web",
        mistakes=["surname_first", "us_date", "unbracketed_url", "endash_pin"]
    ).raw("; & ").cite(
        "Wastech Services Ltd v Greater Vancouver Sewerage and Drainage District, 2021 SCC 7 at paras 109–110",
        core_text="2021 SCC 7", form="full", authority="case", work="wastech",
        mistakes=["stray_ampersand", "endash_uncondensed"]
    ).raw(".").commit()
    drafts.append(d)

    # ------------------------------------------------------------------
    # 3. OSCOLA (United Kingdom - OGL & UKSC / Oxford)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-oscola-01-punct", "uk", "oscola", "periods_quotes_brackets")
    d.add_body("Secondary victim liability was narrowed substantially by the UK Supreme Court.", [1])
    n = d.new_note()
    n.cite(
        "Paul v. Royal Wolverhampton NHS Trust [2024] U.K.S.C. 1, [2024] A.C. 123 (BAILII) at [14]-[15]",
        core_text="[2024] U.K.S.C. 1", form="full", authority="case", work="paul_uksc",
        mistakes=["period_drift", "platform_tag", "uncondensed_range"]
    ).raw("; compare ").cite(
        "Donoghue v Stevenson [1932] AC 562\u00a0(HL) 580",
        core_text="[1932] AC 562", form="full", authority="case", work="donoghue",
        mistakes=["nbsp"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-oscola-02-chains", "uk", "oscola", "ibid_supra_n")
    d.add_body("Academic commentary debated corporate identification rules. Later notes expand the analysis.", [1, 2])
    n = d.new_note()
    n.cite(
        "Alexander Sarch, “Collective Knowledge and the Limits of the Expanded Identification Doctrine” (2024) 44(4) OJLS 920 at 925",
        core_text="(2024) 44(4) OJLS 920", form="full", authority="journal", work="sarch_ojls",
        mistakes=["smart_quotes_oscola"]
    ).raw("; ").cite(
        "Human Rights Act 1998, s. 6(1)",
        core_text="Human Rights Act 1998, s. 6(1)", form="full", authority="statute", work="hra1998",
        mistakes=["period_drift"]
    ).raw(".").commit()
    n = d.new_note()
    n.cite(
        "Sarch (n 1) at 930–931", core_text="(n 1)", form="supra", authority="journal", work="sarch_ojls",
        mistakes=["uncondensed_range", "endash_pin"]
    ).raw("; ").cite(
        "Ibid. 935", core_text="Ibid.", form="ibid", authority="journal", work="sarch_ojls",
        mistakes=["period_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-oscola-03-urls-statutes", "uk", "oscola", "urls_dates_partial")
    d.add_body("Maritime general average claims raised implied code questions. Subsequent paragraphs apply the holding.", [1, 2])
    n = d.new_note()
    n.cite(
        "Herculito Maritime Ltd v Gunvor International BV [2024] UKSC 2 [The Polar] at [42]",
        core_text="[2024] UKSC 2", form="full", authority="case", work="herculito",
        mistakes=["bracket_placement"]
    ).raw("; report available online: https://supremecourt.uk/cases/uksc-2022-0009 (January 17, 2024).").commit()
    n = d.new_note()
    n.cite(
        "[2024] UKSC 2 [55]", core_text="[2024] UKSC 2", form="short", authority="case", work="herculito",
        mistakes=["missing_style_bare_neutral"]
    ).raw(".").commit()
    drafts.append(d)

    # ------------------------------------------------------------------
    # 4. AGLC (Australia - HCA / FCA / CLR)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-aglc-01-punct", "au", "aglc", "periods_austlii_nbsp")
    d.add_body("Chapter III constitutional limits restrict indefinite executive detention.", [1])
    n = d.new_note()
    n.cite(
        "NZYQ v. Minister for Immigration, Citizenship and Multicultural Affairs [2023] H.C.A. 37; (2023) 280 CLR 137 (AustLII) at [44]-[45]",
        core_text="[2023] H.C.A. 37", form="full", authority="case", work="nzyq",
        mistakes=["period_drift", "platform_tag", "uncondensed_range"]
    ).raw("; distinguishing ").cite(
        "Al-Kateb v Godwin (2004) 219 CLR 562\u00a0at 584",
        core_text="(2004) 219 CLR 562", form="full", authority="case", work="alkateb",
        mistakes=["nbsp"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-aglc-02-chains", "au", "aglc", "above_n_ibid")
    d.add_body("Proportionality and statutory arbitration interact closely. Recent articles trace the divergence.", [1, 2])
    n = d.new_note()
    n.cite(
        "Tesseract International Pty Ltd v Pascale Construction Pty Ltd [2024] HCA 24 ('Tesseract'), at [12]",
        core_text="[2024] HCA 24", form="full", authority="case", work="tesseract",
        mistakes=["comma_drift"]
    ).raw("; ").cite(
        "William Partlett, 'Australian Popular Political Constitutionalism' (2024) 52(2) Federal Law Review 180",
        core_text="(2024) 52(2) Federal Law Review 180", form="full", authority="journal", work="partlett_flr"
    ).raw(".").commit()
    n = d.new_note()
    n.cite(
        "Partlett (above n 1) 185–186", core_text="(above n 1)", form="supra", authority="journal", work="partlett_flr",
        mistakes=["uncondensed_range", "endash_pin"]
    ).raw("; ").cite(
        "Ibid., 190", core_text="Ibid.", form="ibid", authority="journal", work="partlett_flr",
        mistakes=["period_drift", "comma_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-aglc-03-legislation-urls", "au", "aglc", "statute_url_partial")
    d.add_body("Federal legislation governs competition and migration administration.", [1])
    n = d.new_note()
    n.cite(
        "Migration Act 1958 (Cth) S. 198",
        core_text="Migration Act 1958 (Cth) S. 198", form="full", authority="statute", work="migration1958",
        mistakes=["capital_section", "period_drift"]
    ).raw("; commentary ").cite(
        "Zambrano, Guillaume, “Case Law as Data” (2024) 6(3) Law, Technology and Humans 12, <https://lthj.qut.edu.au/article/view/3623>",
        core_text="(2024) 6(3) Law, Technology and Humans 12", form="full", authority="journal", work="zambrano_lthj",
        mistakes=["surname_first", "smart_quotes"]
    ).raw(".").commit()
    drafts.append(d)

    # ------------------------------------------------------------------
    # 5. NZLSG (New Zealand - NZSC / NZLR / Law Commission)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-nzlsg-01-punct", "nz", "nzlsg", "periods_nzlii_tags")
    d.add_body("Tikanga Māori and declarations of inconsistency occupy central roles in public law.", [1])
    n = d.new_note()
    n.cite(
        "Make It 16 Incorporated v. Attorney-General [2022] N.Z.S.C. 134, [2022] 1 NZLR 683 (NZLII) at [33]-[34]",
        core_text="[2022] N.Z.S.C. 134", form="full", authority="case", work="makeit16",
        mistakes=["period_drift", "platform_tag", "uncondensed_range"]
    ).raw("; and ").cite(
        "Ellis v R [2022] NZSC 114\u00a0at [98]",
        core_text="[2022] NZSC 114", form="full", authority="case", work="ellis_nzsc",
        mistakes=["nbsp"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-nzlsg-02-chains", "nz", "nzlsg", "above_n_ibid_statute")
    d.add_body("Emergency frameworks raise rule-of-law questions. Law Commission papers track them.", [1, 2])
    n = d.new_note()
    n.cite(
        "New Zealand Law Commission, The Legal Framework for Emergencies in Aotearoa New Zealand (NZLC SP23, 2022) at 45",
        core_text="NZLC SP23", form="full", authority="government_document", work="nzlc_sp23"
    ).raw("; ").cite(
        "New Zealand Bill of Rights Act 1990, S. 5",
        core_text="New Zealand Bill of Rights Act 1990, S. 5", form="full", authority="statute", work="nzbora",
        mistakes=["capital_section", "period_drift"]
    ).raw(".").commit()
    n = d.new_note()
    n.cite(
        "New Zealand Law Commission, above n 1, at 48–49", core_text="above n 1", form="supra", authority="government_document", work="nzlc_sp23",
        mistakes=["endash_pin", "uncondensed_range"]
    ).raw("; ").cite(
        "Ibid., at 51", core_text="Ibid.", form="ibid", authority="government_document", work="nzlc_sp23",
        mistakes=["period_drift", "comma_drift"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-nzlsg-03-urls-partial", "nz", "nzlsg", "urls_bare_neutral")
    d.add_body("Recent customary marine title appeals resolved statutory threshold questions.", [1])
    n = d.new_note()
    n.cite(
        "Sutton v Bell [2023] NZSC 65, [Sutton], online: https://courtsofnz.govt.nz/assets/cases/2023/2023-NZSC-65.pdf",
        core_text="[2023] NZSC 65", form="full", authority="case", work="sutton_nzsc",
        mistakes=["bracket_placement", "unbracketed_url"]
    ).raw("; see ").cite(
        "[2023] NZSC 65 at [19]", core_text="[2023] NZSC 65", form="short", authority="case", work="sutton_nzsc",
        mistakes=["missing_style_bare_neutral"]
    ).raw(".").commit()
    drafts.append(d)

    # ------------------------------------------------------------------
    # 6. Bluebook (United States - U.S. / F.4th / L. Rev. / Id.)
    # ------------------------------------------------------------------
    d = DraftBuilder("synth-bluebook-01-punct", "us", "bluebook", "period_nbsp_spaces")
    d.add_body(
        "In Starbucks Corp. v. McKinney, 602 U.S. 339, 345-346 (2024), the Supreme Court aligned preliminary "
        "injunction standards under Section 10(j). Compare 602 US at 348. See also Punchbowl, Inc. v. AJ Press, LLC, "
        "90 F4th 1022\u00a0(9th Cir. 2024).",
        []
    )
    # Record full/short prose citations on body unit 0 cleanly via a Note-equivalent or unit record
    doc_bb1 = d.units[0]["text"]
    for idx, (full_sub, core_sub, form, work, mistakes) in enumerate([
        ("Starbucks Corp. v. McKinney, 602 U.S. 339, 345-346 (2024)", "602 U.S. 339", "full", "starbucks_us", ["uncondensed_range"]),
        ("602 US at 348", "602 US", "short", "starbucks_us", ["period_drift"]),
        ("Punchbowl, Inc. v. AJ Press, LLC, 90 F4th 1022\u00a0(9th Cir. 2024)", "90 F4th 1022", "full", "punchbowl_9th", ["period_drift", "nbsp"]),
    ]):
        st = doc_bb1.find(full_sub)
        en = st + len(full_sub)
        cst = st + full_sub.find(core_sub)
        cen = cst + len(core_sub)
        if form == "full":
            d.anchors_by_work[work] = {
                "unit": 0, "note": None, "note_id": None,
                "start": st, "end": en, "text": full_sub, "identity": work,
            }
        d.gold_records.append({
            "set": "public-synth", "doc": d.doc_id, "jurisdiction": d.jurisdiction, "style": d.style,
            "variant": d.draft_variant, "unit": 0, "note": None, "note_id": None,
            "start": cst, "end": cen, "full_start": st, "full_end": en,
            "text": core_sub, "full_text": full_sub, "form": form, "authority": "case",
            "identity": work, "target": d.anchors_by_work[work], "status": "resolved",
            "scored": form != "full", "mistakes": mistakes,
        })
    drafts.append(d)

    d = DraftBuilder("synth-bluebook-02-chains", "us", "bluebook", "id_supra_chains")
    d.add_body("Law review footnotes combine statutory citations, Id. chains, and supra references.", [1, 2])
    n = d.new_note()
    n.cite(
        "Brett Frischmann & Nathan Schneider, Blockchains as Infrastructure and Semicommons, 64 Wm. & Mary L. Rev. 1097, 1102–1104 (2023)",
        core_text="64 Wm. & Mary L. Rev. 1097", form="full", authority="journal", work="frischmann_wmlr",
        mistakes=["endash_uncondensed"]
    ).raw("; ").cite(
        "42 U.S.C. § 1983",
        core_text="42 U.S.C. § 1983", form="full", authority="statute", work="usc_1983"
    ).raw(".").commit()
    n = d.new_note()
    n.cite(
        "Frischmann & Schneider note 1, at 1110", core_text="note 1", form="supra", authority="journal", work="frischmann_wmlr",
        mistakes=["missing_supra_keyword"]
    ).raw("; ").cite(
        "Id. at 1112", core_text="Id.", form="ibid", authority="journal", work="frischmann_wmlr",
        mistakes=["comma_omitted_id"]
    ).raw("; ").cite(
        "Supra Frischmann note 1, at 1115", core_text="Supra Frischmann note 1", form="supra", authority="journal", work="frischmann_wmlr",
        mistakes=["supra_inversion"]
    ).raw(".").commit()
    drafts.append(d)

    d = DraftBuilder("synth-bluebook-03-urls-statutes", "us", "bluebook", "urls_dates_court_abbr")
    d.add_body("Securities disclosure disputes implicate federal appellate precedent.", [1])
    n = d.new_note()
    n.cite(
        "Macquarie Infrastructure Corp. v. Moab Partners, L.P., 601 U.S. 257 (2024), online: https://www.supremecourt.gov/opinions/23pdf/22-201_b97c.pdf",
        core_text="601 U.S. 257", form="full", authority="case", work="macquarie_us",
        mistakes=["unbracketed_url", "mcgill_online_leak"]
    ).raw("; ").cite(
        "601 U.S., at 261", core_text="601 U.S.", form="short", authority="case", work="macquarie_us",
        mistakes=["comma_drift"]
    ).raw("; ").cite(
        "17 C.F.R. § 240.10b-5", core_text="17 C.F.R. § 240.10b-5", form="full", authority="regulation", work="rule_10b5"
    ).raw(".").commit()
    drafts.append(d)

    return drafts


def main() -> int:
    SYNTH_DIR.mkdir(parents=True, exist_ok=True)
    drafts = build_all_drafts()
    manifest_rows = []
    gold_rows = []

    for doc in drafts:
        text = "\n\n".join(u["text"] for u in doc.units if u["text"].strip()) + "\n"
        txt_path = SYNTH_DIR / f"{doc.doc_id}.txt"
        units_path = SYNTH_DIR / f"{doc.doc_id}.units.json"
        txt_path.write_text(text, encoding="utf-8")
        units_path.write_text(json.dumps({"doc": doc.doc_id, "units": doc.units}, ensure_ascii=False, indent=2), encoding="utf-8")
        manifest_rows.append({
            "id": doc.doc_id,
            "jurisdiction": doc.jurisdiction,
            "style": doc.style,
            "genre": "synthetic-messy-draft",
            "variant": doc.draft_variant,
            "text_file": f"synth/{doc.doc_id}.txt",
            "units_file": f"synth/{doc.doc_id}.units.json",
            "citations": len(doc.gold_records),
            "scored_refs": sum(1 for r in doc.gold_records if r["scored"]),
        })
        gold_rows.extend(doc.gold_records)

    (SYNTH_DIR / "manifest.jsonl").write_text(
        "\n".join(json.dumps(r, ensure_ascii=False) for r in manifest_rows) + "\n",
        encoding="utf-8",
    )
    (SYNTH_DIR / "gold.jsonl").write_text(
        "\n".join(json.dumps(r, ensure_ascii=False) for r in gold_rows) + "\n",
        encoding="utf-8",
    )
    print(json.dumps({"synth_docs": len(drafts), "gold_records": len(gold_rows), "guides": sorted({d.style for d in drafts})}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
