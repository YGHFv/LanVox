/* Main-only standalone regression of the SAME private production predicate.
 * This does not run a provider, connect PipeWire, or prove a CI failure cause.
 */
#include "../../apps/desktop/src-tauri/src/native/production-node-identity.h"
#include <assert.h>
#include <errno.h>
#include <stdio.h>

static const struct lanvox_node_identity_expected expected = {"7", "11", "9", 23u};
static struct lanvox_node_identity_input matched(void)
{
    return (struct lanvox_node_identity_input){"lanvox-capture", "7", "11", "9", "23"};
}
static void field(struct lanvox_node_identity_input *input, unsigned bit, const char *value)
{
    switch (bit) {
    case 0: input->name = value; break;
    case 1: input->operation = value; break;
    case 2: input->epoch = value; break;
    case 3: input->target = value; break;
    case 4: input->app_pid = value; break;
    default: assert(false);
    }
}
int main(void)
{
    errno = EDOM;
    struct lanvox_node_identity_result result = lanvox_node_identity_check(matched(), expected, false);
    assert(result.mismatch_mask == 0u && result.missing_mask == 0u && !result.invalid_pid);
    assert(errno == EDOM); /* pure matched check does not publish an error */
    /* Every bit in isolation and every combined subset, including duplicate.
     * No duplicate truth implementation is used to evaluate the predicate.
     */
    for (unsigned mask = 1u; mask < 64u; ++mask) {
        struct lanvox_node_identity_input input = matched();
        for (unsigned bit = 0; bit < 5u; ++bit)
            if (mask & (1u << bit)) field(&input, bit, "wrong");
        result = lanvox_node_identity_check(input, expected, (mask & LANVOX_NODE_DUPLICATE) != 0u);
        assert(result.mismatch_mask == mask && result.missing_mask == 0u);
        assert(result.invalid_pid == ((mask & LANVOX_NODE_APP_PID) != 0u));
    }
    for (unsigned bit = 0; bit < 5u; ++bit) {
        struct lanvox_node_identity_input input = matched();
        field(&input, bit, NULL);
        result = lanvox_node_identity_check(input, expected, false);
        assert(result.mismatch_mask == (1u << bit) && result.missing_mask == (1u << bit));
        assert(!result.invalid_pid); /* missing and present-invalid remain distinct */
        field(&input, bit, "");
        result = lanvox_node_identity_check(input, expected, false);
        assert(result.mismatch_mask == (1u << bit) && result.missing_mask == 0u);
        assert(result.invalid_pid == (bit == 4u));
    }
    result = lanvox_node_identity_check((struct lanvox_node_identity_input){0}, expected, true);
    assert(result.mismatch_mask == 63u && result.missing_mask == 31u && !result.invalid_pid);
    const char *invalid[] = {"", "-23", "+23", " 23", "23 ", "2x", "4294967296", "999999999999999999999999"};
    for (unsigned i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        struct lanvox_node_identity_input input = matched();
        input.app_pid = invalid[i];
        result = lanvox_node_identity_check(input, expected, false);
        assert(result.mismatch_mask == LANVOX_NODE_APP_PID && result.missing_mask == 0u && result.invalid_pid);
    }
    struct lanvox_node_identity_input input = matched();
    input.app_pid = "24";
    result = lanvox_node_identity_check(input, expected, false);
    assert(result.mismatch_mask == LANVOX_NODE_APP_PID && !result.invalid_pid);
    input.app_pid = "00023"; /* original parser accepts numeric leading zeroes */
    result = lanvox_node_identity_check(input, expected, false);
    assert(result.mismatch_mask == 0u && !result.invalid_pid);
    input = matched(); input.operation = "07"; input.epoch = "011"; input.target = "09";
    result = lanvox_node_identity_check(input, expected, false);
    assert(result.mismatch_mask == (LANVOX_NODE_OPERATION | LANVOX_NODE_EPOCH | LANVOX_NODE_TARGET));
    uint32_t number = 0;
    assert(parse_u32("4294967295", &number) && number == UINT32_MAX);
    assert(!parse_u32("4294967296", &number));
    assert(!equal(NULL, "lanvox-capture") && !equal("lanvox-capture", NULL));
    puts("PASS: shared original node identity predicate, six bits and missing/invalid distinctions");
    return 0;
}
