// Shared JS surface over the wasm `call(method, requestJson)` export. The engine validates every request (unknown
// keys are errors) and reads extraction options at the top level. Offsets default to UTF-16 code units, i.e.
// JavaScript string indices.

export class LegalCitationsError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "LegalCitationsError";
    this.code = code;
  }
}

export function makeApi(getRawCall) {
  function call(method, request = {}) {
    let response;
    try {
      response = getRawCall()(method, JSON.stringify(request));
    } catch (error) {
      let parsed;
      try {
        parsed = JSON.parse(error.message);
      } catch {
        throw error;
      }
      throw new LegalCitationsError(parsed.code, parsed.message);
    }
    return JSON.parse(response);
  }

  const citationOrText = (input) => typeof input === "string" ? { text: input, offsetUnit: "utf16" } : { citation: input };

  return {
    call,
    resolve: (citations, options = {}) => call("resolve", { citations, ...options }),
    extract: (text, options = {}) => call("extract", { text, offsetUnit: "utf16", ...options }).citations,
    key: (citation) => call("key", { citation }).key,
    keyForText: (text, options = {}) => call("keyForText", { text, offsetUnit: "utf16", ...options }),
    format: (input, options = {}) => call("format", { ...citationOrText(input), ...options }).citations,
    formatPinpoint: (kind, locators, options = {}) => call("format", { pinpoint: { kind, locators }, ...options }).pinpoint,
    url: (input, options = {}) => call("url", { ...citationOrText(input), ...options }).urls,
    annotate: (text, options = {}) => call("annotate", { text, offsetUnit: "utf16", ...options }).text,
    clean: (text, steps) => call("clean", { text, steps }).text,
    registry: (table, surface) => call("registry", { ...(table === undefined ? {} : { table }),
      ...(surface === undefined ? {} : { surface }) }),
    hasCitation: (text) => call("hasCitation", { text }).hasCitation,
    version: () => call("version"),
  };
}
