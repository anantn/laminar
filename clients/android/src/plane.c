// Android: the movie plane on the GPU, as clients/windows/plane.c does on
// the Deck. MediaCodec decodes into a hardware buffer that GLES samples
// straight away. Patches (exact pixels) and sparse tiles keep the same
// semantics. Everything here belongs to the session's one thread.
//
// Textures hold BGRA bytes under an RGBA name. Only the last draw swaps them.
// Row 0 of a texture is the top of the picture.
#define EGL_EGLEXT_PROTOTYPES
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <android/log.h>
#include <android/native_window_jni.h>
#include <media/NdkImageReader.h>
#include <media/NdkMediaCodec.h>
#include <semaphore.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define SAY(...) __android_log_print(ANDROID_LOG_INFO, "Laminar", __VA_ARGS__)
#define WAIT 1000000 // µs. A lost picture ends the session, and a decoder's first one can take over 100 ms.

typedef struct {
    GLuint name, frame;
    int w, h;
} Texture;
enum { BASE, SPRITE, PLANE, SCRATCH, WHOLE, TEXTURES };
typedef struct {
    EGLDisplay display;
    EGLConfig config;
    EGLContext context;
    EGLSurface surface, nothing;
    GLuint movie, plain, camera;
    Texture t[TEXTURES];
    bool sparse;
    AMediaCodec *codec;
    AImageReader *reader;
    sem_t ready;
    uint8_t *start; // The codec's configuration, and which codec.
    int start_len, tag;
    int64_t count;
} Plane;

static GLuint program(const char *pixel) {
    static const char *corner =
        "#version 300 es\n"
        "uniform vec4 to, from; out highp vec2 at;\n"
        "void main() { vec2 c = vec2(gl_VertexID & 1, gl_VertexID >> 1);\n"
        "at = from.xy + c * from.zw; gl_Position = vec4(to.xy + c * to.zw, 0, 1); }";
    GLuint p = glCreateProgram();
    for (int i = 0; i < 2; ++i) {
        GLuint s = glCreateShader(i ? GL_FRAGMENT_SHADER : GL_VERTEX_SHADER);
        glShaderSource(s, 1, i ? &pixel : &corner, NULL);
        glCompileShader(s);
        glAttachShader(p, s);
        glDeleteShader(s);
    }
    glLinkProgram(p);
    GLint ok;
    glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) SAY("shader failed");
    return p;
}

