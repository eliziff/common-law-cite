import { init, api } from "./wasm/index.js";

const samples = [
  `The applicant seeks to exclude the evidence from the search. In R v Grant, 2009 SCC 32 at para 71, the Court set out three factors that guide this inquiry.

In R v Harrison, 2009 SCC 34 at para 22, the Court considered a similar roadside stop. The officer here also lacked grounds to detain the driver. See R v Mann, 2004 SCC 52 at para 34.

The search of the phone raises a separate issue under the Canadian Charter of Rights and Freedoms. In R v Fearon, 2014 SCC 77 at para 83, the Court set limits on such searches.

The Crown relies on the Criminal Code, RSC 1985, c C-46, s 495. Applying R v Grant, 2009 SCC 32, the evidence should be excluded.`,

  `The warrant did not authorize a search of the phone. See Riley v. California, 573 U.S. 373, 134 S. Ct. 2473 (2014). The same privacy concerns arise when police obtain location data. Carpenter v. United States, 585 U.S. 296 (2018).

The plaintiff seeks damages under 42 U.S.C. § 1983. The city disputes whether an official policy caused the violation. See Monell v. Department of Social Services, 436 U.S. 658 (1978).`,

  `The claimant challenges the scale of the court fees. In R (UNISON) v Lord Chancellor [2017] UKSC 51, the Court considered whether the fees prevented access to justice.

The claimant also relies on the Human Rights Act 1998. On proportionality, see Bank Mellat v HM Treasury [2013] UKSC 39 at [20].`
];

const $ = selector => document.querySelector(selector);
const brief = $("#brief");
const marks = $("#marks");
const table = $("table");
const status = $("#status");
const options = $("#options");
const formats = $("#formats");
const buttons = document.querySelectorAll(".samples button");
const groups = {
  Cases: ["case"],
  Legislation: ["statute", "regulation", "constitution", "court_rule", "bill"],
  "Treaties and public documents": ["treaty", "debate", "parliamentary_paper", "government_document"],
  "Secondary sources": ["journal", "book", "book_chapter", "webpage"],
  Other: ["unknown"]
};

