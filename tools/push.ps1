# Merge the current branch into main and push it, only when signed in as the owner.
# Run:   powershell -ExecutionPolicy Bypass -File tools\push.ps1
$owner = "Huss3A"
Set-Location (Split-Path $PSScriptRoot)

function Stop-Push($why) { Write-Host $why -ForegroundColor Red; exit 1 }

if ((gh api user --jq .login) -ne $owner) { Stop-Push "Not signed in as $owner (run: gh auth login)" }
if (git status --porcelain) { Stop-Push "There are uncommitted changes; commit or discard them first." }

$branch = git branch --show-current
git fetch origin
if ($LASTEXITCODE -ne 0) { Stop-Push "Could not fetch from GitHub." }

# Every commit about to be published must be the owner's alone.
$others = git log "origin/main..$branch" --format="%an%n%cn" | Where-Object { $_ -ne $owner }
$trailers = git log "origin/main..$branch" --format="%B" | Select-String -Pattern "^Co-authored-by:"
if ($others -or $trailers) { Stop-Push "A new commit has another author or a co-author line; not pushing." }

if ($branch -ne "main") {
    git switch main
    if ($LASTEXITCODE -ne 0) { Stop-Push "Could not switch to main." }
    git merge --ff-only origin/main
    if ($LASTEXITCODE -ne 0) { Stop-Push "Local main and GitHub have diverged." }
    git merge --ff-only $branch
    if ($LASTEXITCODE -ne 0) { Stop-Push "$branch is behind main; rebase it first." }
}

git push origin main
if ($LASTEXITCODE -ne 0) { Stop-Push "Push failed. main is merged locally; run this script again." }

if ($branch -ne "main") { git branch -d $branch }
Write-Host "Pushed main to GitHub." -ForegroundColor Green
