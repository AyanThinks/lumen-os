#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    printf("args: argc=%d", argc);
    for (int i = 1; i < argc; i++) printf(" [%s]", argv[i]);
    printf(" HOME=%s\n", getenv("HOME"));
    return 0;
}
