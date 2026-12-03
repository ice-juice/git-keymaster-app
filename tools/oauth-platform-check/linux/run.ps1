#Requires -Version 7.0
# Run from any directory. Requires a local Linux Docker engine.
$ErrorActionPreference = 'Stop'
$oauthRepo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$oauthOwner = [Guid]::NewGuid().ToString('N')
$oauthName = 'gkm-oauth-qa-' + $oauthOwner.Substring(0, 12)
$oauthRunRoot = Join-Path $oauthRepo ('release/native-oauth-qa/linux-' + $oauthOwner.Substring(0, 12))
$oauthContext = Join-Path $oauthRunRoot 'context'
$oauthBaseTag = 'rust:1.88.0-slim-bookworm'
$oauthBaseDigest = 'sha256:38bc5a86d998772d4aec2348656ed21438d20fcdce2795b56ca434cf21430d89'
$oauthContainerId = $null
$oauthResult = [ordered]@{ passed=$false; containerRemoved=$false; imageDigest=$oauthBaseDigest; checks=@(); sources=@() }
New-Item -ItemType Directory -Path $oauthContext -Force | Out-Null

function Invoke-OAuthDockerLog([string]$LogName, [string[]]$DockerArguments) {
    & docker @DockerArguments 2>&1 | Out-File -LiteralPath (Join-Path $oauthRunRoot $LogName) -Encoding utf8
    if ($LASTEXITCODE -ne 0) { throw "Docker step failed; see $LogName" }
}

try {
    $oauthEngine = & docker info --format '{{.OSType}}'
    if ($LASTEXITCODE -ne 0 -or $oauthEngine.Trim() -ne 'linux') { throw 'A running Linux Docker engine is required.' }
    $oauthBaseRaw = & docker image inspect $oauthBaseTag 2>$null
    if ($LASTEXITCODE -ne 0) {
        Invoke-OAuthDockerLog 'pull.log' @('pull', $oauthBaseTag)
        $oauthBaseRaw = & docker image inspect $oauthBaseTag
        if ($LASTEXITCODE -ne 0) { throw 'Cannot inspect the test image.' }
    }
    $oauthBase = ($oauthBaseRaw | ConvertFrom-Json)[0]
    if (-not @($oauthBase.RepoDigests | Where-Object { $_.EndsWith('@' + $oauthBaseDigest) }).Count -or $oauthBase.Architecture -ne 'amd64') {
        throw 'The cached test image does not match the reviewed digest and architecture.'
    }
    $oauthResult.imageId = $oauthBase.Id
    $oauthResult.sourceCommit = (& git -C $oauthRepo rev-parse HEAD).Trim()
    $oauthResult.sourceTreeDirty = [bool](& git -C $oauthRepo status --porcelain)
    $oauthInputs = @(
        'tools/oauth-platform-check/Cargo.toml', 'tools/oauth-platform-check/Cargo.lock',
        'tools/oauth-platform-check/src/lib.rs', 'tools/oauth-platform-check/src/linux_tests.rs',
        'tools/oauth-platform-check/linux/bootstrap.sh', 'tools/oauth-platform-check/linux/run.sh',
        'app/src-tauri/src/github_auth/error.rs', 'app/src-tauri/src/github_auth/secure_store.rs'
    )
    foreach ($oauthRelative in $oauthInputs) {
        $oauthSource = Join-Path $oauthRepo $oauthRelative
        $oauthDestination = Join-Path $oauthContext $oauthRelative
        New-Item -ItemType Directory -Path (Split-Path -Parent $oauthDestination) -Force | Out-Null
        if ($oauthRelative.EndsWith('.sh')) {
            [IO.File]::WriteAllText($oauthDestination, [IO.File]::ReadAllText($oauthSource).Replace("`r`n", "`n"), [Text.UTF8Encoding]::new($false))
        } else { Copy-Item -LiteralPath $oauthSource -Destination $oauthDestination }
        $oauthResult.sources += @{path=$oauthRelative; sha256=(Get-FileHash -LiteralPath $oauthDestination -Algorithm SHA256).Hash.ToLowerInvariant()}
    }
    $oauthContainerId = (& docker run --detach --name $oauthName --label "com.jeck.gitkeymaster.oauth-qa.owner=$oauthOwner" --cpus 2 --memory 2g --pids-limit 256 --workdir /work --entrypoint sleep $oauthBase.Id infinity).Trim()
    if ($LASTEXITCODE -ne 0 -or $oauthContainerId -notmatch '^[0-9a-f]{64}$') { throw 'Cannot start the dedicated test container.' }
    $oauthInfo = (& docker inspect $oauthContainerId | ConvertFrom-Json)[0]
    if ($oauthInfo.Config.Labels.'com.jeck.gitkeymaster.oauth-qa.owner' -ne $oauthOwner -or @($oauthInfo.Mounts).Count -ne 0) {
        throw 'Unexpected container ownership or host mounts.'
    }
    $oauthResult.hostMountCount = 0
    $oauthResult.containerId = $oauthContainerId
    Invoke-OAuthDockerLog 'copy.log' @('cp', ($oauthContext + '/.'), ($oauthContainerId + ':/work'))
    Invoke-OAuthDockerLog 'bootstrap.log' @('exec', $oauthContainerId, 'sh', 'tools/oauth-platform-check/linux/bootstrap.sh')
    $oauthExec = @('exec', '--user', 'oauthqa', '--env', 'CARGO_HOME=/opt/oauth-cargo', '--env', 'CARGO_BUILD_JOBS=2', '--env', 'XDG_RUNTIME_DIR=/tmp/oauth-runtime', $oauthContainerId)
    Invoke-OAuthDockerLog 'compile.log' ($oauthExec + @('cargo', 'test', '--locked', '--manifest-path', 'tools/oauth-platform-check/Cargo.toml', '--no-run'))
    Invoke-OAuthDockerLog 'native.log' ($oauthExec + @('dbus-run-session', '--', 'sh', 'tools/oauth-platform-check/linux/run.sh'))
    $oauthResult.passed = $true
    $oauthResult.checks = @('native write/read/replace/search/delete', 'separate process write', 'locked collection without a graphical prompt fails safely', 'service PID changes and credentials survive restart', 'missing D-Bus returns storage-unavailable')
} finally {
    if ($oauthContainerId -match '^[0-9a-f]{64}$') {
        $oauthInfo = (& docker inspect $oauthContainerId 2>$null | ConvertFrom-Json)[0]
        if ($LASTEXITCODE -eq 0 -and $oauthInfo.Config.Labels.'com.jeck.gitkeymaster.oauth-qa.owner' -eq $oauthOwner) {
            & docker rm --force $oauthContainerId 2>&1 | Out-File -LiteralPath (Join-Path $oauthRunRoot 'cleanup.log') -Encoding utf8
            $oauthResult.containerRemoved = $LASTEXITCODE -eq 0
        }
    }
    $oauthResult.completedUtc = (Get-Date).ToUniversalTime().ToString('o')
    $oauthResult | ConvertTo-Json -Depth 6 | Out-File -LiteralPath (Join-Path $oauthRunRoot 'result.json') -Encoding utf8
}
$oauthResult | ConvertTo-Json -Depth 6
