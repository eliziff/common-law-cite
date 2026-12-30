// The CLI's JSON Lines batch protocol over the npm package (its WebAssembly build), so the conformance runner holds it to
// the cases:
//
//   crates/common-law-cite-wasm/build.sh
//   CONFORMANCE_BATCH="node conformance/batch.mjs" cargo test -p common-law-cite-cli --test conformance
//
// Each {"id", "method", "request"} line in is answered by one {"id", "result"} or {"id", "error"} line out. A path argument
// names another package entry than the checkout's node.js.
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const lc = await import(process.argv[2] ? pathToFileURL(process.argv[2]).href : new URL("../crates/common-law-cite-wasm/js/node.js", import.meta.url).href);
for await (const line of createInterface({ input: process.stdin })) {
  if (!line.trim()) continue;
  const call = JSON.parse(line);
  let answer;
  try {
    answer = { id: call.id ?? null, result: lc.call(call.method, call.request ?? {}) };
  } catch (error) {
    if (!(error instanceof lc.CommonLawCiteError)) throw error;
    answer = { id: call.id ?? null, error: { code: error.code, message: error.message } };
  }
  process.stdout.write(JSON.stringify(answer) + "\n");
}
