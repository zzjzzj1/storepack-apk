#define _GNU_SOURCE
#include "apk_replay.h"
#include <zstd.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

struct run {
    int src, dst;
    uint64_t in, out, limit, first_ns;
};

static uint64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) { perror("clock_gettime"); exit(1); }
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

#ifdef APK_BENCH_PROFILE
/* Perfetto scheduler timestamps on Android use BOOTTIME. Record the same
   boundaries in both clock domains, plus an independent process CPU total. */
struct profile_point { uint64_t boot_ns, cpu_ns, read_span_ns; };
static struct profile_point profile_points[2];

static uint64_t read_ns(clockid_t id) {
    struct timespec t;
    if (clock_gettime(id, &t)) { perror("profile clock"); exit(1); }
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}

static uint64_t apk_bench_boundary(int finished) {
    uint64_t before = now_ns();
    struct profile_point *p = &profile_points[finished];
    p->boot_ns = read_ns(CLOCK_BOOTTIME);
    p->cpu_ns = read_ns(CLOCK_PROCESS_CPUTIME_ID);
    p->read_span_ns = now_ns() - before;
    return before + p->read_span_ns / 2;
}
#else
static uint64_t apk_bench_boundary(int finished) {
    (void)finished;
    return now_ns();
}
#endif

static ptrdiff_t input(void *ctx, uint8_t *buf, size_t size) {
    struct run *s = ctx;
    ssize_t n;
    do { n = read(s->src, buf, size); } while (n < 0 && errno == EINTR);
    if (n > 0) s->in += n;
    return n;
}

static ptrdiff_t output(void *ctx, const uint8_t *buf, size_t size) {
    struct run *s = ctx;
    if (size > s->limit - s->out) return -1;
    ssize_t n;
    do { n = write(s->dst, buf, size); } while (n < 0 && errno == EINTR);
    if (n > 0) {
        if (!s->out) s->first_ns = now_ns();
        s->out += n;
    }
    return n;
}

static int direct_zstd(struct run *s) {
    size_t insize = ZSTD_DStreamInSize(), outsize = ZSTD_DStreamOutSize();
    void *ibuf = malloc(insize), *obuf = malloc(outsize);
    ZSTD_DStream *decoder = ZSTD_createDStream();
    if (!ibuf || !obuf || !decoder) return 1;
    size_t need = ZSTD_initDStream(decoder);
    int rc = 0;
    while (need && !rc) {
        ptrdiff_t n = input(s, ibuf, insize);
        if (n <= 0) { rc = 1; break; }
        ZSTD_inBuffer in = {ibuf, (size_t)n, 0};
        size_t produced;
        do {
            ZSTD_outBuffer out = {obuf, outsize, 0};
            need = ZSTD_decompressStream(decoder, &out, &in);
            if (ZSTD_isError(need)) {
                fprintf(stderr, "%s\n", ZSTD_getErrorName(need)); rc = 1; break;
            }
            produced = out.pos;
            for (size_t pos = 0; pos < produced;) {
                ptrdiff_t k = output(s, (uint8_t *)obuf + pos, produced - pos);
                if (k <= 0) { rc = 1; break; }
                pos += k;
            }
            if (!need && in.pos != in.size) rc = 1;
        } while (need && !rc && (in.pos < in.size || produced == outsize));
    }
    ZSTD_freeDStream(decoder); free(ibuf); free(obuf);
    return rc;
}

