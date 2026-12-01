param(
    [string]$InstallDir = "",
    [switch]$NoPathUpdate
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$repo = "gripmock/grpctestify-rust"
$headers = @{ Accept = "application/vnd.github+json" }
if ($env:GITHUB_TOKEN) {
    $headers.Authorization = "Bearer $env:GITHUB_TOKEN"
}

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
switch ($architecture) {
    "X64" { $arch = "amd64" }
    "Arm64" { $arch = "arm64" }
    default { throw "Unsupported architecture: $architecture" }
}

$installDir = if ($InstallDir) {
    $InstallDir
} else {
    Join-Path $env:LOCALAPPDATA "Programs\grpctestify\bin"
}

$release = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/latest" -Headers $headers
$version = ([string]$release.tag_name).TrimStart([char]"v")
if (-not $version -or $version -notmatch '^[A-Za-z0-9.+_-]+$') {
    throw "Unable to resolve a valid latest release tag"
}

$asset = "grpctestify-windows-$arch.zip"
$baseUrl = "https://github.com/$repo/releases/download/v$version"
$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("grpctestify-installer-" + [Guid]::NewGuid().ToString("N"))
$staged = $null

try {
    New-Item -ItemType Directory -Path $tempDir | Out-Null
    $checksums = Join-Path $tempDir "checksums.txt"
    $archive = Join-Path $tempDir $asset
    Invoke-WebRequest -Uri "$baseUrl/checksums.txt" -OutFile $checksums
    Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $archive

    $checksumLine = Get-Content -LiteralPath $checksums |
        Where-Object { $fields = $_ -split '\s+'; $fields.Count -ge 2 -and $fields[-1] -ceq $asset } |
        Select-Object -First 1
    if (-not $checksumLine) {
        throw "Checksum for '$asset' was not found"
    }

    $expectedHash = ($checksumLine -split '\s+')[0].ToLowerInvariant()
    if ($expectedHash -notmatch '^[0-9a-f]{64}$') {
        throw "Checksum for '$asset' is malformed"
    }
    $actualHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedHash -ne $actualHash) {
        throw "Checksum mismatch for '$asset'"
    }

    $extractDir = Join-Path $tempDir "extract"
    Expand-Archive -LiteralPath $archive -DestinationPath $extractDir
    $binarySource = Join-Path $extractDir "grpctestify.exe"
    if (-not (Test-Path -LiteralPath $binarySource -PathType Leaf)) {
        throw "grpctestify.exe was not present in the archive"
    }

    New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    $binaryTarget = Join-Path $installDir "grpctestify.exe"
    if (Test-Path -LiteralPath $binaryTarget -PathType Container) {
        throw "Install target is a directory: $binaryTarget"
    }
    $staged = Join-Path $installDir (".grpctestify-" + [Guid]::NewGuid().ToString("N") + ".exe")
    Copy-Item -LiteralPath $binarySource -Destination $staged
    Move-Item -LiteralPath $staged -Destination $binaryTarget -Force
    $staged = $null

    if (-not $NoPathUpdate) {
        $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $pathEntries = @($userPath -split ";" | Where-Object { $_ })
        if (-not ($pathEntries | Where-Object { $_.TrimEnd("\") -ieq $installDir.TrimEnd("\") })) {
            [Environment]::SetEnvironmentVariable("Path", (@($pathEntries) + $installDir) -join ";", "User")
        }
        if (-not (($env:Path -split ";") | Where-Object { $_.TrimEnd("\") -ieq $installDir.TrimEnd("\") })) {
            $env:Path = "$installDir;$env:Path"
        }
    }

    Write-Host "Installed grpctestify $version to $binaryTarget"
    & $binaryTarget --version
    if ($LASTEXITCODE -ne 0) {
        throw "Installed grpctestify could not report its version"
    }
} finally {
    if ($staged -and (Test-Path -LiteralPath $staged)) {
        Remove-Item -LiteralPath $staged -Force
    }
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
