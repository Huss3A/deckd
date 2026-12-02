# Push main and create the GitHub release for the version in Cargo.toml, only when signed in as the owner.
# Run from the repo root after the zip is in target\:   powershell -ExecutionPolicy Bypass -File tools\release.ps1
$owner = "Huss3A"
$repo  = "deckd"

if ((gh api user --jq .login) -ne $owner) { "Not signed in as $owner (run: gh auth login)"; exit 1 }

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$zip   = "target\deckd-v$version-windows-x64.zip"
$notes = "target\release-notes-v$version.md"
if (-not (Test-Path $zip) -or -not (Test-Path $notes)) { "Missing $zip or $notes"; exit 1 }

git push origin main
if ($LASTEXITCODE -ne 0) { "Push failed"; exit 1 }

gh release create "v$version" $zip -R "$owner/$repo" --target (git rev-parse HEAD) --title "deckd $version" --notes-file $notes
