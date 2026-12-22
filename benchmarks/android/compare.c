#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <unistd.h>
#include <fcntl.h>
#include <string.h>
#include <errno.h>
#include <sys/stat.h>
#define CHUNK (512 * 1024)
static unsigned char a[CHUNK], b[CHUNK];
static int full(int fd, unsigned char *data, size_t n) {
    while (n) {
        ssize_t r = read(fd, data, n);
        if (r < 0 && errno == EINTR) continue;
        if (r <= 0) return 0;
        n -= r;
        data += r;
    }
    return 1;
}
int main(int argc, char **argv) {
    if (argc != 4) return 2;
    int x = open(argv[1], O_RDONLY), y = open(argv[2], O_RDONLY);
    struct stat sx, sy;
    int64_t n = strtoll(argv[3], NULL, 10);
    if (x < 0 || y < 0 || n <= 0 || fstat(x, &sx) || fstat(y, &sy) || sx.st_size != n ||
        sy.st_size != n)
        return 3;
    for (int64_t j = 0; j < n; j += CHUNK) {
        size_t k = n - j < CHUNK ? n - j : CHUNK;
        if (!full(x, a, k) || !full(y, b, k) || memcmp(a, b, k)) {
            fprintf(stderr, "mismatch near %lld\n", (long long)j);
            return 4;
        }
    }
    puts("VERIFIED");
    return 0;
}
