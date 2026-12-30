"""The CLI's JSON Lines batch protocol over the installed Python binding, so the conformance runner holds it to the cases:

    CONFORMANCE_BATCH="python conformance/batch.py" cargo test -p common-law-cite-cli --test conformance

Each `{"id", "method", "request"}` line in is answered by one `{"id", "result"}` or `{"id", "error"}` line out.
"""
import json
import sys

import common_law_cite

for line in sys.stdin:
    if not line.strip():
        continue
    call = json.loads(line)
    try:
        answer = {"id": call.get("id"), "result": common_law_cite.call(call["method"], call.get("request") or {})}
    except common_law_cite.CommonLawCiteError as error:
        answer = {"id": call.get("id"), "error": {"code": error.code, "message": str(error)}}
    print(json.dumps(answer, ensure_ascii=False), flush=True)
