@echo off
rem Builds the KeyMate native keyboard hook (x64 + x86) with MSVC Build Tools 2022.
set "VCVARS=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvarsall.bat"
if defined KEYMATE_VCVARS set "VCVARS=%KEYMATE_VCVARS%"
set "SRC=%~dp0"
set "OUT=%~dp0bin"
if not exist "%OUT%" mkdir "%OUT%"
cmd /c ""%VCVARS%" x64 >nul && cd /d "%SRC%" && cl /nologo /O2 /W4 /WX /LD /GS /guard:cf keymate_hook.c /Fe"%OUT%\KeyMate.Hook64.dll" /Fo"%OUT%\\" user32.lib /link /DYNAMICBASE /NXCOMPAT /guard:cf" || exit /b 1
cmd /c ""%VCVARS%" x86 >nul && cd /d "%SRC%" && cl /nologo /O2 /W4 /WX /LD /GS /guard:cf keymate_hook.c /Fe"%OUT%\KeyMate.Hook32.dll" /Fo"%OUT%\\" user32.lib /link /DYNAMICBASE /NXCOMPAT /SAFESEH /guard:cf && cl /nologo /O2 /W4 /WX /GS /guard:cf keymate_hook32host.c /Fe"%OUT%\KeyMate.Hook32Host.exe" /Fo"%OUT%\\" user32.lib shell32.lib /link /SUBSYSTEM:WINDOWS /DYNAMICBASE /NXCOMPAT /SAFESEH /guard:cf" || exit /b 1
del /q "%OUT%\*.obj" "%OUT%\*.exp" "%OUT%\*.lib" 2>nul
echo Native hook build complete.
