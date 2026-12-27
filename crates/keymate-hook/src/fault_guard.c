#include <windows.h>
/* SEH is deliberately outside Rust. Rust catch_unwind does not catch access violations. */
int KmGuardVirtualRead(int (*read_state)(void *), void *context) {
    __try { return read_state(context); }
    __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}