void plane_free(Plane *d);
Plane *plane_new(void) {
    Plane *d = calloc(1, sizeof *d);
    sem_init(&d->ready, 0, 0);
    d->display = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    static const EGLint want[] = {EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT, EGL_SURFACE_TYPE,
                                  EGL_WINDOW_BIT | EGL_PBUFFER_BIT, EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8,
                                  EGL_BLUE_SIZE, 8, EGL_NONE};
    static const EGLint three[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE};
    static const EGLint dot[] = {EGL_WIDTH, 1, EGL_HEIGHT, 1, EGL_NONE};
    EGLint n = 0;
    eglInitialize(d->display, NULL, NULL);
    eglChooseConfig(d->display, want, &d->config, 1, &n);
    d->context = eglCreateContext(d->display, d->config, EGL_NO_CONTEXT, three);
    d->nothing = eglCreatePbufferSurface(d->display, d->config, dot);
    if (!eglMakeCurrent(d->display, d->nothing, d->nothing, d->context)) {
        plane_free(d);
        return NULL;
    }
    d->plain = program("#version 300 es\n"
                       "precision highp float; in vec2 at; out vec4 c; uniform sampler2D t; uniform bool swap;\n"
                       "void main() { c = texture(t, at); if (swap) c = c.bgra; }");
    d->movie = program("#version 300 es\n"
                       "#extension GL_OES_EGL_image_external_essl3 : require\n"
                       "precision highp float; in vec2 at; out vec4 c; uniform samplerExternalOES t;\n"
                       "void main() { c = vec4(texture(t, at).bgr, 1); }");
    glGenTextures(1, &d->camera);
    glBlendFunc(GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
    return d;
}

static void stop(Plane *d) {
    if (d->codec) AMediaCodec_delete(d->codec);
    if (d->reader) AImageReader_delete(d->reader);
    free(d->start);
    d->codec = NULL;
    d->reader = NULL;
    d->start = NULL;
}
// The next stream starts a decoder of its own. The picture stays.
void plane_rest(Plane *d) { stop(d); }
void plane_free(Plane *d) {
    stop(d);
    eglMakeCurrent(d->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    if (d->surface) eglDestroySurface(d->display, d->surface);
    if (d->nothing) eglDestroySurface(d->display, d->nothing);
    if (d->context) eglDestroyContext(d->display, d->context);
    free(d);
}

// The window to draw in, or none while the app is away. Takes the reference.
bool plane_window(Plane *d, ANativeWindow *w) {
    eglMakeCurrent(d->display, d->nothing, d->nothing, d->context);
    if (d->surface) eglDestroySurface(d->display, d->surface);
    d->surface = w ? eglCreateWindowSurface(d->display, d->config, w, NULL) : NULL;
    if (w) ANativeWindow_release(w);
    if (!d->surface) return false;
    eglMakeCurrent(d->display, d->surface, d->surface, d->context);
    // The newest picture wins. A queue would only add delay.
    return eglSwapInterval(d->display, 0);
}
void plane_size(Plane *d, int *w, int *h) {
    eglQuerySurface(d->display, d->surface, EGL_WIDTH, w);
    eglQuerySurface(d->display, d->surface, EGL_HEIGHT, h);
}

static Texture *sized(Plane *d, int which, int w, int h) {
    Texture *t = &d->t[which];
    if (t->w == w && t->h == h) return t;
    glDeleteTextures(1, &t->name);
    glDeleteFramebuffers(1, &t->frame);
    *t = (Texture){.w = w, .h = h};
    glGenTextures(1, &t->name);
    glBindTexture(GL_TEXTURE_2D, t->name);
    glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, w, h);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glGenFramebuffers(1, &t->frame);
    glBindFramebuffer(GL_FRAMEBUFFER, t->frame);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, t->name, 0);
    glClearColor(0, 0, 0, 0);
    glClear(GL_COLOR_BUFFER_BIT);
    return t;
}
// Fill `r` (x, y, w, h) of a texture, or of the window when `to` is NULL.
static void draw(Plane *d, Texture *to, const float *r, float across, float down) {
    int w, h;
    if (to) w = to->w, h = to->h;
    else plane_size(d, &w, &h);
    GLuint p = across ? d->movie : d->plain;
    float up = to ? 1 : -1; // Window rows count from the bottom.
    glBindFramebuffer(GL_FRAMEBUFFER, to ? to->frame : 0);
    glViewport(0, 0, w, h);
    glUseProgram(p);
    glUniform4f(glGetUniformLocation(p, "to"), 2 * r[0] / w - 1, up * (2 * r[1] / h - 1), 2 * r[2] / w,
                up * 2 * r[3] / h);
    glUniform4f(glGetUniformLocation(p, "from"), 0, 0, across ? across : 1, across ? down : 1);
    if (p == d->plain) glUniform1i(glGetUniformLocation(p, "swap"), !to);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
}
static void paint(Plane *d, Texture *from, Texture *to, const float *r, bool smooth) {
    glBindTexture(GL_TEXTURE_2D, from->name);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, smooth ? GL_LINEAR : GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, smooth ? GL_LINEAR : GL_NEAREST);
    draw(d, to, r, 0, 0);
}

