/*
 * A fixed `getrandom` for the instruction bench, loaded with LD_PRELOAD into
 * the command Gungraun spawns to measure (#2634). `run.sh` builds it; the
 * bench passes it.
 *
 * std seeds every `HashMap` from `getrandom` (through a weak libc symbol, so
 * a preloaded definition wins), and the seed changes the heap layout the
 * measured operation starts from. Fixed, every run counts the same. This
 * replaces no randomness elsewhere: only the command Gungraun spawns to measure
 * (`setarch`, the Valgrind wrapper, the measured process) loads it.
 * The bench checks the seed it gets and panics when this is not in effect.
 */
#include <errno.h>
#include <string.h>
#include <sys/types.h>

#define FIXED_BYTE 0x2a

ssize_t getrandom(void *buffer, size_t length, unsigned int flags) {
    (void)flags;
    memset(buffer, FIXED_BYTE, length);
    return (ssize_t)length;
}

int getentropy(void *buffer, size_t length) {
    if (length > 256) {
        errno = EIO;
        return -1;
    }
    memset(buffer, FIXED_BYTE, length);
    return 0;
}
