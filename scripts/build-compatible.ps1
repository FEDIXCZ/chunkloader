param(
    [string]$PumpkinSource,
    [string]$TargetDirectory,
    [string]$OutputDirectory,
    [switch]$SkipServerBuild
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
$baseCommit = '5bc73fbba8a9ea7784c0d9e5636308c1ec4a2b2b'
if (!$PumpkinSource) { $PumpkinSource = Join-Path $repoRoot '.build/Pumpkin' }
if (!$TargetDirectory) { $TargetDirectory = Join-Path ([IO.Path]::GetTempPath()) 'cl-target' }
if (!$OutputDirectory) {
    $OutputDirectory = Join-Path $repoRoot $(if ($SkipServerBuild) { 'dist/plugin-only' } else { 'dist' })
}
if ($SkipServerBuild) {
    foreach ($serverFile in @('pumpkin.exe', 'pumpkin')) {
        if (Test-Path -LiteralPath (Join-Path $OutputDirectory $serverFile)) {
            throw 'Plugin-only output already contains a server artifact. Choose a separate OutputDirectory.'
        }
    }
}

# Windows PowerShell 5.1 turns native stderr into a terminating error under 'Stop' when output
# is redirected, so native calls run with a function-local 'Continue' and check exit codes.
function Invoke-Checked {
    param([string]$Executable, [string[]]$ArgumentList)
    $ErrorActionPreference = 'Continue'
    & $Executable @ArgumentList
    if ($LASTEXITCODE -ne 0) { throw "$Executable failed with exit code $LASTEXITCODE" }
}

# Returns stdout lines; stderr is discarded. Callers check $LASTEXITCODE.
function Get-NativeOutput {
    param([string]$Executable, [string[]]$ArgumentList)
    $ErrorActionPreference = 'Continue'
    & $Executable @ArgumentList 2>$null
}

function Test-GitQuiet {
    param([string[]]$ArgumentList)
    $ErrorActionPreference = 'Continue'
    & git @ArgumentList 2>&1 | Out-Null
    $LASTEXITCODE -eq 0
}

if (!(Test-Path -LiteralPath $PumpkinSource)) {
    Invoke-Checked 'git' @('clone', '--no-checkout', 'https://github.com/Pumpkin-MC/Pumpkin', $PumpkinSource)
    Invoke-Checked 'git' @('-C', $PumpkinSource, 'checkout', '--detach', $baseCommit)
}
$PumpkinSource = (Resolve-Path -LiteralPath $PumpkinSource).Path
$head = Get-NativeOutput 'git' @('-C', $PumpkinSource, 'rev-parse', 'HEAD')
if ($LASTEXITCODE -ne 0 -or "$head".Trim() -ne $baseCommit) {
    throw "PumpkinSource must be a checkout of $baseCommit. Use a separate checkout for this build."
}
$patchPath = Join-Path $repoRoot 'server/pumpkin-atomic-trim.patch'
if (Test-GitQuiet @('-C', $PumpkinSource, 'apply', '--check', $patchPath)) {
    Invoke-Checked 'git' @('-C', $PumpkinSource, 'apply', $patchPath)
} elseif (!(Test-GitQuiet @('-C', $PumpkinSource, 'apply', '--reverse', '--check', $patchPath))) {
    throw 'The exact server patch cannot be applied or verified. Use a clean checkout.'
}

New-Item -ItemType Directory -Force $TargetDirectory, $OutputDirectory | Out-Null
$TargetDirectory = (Resolve-Path -LiteralPath $TargetDirectory).Path
$OutputDirectory = (Resolve-Path -LiteralPath $OutputDirectory).Path
$sdkPath = (Join-Path $PumpkinSource 'crates/pumpkin-plugin-api-v0_2').Replace('\', '/')
if ($sdkPath.Contains("'")) { throw 'PumpkinSource path must not contain a single quote.' }
# TOML literal strings avoid double quotes, which Windows PowerShell 5.1 strips from native arguments.
$patchConfig = "patch.'https://github.com/Pumpkin-MC/Pumpkin'.pumpkin-plugin-api-v0_2.path='$sdkPath'"
$savedTarget = $env:CARGO_TARGET_DIR
$lockPath = Join-Path $repoRoot 'Cargo.lock'
$savedLock = [IO.File]::ReadAllBytes($lockPath)
$sourceCommit = Get-NativeOutput 'git' @('-C', $repoRoot, 'rev-parse', 'HEAD')
if ($LASTEXITCODE -ne 0) { throw 'Could not identify plugin source commit.' }
$dirty = [bool](Get-NativeOutput 'git' @('-C', $repoRoot, 'status', '--porcelain', '--untracked-files=no'))
if ($LASTEXITCODE -ne 0) { throw 'Could not inspect plugin source changes.' }
$pluginUntracked = @(Get-NativeOutput 'git' @('-C', $repoRoot, 'ls-files', '--others', '--exclude-standard'))
$serverDiff = (Get-NativeOutput 'git' @('-C', $PumpkinSource, 'diff', '--binary', 'HEAD', '--')) -join "`n"
if ($LASTEXITCODE -ne 0) { throw 'Could not inspect server source changes.' }
# Get-FileHash -InputStream works in Windows PowerShell 5.1 and PowerShell 7.
$serverDiffStream = [IO.MemoryStream]::new([Text.UTF8Encoding]::new($false).GetBytes($serverDiff))
try { $serverDiffHash = (Get-FileHash -InputStream $serverDiffStream -Algorithm SHA256).Hash.ToLowerInvariant() }
finally { $serverDiffStream.Dispose() }
$serverUntrackedHashes = @{}
foreach ($file in @(Get-NativeOutput 'git' @('-C', $PumpkinSource, 'ls-files', '--others', '--exclude-standard'))) {
    $serverUntrackedHashes[$file] = (Get-FileHash -LiteralPath (Join-Path $PumpkinSource $file) -Algorithm SHA256).Hash.ToLowerInvariant()
}
Push-Location $repoRoot
try {
    $env:CARGO_TARGET_DIR = $TargetDirectory
    Invoke-Checked 'cargo' @('test', '--locked', '--lib')
    # Panic messages embed source paths. Map machine-specific roots to fixed names so the WASM
    # does not depend on the user's home, checkout location or toolchain install folder.
    $sysroot = ((& rustc --print sysroot) -join '').Trim()
    $rustcHash = ((@(& rustc -vV) | Where-Object { $_ -like 'commit-hash:*' }) -join '') -replace '^commit-hash:\s*', ''
    $rustcHash = $rustcHash.Trim()
    if (!$rustcHash) { $rustcHash = 'unknown' }
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $remaps = @(
        "--remap-path-prefix=$cargoHome=/cargo",
        "--remap-path-prefix=$(Join-Path $sysroot 'lib/rustlib/src/rust')=/rustc/$rustcHash",
        "--remap-path-prefix=$PumpkinSource=/pumpkin",
        "--remap-path-prefix=$repoRoot=/chunkloader"
    )
    # Cargo passes paths inside the workspace as relative ones, e.g. the default .build/Pumpkin.
    $rootPrefix = $repoRoot.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    if ($PumpkinSource.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) {
        $remaps += "--remap-path-prefix=$($PumpkinSource.Substring($rootPrefix.Length))=/pumpkin"
    }
    $savedEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
    # Unit separator lets paths contain spaces; only the WASM build gets these flags.
    $env:CARGO_ENCODED_RUSTFLAGS = $remaps -join [char]0x1f
    try {
        # This local SDK override changes Cargo.lock's source, so restore its original bytes below.
        Invoke-Checked 'cargo' @('--config', $patchConfig, 'build', '--release', '--target', 'wasm32-wasip3', '--lib', '--example', 'trim_fixture')
    } finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $savedEncodedFlags
    }
    if (!$SkipServerBuild) {
        Invoke-Checked 'cargo' @('build', '--locked', '--manifest-path', (Join-Path $PumpkinSource 'Cargo.toml'), '--release', '-p', 'pumpkin', '--features', 'plugin-v0_2')
    }
    Copy-Item -LiteralPath (Join-Path $TargetDirectory 'wasm32-wasip3/release/chunkloader.wasm') -Destination $OutputDirectory
    Copy-Item -LiteralPath (Join-Path $TargetDirectory 'wasm32-wasip3/release/examples/trim_fixture.wasm') -Destination $OutputDirectory
    if (!$SkipServerBuild) {
        $serverName = if ($IsWindows -or $env:OS -eq 'Windows_NT') { 'pumpkin.exe' } else { 'pumpkin' }
        Copy-Item -LiteralPath (Join-Path $TargetDirectory "release/$serverName") -Destination $OutputDirectory
    }
    $files = @('chunkloader.wasm', 'trim_fixture.wasm')
    if (!$SkipServerBuild) { $files += $serverName }
    $hashes = @{}
    foreach ($file in $files) { $hashes[$file] = (Get-FileHash -LiteralPath (Join-Path $OutputDirectory $file) -Algorithm SHA256).Hash.ToLowerInvariant() }
    [ordered]@{
        pumpkin_base = $baseCommit
        server_built = !$SkipServerBuild
        server_worktree_diff_sha256 = $serverDiffHash
        server_untracked_files_sha256 = $serverUntrackedHashes
        server_patch_sha256 = (Get-FileHash -LiteralPath $patchPath -Algorithm SHA256).Hash.ToLowerInvariant()
        plugin_source_commit = $sourceCommit.Trim()
        plugin_tracked_changes = $dirty
        plugin_untracked_files = $pluginUntracked
        rustc = ((& rustc --version) -join '')
        artifacts_sha256 = $hashes
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $OutputDirectory 'build-info.json') -Encoding utf8
} finally {
    [IO.File]::WriteAllBytes($lockPath, $savedLock)
    $env:CARGO_TARGET_DIR = $savedTarget
    Pop-Location
}
if ($SkipServerBuild) {
    Write-Output "Plugin-only build saved to $OutputDirectory. No server was built or copied."
} else {
    Write-Output "Compatible server and plugin saved to $OutputDirectory."
}
Write-Output 'The fixture is for disposable test worlds only.' 
