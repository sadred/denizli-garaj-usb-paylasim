@echo off
rem build-wdm.cmd - usbgate.sys derle (saf WDM, VS entegrasyonu olmadan)
rem Gereksinim: VS 2022 Build Tools + Windows 10/11 WDK (km basliklari/kutuphanesi)
setlocal EnableDelayedExpansion
set "VS=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools"
set "KITS=C:\Program Files (x86)\Windows Kits\10"
set "KMVER=10.0.22621.0"
set "INC_KM=%KITS%\Include\%KMVER%\km"
set "INC_SH=%KITS%\Include\%KMVER%\shared"
set "INC_UC=%KITS%\Include\%KMVER%\ucrt"
set "LIB_KM=%KITS%\Lib\%KMVER%\km\x64"
set "OUT=%~dp0build\x64"
set "SRC=%~dp0usbgate.c"
set "STAGE=%~1"
if "%STAGE%"=="" set "STAGE=3"

if not exist "%OUT%" mkdir "%OUT%"

call "%VS%\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
if errorlevel 1 echo HATA: vcvars64 & exit /b 13
echo vcvars OK

echo === cl ===
cl /nologo /c /kernel /GS- /Zl /W4 /WX- /Od /Zi /D_AMD64_ /DAMD64 /D_WIN64 /I"%INC_KM%" /I"%INC_SH%" /I"%INC_UC%" /DGATE_STAGE=%STAGE% /Fo"%OUT%\usbgate.obj" "%SRC%"
if errorlevel 1 echo CL_EXIT=%ERRORLEVEL% & exit /b 20
echo cl OK

set LIBLIST="%LIB_KM%\BufferOverflowK.lib" "%LIB_KM%\ntoskrnl.lib" "%LIB_KM%\hal.lib" "%LIB_KM%\wmilib.lib" "%LIB_KM%\ntstrsafe.lib"
set "OBJ=%OUT%\usbgate.obj"

echo === link ===
link /nologo /DRIVER /SUBSYSTEM:NATIVE /ENTRY:GsDriverEntry /NODEFAULTLIB /INCREMENTAL:NO /MAP:"%OUT%\usbgate.map" /OUT:"%OUT%\usbgate.sys" "%OBJ%" %LIBLIST%
if errorlevel 1 echo LINK_EXIT=%ERRORLEVEL% & exit /b 30
echo URUN=%OUT%\usbgate.sys
echo BUILD_WDM_OK
endlocal
