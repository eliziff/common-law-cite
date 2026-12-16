#!/usr/bin/env python3
"""Render clean, plain-language README benchmark SVGs from saved JSON."""

import argparse
import html
import json
import math
from pathlib import Path
from statistics import mean


NAMES = {
    "au": "Australia", "ca": "Canada", "carib": "Caribbean", "hk": "Hong Kong",
    "ie": "Ireland", "in": "India", "int": "International", "ke": "Kenya",
    "my": "Malaysia", "ng": "Nigeria", "nz": "New Zealand", "ph": "Philippines",
    "sg": "Singapore", "uk": "United Kingdom", "us": "United States", "za": "South Africa",
}

PAPER = "#faf7ef"
INK = "#202927"
MUTED = "#545e59"
RED = "#982c36"
BRASS = "#906522"
RULE = "#d9d4c7"
SERIF = "Georgia, Times New Roman, serif"


class Svg:
    def __init__(self, height, figure, title, sample, headline, detail):
        self.parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" width="900" height="{height}" '
            f'viewBox="0 0 900 {height}" role="img" aria-labelledby="title" '
            'font-family="Arial, Helvetica, sans-serif" style="font-variant-numeric:tabular-nums">',
            f'<title id="title">common-law-cite · {html.escape(title)} · {html.escape(headline)}</title>',
            f'<rect width="900" height="{height}" fill="{PAPER}"/>',
        ]
        self.rect(36, 20, 828, 3, INK)
        self.rect(36, 20, 166, 3, RED)
        self.text(36, 52, "§", 24, 700, RED, serif=True)
        self.text(57, 51, "common-law-cite", 19, 700, serif=True)
        self.text(864, 50, f"BENCHMARK   /   {figure:02}", 13, 700, RED, "end", tracking=2)
        self.rule(66)
        self.text(36, 115, title, 36, 700, serif=True)
        self.text(36, 144, sample, 16, 400, MUTED)
        self.text(864, 115, headline, 40, 700, RED, "end", serif=True)
        self.text(864, 144, detail, 16, 400, MUTED, "end")
        self.rule(167, INK)
        self.rule(height - 24, INK)

    def text(self, x, y, label, size=16, weight=400, color=INK, anchor="start", *, serif=False, tracking=0):
        font = f' font-family="{SERIF}"' if serif else ""
        spacing = f' letter-spacing="{tracking}"' if tracking else ""
        self.parts.append(
            f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}"{font}{spacing} '
            f'fill="{color}" text-anchor="{anchor}">{html.escape(str(label))}</text>'
        )

    def rect(self, x, y, width, height, fill):
        self.parts.append(
            f'<rect x="{x:.2f}" y="{y}" width="{width:.2f}" height="{height}" fill="{fill}"/>'
        )

    def rule(self, y, color=RULE):
        self.rect(36, y, 828, 1, color)

    def render(self):
        return "\n".join(self.parts + ["</svg>", ""])


def percentage(value):
    if value is not None and not 0 <= value <= 100:
        raise ValueError(f"percentage outside 0-100: {value}")
    return value


def fmt_pct(value):
    return "—" if value is None else f"{value:.1f}%"


def resolution(score):
    overall = score.get("resolution_overall")
    if overall is not None:
        right, wrong = overall["right"], overall["wrong"]
        acc = overall.get("verified_accuracy_pct")
    else:
        groups = score["resolution_by_quotation"]
        rows = [groups[key] for key in ("quoted", "unquoted")]
        right = sum(row["right"] for row in rows)
        wrong = sum(row["wrong"] for row in rows)
        acc = None
    if right + wrong == 0:
        acc = None
    elif acc is None:
        acc = 100.0 * right / (right + wrong)
    return percentage(acc)


def rate(speed):
    val = speed["mb_per_sec"]
    if not math.isfinite(val) or val <= 0:
        raise ValueError("throughput must be finite and positive")
    return val


def docs_per_sec(docs, speed):
    seconds = speed["median_secs"]
    if not math.isfinite(seconds) or seconds <= 0 or docs <= 0:
        raise ValueError("document count and elapsed time must be positive")
    value = docs / seconds
    return f"{value:,.0f} docs/s" if value >= 10 else f"{value:.1f} docs/s"


