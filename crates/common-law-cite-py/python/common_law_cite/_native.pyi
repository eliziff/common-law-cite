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
