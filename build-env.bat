@echo off
rem ---------------------------------------------------------------------------
rem BookmarkMaster Windows build helper (with sccache + rust-lld acceleration).
rem
rem Mode standar cepat (auto-aktif sccache + rust-lld):
rem   build-env.bat build --profile release-fast -p bm-app -p bm-mcp
rem   build-env.bat nextest run --workspace --exclude mv-engine
rem   build-env.bat test --workspace --exclude mv-engine
rem   build-env.bat build --release -p bm-app -p bm-mcp
rem
rem Opt-out jika diperlukan:
rem   set BM_NO_SCCACHE=1
rem   set BM_NO_LLD=1
rem
rem Mode penuh dengan TikTok Anti-WAF BoringSSL (butuh NASM + LLVM/libclang):
rem   set NASM_DIR=C:\Program Files\NASM
rem   set LIBCLANG_PATH=C:\Program Files\LLVM\bin
rem   build-env.bat build --release --features tiktok-waf
rem ---------------------------------------------------------------------------
setlocal EnableExtensions

if "%~1"=="" (
    echo usage: build-env.bat ^<cargo args^>
    exit /b 2
)

set "VSWHERE=%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe"
set "VSROOT="
if exist "%VSWHERE%" (
    for /f "usebackq delims=" %%i in (`"%VSWHERE%" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "VSROOT=%%i"
)
if defined VSROOT (
    call "%VSROOT%\Common7\Tools\VsDevCmd.bat" -arch=amd64 -host_arch=amd64 >nul 2>&1
    set "PATH=%VSROOT%\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin;%VSROOT%\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja;%PATH%"
)

rem Hindari konflik POSIX link.exe dari Git-for-Windows / Laragon
set "PATH=%PATH:C:\Program Files\Git\usr\bin;=%"
set "PATH=%PATH:C:\laragon\bin\git\usr\bin;=%"

if defined NASM_DIR set "PATH=%NASM_DIR%;%PATH%"
if defined LIBCLANG_PATH set "PATH=%LIBCLANG_PATH%;%PATH%"

rem Aktifkan rust-lld bawaan toolchain Rust agar linking Windows x64 jauh lebih cepat
if not defined BM_NO_LLD if not defined RUSTFLAGS (
    for /f "usebackq delims=" %%s in (`rustc --print sysroot 2^>nul`) do set "BM_SYSROOT=%%s"
    if defined BM_SYSROOT if exist "%BM_SYSROOT%\lib\rustlib\x86_64-pc-windows-msvc\bin\rust-lld.exe" (
        set "PATH=%BM_SYSROOT%\lib\rustlib\x86_64-pc-windows-msvc\bin;%PATH%"
        set "RUSTFLAGS=-C linker=rust-lld.exe -C linker-flavor=lld-link"
    )
)

rem Aktifkan sccache otomatis bila tersedia di PATH
if not defined BM_NO_SCCACHE if not defined RUSTC_WRAPPER (
    where sccache >nul 2>&1
    if not errorlevel 1 set "RUSTC_WRAPPER=sccache"
)

cargo %*
exit /b %ERRORLEVEL%
