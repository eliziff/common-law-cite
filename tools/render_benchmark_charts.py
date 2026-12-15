#!/usr/bin/env python3
"""Render both README charts from saved benchmark JSON, without running benchmarks."""

import argparse
import html
import json
import math
from pathlib import Path


NAMES = {
    "au": "Australia", "ca": "Canada", "carib": "Caribbean", "hk": "Hong Kong",
    "ie": "Ireland", "in": "India", "int": "International", "ke": "Kenya",
    "my": "Malaysia", "ng": "Nigeria", "nz": "New Zealand", "ph": "Philippines",
    "sg": "Singapore", "uk": "United Kingdom", "us": "United States", "za": "South Africa",
}
INK, BLUE, TEAL, GRAY = "#0f172a", "#2563eb", "#0d9488", "#94a3b8"
MUTED, SOFT, RULE = "#475569", "#f8fafc", "#e2e8f0"


class Card:
    def __init__(self, height, title):
        self.parts = [
            f'<svg xmlns="http://www.w3.org/2000/svg" width="980" height="{height}" '
            f'viewBox="0 0 980 {height}" role="img" aria-labelledby="title" '
            'font-family="system-ui, Segoe UI, Arial, sans-serif" '
            'style="font-variant-numeric:tabular-nums">',
            f'<title id="title">{html.escape(title)}</title>',
            f'<rect x=".5" y=".5" width="979" height="{height - 1}" rx="15" '
            'fill="#ffffff" stroke="#d0d7de"/>',
        ]
        self.text(28, 40, title, 23, 700)

    def text(self, x, y, label, size=13, weight=400, color=INK, anchor="start", limit=None):
        label = str(label)
        # Constrain unusually long numeric labels to their own column.
        fit = ""
        if limit and len(label) * size * 0.65 > limit:
            fit = f' textLength="{limit}" lengthAdjust="spacingAndGlyphs"'
        self.parts.append(
            f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" '
            f'fill="{color}" text-anchor="{anchor}"{fit}>{html.escape(label)}</text>'
        )

    def rect(self, x, y, width, height, fill, radius=0):
        self.parts.append(
            f'<rect x="{x}" y="{y}" width="{width:.3f}" height="{height}" '
            f'rx="{radius}" fill="{fill}"/>'
        )

    def bar(self, x, y, width, height, pct, color, minimum=0):
        self.rect(x, y, width, height, RULE, 2)
        if pct:
            self.rect(x, y, max(minimum, width * pct / 100), height, color, 2)

    def svg(self):
        return "\n".join(self.parts + ["</svg>", ""])


def percentage(value):
    if value is not None and not 0 <= value <= 100:
        raise ValueError(f"percentage outside 0–100: {value}")
    return value


def pct(value):
    return "—" if value is None else f"{value:.2f}%"


def resolution(score):
    overall = score.get("resolution_overall")
    if overall is not None:
        right, wrong = overall["right"], overall["wrong"]
        accuracy = overall.get("verified_accuracy_pct")
    else:
        groups = score["resolution_by_quotation"]
        rows = [groups[key] for key in ("quoted", "unquoted")]
        right = sum(row["right"] for row in rows)
        wrong = sum(row["wrong"] for row in rows)
        accuracy = None
    if right + wrong == 0:
        accuracy = None
    elif accuracy is None:
        accuracy = 100 * right / (right + wrong)
    return percentage(accuracy), right, wrong


def rate(speed):
    value = speed["mb_per_sec"]
    if not math.isfinite(value) or value <= 0:
        raise ValueError("throughput must be finite and positive")
    return value


def seconds(value):
    if not math.isfinite(value) or value < 0:
        raise ValueError("invalid median time")
    return f"{value:.2f}s"


def fmt_rate(value):
    return f"{value:.3f}" if value < 0.1 else f"{value:.2f}"


