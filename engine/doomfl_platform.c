#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <setjmp.h>
#include <stdlib.h>
#include "doomgeneric.h"
#define DOOMFL_PIXELS (DOOMGENERIC_RESX * DOOMGENERIC_RESY)
#define DOOMFL_KEY_QUEUE 128
static uint32_t g_frame[DOOMFL_PIXELS];
static CRITICAL_SECTION g_frame_lock, g_key_lock, g_mouse_lock;
static int g_locks_ready = 0;
static jmp_buf g_engine_recovery;
static volatile LONG g_recovery_ready = 0;
static unsigned short g_keys[DOOMFL_KEY_QUEUE];
static unsigned int g_key_read = 0, g_key_write = 0;
#define DOOMFL_MOUSE_QUEUE 256
typedef struct { int dx, dy, buttons; } doomfl_mouse_event;
static doomfl_mouse_event g_mouse_events[DOOMFL_MOUSE_QUEUE];
static unsigned int g_mouse_read = 0, g_mouse_write = 0;
extern void doomgeneric_Create(int argc, char **argv);
extern void doomgeneric_Tick(void);
extern void I_ShutdownSound(void);

void doomfl_engine_error_exit(void) {
    if (InterlockedCompareExchange(&g_recovery_ready, 0, 0)) longjmp(g_engine_recovery, 1);
    abort();
}
void DG_Init(void) {
    InitializeCriticalSection(&g_frame_lock);
    InitializeCriticalSection(&g_key_lock);
    InitializeCriticalSection(&g_mouse_lock);
    g_locks_ready = 1;
    memset(g_frame, 0, sizeof(g_frame));
}
void DG_DrawFrame(void) {
    if (!g_locks_ready || DG_ScreenBuffer == NULL) return;
    EnterCriticalSection(&g_frame_lock);
    memcpy(g_frame, DG_ScreenBuffer, sizeof(g_frame));
    LeaveCriticalSection(&g_frame_lock);
}
void DG_SleepMs(uint32_t ms) { Sleep(ms); }
uint32_t DG_GetTicksMs(void) { return (uint32_t)GetTickCount(); }
void DG_SetWindowTitle(const char *title) { (void)title; }
int DG_GetMouse(int *dx, int *dy, int *buttons) {
    doomfl_mouse_event item;
    if (!g_locks_ready) return 0;
    EnterCriticalSection(&g_mouse_lock);
    if (g_mouse_read == g_mouse_write) {
        LeaveCriticalSection(&g_mouse_lock);
        return 0;
    }
    item = g_mouse_events[g_mouse_read];
    g_mouse_read = (g_mouse_read + 1) % DOOMFL_MOUSE_QUEUE;
    LeaveCriticalSection(&g_mouse_lock);
    if (dx) *dx = item.dx;
    if (dy) *dy = item.dy;
    if (buttons) *buttons = item.buttons;
    return 1;
}

int DG_GetKey(int *pressed, unsigned char *doomKey) {
    unsigned short item;
    if (!g_locks_ready) return 0;
    EnterCriticalSection(&g_key_lock);
    if (g_key_read == g_key_write) { LeaveCriticalSection(&g_key_lock); return 0; }
    item = g_keys[g_key_read];
    g_key_read = (g_key_read + 1) % DOOMFL_KEY_QUEUE;
    LeaveCriticalSection(&g_key_lock);
    *pressed = (item >> 8) & 1;
    *doomKey = (unsigned char)(item & 0xff);
    return 1;
}
__declspec(dllexport) int doomfl_engine_init(const char *wad_path) {
    static char app[] = "DOOM-FL", iwad[] = "-iwad", no_gui[] = "-nogui";
    static char *argv[4];
    if (wad_path == NULL || wad_path[0] == '\0') return 0;
    argv[0] = app; argv[1] = iwad; argv[2] = (char *)wad_path; argv[3] = no_gui;
    if (setjmp(g_engine_recovery) != 0) {
        InterlockedExchange(&g_recovery_ready, 0);
        return 0;
    }
    InterlockedExchange(&g_recovery_ready, 1);
    doomgeneric_Create(4, argv);
    InterlockedExchange(&g_recovery_ready, 0);
    return 1;
}
__declspec(dllexport) int doomfl_engine_tick(void) {
    if (setjmp(g_engine_recovery) != 0) {
        InterlockedExchange(&g_recovery_ready, 0);
        return 0;
    }
    InterlockedExchange(&g_recovery_ready, 1);
    doomgeneric_Tick();
    InterlockedExchange(&g_recovery_ready, 0);
    return 1;
}
__declspec(dllexport) void doomfl_push_mouse(int dx, int dy, int buttons) {
    unsigned int next;
    if (!g_locks_ready) return;
    EnterCriticalSection(&g_mouse_lock);
    next = (g_mouse_write + 1) % DOOMFL_MOUSE_QUEUE;
    if (next == g_mouse_read) {
        /* Preserve the latest button state and accumulated movement if the
           UI produces events faster than the engine can consume them. */
        unsigned int last = (g_mouse_write + DOOMFL_MOUSE_QUEUE - 1) % DOOMFL_MOUSE_QUEUE;
        g_mouse_events[last].dx += dx;
        g_mouse_events[last].dy += dy;
        g_mouse_events[last].buttons = buttons;
    } else {
        g_mouse_events[g_mouse_write].dx = dx;
        g_mouse_events[g_mouse_write].dy = dy;
        g_mouse_events[g_mouse_write].buttons = buttons;
        g_mouse_write = next;
    }
    LeaveCriticalSection(&g_mouse_lock);
}
__declspec(dllexport) void doomfl_push_key(unsigned char key, int pressed);
static int g_mouse_turn_accum = 0;
__declspec(dllexport) void doomfl_copy_frame(uint32_t *destination, size_t pixel_count) {
    if (destination == NULL || pixel_count < DOOMFL_PIXELS || !g_locks_ready) return;
    EnterCriticalSection(&g_frame_lock);
    memcpy(destination, g_frame, sizeof(g_frame));
    LeaveCriticalSection(&g_frame_lock);
}
__declspec(dllexport) void doomfl_push_key(unsigned char key, int pressed) {
    unsigned int next;
    if (!g_locks_ready) return;
    EnterCriticalSection(&g_key_lock);
    next = (g_key_write + 1) % DOOMFL_KEY_QUEUE;
    if (next != g_key_read) { g_keys[g_key_write] = (unsigned short)(((pressed ? 1 : 0) << 8) | key); g_key_write = next; }
    LeaveCriticalSection(&g_key_lock);
}


