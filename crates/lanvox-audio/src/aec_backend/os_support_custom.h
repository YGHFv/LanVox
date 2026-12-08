/* LanVox project allocator policy; MIT OR Apache-2.0.
 * Upstream init has unchecked allocations. Null must never flow into it.
 * Worker-only allocation failure is process-fatal, like Rust's default OOM;
 * no Rust callback/longjmp/unwind and no false recoverable InitError claim.
 */
#ifndef LANVOX_OS_SUPPORT_CUSTOM_H
#define LANVOX_OS_SUPPORT_CUSTOM_H
#include <stdlib.h>
#include <stddef.h>
#define OVERRIDE_SPEEX_ALLOC
#define OVERRIDE_SPEEX_ALLOC_SCRATCH
#define OVERRIDE_SPEEX_REALLOC
#define OVERRIDE_SPEEX_FREE
#define OVERRIDE_SPEEX_FREE_SCRATCH
#define OVERRIDE_SPEEX_FATAL
static inline size_t lanvox_alloc_size(int size) {
    if (size < 0) abort();
    /* Fixed backend parameters use positive sizes. Keep zero nonnull without
       relying on implementation-defined calloc/realloc(ptr,0) semantics. */
    return size == 0 ? (size_t)1 : (size_t)size;
}
static inline void *speex_alloc(int size) {
    void *result = calloc(lanvox_alloc_size(size), 1);
    if (!result) abort();
    return result;
}
static inline void *speex_alloc_scratch(int size) { return speex_alloc(size); }
static inline void *speex_realloc(void *ptr, int size) {
    void *result = realloc(ptr, lanvox_alloc_size(size));
    if (!result) abort();
    return result;
}
static inline void speex_free(void *ptr) { free(ptr); }
static inline void speex_free_scratch(void *ptr) { free(ptr); }
static inline void _speex_fatal(const char *text, const char *file, int line) {
    (void)text; (void)file; (void)line;
    abort();
}
#endif
