#include <jni.h>
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "apk_replay.h"

/* Private, statically linked entry points from src/ffi/android.rs. */
extern int64_t storepack_sdk_file(const char *, const char *, uint64_t, uint32_t,
                                 uint64_t, char *, size_t);
extern int64_t storepack_sdk_stream(apk_replay_read_fn, apk_replay_write_fn, void *,
                                   uint64_t, uint32_t, uint64_t, char *, size_t);
extern int64_t storepack_sdk_segment(const char *, const char *, apk_replay_read_fn, void *,
                                    uint64_t, uint64_t, uint32_t, uint64_t, char *, size_t);

extern int64_t storepack_sdk_to_file(apk_replay_read_fn, void *, const char *, uint64_t,
                                     uint32_t, uint64_t, char *, size_t);
extern int64_t storepack_sdk_open_o4(const char *, const char *, uint64_t, uint32_t,
                                     uint64_t, char *, size_t);
extern int64_t storepack_sdk_groups(uint64_t, uint32_t, uint32_t, apk_replay_read_fn,
                                    void *, char *, size_t);
extern int64_t storepack_sdk_o4_action(uint64_t, uint32_t, uint32_t, char *, size_t);

enum { CHUNK = 128 * 1024 };
static jmethodID read_bytes;
static jmethodID write_bytes;

struct streams {
    JNIEnv *env;
    jobject input, output;
    jbyteArray in_buffer, out_buffer;
};

/* Preserve the original exception when an application stream throws. */
static void fail(JNIEnv *env, const char *message) {
    if ((*env)->ExceptionCheck(env)) return;
    jclass ex = (*env)->FindClass(env, "java/io/IOException");
    if (ex) (*env)->ThrowNew(env, ex, message);
}

static int copy_path(JNIEnv *env, jbyteArray path, char *dest) {
    jsize n = (*env)->GetArrayLength(env, path);
    if (n <= 0 || n >= PATH_MAX) {
        fail(env, "Invalid file path length");
        return 0;
    }
    (*env)->GetByteArrayRegion(env, path, 0, n, (jbyte *)dest);
    if ((*env)->ExceptionCheck(env)) return 0;
    if (memchr(dest, 0, n)) {
        fail(env, "Invalid NUL in path");
        return 0;
    }
    dest[n] = 0;
    return 1;
}

