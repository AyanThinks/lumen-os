#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <sys/utsname.h>
int main(void) {
    struct utsname u; uname(&u);
    struct timespec ts; clock_gettime(CLOCK_REALTIME, &ts);
    errno = 0;
    printf("printf: %s %s, pi=%.5f, hex=%#x, %-6s|, year>=2026:%s, errno(TLS)=%d\n",
           u.sysname, u.machine, 3.14159265, 48879, "pad", ts.tv_sec > 1767225600 ? "yes" : "no", errno);
    return 0;
}
