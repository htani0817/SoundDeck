# 2.0.0（rust/）の配布用 exe を作る。x64 だけ
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$projectRoot = Split-Path -Parent $PSScriptRoot
$rustDir = Join-Path $projectRoot 'rust'
$publishRoot = [System.IO.Path]::GetFullPath((Join-Path $projectRoot 'artifacts/publish'))

# ビルドの中間ファイルは Google ドライブで同期しない場所に置く
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'cargo-target\sounddeck'

# 配布する exe の名前はバージョン入り。版は Cargo.toml の [package] の version から読む
$cargoToml = Get-Content -LiteralPath (Join-Path $rustDir 'Cargo.toml') -Raw
$match = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $match.Success) {
    throw 'Cargo.toml から version を読めませんでした'
}
$version = $match.Groups[1].Value
$releaseExe = Join-Path $publishRoot "SoundDeck-v$version.exe"

Push-Location $rustDir
try {
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build が失敗しました (終了コード $LASTEXITCODE)"
    }
}
finally {
    Pop-Location
}

$executable = Join-Path $env:CARGO_TARGET_DIR 'release\SoundDeck.exe'
if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
    throw "SoundDeck.exe が見つかりません: $executable"
}

New-Item -ItemType Directory -Force $publishRoot | Out-Null
Copy-Item -LiteralPath $executable -Destination $releaseExe -Force

$sizeMiB = [Math]::Round((Get-Item -LiteralPath $releaseExe).Length / 1MB, 2)
Write-Host "配布用: $releaseExe ($sizeMiB MiB)"
