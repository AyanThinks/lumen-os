#include "win.h"
void mainCRTStartup(void) {
    HANDLE h = GetProcessHeap();
    int n = 2000;
    int *a = HeapAlloc(h, HEAP_ZERO_MEMORY, n * sizeof(int));
    unsigned x = 12345;
    for (int i = 0; i < n; i++) { x = x * 1103515245u + 12345u; a[i] = (int)(x >> 8) % 100000; }
    for (int i = 1; i < n; i++) { int v = a[i], j = i - 1; while (j >= 0 && a[j] > v) { a[j + 1] = a[j]; j--; } a[j + 1] = v; }
    for (int i = 1; i < n; i++) if (a[i - 1] > a[i]) { puts_("heap: NOT sorted\n"); ExitProcess(1); }
    puts_("heap: sorted "); putn(n); puts_(" values, min="); putn(a[0]); puts_(" max="); putn(a[n - 1]); puts_("\n");
    HeapFree(h, 0, a);
    ExitProcess(0);
}