static void arrived(void *ready, AImageReader *r) {
    (void)r;
    sem_post(ready);
}
// Parameter sets from an avcC or hvcC, each behind a start code.
static int sets(int tag, const uint8_t *c, int n, uint8_t *out) {
    static const uint8_t code[4] = {0, 0, 0, 1};
    int at = tag == 1 ? 5 : 22, size = 0;
    if (n <= at) return 0;
    for (int group = 0, groups = tag == 1 ? 2 : c[at++]; group < groups; ++group) {
        if (tag == 2) at++;
        if (at + 2 > n) return 0;
        int count = tag == 1 ? c[at] & (group ? 255 : 31) : c[at] * 256 + c[at + 1];
        for (at += tag; count-- > 0;) {
            if (at + 2 > n) return 0;
            int len = c[at] * 256 + c[at + 1];
            if ((at += 2) + len > n) return 0;
            memcpy(out + size, code, 4);
            memcpy(out + size + 4, c + at, len);
            size += 4 + len;
            at += len;
        }
    }
    return size;
}
static bool opened(Plane *d, const char *type, AMediaFormat *f, int w, int h) {
    if (d->codec) AMediaCodec_delete(d->codec);
    if (d->reader) AImageReader_delete(d->reader);
    d->reader = NULL;
    ANativeWindow *window;
    AImageReader_ImageListener listener = {&d->ready, arrived};
    d->codec = AMediaCodec_createDecoderByType(type);
    return d->codec &&
           !AImageReader_newWithUsage(w, h, AIMAGE_FORMAT_PRIVATE, AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE, 3,
                                      &d->reader) &&
           !AImageReader_setImageListener(d->reader, &listener) && !AImageReader_getWindow(d->reader, &window) &&
           !AMediaCodec_configure(d->codec, f, window, NULL, 0) && !AMediaCodec_start(d->codec);
}
static bool begin(Plane *d, int tag, const uint8_t *config, int n, int w, int h) {
    if (d->codec && d->tag == tag && d->start_len == n && !memcmp(d->start, config, n)) return true;
    stop(d);
    static const char *types[] = {NULL, "video/avc", "video/hevc", "video/av01"};
    // A start code is as long as two of the lengths it replaces.
    uint8_t *csd = malloc(3 * n + 16);
    int size = tag == 3 ? n : sets(tag, config, n, csd);
    if (tag == 3) memcpy(csd, config, n);
    d->start = memcpy(malloc(n), config, n);
    d->start_len = n;
    d->tag = tag;
    while (!sem_trywait(&d->ready)) {}
    AMediaFormat *f = AMediaFormat_new();
    AMediaFormat_setString(f, AMEDIAFORMAT_KEY_MIME, types[tag]);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_WIDTH, w);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_HEIGHT, h);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_LOW_LATENCY, 1);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_PRIORITY, 0);
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_MAX_INPUT_SIZE, 4 << 20);
    AMediaFormat_setBuffer(f, AMEDIAFORMAT_KEY_CSD_0, csd, size);
    // Far above any stream, so that the chip runs fast enough for one: a Pixel 6 Pro
    // decodes 1080p in 5 ms with it and in 9 without. A phone that can't promise it goes without.
    AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_OPERATING_RATE, 240);
    bool ok = size && opened(d, types[tag], f, w, h);
    if (size && !ok) {
        AMediaFormat_setInt32(f, AMEDIAFORMAT_KEY_OPERATING_RATE, 60);
        ok = opened(d, types[tag], f, w, h);
    }
    SAY("%s %dx%d %s", types[tag], w, h, ok ? "decoder started" : "decoder refused");
    AMediaFormat_delete(f);
    free(csd);
    if (!ok) stop(d);
    return ok;
}

// One unit in, its picture out.
static AImage *decode(Plane *d, const uint8_t *unit, int n, int w, int h) {
    if (n < 2 || unit[0] > 3 || (unit[0] && n < 4)) return NULL;
    int tag = unit[0], len = tag ? unit[1] * 256 + unit[2] : 0, skip = tag ? 3 + len : 1;
    if (skip >= n || (tag && (!len || !begin(d, tag, unit + 3, len, w, h))) || !d->codec) return NULL;
    size_t room;
    ssize_t in = AMediaCodec_dequeueInputBuffer(d->codec, WAIT);
    uint8_t *to = in < 0 ? NULL : AMediaCodec_getInputBuffer(d->codec, in, &room);
    if (!to || (size_t)(n -= skip) > room) return NULL;
    memcpy(to, unit + skip, n);
    // Start codes are as long as the lengths they replace. AV1 has neither.
    for (int at = 0; d->tag != 3 && at + 4 <= n;) {
        uint32_t size = (uint32_t)to[at] << 24 | to[at + 1] << 16 | to[at + 2] << 8 | to[at + 3];
        if (size > (uint32_t)(n - at - 4)) return NULL;
        memcpy(to + at, (uint8_t[4]){0, 0, 0, 1}, 4);
        at += 4 + size;
    }
    if (AMediaCodec_queueInputBuffer(d->codec, in, 0, n, ++d->count * 16667, 0)) return NULL;
    AMediaCodecBufferInfo info;
    ssize_t out;
    do out = AMediaCodec_dequeueOutputBuffer(d->codec, &info, WAIT);
    while (out == AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED || out == AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED);
    if (out < 0) SAY("no picture: %zd", out);
    if (out < 0 || AMediaCodec_releaseOutputBuffer(d->codec, out, true)) return NULL;
    struct timespec until;
    clock_gettime(CLOCK_REALTIME, &until);
    until.tv_sec += WAIT / 1000000;
    AImage *image = NULL;
    if (!sem_timedwait(&d->ready, &until)) AImageReader_acquireNextImage(d->reader, &image);
    return image;
}

