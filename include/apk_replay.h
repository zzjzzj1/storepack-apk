#ifndef APK_REPLAY_H
#define APK_REPLAY_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* A zero status indicates success. Provide valid nonoverlapping buffers. The
   caller chooses an acceptable size limit before allocating the destination. */
int apk_replay_output_size(const uint8_t *wire, size_t wire_size,
                           size_t limit, size_t *apk_size);
/* Writes exactly apk_size bytes on success. Discard dst on error.
   threads=0 selects the four-worker restore pool. */
int apk_replay_restore(const uint8_t *wire, size_t wire_size,
                       uint8_t *dst, size_t apk_size, unsigned int threads);
/* Sequential input/output on the calling thread. A callback returns its byte
   count, a negative value on failure, or (for read) zero at EOF. Short reads
   and writes are supported. Consume/publish the completed APK on success.
   ZZJZZH01 archives require no scratch file. buffer_budget limits in-flight I/O buffers
   in bytes (minimum 25 MiB). Zero selects 40 MiB for O1, 100 MiB from the
   first structured O2 frame, or 133 MiB for O3.
   O3 needs its Zstd window, decoder overhead and at least one record.
   A smaller nonzero budget returns an error. threads=0 selects four workers.
   output_size is assigned on success. */
typedef ptrdiff_t (*apk_replay_read_fn)(void *ctx, uint8_t *buf, size_t size);
typedef ptrdiff_t (*apk_replay_write_fn)(void *ctx, const uint8_t *buf, size_t size);
int apk_replay_restore_stream(apk_replay_read_fn read, void *read_ctx,
                              apk_replay_write_fn write, void *write_ctx,
                              uint64_t limit, unsigned int threads, size_t buffer_budget,
                              uint64_t *output_size);
#if defined(__unix__) || defined(__APPLE__)
/* Borrow distinct regular file descriptors. The output must be empty, writable
   and opened without O_APPEND. Discard partial output on failure. Positions and
   ownership stay with the caller. Frames can be decoded at disjoint offsets.
   Zero threads or buffer_budget selects the same default as restore_stream. */
int apk_replay_restore_fds(int input_fd, int output_fd, uint64_t limit,
                           unsigned int threads, size_t buffer_budget,
                           uint64_t *output_size);
#endif
#ifdef __cplusplus
}
#endif
#endif
