#include "win.h"
void mainCRTStartup(void) {
    LARGE_INTEGER f; QueryPerformanceFrequency(&f);
    DWORD t0 = GetTickCount(); Sleep(50); DWORD dt = GetTickCount() - t0;
    puts_("time: Sleep(50) took "); putn(dt); puts_(dt >= 50 ? " ms (ok)" : " ms (too short)"); puts_(", QPF "); putn(f); puts_("\n");
    ExitProcess(dt >= 50 ? 0 : 1);
}
