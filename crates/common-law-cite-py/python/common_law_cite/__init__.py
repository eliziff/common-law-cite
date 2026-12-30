"""Legal citation extraction, resolution and formatting for Canadian,
Commonwealth and US law.

Every method of the JSON API shared with the Rust crate, the CLI and the npm
package is a function here, under its name in snake case, returning the API's
response object; so all of them return the same data. A positional argument is
the request's ``text``; keyword arguments and ``options`` names are the API's in
snake case. A request with text reads its offsets as Python string indices
unless ``offset_unit`` says ``"byte"`` or ``"utf16"``.

>>> import common_law_cite
>>> [c["span"]["text"] for c in common_law_cite.extract("R v Jordan, 2016 SCC 27 at para 5")["citations"]]
['2016 SCC 27']
"""

from __future__ import annotations

import json
from typing import Any, Mapping, Optional

from ._native import __version__
from ._native import call as _native_call


class CommonLawCiteError(ValueError):
    """A failed call. ``code`` is one of ``unknown_method``, ``invalid_request``,
    ``invalid_offset`` or ``internal_error``."""

    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def call(method: str, request: Optional[Mapping[str, Any]] = None) -> Any:
    """Call any API method with a request object; returns the response object."""
    ok, payload = _native_call(method, json.dumps(request or {}))
    if not ok:
        error = json.loads(payload)
        raise CommonLawCiteError(error["code"], error["message"])
    return json.loads(payload)


# The methods whose offsets a request with text gives in its `offsetUnit`.
_OFFSETS = {"extract", "resolve", "splitSources", "keyForText", "format", "url", "annotate"}


def _camel(name: str) -> str:
    head, *rest = name.split("_")
    return head + "".join(word.capitalize() for word in rest)


def __getattr__(name: str):
    if name.startswith("_") or name == "eyecite":
        raise AttributeError(name)
    method = _camel(name)

    def function(text: Optional[str] = None, /, **request: Any) -> Any:
        body = {_camel(key): value for key, value in request.items()}
        if text is not None:
            body["text"] = text
        if isinstance(body.get("options"), Mapping):
            body["options"] = {_camel(key): value for key, value in body["options"].items()}
        if method in _OFFSETS and "text" in body:
            body.setdefault("offsetUnit", "char")
        return call(method, body)

    function.__name__ = function.__qualname__ = name
    return function


from . import eyecite  # noqa: E402,F401  (keep submodule out of __getattr__)
