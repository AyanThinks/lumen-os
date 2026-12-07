#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
int main(void) {
    pid_t p = fork();
    if (p < 0) printf("unsupported: fork -> %s (reported, not faked)\n", strerror(errno));
    else printf("unsupported: fork unexpectedly returned %d\n", p);
    return 0;
}
