"""The CLI's JSON Lines batch protocol over the installed Python binding, so the conformance runner holds it to the cases:

    CONFORMANCE_BATCH="python conformance/batch.py" cargo test -p legal-citations-cli --test conformance

Each `{"id", "method", "request"}` line in is answered by one `{"id", "result"}` or `{"id", "error"}` line out.
"""
import json
import sys

import legal_citations

for line in sys.stdin:
    if not line.strip():
        continue
    call = json.loads(line)
    try:
        answer = {"id": call.get("id"), "result": legal_citations.call(call["method"], call.get("request") or {})}
    except legal_citations.LegalCitationsError as error:
        answer = {"id": call.get("id"), "error": {"code": error.code, "message": str(error)}}
    print(json.dumps(answer, ensure_ascii=False), flush=True)