def us_chart(us, rust):
    card = Card(460, "US Benchmark: common-law-cite vs eyecite")
    scores = [us["common_law_cite_safe"], us["common_law_cite_moderate"], us["eyecite"]]
    gold = scores[0]["detection_overlap"]["gold"]
    card.text(28, 65, f'{us["docs"]:,} documents   ·   {us["mb"]:,} MB   ·   '
              f'{gold:,} gold citations   ·   eyecite {us["eyecite_version"]}', 14, 400, MUTED)
    card.rect(28, 83, 924, 1, RULE)
    card.rect(438, 100, 1, 297, RULE)
    card.text(28, 116, "Throughput", 17, 700)
    card.text(28, 137, "MB/s, extract + resolve", 13, 400, MUTED)
    card.text(415, 137, "Median time", 12, 500, MUTED, "end")

    speeds = [rust["us_safe"], rust["us_moderate"], us["eyecite_speed"]]
    rates = [rate(speed) for speed in speeds]
    colors = [BLUE, TEAL, GRAY]
    labels = ["common-law-cite (safe)", "common-law-cite (moderate)", "eyecite"]
    for i, label in enumerate(labels):
        y = 169 + 65 * i
        card.text(28, y, label, 14, 600)
        card.text(415, y, seconds(speeds[i]["median_secs"]), 13, 500, MUTED, "end")
        card.bar(28, y + 11, 252, 14, 100 * rates[i] / max(rates), colors[i], 4 if i == 2 else 0)
        card.text(415, y + 23, f"{fmt_rate(rates[i])} MB/s", 13, 600, INK, "end", 124)

    ratio = rates[0] / rates[2]
    multiple = f"{ratio:.1f}".rstrip("0").rstrip(".")
    comparison = f"{multiple}× faster than eyecite" if ratio >= 1.05 else f"{multiple}× eyecite throughput"
    card.rect(28, 350, 387, 40, "#eff6ff", 20)
    card.text(221, 375, f"Safe tier · {comparison}", 15, 700, BLUE, "middle")

    card.text(462, 116, "Accuracy on US Gold (%)", 17, 700)
    for x, label, color in zip((462, 550, 675), ("Safe", "Moderate", "eyecite"), colors):
        card.rect(x, 129, 10, 10, color, 2)
        card.text(x + 16, 139, label, 13, 500, MUTED)

    metrics = [
        ("Mention Precision", "precision_pct"),
        ("Mention Recall", "recall_pct"),
        ("Mention F1", "f1_pct"),
        ("Resolution Accuracy", None),
    ]
    for j, (label, key) in enumerate(metrics):
        y = 163 + 63 * j
        card.text(462, y, label, 13, 600)
        if key is None:
            card.text(805, y, "Right / wrong", 12, 500, MUTED)
        for i, score in enumerate(scores):
            baseline = y + 15 + i * 14
            if key is None:
                value, right, wrong = resolution(score)
                card.text(805, baseline, f"({right:,}/{wrong:,})", 12, 400, MUTED, limit=146)
            else:
                value = percentage(score["detection_overlap"][key])
            card.bar(462, baseline - 8, 264, 7, value, colors[i])
            card.text(792, baseline, pct(value), 12, 600, INK, "end")

    card.rect(28, 413, 924, 1, RULE)
    card.text(28, 440, "Mentions matched by overlap on identical public-domain or CC-BY US documents "
              "with clean text. Resolution uses verified antecedents.", 12, 400, MUTED)
    return card.svg()


def summary(card, suite, rust):
    safe, moderate = suite["overall_safe"], suite["overall_moderate"]
    detection = safe["detection_overlap"]
    accuracy, right, wrong = resolution(safe)
    card.rect(20, 57, 940, 88, SOFT, 9)

    def kpi(x, width, title, value, detail, color=INK):
        if x > 20:
            card.rect(x, 70, 1, 62, RULE)
        card.text(x + 14, 79, title, 12, 600, MUTED)
        card.text(x + 14, 108, value, 22, 700, color, limit=width - 28)
        card.text(x + 14, 130, detail, 12, 500, MUTED, limit=width - 28)

    kpi(20, 178, "Clean public docs", f'{safe["docs"]:,}', f'{detection["gold"]:,} gold citations')
    for x, label, key, color in (
        (198, "Mention precision", "precision_pct", BLUE),
        (376, "Mention F1", "f1_pct", "#0f766e"),
    ):
        other = percentage(moderate["detection_overlap"][key])
        kpi(x, 178, label + " · safe", pct(percentage(detection[key])), f"{pct(other)} moderate", color)
    kpi(554, 230, "Verified resolution · safe", pct(accuracy), f"{right:,} right / {wrong:,} wrong")
    kpi(784, 176, "Rust throughput", fmt_rate(rate(rust["all_16_safe"])), "MB/s · safe")


