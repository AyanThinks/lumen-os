#include "win.h"
__declspec(dllimport) DWORD WINAPI GetVersion(void);
void mainCRTStartup(void) { putn(GetVersion()); ExitProcess(0); }
