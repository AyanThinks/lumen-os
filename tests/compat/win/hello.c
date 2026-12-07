#include "win.h"
void mainCRTStartup(void) { puts_("Hello from a Windows PE32+ program (kernel32 subset on Lumen)\n"); ExitProcess(0); }
