/* Feed an archive on stdin and consume the restored APK on stdout.
   Stderr reports first-output latency, bytes consumed before the first write,
   wall time and peak RSS. The APK size limit is the second argument. */
#include "apk_replay.h"
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

struct counts {
    uint64_t input, output, first_input;
    double start, first_time;
};
static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}
static ptrdiff_t read_input(void *ctx, uint8_t *buf, size_t n) {
    struct counts *c = ctx;
    ssize_t k;
    do { k = read(STDIN_FILENO, buf, n); } while (k < 0 && errno == EINTR);
    if (k > 0) c->input += (uint64_t)k;
    return k;
}
static ptrdiff_t write_output(void *ctx, const uint8_t *buf, size_t n) {
    struct counts *c = ctx;
    double ready = c->output == 0 ? now() - c->start : 0.0;
    ssize_t k;
    do { k = write(STDOUT_FILENO, buf, n); } while (k < 0 && errno == EINTR);
    if (k > 0) {
        if (c->output == 0) {
            c->first_input = c->input;
            c->first_time = ready;
        }
        c->output += (uint64_t)k;
    }
    return k;
}
int main(int argc, char **argv) {
    if (argc != 3 && argc != 4) return 2;
    struct counts c = {0};
    uint64_t written = 0;
    c.start = now();
    int result = apk_replay_restore_stream(read_input, &c, write_output, &c,
        strtoull(argv[2], NULL, 10), (unsigned)strtoul(argv[1], NULL, 10),
        argc == 4 ? (size_t)strtoull(argv[3], NULL, 10) : 0, &written);
    double elapsed = now() - c.start;
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage) != 0) return 2;
    uint64_t rss = (uint64_t)usage.ru_maxrss;
#ifndef __APPLE__
    rss *= 1024;
#endif
    fprintf(stderr, "{\"input\":%" PRIu64 ",\"output\":%" PRIu64
        ",\"first_input\":%" PRIu64 ",\"first_s\":%.6f,\"wall_s\":%.6f,\"rss_bytes\":%" PRIu64 "}\n",
        c.input, c.output, c.first_input, c.first_time, elapsed, rss);
    return result != 0 || written != c.output;
}
