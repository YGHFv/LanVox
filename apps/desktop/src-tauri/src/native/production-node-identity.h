/* Private qualification-provider predicate, not capture authority or wire ABI.
 * No property values, PIDs, paths or message bodies leave this pure check.
 */
#ifndef LANVOX_PRODUCTION_NODE_IDENTITY_H
#define LANVOX_PRODUCTION_NODE_IDENTITY_H
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

/* Shared original helpers. Text is exact; numeric PID intentionally retains
 * the original nonempty ASCII-digit/u32 parser, including leading zeroes.
 */
static inline bool equal(const char *a, const char *b) { return a && b && strcmp(a, b) == 0; }
static inline bool parse_u32(const char *text, uint32_t *value)
{
    uint64_t result = 0;
    if (!text || !*text)
        return false;
    for (const unsigned char *p = (const unsigned char *)text; *p; ++p) {
        if (*p < '0' || *p > '9')
            return false;
        result = result * 10u + (*p - '0');
        if (result > UINT32_MAX)
            return false;
    }
    *value = (uint32_t)result;
    return true;
}

enum lanvox_node_identity_bit {
    LANVOX_NODE_NAME = 1u << 0,
    LANVOX_NODE_OPERATION = 1u << 1,
    LANVOX_NODE_EPOCH = 1u << 2,
    LANVOX_NODE_TARGET = 1u << 3,
    LANVOX_NODE_APP_PID = 1u << 4,
    LANVOX_NODE_DUPLICATE = 1u << 5
};
struct lanvox_node_identity_input {
    const char *name, *operation, *epoch, *target, *app_pid;
};
struct lanvox_node_identity_expected {
    const char *operation, *epoch, *target;
    uint32_t app_pid;
};
struct lanvox_node_identity_result {
    uint32_t mismatch_mask; /* six bits, original six rejection predicates */
    uint32_t missing_mask; /* first five bits: NULL property, not empty text */
    bool invalid_pid; /* present PID text rejected by original u32 parser */
};
static inline struct lanvox_node_identity_result lanvox_node_identity_check(
    struct lanvox_node_identity_input input,
    struct lanvox_node_identity_expected expected, bool duplicate)
{
    uint32_t actual_pid = 0;
    const bool parsed_pid = parse_u32(input.app_pid, &actual_pid);
    /* Each original predicate is evaluated once. Unlike the old short-circuit
     * OR, all pure predicates are observed so combined failures are visible.
     */
    const bool matched[6] = {
        equal(input.name, "lanvox-capture"),
        equal(input.operation, expected.operation),
        equal(input.epoch, expected.epoch),
        equal(input.target, expected.target),
        parsed_pid && actual_pid == expected.app_pid,
        !duplicate
    };
    const char *const properties[5] = {
        input.name, input.operation, input.epoch, input.target, input.app_pid
    };
    struct lanvox_node_identity_result result = {0u, 0u, false};
    for (unsigned i = 0; i < 6u; ++i)
        if (!matched[i]) result.mismatch_mask |= 1u << i;
    for (unsigned i = 0; i < 5u; ++i)
        if (!properties[i]) result.missing_mask |= 1u << i;
    result.invalid_pid = input.app_pid && !parsed_pid;
    return result;
}
#endif
