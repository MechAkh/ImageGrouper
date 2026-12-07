@echo off
REM ===================================================================
REM  Image Grouper - Windows build script
REM  Double-click this file, or run it in a Command Prompt.
REM  Requires the Rust toolchain (rustup, MSVC) and the WebView2 runtime.
REM  The first build downloads the onnxruntime archive (about 360 MB,
REM  hash-checked) for the static link.
REM  Produces:  dist\ImageGrouper.exe   (single standalone file)
REM ===================================================================

setlocal
cd /d "%~dp0"
set "CARGO_TARGET_DIR=%cd%\target"
if not defined CARGO_BUILD_JOBS set "CARGO_BUILD_JOBS=4"

echo.
echo [1/3] Checking cargo...
set "CARGO=cargo"
where cargo >nul 2>nul
if errorlevel 1 set "CARGO=%USERPROFILE%\.cargo\bin\cargo.exe"
"%CARGO%" --version
if errorlevel 1 (
    echo  ERROR: cargo was not found on PATH or in %%USERPROFILE%%\.cargo\bin.
    echo  Install Rust from https://rustup.rs/ and re-run this.
    pause
    exit /b 1
)

echo.
echo [2/3] Building ImageGrouper.exe (release)...
"%CARGO%" build --release -p imagegrouper --bin ImageGrouper
if errorlevel 1 (
    echo  ERROR: cargo build failed.
    pause
    exit /b 1
)

echo.
echo [3/3] Copying to dist\ ...
if not exist dist mkdir dist
copy /y "%CARGO_TARGET_DIR%\release\ImageGrouper.exe" "dist\ImageGrouper.exe" >nul
if errorlevel 1 (
    echo  ERROR: could not copy the exe to dist\. Is the app still running?
    pause
    exit /b 1
)
for %%F in ("dist\ImageGrouper.exe") do set "SIZE=%%~zF"

echo.
echo ===================================================================
echo  DONE.  Your program is here:
echo     %cd%\dist\ImageGrouper.exe   (%SIZE% bytes)
echo  You can copy that single .exe anywhere and run it.
echo ===================================================================
pause
endlocal