bool plane_movie(Plane *d, const uint8_t *unit, int n, const unsigned *dims, bool sparse) {
    AImage *image = decode(d, unit, n, dims[2], dims[3]);
    AHardwareBuffer *buffer;
    AImageCropRect crop;
    if (!image || AImage_getHardwareBuffer(image, &buffer) || AImage_getCropRect(image, &crop)) {
        SAY("decode failed after %lld pictures", (long long)d->count);
        if (image) AImage_delete(image);
        // A late picture must not pass for the next one.
        stop(d);
        return false;
    }
    AHardwareBuffer_Desc whole;
    AHardwareBuffer_describe(buffer, &whole);
    EGLImageKHR egl = eglCreateImageKHR(d->display, EGL_NO_CONTEXT, EGL_NATIVE_BUFFER_ANDROID,
                                        eglGetNativeClientBufferANDROID(buffer), NULL);
    glBindTexture(GL_TEXTURE_EXTERNAL_OES, d->camera);
    glEGLImageTargetTexture2DOES(GL_TEXTURE_EXTERNAL_OES, egl);
    bool same = dims[2] == dims[6] && dims[3] == dims[7];
    glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, same ? GL_NEAREST : GL_LINEAR);
    glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, same ? GL_NEAREST : GL_LINEAR);
    d->sparse = sparse;
    sized(d, PLANE, dims[0], dims[1]);
    float r[4] = {dims[4], dims[5], dims[6], dims[7]};
    draw(d, sized(d, sparse ? SCRATCH : PLANE, dims[0], dims[1]), r, (float)crop.right / whole.width,
         (float)crop.bottom / whole.height);
    // The decoder may reuse the buffer once the GPU has read it.
    EGLSyncKHR sync = eglCreateSyncKHR(d->display, EGL_SYNC_NATIVE_FENCE_ANDROID, NULL);
    glFlush();
    AImage_deleteAsync(image, sync ? eglDupNativeFenceFDANDROID(d->display, sync) : -1);
    if (sync) eglDestroySyncKHR(d->display, sync);
    eglDestroyImageKHR(d->display, egl);
    return egl && !glGetError();
}

static void upload(Texture *t, int x, int y, int w, int h, const uint8_t *pixels) {
    glBindTexture(GL_TEXTURE_2D, t->name);
    glTexSubImage2D(GL_TEXTURE_2D, 0, x, y, w, h, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
}
// Exact pixels go to the plane (or scratch, before a sparse merge); NULL pixels
// copy that rectangle of the decoded picture from scratch into the plane.
void plane_rect(Plane *d, int x, int y, int w, int h, const uint8_t *pixels) {
    if (pixels) return upload(&d->t[d->sparse ? SCRATCH : PLANE], x, y, w, h, pixels);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, d->t[SCRATCH].frame);
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, d->t[PLANE].frame);
    glBlitFramebuffer(x, y, x + w, y + h, x, y, x + w, y + h, GL_COLOR_BUFFER_BIT, GL_NEAREST);
}
// The exact canvas, or the pointer's picture.
void plane_pixels(Plane *d, bool sprite, int w, int h, const uint8_t *pixels) {
    upload(sized(d, sprite ? SPRITE : BASE, w, h), 0, 0, w, h, pixels);
}

// The canvas, the movie or both, then the pointer. `exact`: pixels map 1:1.
bool plane_show(Plane *d, bool canvas, bool movie, const float *area, bool exact, const float *pointer) {
    Texture *from = &d->t[canvas ? BASE : PLANE];
    if (canvas && movie) {
        // Compose at native size, then filter once: filtering each layer on
        // its own pulls the holes under video into every patch's edge.
        Texture *base = from;
        from = sized(d, WHOLE, base->w, base->h);
        float all[4] = {0, 0, base->w, base->h};
        paint(d, &d->t[PLANE], from, all, false);
        glEnable(GL_BLEND);
        paint(d, base, from, all, false);
        glDisable(GL_BLEND);
    }
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glClearColor(0, 0, 0, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    paint(d, from, NULL, area, !exact);
    if (pointer) {
        glEnable(GL_BLEND);
        paint(d, &d->t[SPRITE], NULL, pointer, true);
        glDisable(GL_BLEND);
    }
    return eglSwapBuffers(d->display, d->surface);
}
