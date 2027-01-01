from typing import Optional

__version__: str

def call(method: str, request_json: str) -> tuple[bool, str]:
    """Dispatch one JSON API call; ``(True, response)`` or ``(False, error)``."""

class Citator:
    @staticmethod
    def open(path: str) -> "Citator": ...
    @staticmethod
    def build_json(
        docs_json: str,
        output_path: str,
        threads: int = 0,
        resolve: bool = True,
        cases_only: bool = False,
    ) -> str: ...
    @staticmethod
    def build_from_paths(
        paths: list[str],
        output_path: str,
        jsonl: bool = False,
        threads: int = 0,
        resolve: bool = True,
        cases_only: bool = False,
    ) -> str: ...
    def noteup_json(self, citation: str, query_json: str) -> str: ...
    def metrics_json(self, citation: str, include_parallels: bool = True) -> str: ...
    def parallels(self, citation: str) -> list[str]: ...
    def co_cited_json(
        self, citation: str, authority: Optional[str] = None, limit: int = 20
    ) -> str: ...
    def top_authorities_json(
        self, authority: Optional[str] = None, limit: int = 25
    ) -> str: ...
    def doc_citations_json(self, doc_id: str) -> str: ...
    def stats_json(self) -> str: ...

def discover_aliases_json(
    docs_json: str,
    min_docs: int = 2,
    require_non_ocr: bool = True,
    require_journal_agreement: bool = False,
    kept_apart: Optional[list[tuple[str, str]]] = None,
    threads: int = 0,
) -> str: ...
def discover_aliases_from_paths(
    paths: list[str],
    jsonl: bool = False,
    min_docs: int = 2,
    require_non_ocr: bool = True,
    require_journal_agreement: bool = False,
    kept_apart_path: Optional[str] = None,
    threads: int = 0,
) -> str: ...
def harvest_extents_json(
    docs_json: str,
    mode: str = "commonwealth",
    min_citers: int = 2,
    threads: int = 0,
) -> str: ...
def harvest_extents_from_paths(
    paths: list[str],
    jsonl: bool = False,
    mode: str = "commonwealth",
    min_citers: int = 2,
    threads: int = 0,
) -> str: ...
