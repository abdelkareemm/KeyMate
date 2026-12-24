// Installs the 32-bit KeyMate keyboard hook so 32-bit applications are routed too.
// Exits (and unhooks) when the parent KeyMate process exits. Usage: KeyMate.Hook32Host.exe <routerHwnd> <parentPid> [readyEventName]
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdlib.h>
#include <shellapi.h>
typedef int (__stdcall *InstallFn)(HWND, int);
typedef void (__stdcall *UninstallFn)(void);
int WINAPI wWinMain(HINSTANCE a, HINSTANCE b, PWSTR c, int d)
{
    (void)a; (void)b; (void)c; (void)d;
    int argc = 0; LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (!argv || argc < 3) return 2;
    HWND router = (HWND)(ULONG_PTR)_wcstoui64(argv[1], NULL, 10);
    DWORD parentPid = (DWORD)wcstoul(argv[2], NULL, 10);
    HANDLE parent = OpenProcess(SYNCHRONIZE, FALSE, parentPid);
    if (!parent) return 3;
    HMODULE dll = LoadLibraryW(L"KeyMate.Hook32.dll");
    if (!dll) return 4;
    InstallFn install = (InstallFn)GetProcAddress(dll, "_KmInstall@8");
    UninstallFn uninstall = (UninstallFn)GetProcAddress(dll, "_KmUninstall@0");
    if (!install || !uninstall || !install(router, 35)) return 5;
    if (argc >= 4)
    {
        // Tell KeyMate the 32-bit hook is in place so it can install its 64-bit hook after (= ahead of) it.
        HANDLE ready = OpenEventW(EVENT_MODIFY_STATE, FALSE, argv[3]);
        if (ready) { SetEvent(ready); CloseHandle(ready); }
    }
    for (;;)
    {
        DWORD r = MsgWaitForMultipleObjects(1, &parent, FALSE, INFINITE, QS_ALLINPUT);
        if (r == WAIT_OBJECT_0) break;
        MSG m; while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) { if (m.message == WM_QUIT) goto done; TranslateMessage(&m); DispatchMessageW(&m); }
        if (!IsWindow(router)) break;
    }
done:
    uninstall();
    return 0;
}