/* Prepare only this benchmark input and query residency without faulting pages in. */
static int cache_state(const char *action, const char *path) {
    int fd = open(path, O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st) || !st.st_size) return 1;
    if (!strcmp(action, "warm")) {
        unsigned char buf[128 * 1024];
        ssize_t n;
        do { n = read(fd, buf, sizeof buf); } while (n > 0 || (n < 0 && errno == EINTR));
        if (n < 0) return 1;
    } else if (!strcmp(action, "cold")) {
        int err = posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED);
        if (err) { fprintf(stderr, "posix_fadvise: %s\n", strerror(err)); return 1; }
    } else return 2;
    size_t pages = ((size_t)st.st_size + getpagesize() - 1) / getpagesize();
    void *map = mmap(NULL, st.st_size, PROT_NONE, MAP_PRIVATE, fd, 0);
    unsigned char *resident = calloc(pages, 1);
    if (map == MAP_FAILED || !resident || mincore(map, st.st_size, resident)) {
        perror("input page residency"); return 1;
    }
    size_t found = 0;
    for (size_t i = 0; i < pages; ++i) found += resident[i] & 1;
    printf("{\"kind\":\"cache\",\"cache\":\"%s\",\"resident_pages\":%zu,\"total_pages\":%zu}\n",
           action, found, pages);
    munmap(map, st.st_size); free(resident); close(fd);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 4 && !strcmp(argv[1], "cache")) return cache_state(argv[2], argv[3]);
    if (argc != 6 && argc != 7) return 2;
    const char *mode = argv[1];
    unsigned threads = (unsigned)strtoul(argv[4], NULL, 10);
    size_t budget = 0;
    if (argc == 7) {
        char *end;
        unsigned long mib = strtoul(argv[6], &end, 10);
        if (end == argv[6] || *end || argv[6][0] == '-' || mib > (SIZE_MAX >> 20)) return 2;
        budget = (size_t)mib << 20;
    }
    struct run s = {.limit = strtoull(argv[5], NULL, 10)};
    uint64_t begin = apk_bench_boundary(0);
    s.src = open(argv[2], O_RDONLY);
    s.dst = open(argv[3], O_WRONLY | O_CREAT | O_EXCL, 0600);
    struct stat st;
    if (s.src < 0 || s.dst < 0 || fstat(s.src, &st)) { perror("open/stat"); return 1; }
    int rc;
    if (!strcmp(mode, "v4") || !strcmp(mode, "stream")) {
        uint64_t written = 0;
        rc = apk_replay_restore_stream(input, &s, output, &s, s.limit, threads, budget, &written);
        if (written != s.out) rc = 1;
#ifndef APK_BENCH_STREAM_ONLY
    } else if (!strcmp(mode, "file")) {
        uint64_t written = 0;
        rc = apk_replay_restore_fds(s.src, s.dst, s.limit, threads, budget, &written);
        struct stat out;
        if (fstat(s.dst, &out) || (uint64_t)out.st_size != written) rc = 1;
        s.in = st.st_size;
        s.out = written;
#endif
    } else if (!strcmp(mode, "zstd") && threads == 1) {
        rc = direct_zstd(&s);
    } else return 2;
    if (rc || s.in != (uint64_t)st.st_size || s.out != s.limit) {
        fprintf(stderr, "decode %s rc=%d input=%" PRIu64 " output=%" PRIu64 "\n", mode, rc, s.in, s.out);
        return 1;
    }
    uint64_t written_ns = apk_bench_boundary(1);
    if (fdatasync(s.dst) || close(s.dst) || close(s.src)) { perror("flush/close"); return 1; }
    uint64_t closed = now_ns();
    struct rusage usage;
    struct utsname uts;
    if (getrusage(RUSAGE_SELF, &usage) || uname(&uts)) return 1;
    char first_write[40] = "null";
    if (s.first_ns) snprintf(first_write, sizeof first_write, "%.3f", (s.first_ns-begin)/1e6);
    printf("{\"kind\":\"run\",\"arch\":\"%s\",\"pid\":%d,\"mode\":\"%s\",\"threads\":%u,"
           "\"zstd_version\":\"%s\",\"input_bytes\":%" PRIu64 ",\"output_bytes\":%" PRIu64 ","
           "\"first_write_ms\":%s,\"restore_ms\":%.3f,\"synced_ms\":%.3f,\"rss_kib\":%ld",
           uts.machine, getpid(), mode, threads, ZSTD_versionString(), s.in, s.out,
           first_write, (written_ns-begin)/1e6, (closed-begin)/1e6, usage.ru_maxrss);
#ifdef APK_BENCH_PROFILE
    printf(",\"boot_start_ns\":%" PRIu64 ",\"boot_end_ns\":%" PRIu64
           ",\"process_cpu_ns\":%" PRIu64 ",\"max_boundary_read_ns\":%" PRIu64,
           profile_points[0].boot_ns, profile_points[1].boot_ns,
           profile_points[1].cpu_ns - profile_points[0].cpu_ns,
           profile_points[0].read_span_ns > profile_points[1].read_span_ns ?
               profile_points[0].read_span_ns : profile_points[1].read_span_ns);
#endif
    puts("}");
    return 0;
}