static jlong restore_file(JNIEnv *env, jclass cls, jbyteArray source, jbyteArray target,
                          jlong limit, jint threads, jlong budget) {
    (void)cls;
    char src[PATH_MAX], dst[PATH_MAX], error[256];
    if (!copy_path(env, source, src) || !copy_path(env, target, dst)) return -1;
    int64_t n = storepack_sdk_file(src, dst, limit, threads, budget, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

/* The codec invokes both callbacks on the thread that entered JNI. Region
 * copies need no pinned Java array or JNI critical section across blocking I/O. */
static ptrdiff_t read_chunk(void *ctx, uint8_t *dst, size_t len) {
    struct streams *s = ctx;
    JNIEnv *env = s->env;
    if (!len) return 0;
    jint request = (jint)(len < CHUNK ? len : CHUNK);
    jint n = (*env)->CallIntMethod(env, s->input, read_bytes, s->in_buffer, 0, request);
    if ((*env)->ExceptionCheck(env)) return -1;
    if (n == -1) return 0;
    if (n <= 0 || n > request) {
        fail(env, "Invalid byte count from InputStream.read");
        return -1;
    }
    (*env)->GetByteArrayRegion(env, s->in_buffer, 0, n, (jbyte *)dst);
    return (*env)->ExceptionCheck(env) ? -1 : n;
}

static ptrdiff_t write_chunk(void *ctx, const uint8_t *src, size_t len) {
    struct streams *s = ctx;
    JNIEnv *env = s->env;
    jint n = (jint)(len < CHUNK ? len : CHUNK);
    (*env)->SetByteArrayRegion(env, s->out_buffer, 0, n, (const jbyte *)src);
    if ((*env)->ExceptionCheck(env)) return -1;
    (*env)->CallVoidMethod(env, s->output, write_bytes, s->out_buffer, 0, n);
    return (*env)->ExceptionCheck(env) ? -1 : n;
}

static jlong restore_stream(JNIEnv *env, jclass cls, jobject in, jobject out,
                            jlong limit, jint threads, jlong budget) {
    (void)cls;
    struct streams s = {env, in, out, NULL, NULL};
    s.in_buffer = (*env)->NewByteArray(env, CHUNK);
    if (!s.in_buffer) return -1;
    s.out_buffer = (*env)->NewByteArray(env, CHUNK);
    if (!s.out_buffer) return -1;
    char error[256];
    int64_t n = storepack_sdk_stream(read_chunk, write_chunk, &s, limit,
                                     threads, budget, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

/* Positioned output stays in native code. A network source needs only the
 * input array. A local source needs no Java payload buffers at all. */
static jlong restore_segment(JNIEnv *env, jclass cls, jobject in, jbyteArray source,
                             jbyteArray target, jlong offset, jlong limit, jint threads,
                             jlong budget) {
    (void)cls;
    if ((in == NULL) == (source == NULL) || !target || offset < 0) {
        fail(env, "Invalid segment arguments");
        return -1;
    }
    char src[PATH_MAX], dst[PATH_MAX], error[256];
    if (!copy_path(env, target, dst)) return -1;
    struct streams s = {env, in, NULL, NULL, NULL};
    if (in) {
        s.in_buffer = (*env)->NewByteArray(env, CHUNK);
        if (!s.in_buffer) return -1;
    } else if (!copy_path(env, source, src)) {
        return -1;
    }
    int64_t n = storepack_sdk_segment(in ? NULL : src, dst, read_chunk, &s, offset,
                                      limit, threads, budget, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

static jlong restore_to_file(JNIEnv *env, jclass cls, jobject in, jbyteArray target,
                              jlong limit, jint threads, jlong budget) {
    (void)cls;
    char dst[PATH_MAX], error[256];
    if (!copy_path(env, target, dst)) return -1;
    struct streams s = {env, in, NULL, NULL, NULL};
    s.in_buffer = (*env)->NewByteArray(env, CHUNK);
    if (!s.in_buffer) return -1;
    int64_t n = storepack_sdk_to_file(read_chunk, &s, dst, limit, threads, budget, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

static jlong open_o4(JNIEnv *env, jclass cls, jbyteArray index, jbyteArray work,
                     jlong limit, jint threads, jlong budget) {
    (void)cls;
    char src[PATH_MAX], dst[PATH_MAX], error[256];
    if (!copy_path(env, index, src) || !copy_path(env, work, dst)) return -1;
    int64_t id = storepack_sdk_open_o4(src, dst, limit, threads, budget, error, sizeof(error));
    if (id < 0) fail(env, error);
    return id;
}

static jlong restore_groups(JNIEnv *env, jclass cls, jlong id, jint first, jint count, jobject in) {
    (void)cls;
    struct streams s = {env, in, NULL, NULL, NULL};
    s.in_buffer = (*env)->NewByteArray(env, CHUNK);
    if (!s.in_buffer) return -1;
    char error[256];
    int64_t n = storepack_sdk_groups(id, first, count, read_chunk, &s, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

static jlong o4_action(JNIEnv *env, jclass cls, jlong id, jint action, jint group) {
    (void)cls;
    char error[256];
    int64_t n = storepack_sdk_o4_action(id, action, group, error, sizeof(error));
    if (n < 0) fail(env, error);
    return n;
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)reserved;
    JNIEnv *env;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
    jclass input = (*env)->FindClass(env, "java/io/InputStream");
    if (!input) return JNI_ERR;
    read_bytes = (*env)->GetMethodID(env, input, "read", "([BII)I");
    if (!read_bytes) return JNI_ERR;
    jclass output = (*env)->FindClass(env, "java/io/OutputStream");
    if (!output) return JNI_ERR;
    write_bytes = (*env)->GetMethodID(env, output, "write", "([BII)V");
    if (!write_bytes) return JNI_ERR;
    jclass bridge = (*env)->FindClass(env, "io/github/zzjzzj1/storepack/NativeBridge");
    if (!bridge) return JNI_ERR;
    static const JNINativeMethod methods[] = {
        {"restoreFile", "([B[BJIJ)J", (void *)restore_file},
        {"restoreToFile", "(Ljava/io/InputStream;[BJIJ)J", (void *)restore_to_file},
        {"openO4", "([B[BJIJ)J", (void *)open_o4},
        {"restoreGroups", "(JIILjava/io/InputStream;)J", (void *)restore_groups},
        {"o4Action", "(JII)J", (void *)o4_action},
        {"restore", "(Ljava/io/InputStream;Ljava/io/OutputStream;JIJ)J", (void *)restore_stream},
        {"restoreSegment", "(Ljava/io/InputStream;[B[BJJIJ)J", (void *)restore_segment},
    };
    if ((*env)->RegisterNatives(env, bridge, methods,
                              sizeof(methods) / sizeof(methods[0])) != JNI_OK) return JNI_ERR;
    return JNI_VERSION_1_6;
}
