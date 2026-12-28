#include <stdbool.h>
#include <stdint.h>

// Rust runs on a worker while AppKit owns the main thread.
int32_t login_run(void);
bool login_stopping(void);
void login_reply(const char *word);
void login_pixels(void *picture, const uint8_t *bgra, int32_t stride, int32_t w, int32_t h,
                  double pointsWide, double pointsHigh);

// Swift. All strings and buffers are borrowed for the call.
void login_note(const char *message);
int64_t login_console(void);
int64_t login_person(void);
uint32_t login_session(void);
int32_t login_version(const char *app, bool verify);
void login_page(const char *head, const char *note, const char *from, const char *no, const char *yes, bool digits);
void login_watch(bool on);
uint64_t login_screen(void *picture);
bool login_input(uint64_t stream, uint8_t key, double x, double y, int8_t steps,
                 bool right, bool twice, const char *text, bool enter);

// The right button is a variadic argument. Swift can't call that ABI.
#include <CoreGraphics/CGGeometry.h>
static inline int32_t login_mouse(void *post, CGPoint point, bool left, bool right) {
    typedef int32_t (*Mouse)(CGPoint, uint32_t, uint32_t, uint32_t, ...);
    return ((Mouse)post)(point, 1, 2, left, (uint32_t)right);
}
