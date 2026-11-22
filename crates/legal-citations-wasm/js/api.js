// The JSON API over the wasm `call(method, requestJson)` export: `call(method, request)`, and `api`, whose every
// property is the method of that name (`api.extract("R v Jordan, 2016 SCC 27")`, `api.keyForText({ text, options })`)
// returning its response. A string argument is the request's `text`, and a request with text reads its offsets as
// JavaScript string indices (UTF-16 code units) unless its `offsetUnit` says otherwise.

export class LegalCitationsError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "LegalCitationsError";
    this.code = code;
  }
}

// The methods whose offsets a request with text gives in its `offsetUnit`.
const OFFSETS = new Set(["extract", "resolve", "splitSources", "keyForText", "format", "url", "annotate"]);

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
  const api = new Proxy({}, {
    get: (_, method) => typeof method !== "string" ? undefined : (text, request = {}) => {
      const body = typeof text === "string" ? { ...request, text } : { ...(text ?? {}) };
      if (OFFSETS.has(method) && "text" in body) body.offsetUnit ??= "utf16";
      return call(method, body);
    },
  });
  return { call, api };
}
