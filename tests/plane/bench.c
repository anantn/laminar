// The Linux viewer's plane (clients/windows/plane.c) by itself: decodes an H.265 file on the graphics card and draws it as the
// viewer does, without a window, a host or a network. Prints what each picture costs the viewer's thread.
//
//   SDL_VIDEO_DRIVER=offscreen bench GAME.hevc WIDTH HEIGHT [PICTURES A SECOND, 0 as fast as it goes]
//
// The file has one slice a picture, as the hosts' encoders write it. LAMINAR_NO_ZERO_COPY=1 reads the pictures back instead, and
// LAMINAR_PLANE_DUMP=PATH writes the plane after the 120th picture, so one way can be compared with another.
// PARTS=copied or PARTS=lent adds 60 exact parts to each picture, to only a half of it every second time, and prints a sum of
// what is seen every tenth picture: both ways have to print the same.
//
// For Windows build.sh makes the same with d3d11.cpp. There LAMINAR_NO_HARDWARE=1 lets the processor decode,
// SDL_RENDER_DIRECT3D11_WARP=1 lets it draw as well, and LAMINAR_PLANE_DUMP writes a BMP.
#include <SDL3/SDL.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef struct Plane Plane;
Plane *desk_create(SDL_Renderer *);
void desk_free(Plane *);
bool desk_movie(Plane *, const uint8_t *, int, const unsigned *, bool);
bool desk_draw(Plane *, float, float, float, float, bool);
#ifndef _WIN32
void desk_rect(Plane *, unsigned, unsigned, unsigned, unsigned, const uint8_t *);
bool desk_patches(Plane *, const unsigned (*)[4], const uint8_t *const *, int);
#endif
static int order(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return (x > y) - (x < y); }
static double ms(void) { return SDL_GetTicksNS() / 1e6; }
static void say(const char *what, double *v, int n) {
    qsort(v, n, sizeof *v, order);
    printf("%s %.2f (%.2f) ", what, v[n / 2], v[n * 95 / 100]);
}
int main(int argc, char **argv) {
    if (argc < 4) return 2;
    unsigned w = atoi(argv[2]), h = atoi(argv[3]);
    double hz = argc > 4 ? atof(argv[4]) : 0;
    size_t size;
    uint8_t *file = SDL_LoadFile(argv[1], &size);
#ifdef _WIN32
    SDL_SetHint(SDL_HINT_RENDER_DRIVER, "direct3d11");
    SDL_SetHint(SDL_HINT_RENDER_DIRECT3D_THREADSAFE, "1");
    const SDL_WindowFlags hidden = SDL_WINDOW_HIDDEN;
#else
    SDL_SetHint(SDL_HINT_VIDEO_FORCE_EGL, "1");
    SDL_SetHint(SDL_HINT_RENDER_DRIVER, "opengl");
    const SDL_WindowFlags hidden = 0;
#endif
    SDL_Window *window;
    SDL_Renderer *r;
    if (!file || !SDL_Init(SDL_INIT_VIDEO) || !SDL_CreateWindowAndRenderer("plane", w, h, hidden, &window, &r)) return fprintf(stderr, "%s\n", SDL_GetError()), 1;
#ifdef _WIN32
    bool desk_soft(Plane *), desk_card_av1(Plane *);
    const char *(*text)(unsigned) = NULL;
#else
    const char *(*text)(unsigned) = (const char *(*)(unsigned))SDL_GL_GetProcAddress("glGetString");
#endif
    printf("%s, %s, drawn by %s\n", SDL_GetCurrentVideoDriver(), SDL_GetRendererName(r), text ? text(0x1F01) : "?");
    Plane *d = desk_create(r);
    const unsigned dims[8] = {w, h, w, h, 0, 0, w, h};
    static double movie[1 << 16], show[1 << 16], whole[1 << 16];
    uint8_t *unit = malloc(size + 3);
    int n = 0, late = 0, lent = 0;
    static double put[1 << 16];
    const char *parts = getenv("PARTS");
    Uint64 seed = 1;
    Uint32 sum = 0;
    static uint8_t noise[4 * 4096 + 4 * 200 * 80];
    for (size_t i = 0; i < sizeof noise; ++i) noise[i] = i % 4 == 3 ? 255 : SDL_rand_bits_r(&seed);
    double start = ms();
    // The headers before a picture belong to it, and those before the first are the decoder's settings.
    size_t from = 0, config = 0;
    for (size_t i = 0; i + 5 < size && n < 1 << 16;) {
        // To the end of the slice that starts next.
        size_t slice = i, end;
        while (slice + 5 < size && !(!file[slice] && !file[slice + 1] && file[slice + 2] == 1 && (file[slice + 3] >> 1 & 63) < 32)) ++slice;
        if (slice + 5 >= size) break;
        if (!config) config = slice > 0 && !file[slice - 1] ? slice - 1 : slice;
        for (end = slice + 3; end + 3 < size && (file[end] || file[end + 1] || file[end + 2] > 1 || (!file[end + 2] && file[end + 3] != 1)); ++end) {}
        if (end + 3 >= size) end = size;
        int k = 0;
        if (!n) {
            unit[k++] = 2;
            unit[k++] = config >> 8;
            unit[k++] = config;
            memcpy(unit + k, file, config);
            k += config;
            from = config;
        } else {
            unit[k++] = 0;
        }
        memcpy(unit + k, file + from, end - from);
        k += end - from;
        from = i = end;
        if (hz && ms() < start + n * 1000 / hz) SDL_DelayPrecise((start + n * 1000 / hz - ms()) * 1e6);
        double a = ms();
        if (!desk_movie(d, unit, k, dims, parts && n % 2)) return fprintf(stderr, "picture %d was refused\n", n), 1;
#ifndef _WIN32
        if (parts) {
            static unsigned areas[60][4];
            static const uint8_t *data[60];
            for (int j = 0; j < 60; ++j) {
                unsigned *q = areas[j];
                q[2] = 1 + SDL_rand_bits_r(&seed) % 200, q[3] = 1 + SDL_rand_bits_r(&seed) % 80;
                q[0] = SDL_rand_bits_r(&seed) % (w - q[2]), q[1] = SDL_rand_bits_r(&seed) % (h - q[3]);
                data[j] = noise + SDL_rand_bits_r(&seed) % 4096 * 4;
            }
            double t = ms();
            bool done = !strcmp(parts, "lent") && desk_patches(d, areas, data, 60);
            for (int j = 0; j < 60 && !done; ++j) desk_rect(d, areas[j][0], areas[j][1], areas[j][2], areas[j][3], data[j]);
            put[n] = ms() - t, lent += done;
            if (n % 2) desk_rect(d, 0, 0, w / 2, h, NULL);
        }
#endif
        double b = ms();
        SDL_SetRenderDrawColor(r, 0, 0, 0, 255);
        SDL_RenderClear(r);
        desk_draw(d, 0, 0, w, h, false);
#ifdef _WIN32
        if (!n) printf("%s decodes; the card %s AV1\n", desk_soft(d) ? "the processor" : "the card", desk_card_av1(d) ? "decodes" : "doesn't decode");
        if (n == 119 && getenv("LAMINAR_PLANE_DUMP")) {
            SDL_Surface *shot = SDL_RenderReadPixels(r, NULL);
            if (!shot || !SDL_SaveBMP(shot, getenv("LAMINAR_PLANE_DUMP"))) fprintf(stderr, "%s\n", SDL_GetError());
        }
#endif
        if (parts && n % 10 > 7) {
            SDL_Surface *shot = SDL_RenderReadPixels(r, NULL);
            sum = shot ? SDL_crc32(sum, shot->pixels, (size_t)shot->pitch * shot->h) : 0;
            SDL_DestroySurface(shot);
        }
        SDL_RenderPresent(r);
        double c = ms();
        SDL_PumpEvents();
        movie[n] = b - a, show[n] = c - b, whole[n] = c - a;
        late += hz && c - a > 1000 / hz;
        ++n;
    }
    double took = ms() - start;
    printf("%d pictures, %.1f a second; ms typical (slowest 5%%): ", n, n * 1000. / took);
    say("decode and draw to the plane", movie, n);
    say("show", show, n);
    say("both", whole, n);
    printf("late %d\n", late);
    if (parts) say("60 parts", put, n), printf("%s, %d pictures lent, sum %08x\n", parts, lent, sum);
    desk_free(d);
    SDL_Quit();
}
