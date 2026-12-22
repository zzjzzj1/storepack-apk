#define _GNU_SOURCE
#include <jni.h>
#include <time.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/resource.h>
#include <stdint.h>
#include <errno.h>
#include <sched.h>

#define JNI(x) JNIEXPORT jlong JNICALL Java_io_github_zzjzzj1_storepack_demo_BenchDriver_##x

static int64_t now(clockid_t clockid) {
    struct timespec s;
    if (clock_gettime(clockid, &s)) return -1;
    return (int64_t)s.tv_sec * 1000000000 + s.tv_nsec;
}

JNI(cpu)(JNIEnv *e, jclass c) {
    return now(CLOCK_PROCESS_CPUTIME_ID);
}

JNI(boot)(JNIEnv *e, jclass c) {
    return now(CLOCK_BOOTTIME);
}

JNI(rss)(JNIEnv *e, jclass c) {
    struct rusage r;
    if (getrusage(RUSAGE_SELF, &r)) return -1;
    return r.ru_maxrss;
}

JNI(mask)(JNIEnv *e, jclass c) {
    cpu_set_t mask;
    CPU_ZERO(&mask);
    if (sched_getaffinity(0, sizeof mask, &mask)) return -1;
    long m = 0;
    for (int i = 0; i < 31; ++i)
        if (CPU_ISSET(i, &mask)) m |= 1L << i;
    return m;
}

static int read_all(int fd) {
    char buf[131072];
    if (lseek(fd, 0, SEEK_SET) < 0) return -1;
    ssize_t n;
    do {
        n = read(fd, buf, sizeof(buf));
    } while (n > 0 || (n < 0 && errno == EINTR));
    return n == 0 ? 0 : -1;
}

/* Pack the resident page count in the high word and total pages in the low word. */
JNI(prepare)(JNIEnv *e, jclass c, jstring jpath, jboolean hot) {
    const char *path = (*e)->GetStringUTFChars(e, jpath, NULL);
    if (!path) return -1;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    (*e)->ReleaseStringUTFChars(e, jpath, path);
    if (fd < 0) return -2;
    struct stat st;
    if (fstat(fd, &st) || st.st_size <= 0) {
        close(fd);
        return -3;
    }
    size_t n = st.st_size, ps = getpagesize(), pages = (n + ps - 1) / ps;
    unsigned char *res = malloc(pages);
    void *ptr = mmap(NULL, n, PROT_NONE, MAP_PRIVATE, fd, 0);
    jlong r = -4;
    if (!res || ptr == MAP_FAILED) goto done;
    for (int attempt = 0; attempt < 7; attempt++) {
        if (attempt > 0) usleep(50000 * attempt);
        if ((hot || attempt == 3 || attempt == 5) && read_all(fd)) {
            r = -5;
            break;
        }
        if (!hot && posix_fadvise(fd, 0, 0, POSIX_FADV_DONTNEED)) {
            r = -6;
            break;
        }
        if (mincore(ptr, n, res)) {
            r = -7;
            break;
        }
        size_t found = 0;
        for (size_t i = 0; i < pages; i++) found += res[i] & 1U;
        r = ((jlong)found << 32) | pages;
        if (found == (hot ? pages : 0)) break;
    }
done:
    free(res);
    if (ptr != MAP_FAILED) munmap(ptr, n);
    close(fd);
    return r;
}
