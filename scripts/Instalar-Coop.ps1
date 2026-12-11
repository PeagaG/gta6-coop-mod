param(
    [string]$LarpDir = "C:\Larp-Oficial",
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path "$PSScriptRoot\..").Path
$BinDir = Join-Path $LarpDir "bin"
if (-not (Test-Path -LiteralPath (Join-Path $BinDir "larp.exe"))) {
    throw "larp.exe nao encontrado em $BinDir. Passe -LarpDir com a pasta do LarpCity."
}

if (-not $SkipBuild) {
    Push-Location $Root
    try {
        Write-Host "[1/3] Compilando dxgi.dll + coop_core.dll (release)..." -ForegroundColor Cyan
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "Falha na compilacao cargo build --release" }
    } finally {
        Pop-Location
    }
}

$DxgiSrc = Join-Path $Root "target\release\dxgi.dll"
$CoreSrc = Join-Path $Root "target\release\coop_core.dll"
if (-not (Test-Path $DxgiSrc) -or -not (Test-Path $CoreSrc)) {
    throw "DLLs nao encontradas em target\release\. Rode Build-Coop.cmd primeiro."
}

$DxgiDst = Join-Path $BinDir "dxgi.dll"
$StuffDir = Join-Path $BinDir "coopStuff"
New-Item -ItemType Directory -Force -Path $StuffDir | Out-Null

# Se existir outra dxgi.dll (ex.: Menyoo/ReShade), preserva em dxgi.dll.bak para chain-loading automatico!
if (Test-Path -LiteralPath $DxgiDst) {
    $raw = [System.IO.File]::ReadAllBytes($DxgiDst)
    $txt = [System.Text.Encoding]::ASCII.GetString($raw)
    if ($txt.IndexOf("GTA6CoopDXGIProxyV1") -lt 0) {
        $bak = Join-Path $BinDir "dxgi.dll.bak"
        if (-not (Test-Path -LiteralPath $bak)) {
            Copy-Item -LiteralPath $DxgiDst -Destination $bak -Force
            Write-Host "[Chain] dxgi.dll anterior salva em dxgi.dll.bak (sera encadeada automaticamente)." -ForegroundColor Yellow
        }
    }
}

Write-Host "[2/3] Instalando dxgi.dll e coopStuff\coop_core.dll em $BinDir..." -ForegroundColor Cyan
Copy-Item -LiteralPath $DxgiSrc -Destination $DxgiDst -Force
Copy-Item -LiteralPath $CoreSrc -Destination (Join-Path $StuffDir "coop_core.dll") -Force

# Copia rvas.json local do Menyoo se disponivel (opcional; defaults da 1.0.2.1 ja estao embutidos no coop_core.dll)
$MenyooRvas = "C:\games\Menyoo-DX12\Menyoo-DX12-v3.1.0-Windows-x64\menyooStuff\rvas.json"
if ((Test-Path -LiteralPath $MenyooRvas) -and (-not (Test-Path -LiteralPath (Join-Path $StuffDir "rvas.json")))) {
    Copy-Item -LiteralPath $MenyooRvas -Destination (Join-Path $StuffDir "rvas.json") -Force
}

$Uninst = Join-Path $LarpDir "Desinstalar-Coop.cmd"
@"
@echo off
title Desinstalar GTA VI Co-op Mod
echo Removendo GTA VI Co-op Mod de %~dp0bin...
if exist "%~dp0bin\dxgi.dll" del /f /q "%~dp0bin\dxgi.dll"
if exist "%~dp0bin\dxgi.dll.bak" (
    ren "%~dp0bin\dxgi.dll.bak" "dxgi.dll"
    echo Restaurado dxgi.dll anterior a partir do backup.
)
if exist "%~dp0bin\coopStuff" rmdir /s /q "%~dp0bin\coopStuff"
echo Concluido! Seus saves nao foram tocados.
pause
"@ | Set-Content -LiteralPath $Uninst -Encoding ASCII

Write-Host "[3/3] Instalado com sucesso!" -ForegroundColor Green
Write-Host "  Proxy  : $DxgiDst"
Write-Host "  Core   : $StuffDir\coop_core.dll (F6 = Hot-Reload ao vivo)"
Write-Host "  Atalhos: F6 Hot-Reload | F7 Revive / Aceitar Troca | F8 Liga/Desliga | F9 Pedir Troca Jason<->Lucia"
