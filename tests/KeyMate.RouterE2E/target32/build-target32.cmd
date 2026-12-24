@echo off
rem Builds the x86 E2E test target (test-only; never shipped).
set "VCVARS=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvarsall.bat"
if defined KEYMATE_VCVARS set "VCVARS=%KEYMATE_VCVARS%"
set "OUT=%~dp0bin"
if not exist "%OUT%" mkdir "%OUT%"
cmd /c ""%VCVARS%" x86 >nul && cd /d "%~dp0" && cl /nologo /O2 /W4 /WX target32.c /Fe"%OUT%\KeyMate.TestTarget32.exe" /Fo"%OUT%\\" user32.lib shell32.lib /link /SUBSYSTEM:WINDOWS" || exit /b 1
del /q "%OUT%\*.obj" 2>nul
echo x86 test target built.
