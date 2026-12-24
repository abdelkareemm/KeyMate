// 32-bit (x86) Win32 test target for the router E2E test: a top-level window with a multiline EDIT
// control. Used to verify that KeyMate.Hook32Host.exe routes keystrokes in 32-bit processes.
// Usage: KeyMate.TestTarget32.exe <title> <x> <y>
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdlib.h>
#include <shellapi.h>

static HWND g_edit;

static LRESULT CALLBACK WndProc(HWND h, UINT m, WPARAM w, LPARAM l)
{
    switch (m)
    {
    case WM_CREATE:
        g_edit = CreateWindowExW(WS_EX_CLIENTEDGE, L"EDIT", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE | ES_AUTOVSCROLL | WS_VSCROLL,
                                 0, 0, 100, 100, h, (HMENU)1, ((LPCREATESTRUCTW)l)->hInstance, NULL);
        return 0;
    case WM_SIZE: MoveWindow(g_edit, 0, 0, LOWORD(l), HIWORD(l), TRUE); return 0;
    case WM_SETFOCUS: SetFocus(g_edit); return 0;
    case WM_DESTROY: PostQuitMessage(0); return 0;
    }
    return DefWindowProcW(h, m, w, l);
}

int WINAPI wWinMain(HINSTANCE inst, HINSTANCE prev, PWSTR cmd, int show)
{
    int argc = 0; LPWSTR* argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    WNDCLASSW wc = {0};
    HWND h; MSG msg;
    (void)prev; (void)cmd; (void)show;
    if (!argv || argc < 4) return 2;
    wc.lpfnWndProc = WndProc; wc.hInstance = inst; wc.lpszClassName = L"KeyMateTestTarget32"; wc.hCursor = LoadCursorW(NULL, (LPCWSTR)IDC_ARROW);
    wc.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    RegisterClassW(&wc);
    h = CreateWindowExW(WS_EX_TOPMOST, wc.lpszClassName, argv[1], WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        _wtoi(argv[2]), _wtoi(argv[3]), 420, 300, NULL, NULL, inst, NULL);
    if (!h) return 3;
    while (GetMessageW(&msg, NULL, 0, 0) > 0) { TranslateMessage(&msg); DispatchMessageW(&msg); }
    return 0;
}
