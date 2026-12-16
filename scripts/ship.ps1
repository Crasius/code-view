# Step 2 of rule `rust`, Ship: stop the running instances, wait until they are gone, copy the
# release build to dist/ and start it without taking the focus. A copy right after a kill fails
# while Windows still holds the file, so each process is waited for before the copy.
# -Release vX.Y.Z ships GitHub's attested windows-x64 build of that release instead of the local
# one: it downloads the archive and the bundle into a new folder under tmp/ship/, checks both the
# archive and the CodeView.exe inside it with `gh attestation verify` (docs/release.md, Verify a
# download; the commit comes from the local tag, not from GitHub), and ships that CodeView.exe.
# -DryRun stops before the running instances are touched.
# Usage: pwsh -NoProfile -File scripts/ship.ps1 [-Release vX.Y.Z] [-DryRun]
param(
    [ValidatePattern('^v\d+\.\d+\.\d+$')][string]$Release,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$built = Join-Path $root 'target\release\CodeView.exe'
$shipped = Join-Path $root 'dist\CodeView.exe'

if ($Release) {
    $repo = 'Crasius/code-view'
    $version = $Release.Substring(1)
    $commit = git -C $root rev-parse --verify --quiet "refs/tags/$Release^{commit}"
    if ($LASTEXITCODE -ne 0) {
        git -C $root fetch --quiet origin "refs/tags/${Release}:refs/tags/$Release"
        if ($LASTEXITCODE -ne 0) { throw "tag $Release is neither local nor on origin" }
        $commit = git -C $root rev-parse --verify "refs/tags/$Release^{commit}"
        if ($LASTEXITCODE -ne 0) { throw "tag $Release names no commit" }
    }
    $work = Join-Path $root "tmp\ship\$Release-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
    $download = Join-Path $work 'download'
    $extracted = Join-Path $work 'extracted'
    New-Item -ItemType Directory -Force $download, $extracted | Out-Null
    $archive = "CodeView-$version-windows-x64.zip"
    $bundle = Join-Path $download "CodeView-$version.sigstore.json"
    gh release download $Release --repo $repo --dir $download --pattern $archive --pattern "CodeView-$version.sigstore.json"
    if ($LASTEXITCODE -ne 0) { throw "gh release download $Release failed" }
    $verify = @('--repo', $repo, '--bundle', $bundle,
        '--signer-workflow', "$repo/.github/workflows/release.yml",
        '--source-ref', "refs/tags/$Release", '--source-digest', $commit)
    gh attestation verify (Join-Path $download $archive) @verify
    if ($LASTEXITCODE -ne 0) { throw "$archive is no subject of the $Release attestation for commit $commit" }
    Expand-Archive -LiteralPath (Join-Path $download $archive) -DestinationPath $extracted
    $exes = @(Get-ChildItem -LiteralPath $extracted -Recurse -File -Filter 'CodeView.exe')
    if ($exes.Count -ne 1) { throw "$archive holds $($exes.Count) CodeView.exe files, expected 1" }
    $built = $exes[0].FullName
    gh attestation verify $built @verify
    if ($LASTEXITCODE -ne 0) { throw "CodeView.exe of $archive is no subject of the $Release attestation" }
}
if ($DryRun) {
    "dry run: would ship $built ($((Get-FileHash $built).Hash))"
    return
}

$running = @(Get-Process -Name CodeView -ErrorAction SilentlyContinue)
foreach ($process in $running) {
    $process.Kill()
    if (-not $process.WaitForExit(15000)) { throw "CodeView $($process.Id) did not exit within 15 s" }
}
New-Item -ItemType Directory -Force (Split-Path $shipped) | Out-Null
Copy-Item -LiteralPath $built -Destination $shipped -Force
$same = (Get-FileHash $built).Hash -eq (Get-FileHash $shipped).Hash
& pwsh -NoProfile -File (Join-Path $root 'scripts\start-background.ps1') -Exe $shipped
"stopped=$($running.Count) copied=$same built=$((Get-Item $built).LastWriteTime.ToString('HH:mm:ss'))$(if ($Release) { " release=$Release" })"
