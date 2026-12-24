// KeyMate keyboard routing hook. Loaded by Windows into GUI processes of the same bitness
// via a documented global WH_KEYBOARD hook. Fail-open: if KeyMate does not answer within
// the timeout, or is not running, every key is delivered normally.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#define KM_MARK 0x4B4D5445u           // dwExtraInfo marker on KeyMate-injected input
#define KM_POSTED_BIT (1u << 25)     // reserved lParam bit used on KeyMate-posted key messages
#define WM_KM_DECIDE (WM_APP + 0x4B)

#pragma data_seg(".kmshr")
volatile LONG_PTR g_router = 0;
volatile LONG g_enabled = 0;
volatile LONG g_timeoutMs = 35;
volatile LONG g_queries = 0;
volatile LONG g_timeouts = 0;
volatile LONG64 g_rttTotal = 0;     // QueryPerformanceCounter ticks spent waiting for KeyMate (answered queries)
volatile LONG64 g_rttMax = 0;
volatile LONG g_answered = 0;
volatile LONG g_installerThread = 0; // thread that called KmInstall: receives cross-bitness (marshaled) hook calls
#pragma data_seg()
#pragma comment(linker, "/SECTION:.kmshr,RWS")

static HINSTANCE g_instance;
static HHOOK g_hook;

static LRESULT CALLBACK KeyboardProc(int code, WPARAM wParam, LPARAM lParam)
{
    // Windows runs hook calls for processes of the other bitness on the installing thread (marshaled), and once a
    // call is marshaled the rest of the chain stays out of the target process. The 32-bit instance therefore
    // ignores calls on Hook32Host's own thread (those are 64-bit apps; the 64-bit instance answers them), while the
    // 64-bit instance answers everything, including 32-bit apps' keys marshaled to KeyMate's dedicated hook
    // thread (never to the router thread, whose stalls would otherwise block 32-bit input).
#ifdef _WIN64
    if (code == HC_ACTION && g_enabled && g_router)
#else
    if (code == HC_ACTION && g_enabled && g_router && (LONG)GetCurrentThreadId() != g_installerThread)
#endif
    {
        DWORD flags = (DWORD)lParam;
        // GetMessageExtraInfo() is NOT used to recognise KeyMate's own injected keys: inside a WH_KEYBOARD hook it
        // can still report the previous message's extra info (observed in Chrome), which skipped the physical key
        // after an injected one. KeyMate recognises its own injections itself (they are answered "native").
        if (!(flags & KM_POSTED_BIT))
        {
            DWORD_PTR result = 0;
            LARGE_INTEGER t0, t1;
            // wParam carries the virtual key (bits 0-7), a 23-bit GetTickCount stamp (bits 8-30) and a
            // "stamped" flag (bit 31) so KeyMate can ignore queries it only sees after this hook gave up.
            WPARAM query = (wParam & 0xFF) | ((WPARAM)(GetTickCount() & 0x7FFFFF) << 8) | (WPARAM)0x80000000u;
#ifdef _WIN64
            // Bits 32-63: the process this key is being delivered to, so KeyMate can tell when a key it would pass
            // natively is about to land in another user's window (foreground changed while the key was queued).
            query |= (WPARAM)GetCurrentProcessId() << 32;
#endif
            InterlockedIncrement(&g_queries);
            QueryPerformanceCounter(&t0);
            if (SendMessageTimeoutW((HWND)g_router, WM_KM_DECIDE, query, lParam,
                                    SMTO_ABORTIFHUNG | SMTO_BLOCK, (UINT)g_timeoutMs, &result))
            {
                LONG64 rtt, seen;
                QueryPerformanceCounter(&t1);
                rtt = t1.QuadPart - t0.QuadPart;
                InterlockedExchangeAdd64(&g_rttTotal, rtt);
                InterlockedIncrement(&g_answered);
                seen = g_rttMax;
                while (rtt > seen && InterlockedCompareExchange64(&g_rttMax, rtt, seen) != seen) seen = g_rttMax;
                if (result == 1) return 1; // routed elsewhere by KeyMate
            }
            else InterlockedIncrement(&g_timeouts);
        }
    }
    return CallNextHookEx(NULL, code, wParam, lParam);
}

__declspec(dllexport) int __stdcall KmInstall(HWND router, int timeoutMs)
{
    if (g_hook) return 1;
    InterlockedExchangePointer((PVOID volatile*)&g_router, (PVOID)router);
    InterlockedExchange(&g_timeoutMs, timeoutMs > 5 && timeoutMs < 200 ? timeoutMs : 35);
    InterlockedExchange(&g_installerThread, (LONG)GetCurrentThreadId());
    g_hook = SetWindowsHookExW(WH_KEYBOARD, KeyboardProc, g_instance, 0);
    if (!g_hook) return 0;
    InterlockedExchange(&g_enabled, 1);
    return 1;
}

__declspec(dllexport) void __stdcall KmSetEnabled(int enabled) { InterlockedExchange(&g_enabled, enabled ? 1 : 0); }

__declspec(dllexport) void __stdcall KmUninstall(void)
{
    InterlockedExchange(&g_enabled, 0);
    if (g_hook) { UnhookWindowsHookEx(g_hook); g_hook = NULL; }
    InterlockedExchangePointer((PVOID volatile*)&g_router, NULL);
    InterlockedExchange(&g_installerThread, 0);
}

__declspec(dllexport) void __stdcall KmStats(LONG* queries, LONG* timeouts) { if (queries) *queries = g_queries; if (timeouts) *timeouts = g_timeouts; }

// Round-trip timing of answered queries in QueryPerformanceCounter ticks (frequency returned in *frequency).
__declspec(dllexport) void __stdcall KmTiming(LONG* answered, LONG64* totalTicks, LONG64* maxTicks, LONG64* frequency)
{
    LARGE_INTEGER f; QueryPerformanceFrequency(&f);
    if (answered) *answered = g_answered;
    if (totalTicks) *totalTicks = g_rttTotal;
    if (maxTicks) *maxTicks = g_rttMax;
    if (frequency) *frequency = f.QuadPart;
}

__declspec(dllexport) void __stdcall KmResetStats(void)
{
    InterlockedExchange(&g_queries, 0); InterlockedExchange(&g_timeouts, 0); InterlockedExchange(&g_answered, 0);
    InterlockedExchange64(&g_rttTotal, 0); InterlockedExchange64(&g_rttMax, 0);
}

BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved)
{
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) { g_instance = instance; DisableThreadLibraryCalls(instance); }
    return TRUE;
}
