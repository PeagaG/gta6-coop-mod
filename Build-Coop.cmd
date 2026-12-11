@echo off
title Compilar GTA VI Co-op Mod (dxgi.dll + coop_core.dll)
cd /d "%~dp0"
echo [1/3] Rodando testes unitarios...
cargo test --workspace
if errorlevel 1 (
    echo ERRO nos testes!
    pause
    exit /b 1
)
echo [2/3] Compilando release (dxgi.dll + coop_core.dll)...
cargo build --release --workspace
if errorlevel 1 (
    echo ERRO na compilacao!
    pause
    exit /b 1
)
if exist "C:\Larp-Oficial\bin\coopStuff" (
    echo [3/3] Atualizando coop_core.dll em C:\Larp-Oficial\bin\coopStuff (aperte F6 no jogo para Hot-Reload)...
    copy /y "target\release\coop_core.dll" "C:\Larp-Oficial\bin\coopStuff\coop_core.dll" >nul
)
echo.
echo Build concluido com sucesso!
pause
