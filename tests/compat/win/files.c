#include "win.h"
void mainCRTStartup(void) {
    const char *msg = "written by files.exe through CreateFileA/WriteFile\n";
    HANDLE f = CreateFileA("C:\\home\\wintest.txt", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if (f == INVALID_HANDLE_VALUE) { puts_("files: create failed\n"); ExitProcess(1); }
    DWORD w = 0; WriteFile(f, msg, (DWORD)len(msg), &w, 0); CloseHandle(f);
    char buf[128]; DWORD r = 0;
    f = CreateFileA("C:\\home\\wintest.txt", GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    DWORD size = GetFileSize(f, 0);
    ReadFile(f, buf, sizeof buf - 1, &r, 0); CloseHandle(f); buf[r] = 0;
    for (DWORD i = 0; i < r; i++) if (buf[i] != msg[i]) { puts_("files: mismatch\n"); ExitProcess(1); }
    puts_("files: round trip ok ("); putn(r); puts_(" bytes, GetFileSize "); putn(size); puts_(")\n");
    HANDLE g = CreateFileA("C:\\no\\such\\file", GENERIC_READ, 0, 0, OPEN_EXISTING, 0, 0);
    puts_("files: missing file -> "); puts_(g == INVALID_HANDLE_VALUE ? "INVALID_HANDLE_VALUE" : "??"); puts_(", GetLastError "); putn(GetLastError()); puts_("\n");
    ExitProcess(0);
}