function extract(text) {
  const jurisdiction = $("#jurisdiction").value;
  const style = $("#style").value;
  const { citations, authorities } = api.extract(text, {
    resolve: true, jurisdictionPriority: jurisdiction ? [jurisdiction] : []
  });
  const readings = api.authorities({ citations, authorities });
  const byIndex = new Map(citations.map(c => [c.index, c]));
  highlight(text, citations);
  const rows = readings.map((reading, i) => {
    const members = authorities[i].map(index => byIndex.get(index));
    const citation = byIndex.get(reading.representative) ?? members[0];
    const kind = Object.keys(groups).find(key => groups[key].includes(citation.authority)) ?? "Other";
    const mentions = new Set(members.map(c => c.parallelGroup ?? `single-${c.index}`)).size;
    let url;
    for (const member of new Set([citation, ...members])) {
      url = api.url({ citation: member }).urls.find(item => /^https?:\/\//i.test(item.url))?.url;
      if (url) break;
    }
    const formatted = style && api.format({ citation, style }).citations[0]?.formatted;
    const core = reading.citation || citation.span.text;
    const name = reading.name !== core && reading.name;
    const title = formatted || name || core;
    const detail = !formatted && name ? core : "";
    const parent = readings[reading.historyOf];
    const history = parent ? "Subsequent history of " + (parent.citation || parent.name || byIndex.get(authorities[reading.historyOf][0]).span.text) : "";
    return { kind, title, detail, history, mentions, parallels: members.length - mentions, url };
  });
  return Object.keys(groups).flatMap(kind => rows.filter(row => row.kind === kind));
}

function highlight(text, citations) {
  let end = 0;
  for (const { span } of citations) {
    if (span.start < end) continue;
    const mark = document.createElement("mark");
    mark.textContent = span.text;
    marks.append(text.slice(end, span.start), mark);
    end = span.end;
  }
  marks.append(text.slice(end) + (text.endsWith("\n") ? " " : ""));
  marks.scrollTop = brief.scrollTop;
}
brief.onscroll = () => { marks.scrollTop = brief.scrollTop; };

function render(rows) {
  let body, previous;
  for (const {kind, title, detail, history, mentions, parallels, url} of rows) {
    if (kind !== previous) {
      previous = kind;
      body = table.createTBody();
      const heading = document.createElement("th");
      heading.scope = "rowgroup";
      heading.colSpan = 4;
      heading.textContent = kind;
      body.insertRow().append(heading);
    }
    const row = body.insertRow();
    const cell = row.insertCell();
    cell.textContent = title;
    for (const line of [detail, history]) {
      if (line) cell.appendChild(document.createElement("small")).textContent = line;
    }
    row.insertCell().textContent = mentions;
    row.insertCell().textContent = parallels || "—";
    const source = row.insertCell();
    if (url) {
      const link = document.createElement("a");
      link.href = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.title = "Open " + title + " on " + new URL(url).hostname;
      link.setAttribute("aria-label", link.title);
      link.innerHTML = '<svg aria-hidden="true"><use href="#arrow"/></svg>';
      source.append(link);
    }
  }
}

let ready = false;
let sample = -1;
let timer;
let rows = [];
function update() {
  clearTimeout(timer);
  const text = brief.value;
  buttons.forEach((button, i) => button.setAttribute("aria-pressed", i === sample));
  const words = text.trim() ? text.trim().split(/\s+/).length : 0;
  $("#words").textContent = words.toLocaleString() + (words === 1 ? " word" : " words");
  $("#reset").disabled = !text;
  marks.replaceChildren();
  table.querySelectorAll("tbody").forEach(body => body.remove());
  table.hidden = $("#rich").disabled = options.disabled = true;
  $("#total").textContent = "";
  toggle(false);
  if (!ready) return;
  status.textContent = words ? "Finding authorities…" : "Paste text or choose a sample to see authorities.";
  if (!words) return;
  timer = setTimeout(() => {
    try {
      rows = extract(text);
      render(rows);
      $("#total").textContent = rows.length;
      status.textContent = rows.length ? "" : "No authorities found.";
      table.hidden = $("#rich").disabled = options.disabled = !rows.length;
    } catch (error) {
      status.textContent = "Could not extract authorities. " + error.message;
    }
  }, sample < 0 ? 160 : 0);
}

function loadSample(i) {
  sample = i;
  brief.value = samples[i] ?? "";
  brief.scrollTop = 0;
  update();
}
buttons.forEach((button, i) => button.onclick = () => loadSample(i));
$("#reset").onclick = () => { loadSample(-1); brief.focus(); };
brief.onpaste = () => { if (sample >= 0) brief.select(); };
brief.oninput = () => { sample = -1; update(); };
$("#jurisdiction").onchange = $("#style").onchange = update;

function toggle(open) {
  formats.hidden = !open;
  options.setAttribute("aria-expanded", open);
}
options.onclick = () => toggle(formats.hidden);
document.addEventListener("click", event => {
  if (!event.target.closest(".actions")) toggle(false);
});
document.addEventListener("keydown", event => {
  if (event.key === "Escape" && !formats.hidden) {
    toggle(false);
    options.focus();
  }
});

function exportTable() {
  const data = [["Type", "Authority", "Mentions", "Parallels", "Source"]];
  for (const row of rows) {
    const label = [row.title, row.detail, row.history].filter(Boolean).join(", ");
    data.push([row.kind, label, row.mentions, row.parallels, row.url || ""].map(value =>
      String(value).replace(/[\r\n\t]+/g, " ").trim()));
  }
  return data;
}

function richCopy(data) {
  const html = document.createElement("table");
  html.setAttribute("border", "1");
  html.setAttribute("cellpadding", "5");
  data.forEach((values, index) => {
    const row = html.insertRow();
    values.forEach((value, column) => {
      const cell = document.createElement(index ? "td" : "th");
      row.append(cell);
      if (index && column === 4 && value) {
        const link = document.createElement("a");
        link.href = value;
        link.textContent = link.hostname;
        cell.append(link);
      } else cell.textContent = value;
    });
  });
  const tsv = data.map(row => row.map(sheetValue).join("\t")).join("\r\n");
  return navigator.clipboard.write([new ClipboardItem({
    "text/html": new Blob([html.outerHTML], {type: "text/html"}),
    "text/plain": new Blob([tsv], {type: "text/plain"})
  })]);
}

// Keep pasted text from becoming a spreadsheet formula.
const sheetValue = value => /^[=+@-]/.test(value) ? "'" + value : value;

let feedbackTimer;
async function copy(format) {
  toggle(false);
  const data = exportTable();
  const feedback = $("#feedback");
  clearTimeout(feedbackTimer);
  try {
    if (format === "Table") await richCopy(data);
    if (format === "CSV") {
      const quote = value => '"' + sheetValue(value).replaceAll('"', '""') + '"';
      await navigator.clipboard.writeText(data.map(row => row.map(quote).join(",")).join("\r\n"));
    }
    if (format === "Markdown") {
      data.splice(1, 0, data[0].map(() => "---"));
      const escape = value => value.replace(/[\\|`*_[\]<>]/g, "\\$&");
      const line = row => row.map((value, i) =>
        i === 4 && value.startsWith("http") ? "<" + value.replaceAll("|", "%7C") + ">" : escape(value));
      await navigator.clipboard.writeText(data.map(row => "| " + line(row).join(" | ") + " |").join("\n"));
    }
    feedback.textContent = format + " copied";
  } catch {
    feedback.textContent = "Copy failed. Allow clipboard access or select the table to copy it.";
  }
  feedbackTimer = setTimeout(() => feedback.textContent = "", 3000);
}
$("#rich").onclick = () => copy("Table");
$("#markdown").onclick = () => copy("Markdown");
$("#csv").onclick = () => copy("CSV");

loadSample(0);
try {
  await init();
  ready = true;
  update();
} catch {
  status.textContent = "Citation engine could not load. Reload the page to try again.";
}