/* Lock-free SPSC audio queue: SDL_mixer produces 44.1 kHz stereo S16,
   the VST3 process callback consumes and resamples it to the host rate. */
#define DOOMFL_AUDIO_CAPACITY 131072
#define DOOMFL_AUDIO_MASK (DOOMFL_AUDIO_CAPACITY - 1)
static int16_t g_audio_ring[DOOMFL_AUDIO_CAPACITY * 2];
static volatile LONG g_audio_write = 0;
static volatile LONG g_audio_read = 0;
static double g_audio_phase = 0.0;

__declspec(dllexport) void doomfl_audio_postmix(void *userdata, unsigned char *stream, int length) {
    const int16_t *input = (const int16_t *)stream;
    int frames = length / (int)(sizeof(int16_t) * 2);
    int i;
    (void)userdata;
    for (i = 0; i < frames; ++i) {
        LONG write_pos = InterlockedCompareExchange(&g_audio_write, 0, 0);
        LONG read_pos = InterlockedCompareExchange(&g_audio_read, 0, 0);
        if ((LONG)(write_pos - read_pos) >= DOOMFL_AUDIO_CAPACITY) {
            continue; /* Drop newest audio rather than blocking either thread. */
        }
        g_audio_ring[((unsigned int)write_pos & DOOMFL_AUDIO_MASK) * 2] = input[i * 2];
        g_audio_ring[((unsigned int)write_pos & DOOMFL_AUDIO_MASK) * 2 + 1] = input[i * 2 + 1];
        InterlockedExchange(&g_audio_write, write_pos + 1);
    }
}

__declspec(dllexport) void doomfl_audio_pull_frame(float host_rate, float *left, float *right) {
    LONG read_pos = InterlockedCompareExchange(&g_audio_read, 0, 0);
    LONG write_pos = InterlockedCompareExchange(&g_audio_write, 0, 0);
    LONG available = write_pos - read_pos;
    double step;
    double fraction;
    LONG advance;
    int index0, index1;
    float l0, r0, l1, r1;

    if (left == NULL || right == NULL) return;
    *left = 0.0f;
    *right = 0.0f;
    if (available < 2) return;

    index0 = ((unsigned int)read_pos & DOOMFL_AUDIO_MASK) * 2;
    index1 = ((unsigned int)(read_pos + 1) & DOOMFL_AUDIO_MASK) * 2;
    l0 = (float)g_audio_ring[index0] / 32768.0f;
    r0 = (float)g_audio_ring[index0 + 1] / 32768.0f;
    l1 = (float)g_audio_ring[index1] / 32768.0f;
    r1 = (float)g_audio_ring[index1 + 1] / 32768.0f;

    fraction = g_audio_phase;
    *left = l0 + (l1 - l0) * (float)fraction;
    *right = r0 + (r1 - r0) * (float)fraction;

    if (host_rate < 8000.0f || host_rate > 384000.0f) host_rate = 44100.0f;
    step = 44100.0 / (double)host_rate;
    g_audio_phase += step;
    advance = (LONG)g_audio_phase;
    if (advance > 0) {
        if (advance >= available) {
            advance = available - 1;
            g_audio_phase = 0.0;
        } else {
            g_audio_phase -= (double)advance;
        }
        InterlockedExchange(&g_audio_read, read_pos + advance);
    }
}


__declspec(dllexport) void doomfl_engine_shutdown(void) {
    /* Called on the engine thread before the plugin library can be unloaded. */
    I_ShutdownSound();
}
