param(
    [Parameter(Position = 0)]
    [ValidateSet("check", "bench")]
    [string]$Task = "check",
    [Parameter(Position = 1)]
    [string]$Suite = "us"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
Push-Location $repo
try {
    if ($Task -eq "check") {
        cargo clippy -p legal-grammar -p legal-citations -p legal-citations-cli --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        cargo test -p legal-grammar
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        cargo test -p legal-citations
        exit $LASTEXITCODE
    }

    $pub = Join-Path $repo "benchmarks/public"
    $jur = $Suite -replace "_.*$", ""
    $gold = Join-Path $pub "gold/version2/$jur.jsonl"
    $man = Join-Path $pub "manifests/$jur.jsonl"

    $args = @("score", "--gold", $gold, "--manifest", $man, "--corpus-root", $pub, "--dump-errors")
    if ($jur -eq "us") {
        $usCache = Join-Path $env:LOCALAPPDATA "OpenLegalData/eyecite_cache"
        $best = Get-ChildItem $usCache -Filter "*.json" -ErrorAction SilentlyContinue |
            Sort-Object Length -Descending | Select-Object -First 1 -ExpandProperty FullName
        if ($best) { $args += @("--eyecite-cache", $best) }
    }
    & (Join-Path $repo "target/release/gold-packets.exe") @args
} finally {
    Pop-Location
}
