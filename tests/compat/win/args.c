#include "win.h"
void mainCRTStartup(void) { puts_("args: ["); puts_(GetCommandLineA()); puts_("]\n"); ExitProcess(0); }
