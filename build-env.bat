@echo off
rem ---------------------------------------------------------------------------
rem BookmarkMaster Windows build helper.
rem
rem Mode standar (tanpa NASM/LLVM):
rem   build-env.bat build --release
rem   build-env.bat test --workspace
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

cargo %*
exit /b %ERRORLEVEL%
