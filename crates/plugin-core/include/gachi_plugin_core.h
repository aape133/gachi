/* The gachi DAW plugin's core (crates/plugin-core, Rust): what the plugin does, apart from
 * any plugin format. A format's wrapper (plugin/vst3 with Steinberg's VST 3 SDK; an Audio
 * Unit later) makes one core per plugin instance and hands it each block.
 *
 * Threads: gachi_core_process on the host's audio thread; the others on any other thread,
 * never at the same time as each other for one core. No call blocks the audio thread, and
 * none lets a Rust panic out (gachi_core_process says it failed instead).
 */
#ifndef GACHI_PLUGIN_CORE_H
#define GACHI_PLUGIN_CORE_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct GachiCore GachiCore;

/* What gachi_core_process did with the block. */
enum {
    /* the input went to the output as it was (no app, bypassed, a render to a file): the
       output is as silent as the input was */
    GACHI_PASSED = 0,
    /* your sound and the others' mix: the output is not silent */
    GACHI_MIXED = 1,
    /* nothing to do (no frames, or a buffer missing): the output was not touched */
    GACHI_UNTOUCHED = 2,
    /* something went wrong inside: the output was left as the host gave it */
    GACHI_FAILED = -1,
};

/* A core for one plugin instance (null only when out of memory). */
GachiCore *gachi_core_new(void);

/* Frees it (and lets go of the bridge). Null is fine. */
void gachi_core_free(GachiCore *core);

/* The host's sample rate and largest block: buffers are made here, never on the audio thread. */
void gachi_core_setup(GachiCore *core, double sample_rate, int32_t max_block);

/* Activated (start looking for the gachi app) or deactivated (let go of the bridge at once,
   so another instance or a restarted app finds it free). */
void gachi_core_set_active(GachiCore *core, bool active);

/* One block: `in_channels` input and `out_channels` output channels (1 or 2 each; the host
   may hand the same buffers for both), `frames` frames. `offline`: a render to a file (plain
   pass-through: nothing sent, nothing of the room printed into it). `bypass`: the plugin's
   bypass. `own`: the plugin's "My sound" switch (your sound in the output). Returns one of
   the GACHI_ values above. */
int32_t gachi_core_process(GachiCore *core,
                           const float *const *inputs, int32_t in_channels,
                           float *const *outputs, int32_t out_channels,
                           int32_t frames, bool offline, bool bypass, bool own);

#ifdef __cplusplus
}
#endif

#endif
