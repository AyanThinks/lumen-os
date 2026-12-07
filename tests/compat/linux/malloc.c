#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static int cmp(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
int main(void) {
    enum { N = 50000 };
    int *v = malloc(N * sizeof(int));           /* 200 KB: above the mmap threshold */
    unsigned x = 7;
    for (int i = 0; i < N; i++) { x = x * 1664525u + 1013904223u; v[i] = (int)(x >> 9); }
    qsort(v, N, sizeof(int), cmp);
    for (int i = 1; i < N; i++) if (v[i - 1] > v[i]) { puts("malloc: NOT sorted"); return 1; }
    char *s[1000];
    size_t total = 0;
    for (int i = 0; i < 1000; i++) { s[i] = malloc(16 + i % 200); memset(s[i], 'a' + i % 26, 15); s[i][15] = 0; total += strlen(s[i]); }
    for (int i = 0; i < 1000; i++) free(s[i]);
    free(v);
    printf("malloc: qsort of %d ints ok, 1000 small blocks (%zu chars) freed\n", N, total);
    return 0;
}
