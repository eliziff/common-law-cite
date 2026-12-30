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

from ._native import Citator as _NativeCitator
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


class Citator:
    """Fast, zero-dependency citator index over a corpus of legal documents."""

    def __init__(self, _native: _NativeCitator):
        self._native = _native

    @classmethod
    def open(cls, path: str) -> "Citator":
        return cls(_NativeCitator.open(str(path)))

    @classmethod
    def build(
        cls,
        docs: Any,
        output_path: str,
        *,
        threads: int = 0,
        resolve: bool = True,
        cases_only: bool = False,
    ) -> tuple["Citator", dict[str, Any]]:
        payload = [
            {_camel(k): v for k, v in d.items()} for d in docs
        ]
        stats = json.loads(
            _NativeCitator.build_json(
                json.dumps(payload), str(output_path), threads, resolve, cases_only
            )
        )
        return cls.open(output_path), stats

    @classmethod
    def build_from_paths(
        cls,
        paths: list[str] | str,
        output_path: str,
        *,
        jsonl: bool = False,
        threads: int = 0,
        resolve: bool = True,
        cases_only: bool = False,
    ) -> tuple["Citator", dict[str, Any]]:
        path_list = [str(paths)] if isinstance(paths, (str, bytes)) else [str(p) for p in paths]
        stats = json.loads(
            _NativeCitator.build_from_paths(
                path_list, str(output_path), jsonl, threads, resolve, cases_only
            )
        )
        return cls.open(output_path), stats

    def noteup(self, citation: str, **query: Any) -> dict[str, Any]:
        body = {_camel(k): v for k, v in query.items()}
        return json.loads(self._native.noteup_json(citation, json.dumps(body)))

    def metrics(self, citation: str, *, include_parallels: bool = True) -> Optional[dict[str, Any]]:
        return json.loads(self._native.metrics_json(citation, include_parallels))

    def parallels(self, citation: str) -> list[str]:
        return self._native.parallels(citation)

    def co_cited(
        self, citation: str, *, authority: Optional[str] = None, limit: int = 20
    ) -> list[dict[str, Any]]:
        return json.loads(self._native.co_cited_json(citation, authority, limit))

    def top_authorities(
        self, *, authority: Optional[str] = None, limit: int = 25
    ) -> list[dict[str, Any]]:
        return json.loads(self._native.top_authorities_json(authority, limit))

    def doc_citations(self, doc_id: str) -> Optional[list[dict[str, Any]]]:
        return json.loads(self._native.doc_citations_json(doc_id))

    def stats(self) -> dict[str, Any]:
        return json.loads(self._native.stats_json())


from . import eyecite  # noqa: E402,F401  (keep submodule out of __getattr__)
