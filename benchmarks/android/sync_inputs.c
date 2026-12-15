#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>

/* Drain just the benchmark files before per-file cold-cache preparation. */
int main(int argc, char **argv) {
    for (int i = 1; i < argc; ++i) {
        int fd = open(argv[i], O_RDWR | O_CLOEXEC);
        if (fd < 0) { perror(argv[i]); return 1; }
        int result;
        do { result = fdatasync(fd); } while (result < 0 && errno == EINTR);
        if (result || close(fd)) { perror(argv[i]); return 1; }
    }
    return 0;
}
