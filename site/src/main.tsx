import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Check, Copy, ExternalLink, Info, Link2, Loader2, X } from "lucide-react";
import { init, api } from "./wasm/index.js";
import { Button } from "./components/Button";
import { HelpPopover } from "./components/HelpPopover";

const FRAME = "mx-auto w-full max-w-[68rem] px-4 sm:px-6 md:mx-auto";
const CARD = "rounded-xl border border-gray-300 bg-white p-4 shadow-sm sm:p-5";

const JURISDICTIONS = [
  ["", "Automatic"],
  ["au", "Australia"],
  ["bd", "Bangladesh"],
  ["ca", "Canada"],
  ["carib", "Caribbean"],
  ["hk", "Hong Kong"],
  ["in", "India"],
  ["int", "International"],
  ["ie", "Ireland"],
  ["ke", "Kenya"],
  ["mw", "Malawi"],
  ["my", "Malaysia"],
  ["nz", "New Zealand"],
  ["ng", "Nigeria"],
  ["uk-ni", "Northern Ireland"],
  ["ph", "Philippines"],
  ["uk-sc", "Scotland"],
  ["sg", "Singapore"],
  ["za", "South Africa"],
  ["lk", "Sri Lanka"],
  ["tz", "Tanzania"],
  ["uk", "United Kingdom"],
  ["us", "United States"],
  ["vu", "Vanuatu"],
] as const;

const STYLES = [
  ["", "As written"],
  ["mcgill", "McGill (Canada)"],
  ["coal", "COAL (Canada)"],
  ["bluebook", "Bluebook (US)"],
  ["oscola", "OSCOLA (UK / Ireland)"],
  ["aglc", "AGLC4 (Australia)"],
  ["nzlsg", "NZLSG (New Zealand)"],
  ["sal", "SAL (Singapore)"],
  ["salj", "SALJ (South Africa)"],
  ["ili", "ILI (India)"],
  ["pulp", "PULP (Africa)"],
] as const;

const GROUPS: Record<string, string[]> = {
  Cases: ["case"],
  Legislation: ["statute", "regulation", "constitution", "court_rule", "bill"],
  "Treaties and public documents": ["treaty", "debate", "parliamentary_paper", "government_document"],
  "Secondary sources": ["journal", "book", "book_chapter", "webpage"],
  Other: ["unknown"],
};

type Citation = {
  index: number;
  authority: string;
  span: { start: number; end: number; text: string };
  parallelGroup?: number;
};

type Reading = {
  representative?: number;
  name?: string;
  citation?: string;
  historyOf?: number;
};

type AuthorityRow = {
  kind: string;
  title: string;
  detail: string;
  history: string;
  mentions: number;
  parallels: number;
  url?: string;
};

type ExtractionResult = {
  rows: AuthorityRow[];
  citationCount: number;
  ms: number;
};

function extractAuthorities(text: string, jurisdiction: string, style: string): ExtractionResult {
  const t0 = performance.now();
  const { citations, authorities } = api.extract(text, {
    resolve: true,
    jurisdictionPriority: jurisdiction ? [jurisdiction] : [],
  }) as { citations: Citation[]; authorities: number[][] };
  const readings = api.authorities({ citations, authorities }) as Reading[];
  const byIndex = new Map(citations.map((c) => [c.index, c]));

  const rows: AuthorityRow[] = [];
  for (let i = 0; i < readings.length; i++) {
    const reading = readings[i];
    // Groups with no full citation (unresolved ibid, supra, short forms, bare pinpoints) are not authorities.
    if (reading.representative === undefined) continue;
    const citation = byIndex.get(reading.representative);
    if (!citation) continue;
    const members = authorities[i]
      .map((idx) => byIndex.get(idx))
      .filter((c): c is Citation => Boolean(c));
    const kind =
      Object.keys(GROUPS).find((key) => GROUPS[key].includes(citation.authority)) ?? "Other";
    const mentions = new Set(members.map((c) => c.parallelGroup ?? `single-${c.index}`)).size;

    let url: string | undefined;
    for (const member of new Set([citation, ...members])) {
      const found = (api.url({ citation: member }) as { urls: { url?: string }[] }).urls.find(
        (item) => item.url && /^https?:\/\//i.test(item.url),
      )?.url;
      if (found) {
        url = found;
        break;
      }
    }

    const formatted = style
      ? (api.format({ citation, style }) as { citations: { formatted?: string }[] }).citations[0]
          ?.formatted
      : undefined;
    const core = reading.citation || citation.span.text;
    const name = reading.name && reading.name !== core ? reading.name : "";
    const title = formatted || name || core;
    const detail = !formatted && name ? core : "";
    const parent =
      reading.historyOf !== undefined && readings[reading.historyOf]?.representative !== undefined
        ? readings[reading.historyOf]
        : undefined;
    const history = parent
      ? `Subsequent history of ${parent.citation || parent.name || ""}`
      : "";

    rows.push({
      kind,
      title,
      detail,
      history,
      mentions,
      parallels: Math.max(0, members.length - mentions),
      url,
    });
  }

  const ordered = Object.keys(GROUPS).flatMap((kind) => rows.filter((row) => row.kind === kind));
  return {
    rows: ordered,
    citationCount: citations.length,
    ms: Math.max(0.1, performance.now() - t0),
  };
}