def us_chart(us, rust):
    safe, eye = us["common_law_cite_safe"], us["eyecite"]
    native, python = rust["us_safe"], us["eyecite_speed"]
    if native["docs"] != us["docs"]:
        raise ValueError("US document counts differ")
    # Match the README comparison of displayed MB/s rates.
    rates = rate(native), rate(python)
    digits = max(2, 1 - math.floor(math.log10(min(rates))))
    native_mb, eye_mb = (round(value, digits) for value in rates)
    ratio = native_mb / eye_mb
    svg = Svg(428, 1, "US citation benchmark", f'{us["docs"]:,} public US documents',
              f"{ratio:.0f}× faster", "common-law-cite vs eyecite")
    svg.text(36, 200, "Extract + resolve", 17, 700)
    svg.rule(216)
    svg.text(36, 258, "Speed", 17, 700)
    for i, label in enumerate(("Detection precision", "Citations found", "Reference resolution")):
        svg.rule(278 + i * 42)
        svg.text(36, 305 + i * 42, label, 16)

    for x, name, color, score, speed, mb in (
        (258, "common-law-cite", RED, safe, native, native_mb),
        (580, "eyecite", BRASS, eye, python, eye_mb),
    ):
        svg.text(x, 200, name, 18, 700, color)
        svg.text(x, 258, docs_per_sec(us["docs"], speed), 26, 700, color)
        svg.text(x + 284, 258, f"{mb:.{digits}f} MB/s", 15, 400, MUTED, "end")
        detection = score["detection_overlap"]
        values = percentage(detection["precision_pct"]), percentage(detection["recall_pct"]), resolution(score)
        for i, value in enumerate(values):
            y = 305 + i * 42
            if value is not None:
                svg.rect(x, y - 12, 204, 12, RULE)
                svg.rect(x, y - 12, 204 * value / 100, 12, color)
            svg.text(x + 284, y, fmt_pct(value), 17, 700, INK, "end")
    return svg.render()


def jurisdiction_chart(suite, rust):
    speed = rust["all_16_safe"]
    scores = suite["by_jurisdiction_safe"]
    rows = []
    for code, name in NAMES.items():
        score = scores[code]
        rows.append((name, percentage(score["detection_overlap"]["precision_pct"]), resolution(score)))
    rows.sort(key=lambda row: (-(row[2] or 0), -(row[1] or 0), row[0]))
    _, precision, resolved = zip(*rows)
    averages = [mean(col) if None not in col else None for col in (precision, resolved)]
    rows.insert(0, (f"{len(rows)}-jurisdiction average", *averages))

    svg = Svg(774, 2, f"Accuracy across {len(NAMES)} jurisdictions",
              f'{suite["overall_safe"]["docs"]:,} public documents',
              docs_per_sec(speed["docs"], speed), f"{rate(speed):.1f} MB/s")
    svg.text(36, 199, "Jurisdiction", 17, 700)
    columns = [(258, "Detection precision", RED), (580, "Reference resolution", BRASS)]
    low = min((v for row in rows for v in row[1:] if v is not None), default=90)
    start = min(90, int(low // 10) * 10)
    for x, label, color in columns:
        svg.text(x, 199, label, 17, 700, color)
        for i in range(3):
            tick = x + i * 102
            svg.text(tick, 226, f"{start + (100 - start) * i // 2}%", 13, 400, MUTED, "middle")
            svg.rect(tick, 235, 1, 504, RULE)

    svg.rule(235)
    for i, (name, *values) in enumerate(rows):
        y = 260 + i * 30
        weight = 400 if i else 700
        svg.text(36, y, name, 16, weight)
        if not i:
            svg.rule(y + 10, INK)
        for (x, _, color), value in zip(columns, values):
            if value is not None:
                cx = x + 204 * (value - start) / (100 - start)
                svg.rect(x, y - 6, 204, 1, RULE)
                svg.parts.append(f'<circle cx="{cx:.2f}" cy="{y - 5.5}" r="{5 if i else 7}" fill="{color}"/>')
            svg.text(x + 284, y, fmt_pct(value), 16, weight, INK if i else color, "end")
    return svg.render()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite-json", required=True, type=Path, help="overall and per-jurisdiction scores")
    parser.add_argument("--us-compare", required=True, type=Path, help="scoped public eyecite-gold.py JSON")
    parser.add_argument("--rust-speed", required=True, type=Path, help="public bench_speed JSON")
    parser.add_argument("--out-dir", type=Path, default=Path("docs/assets"), help="default: docs/assets")
    args = parser.parse_args()
    try:
        suite, us, rust = (
            json.loads(path.read_text(encoding="utf-8-sig"))
            for path in (args.suite_json, args.us_compare, args.rust_speed)
        )
        charts = {
            "us-vs-eyecite.svg": us_chart(us, rust),
            "jurisdiction-benchmark.svg": jurisdiction_chart(suite, rust),
        }
        args.out_dir.mkdir(parents=True, exist_ok=True)
        for name, svg in charts.items():
            (args.out_dir / name).write_bytes(svg.encode("utf-8"))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        parser.error(f"cannot render benchmarks: {error}")


if __name__ == "__main__":
    main()
