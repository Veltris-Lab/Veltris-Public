# Build the release binaries and write the receipt the packager requires.
#
# The receipt exists because a file timestamp is not evidence. Measured on
# 2026-12-16: staging an older commit's artifacts and running `touch` on them made
# the packager exit 0 and attest the current HEAD, while the packaged node.exe was
# demonstrably the earlier build's. Only a digest recorded by the build itself ties
# the bytes to the build event.
#
# Cargo's own exit status and diagnostics are preserved: this script does not
# interpret them, it records the status and stops when it is nonzero.
param(
  [string]$ReleaseDir = "target/release",
  [string]$Out        = "build-receipt.json",
  [string[]]$Features = @()
)
$ErrorActionPreference = "Stop"

$commit = (& git rev-parse --short HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($commit)) {
  throw "source identity could not be established; refusing to write a receipt"
}
$dirty = (& git status --porcelain --untracked-files=no)
if ($dirty) { throw "working tree has uncommitted changes; the receipt would name a commit that does not describe the build" }

$featArgs = @()
if ($Features.Count -gt 0) { $featArgs = @("--features", ($Features -join ",")) }

& cargo build --offline --locked --release @featArgs
$cargoExit = $LASTEXITCODE
if ($cargoExit -ne 0) {
  # Still write the receipt, recording the failure. The packager refuses on a
  # nonzero exit, which is stronger than the receipt simply being absent: an
  # absent receipt looks like an oversight, a failed one is a statement.
  @{ commit = $commit; cargo_exit = $cargoExit; profile = "release"
     target = "windows-x86_64"; features = $Features; artifacts = @() } |
    ConvertTo-Json -Depth 4 | Out-File -FilePath $Out -Encoding utf8
  throw "cargo build failed with exit $cargoExit; receipt records the failure"
}

$artifacts = @()
foreach ($f in Get-ChildItem -Path $ReleaseDir -Filter *.exe -File) {
  $artifacts += @{ name = $f.Name; sha256 = (Get-FileHash -Algorithm SHA256 -Path $f.FullName).Hash.ToLower() }
}

@{ commit = $commit; cargo_exit = 0; profile = "release"; target = "windows-x86_64"
   features = $Features; built_at = [int64](Get-Date -UFormat %s); artifacts = $artifacts } |
  ConvertTo-Json -Depth 4 | Out-File -FilePath $Out -Encoding utf8

"wrote $Out : commit $commit, $($artifacts.Count) artifacts, cargo exit 0"