const sheetValue = (value: string) => (/^[=+@-]/.test(value) ? `'${value}` : value);

function toExportMatrix(rows: AuthorityRow[]): string[][] {
  const data = [["Type", "Authority", "Mentions", "Parallels", "Source"]];
  for (const row of rows) {
    const label = [row.title, row.detail, row.history].filter(Boolean).join(", ");
    data.push(
      [row.kind, label, String(row.mentions), String(row.parallels), row.url || ""].map((v) =>
        v.replace(/[\r\n\t]+/g, " ").trim(),
      ),
    );
  }
  return data;
}

async function copyRichTable(rows: AuthorityRow[]) {
  const data = toExportMatrix(rows);
  const table = document.createElement("table");
  table.setAttribute("border", "1");
  table.setAttribute("cellpadding", "5");
  data.forEach((values, rowIndex) => {
    const tr = table.insertRow();
    values.forEach((value, colIndex) => {
      const cell = document.createElement(rowIndex ? "td" : "th");
      tr.append(cell);
      if (rowIndex && colIndex === 4 && value) {
        const link = document.createElement("a");
        link.href = value;
        link.textContent = new URL(value).hostname;
        cell.append(link);
      } else {
        cell.textContent = value;
      }
    });
  });
  const tsv = data.map((row) => row.map(sheetValue).join("\t")).join("\r\n");
  await navigator.clipboard.write([
    new ClipboardItem({
      "text/html": new Blob([table.outerHTML], { type: "text/html" }),
      "text/plain": new Blob([tsv], { type: "text/plain" }),
    }),
  ]);
}

