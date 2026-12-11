/* Private diagnostic ABI. Never included by the product library. */
#ifndef LANVOX_NATIVE_INIT_V1_H
#define LANVOX_NATIVE_INIT_V1_H

struct lanvox_native_init;

/* No remote FD has been transferred at this point. NULL is ordinary setup
 * failure. Caller must already have selected the private absolute config. */
struct lanvox_native_init *lanvox_native_init_create(void);

/* Irreversible child-local FD transfer. This returns only on native success.
 * Every failure exits the entire fresh helper without touching the integer
 * again. early=1 requests the existing nonexistent-protocol qualification. */
void lanvox_native_init_connect(struct lanvox_native_init *owner,
                               int remote_fd, int early);

/* Valid only after successful connect, exactly once, on the creating thread. */
void lanvox_native_init_disconnect(struct lanvox_native_init *owner);

/* Valid after create before connect, or after successful disconnect. */
void lanvox_native_init_destroy(struct lanvox_native_init *owner);

#endif