def jurisdiction_chart(suite, rust):
    card = Card(680, "Multi-Jurisdictional Benchmark (16 Jurisdictions)")
    summary(card, suite, rust)
    safe = suite["by_jurisdiction_safe"]
    moderate = suite["by_jurisdiction_moderate"]

    def sort_key(code):
        value = percentage(moderate[code]["detection_overlap"]["f1_pct"])
        return (1 if value is None else -value, NAMES[code])

    card.text(28, 171, "Ranked by moderate F1", 13, 600)
    for x, color, label in ((270, BLUE, "Mention precision"), (447, TEAL, "Mention F1")):
        card.rect(x, 162, 16, 8, color, 2)
        card.text(x + 23, 171, label, 12, 500, MUTED)
    card.rect(605, 160, 20, 4, GRAY, 1)
    card.rect(605, 167, 20, 4, INK, 1)
    card.text(633, 171, "Safe above, moderate below", 12, 500, MUTED)

    card.text(28, 205, "Jurisdiction", 13, 600)
    columns = [
        (183, "Precision", "precision_pct", BLUE, "#93b4fa"),
        (442, "F1", "f1_pct", TEAL, "#7dd3c8"),
    ]
    for x, label, _, color, _ in columns:
        card.text(x, 205, label, 13, 700, color if color == BLUE else "#0f766e")
        card.text(x + 162, 205, "Safe", 12, 600, MUTED, "end")
        card.text(x + 239, 205, "Moderate", 12, 600, MUTED, "end")
    card.text(705, 205, "Verified resolution · safe", 13, 600)
    card.text(952, 205, "Right / wrong", 12, 600, MUTED, "end")
    card.rect(28, 214, 924, 1, RULE)

    for i, code in enumerate(sorted(NAMES, key=sort_key)):
        y = 232 + i * 26
        if i % 2:
            card.rect(20, y - 17, 940, 26, SOFT)
        card.text(28, y, NAMES[code], 13, 500)
        for x, _, key, color, pale in columns:
            for tier, offset, end, fill in ((safe, -10, 162, pale), (moderate, -3, 239, color)):
                value = percentage(tier[code]["detection_overlap"][key])
                card.bar(x, y + offset, 98, 5, value, fill)
                card.text(x + end, y, pct(value), 12, 500, INK, "end")
        accuracy, right, wrong = resolution(safe[code])
        card.bar(705, y - 9, 59, 8, accuracy, MUTED)
        card.text(826, y, pct(accuracy), 12, 600, INK, "end")
        card.text(952, y, f"({right:,}/{wrong:,})", 12, 400, MUTED, "end", 117)

    card.rect(28, 638, 924, 1, RULE)
    card.text(28, 662, "Detection matches mentions by overlap across public-domain and CC-BY documents. "
              "Resolution accuracy is the share of verified antecedents resolved correctly.", 12, 400, MUTED)
    return card.svg()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite-json", required=True, type=Path, help="overall and per-jurisdiction scores")
    parser.add_argument("--us-compare", required=True, type=Path, help="scoped public eyecite-gold.py JSON")
    parser.add_argument("--rust-speed", required=True, type=Path, help="public bench_us JSON")
    parser.add_argument("--out-dir", type=Path, default=Path("docs/assets"), help="default: docs/assets")
    args = parser.parse_args()
    try:
        suite, us, rust = (json.loads(path.read_text(encoding="utf-8-sig"))
                           for path in (args.suite_json, args.us_compare, args.rust_speed))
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