async function copyMarkdown(rows: AuthorityRow[]) {
  const data = toExportMatrix(rows);
  data.splice(1, 0, data[0].map(() => "---"));
  const escape = (v: string) => v.replace(/[\\|`*_[\]<>]/g, "\\$&");
  const text = data
    .map(
      (row) =>
        `| ${row
          .map((v, i) => (i === 4 && v.startsWith("http") ? `<${v.replaceAll("|", "%7C")}>` : escape(v)))
          .join(" | ")} |`,
    )
    .join("\n");
  await navigator.clipboard.writeText(text);
}

async function copyCsv(rows: AuthorityRow[]) {
  const data = toExportMatrix(rows);
  const quote = (v: string) => `"${sheetValue(v).replaceAll('"', '""')}"`;
  const text = data.map((row) => row.map(quote).join(",")).join("\r\n");
  await navigator.clipboard.writeText(text);
}

function AuthoritiesDemo() {
  const [ready, setReady] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [text, setText] = useState("");
  const [jurisdiction, setJurisdiction] = useState("");
  const [style, setStyle] = useState("");
  const [result, setResult] = useState<ExtractionResult | null>(null);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState("");

  useEffect(() => {
    let active = true;
    init()
      .then(() => {
        if (active) setReady(true);
      })
      .catch((err) => {
        if (active) {
          setLoadError(
            err instanceof Error ? err.message : "Could not load the WebAssembly citation engine.",
          );
        }
      });
    return () => {
      active = false;
    };
  }, []);

  const runExtract = (nextText = text, nextJur = jurisdiction, nextStyle = style) => {
    if (!ready) return;
    if (!nextText.trim()) {
      setResult(null);
      setError("");
      return;
    }
    try {
      setError("");
      setResult(extractAuthorities(nextText, nextJur, nextStyle));
    } catch (err) {
      setResult(null);
      setError(err instanceof Error ? err.message : "Could not extract authorities.");
    }
  };

  const handleCopy = async (kind: "table" | "markdown" | "csv") => {
    if (!result?.rows.length) return;
    try {
      if (kind === "table") await copyRichTable(result.rows);
      if (kind === "markdown") await copyMarkdown(result.rows);
      if (kind === "csv") await copyCsv(result.rows);
      setCopied(kind);
      setTimeout(() => setCopied((cur) => (cur === kind ? "" : cur)), 2000);
    } catch {
      setError("Copy failed. Allow clipboard access or select the table directly.");
    }
  };

  const grouped = result
    ? Object.keys(GROUPS)
        .map((kind) => ({ kind, rows: result.rows.filter((r) => r.kind === kind) }))
        .filter((g) => g.rows.length > 0)
    : [];

  return (
    <div className="authorities-workspace relative h-dvh overflow-y-auto bg-app-background [scrollbar-gutter:stable]">
      <header data-workspace-header className="shrink-0">
        <div
          className={`${FRAME} flex min-h-14 flex-row flex-wrap items-center justify-between gap-3 py-2 lg:min-h-[max(76px,4.625rem)] lg:flex-nowrap lg:gap-4 lg:pb-4 lg:pt-5.5`}
        >
          <h1 className="truncate text-2xl font-medium leading-tight text-gray-900">
            common-law-cite
          </h1>
          <a
            href="https://github.com/eliziff/common-law-cite"
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex h-9 items-center gap-1.5 rounded-md px-2.5 text-sm font-medium text-gray-700 hover:bg-gray-200/70 hover:text-gray-950"
          >
            GitHub
            <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
          </a>
        </div>
      </header>

      <main className={`${FRAME} space-y-4 pb-8 pt-2`}>
        <section className={CARD} aria-labelledby="extract-heading">
          <div className="flex items-center gap-3">
            <Link2 className="h-6 w-6 shrink-0 text-accent-700" aria-hidden="true" />
            <div className="min-w-0">
              <h2
                id="extract-heading"
                className="flex items-center gap-1 font-semibold text-gray-950"
              >
                Table of authorities
                <HelpPopover label="About the links" icon={Info}>
                  <span className="block">
                    Links are generated only where a deterministic public URL recipe is known:
                    Canada (CanLII, Justice Laws), US (CourtListener, Cornell LII U.S.C., eCFR), UK,
                    Scotland & Northern Ireland (Find Case Law, legislation.gov.uk, BAILII),
                    Australia (AustLII), New Zealand (NZLII), South Africa (SAFLII), Hong Kong
                    (HKLII, e-Legislation), Singapore (eLitigation), Ireland (BAILII, Irish Statute
                    Book), Vanuatu (PacLII), and EU (EUR-Lex).
                  </span>
                  <span className="mt-2 block">
                    Everything runs locally in WebAssembly. No text leaves your browser.
                  </span>
                </HelpPopover>
              </h2>
              <p className="text-sm text-gray-600">
                Paste a brief, judgment, or memo to build a copy-pastable list of authorities.
              </p>
            </div>
          </div>

          <div className="mt-4">
            <label htmlFor="brief-input" className="sr-only">
              Source text
            </label>
            <textarea
              id="brief-input"
              value={text}
              onChange={(event) => {
                setText(event.target.value);
                if (!event.target.value.trim()) {
                  setResult(null);
                  setError("");
                }
              }}
              spellCheck={false}
              rows={9}
              placeholder="Paste text here…"
              className="block w-full resize-y rounded-lg border border-gray-300 bg-white px-3 py-2.5 text-sm leading-relaxed text-gray-950 placeholder:text-gray-400 focus-visible:border-accent-600 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-600/25"
            />
          </div>

          <div className="mt-4 grid gap-3 sm:grid-cols-2 sm:max-w-lg">
            <label className="block text-[0.8125rem] font-medium text-gray-700">
              Jurisdiction priority
              <select
                value={jurisdiction}
                onChange={(event) => {
                  const next = event.target.value;
                  setJurisdiction(next);
                  if (result && text.trim()) runExtract(text, next, style);
                }}
                className="mt-1.5 block h-9 w-full rounded-md border border-gray-300 bg-white px-2.5 text-sm font-normal text-gray-950 focus-visible:border-accent-600 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-600/25"
              >
                {JURISDICTIONS.map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </select>
            </label>

            <label className="block text-[0.8125rem] font-medium text-gray-700">
              Citation format
              <select
                value={style}
                onChange={(event) => {
                  const next = event.target.value;
                  setStyle(next);
                  if (result && text.trim()) runExtract(text, jurisdiction, next);
                }}
                className="mt-1.5 block h-9 w-full rounded-md border border-gray-300 bg-white px-2.5 text-sm font-normal text-gray-950 focus-visible:border-accent-600 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent-600/25"
              >
                {STYLES.map(([value, label]) => (
                  <option key={value} value={value}>
                    {label}
                  </option>
                ))}
              </select>
            </label>
          </div>

          <div className="mt-5 flex flex-wrap items-center gap-2">
            <Button
              disabled={!ready || !text.trim()}
              onClick={() => runExtract(text, jurisdiction, style)}
            >
              {!ready ? <Loader2 className="motion-safe:animate-spin" /> : <Link2 />}
              {ready ? "Extract authorities" : "Loading engine…"}
            </Button>
            {text && (
              <Button
                variant="outline"
                onClick={() => {
                  setText("");
                  setResult(null);
                  setError("");
                }}
              >
                <X />
                Clear
              </Button>
            )}
            {result && (
              <p role="status" aria-live="polite" className="text-sm text-gray-600">
                {result.rows.length} {result.rows.length === 1 ? "authority" : "authorities"} ·{" "}
                {result.citationCount} {result.citationCount === 1 ? "citation" : "citations"} ·{" "}
                {result.ms < 10 ? result.ms.toFixed(1) : Math.round(result.ms)} ms
              </p>
            )}
          </div>

          {(loadError || error) && (
            <p role="alert" className="mt-3 text-sm text-red-700">
              {loadError || error}
            </p>
          )}
        </section>

        {result && (
          <section className={CARD} aria-labelledby="authorities-result">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div>
                <h2 id="authorities-result" className="font-semibold text-gray-950">
                  Authorities
                </h2>
                <p className="mt-0.5 text-sm text-gray-600">
                  {result.rows.length === 0
                    ? "No authorities found."
                    : `${result.rows.length} distinct ${result.rows.length === 1 ? "authority" : "authorities"}`}
                </p>
              </div>
              {result.rows.length > 0 && (
                <div className="flex flex-wrap items-center gap-2">
                  <Button onClick={() => handleCopy("table")}>
                    {copied === "table" ? <Check /> : <Copy />}
                    {copied === "table" ? "Copied" : "Copy table"}
                  </Button>
                  <Button variant="outline" onClick={() => handleCopy("markdown")}>
                    {copied === "markdown" ? <Check /> : <Copy />}
                    {copied === "markdown" ? "Copied" : "Markdown"}
                  </Button>
                  <Button variant="outline" onClick={() => handleCopy("csv")}>
                    {copied === "csv" ? <Check /> : <Copy />}
                    {copied === "csv" ? "Copied" : "CSV"}
                  </Button>
                </div>
              )}
            </div>

            {result.rows.length > 0 && (
              <div className="mt-4 overflow-x-auto rounded-lg border border-gray-200">
                <table className="w-full border-collapse text-left text-sm tabular-nums">
                  <thead>
                    <tr className="border-b border-gray-200 bg-gray-50 text-xs font-medium text-gray-600">
                      <th className="px-3 py-2.5">Authority</th>
                      <th className="px-3 py-2.5 text-right">Mentions</th>
                      <th className="px-3 py-2.5 text-right">Parallels</th>
                      <th className="px-3 py-2.5 text-right">Source</th>
                    </tr>
                  </thead>
                  {grouped.map((group) => (
                    <tbody key={group.kind}>
                      <tr className="border-b border-gray-200 bg-gray-50/70">
                        <th
                          scope="rowgroup"
                          colSpan={4}
                          className="px-3 py-1.5 text-xs font-semibold uppercase tracking-wide text-accent-700"
                        >
                          {group.kind}
                        </th>
                      </tr>
                      {group.rows.map((row, idx) => (
                        <tr
                          key={`${group.kind}-${idx}`}
                          className="border-b border-gray-200 last:border-b-0"
                        >
                          <td className="px-3 py-2.5 align-top text-gray-950">
                            <div className="font-medium">{row.title}</div>
                            {row.detail && (
                              <div className="mt-0.5 text-xs text-gray-600">{row.detail}</div>
                            )}
                            {row.history && (
                              <div className="mt-0.5 text-xs text-gray-500">{row.history}</div>
                            )}
                          </td>
                          <td className="px-3 py-2.5 text-right align-top text-gray-700">
                            {row.mentions}
                          </td>
                          <td className="px-3 py-2.5 text-right align-top text-gray-500">
                            {row.parallels || "—"}
                          </td>
                          <td className="px-3 py-2.5 text-right align-top">
                            {row.url ? (
                              <a
                                href={row.url}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="inline-flex items-center gap-1 text-xs font-medium text-accent-700 hover:underline"
                              >
                                {new URL(row.url).hostname.replace(/^www\./, "")}
                                <ExternalLink className="h-3 w-3" aria-hidden="true" />
                              </a>
                            ) : (
                              <span className="text-xs text-gray-400">—</span>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  ))}
                </table>
              </div>
            )}
          </section>
        )}
      </main>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<AuthoritiesDemo />);
