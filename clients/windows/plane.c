// Linux and the Steam Deck: the movie plane on the GPU, as d3d11.cpp does on
// Windows. VAAPI decodes, or CUDA on an NVIDIA card; the NV12 picture goes to an SDL texture and the
// renderer's shader converts it while drawing into a retained BGRA plane, so
// no CPU colour conversion and a third of the upload of the BGRA path.
// Patches (exact pixels) and sparse tiles keep the Windows semantics.
#include <SDL3/SDL.h>
#include <SDL3/SDL_egl.h>
#include <SDL3/SDL_opengl.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_drm.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <xcb/present.h>
#if __has_include(<ffnvcodec/dynlink_loader.h>)
#include <ffnvcodec/dynlink_loader.h>
#include <libavutil/hwcontext_cuda.h>
#define NVIDIA 1
#endif

typedef struct Lent Lent;
typedef struct {
    SDL_Renderer *renderer;
    SDL_Texture *plane, *scratch, *yuv, *whole;
    int width, height, yw, yh, yformat;
    SDL_Colorspace space;
    bool sparse, software;
    AVCodecContext *ctx;
    AVBufferRef *device;
    AVPacket *packet;
    AVFrame *frame, *cpu, *drm;
    Lent *words; // memory for the exact parts, `room` bytes
    size_t room;
    // Zero copy (OpenGL renderer on EGL): VAAPI surfaces are imported as
    // dma-bufs straight into the NV12 texture; no readback at all.
    int zero; // 0 untried, 1 on, -1 off
    EGLDisplay egl;
    bool modifiers, gles;
    PFNEGLCREATEIMAGEPROC create_image;
    PFNEGLDESTROYIMAGEPROC destroy_image;
    void (*image_target)(GLenum, void *);
    void (*active_texture)(GLenum);
    void (*bind_texture)(GLenum, GLuint);
    void (*tex_param)(GLenum, GLenum, GLint);
#ifdef NVIDIA
    // An NVIDIA card's decoder: its pictures are copied to the two GL textures
    // on the card. `made` is the texture they are registered from.
    CudaFunctions *cuda;
    CUcontext card;
    CUgraphicsResource shared[2];
    SDL_Texture *made;
#endif
} Plane;

static enum AVPixelFormat choose(AVCodecContext *ctx, const enum AVPixelFormat *formats) {
    enum AVHWDeviceType type = ((AVHWDeviceContext *)ctx->hw_device_ctx->data)->type;
    enum AVPixelFormat ours = type == AV_HWDEVICE_TYPE_CUDA ? AV_PIX_FMT_CUDA : AV_PIX_FMT_VAAPI;
    for (; *formats != AV_PIX_FMT_NONE; ++formats)
        if (*formats == ours) return *formats;
    return AV_PIX_FMT_NONE;
}

#ifdef NVIDIA
static void forget(Plane *d) {
    CUcontext old;
    if (!d->made || d->cuda->cuCtxPushCurrent(d->card)) return;
    for (int i = 0; i < 2; ++i)
        if (d->shared[i]) d->cuda->cuGraphicsUnregisterResource(d->shared[i]);
    d->cuda->cuCtxPopCurrent(&old);
    d->shared[0] = d->shared[1] = NULL;
    d->made = NULL;
}

static bool nvidia(Plane *d) {
    const char *(*text)(GLenum) = (const char *(*)(GLenum))SDL_GL_GetProcAddress("glGetString");
    // Its pictures are copied on the card, which needs no EGL.
    bool able = d->active_texture && d->bind_texture && d->tex_param && !getenv("LAMINAR_NO_ZERO_COPY");
    const char *vendor = able && text ? text(GL_VENDOR) : NULL;
    if (!vendor || !strstr(vendor, "NVIDIA") || (!d->cuda && cuda_load_functions(&d->cuda, NULL) < 0)) return false;
    if (av_hwdevice_ctx_create(&d->device, AV_HWDEVICE_TYPE_CUDA, NULL, NULL, 0) < 0) return false;
    d->card = ((AVCUDADeviceContext *)((AVHWDeviceContext *)d->device->data)->hwctx)->cuda_ctx;
    d->zero = 1;
    fprintf(stderr, "plane: the NVIDIA card decodes\n");
    return true;
}
#else
static void forget(Plane *d) { (void)d; }
static bool nvidia(Plane *d) { (void)d; return false; }
#endif

static bool start(Plane *d, int tag, const uint8_t *config, int len) {
    static const char *names[] = {NULL, "h264", "hevc", "av1"};
    avcodec_free_context(&d->ctx);
    if (!d->software && !d->device)
        d->software = av_hwdevice_ctx_create(&d->device, AV_HWDEVICE_TYPE_VAAPI, NULL, NULL, 0) < 0;
    const AVCodec *codec = avcodec_find_decoder_by_name(d->software && tag == 3 ? "libdav1d" : names[tag]);
    if (!codec || !(d->ctx = avcodec_alloc_context3(codec))) return false;
    AVCodecContext *c = d->ctx;
    c->max_pixels = 4096 * 2304;
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    c->thread_count = d->software ? 4 : 1;
    c->thread_type = FF_THREAD_SLICE;
    if (!(c->extradata = av_mallocz(len + AV_INPUT_BUFFER_PADDING_SIZE))) return false;
    memcpy(c->extradata, config, len);
    c->extradata_size = len;
    if (!d->software) {
        if (!(c->hw_device_ctx = av_buffer_ref(d->device))) return false;
        c->get_format = choose;
    }
    return avcodec_open2(c, codec, NULL) >= 0;
}

static bool decode(Plane *d, const uint8_t *unit, int n, int w, int h) {
    if (n < 2 || unit[0] > 3 || (unit[0] && n < 4)) return false;
    int tag = unit[0], len = tag ? unit[1] * 256 + unit[2] : 0;
    int offset = tag ? 3 + len : 1;
    if (offset >= n || (tag && !len)) return false;
    for (;;) {
        av_packet_unref(d->packet);
        av_frame_unref(d->frame);
        av_frame_unref(d->cpu);
        if (av_new_packet(d->packet, n - offset) < 0) return false;
        memcpy(d->packet->data, unit + offset, n - offset);
        bool ok = (!tag || start(d, tag, unit + 3, len)) && d->ctx &&
                  avcodec_send_packet(d->ctx, d->packet) >= 0 &&
                  avcodec_receive_frame(d->ctx, d->frame) >= 0 &&
                  (!d->frame->hw_frames_ctx || d->zero > 0 ||
                   av_hwframe_transfer_data(d->cpu, d->frame, 0) >= 0);
        if (ok) {
            if (d->frame->hw_frames_ctx && d->zero > 0) return d->frame->width == w && d->frame->height == h;
            AVFrame *f = d->frame->hw_frames_ctx ? d->cpu : d->frame;
            if (tag)
                fprintf(stderr, "Decoded %s %dx%d via %s to the GPU plane\n", d->ctx->codec->name, w, h,
                        d->software ? "CPU" : av_hwdevice_get_type_name(((AVHWDeviceContext *)d->device->data)->type));
            bool fits = f->width == w && f->height == h &&
                        (f->format == AV_PIX_FMT_NV12 || f->format == AV_PIX_FMT_YUV420P);
            if (!fits)
                fprintf(stderr, "plane: picture %dx%d format %d, expected %dx%d\n", f->width, f->height,
                        f->format, w, h);
            return fits;
        }
        // A random access unit that VAAPI refuses goes to the CPU decoder once.
        if (!tag || d->software) {
            fprintf(stderr, "plane: decode failed (tag %d)\n", tag);
            return false;
        }
        d->software = true;
    }
}

void *desk_create(SDL_Renderer *renderer) {
    Plane *d = SDL_calloc(1, sizeof(Plane));
    if (!d) return NULL;
    d->renderer = renderer;
    d->packet = av_packet_alloc();
    d->frame = av_frame_alloc();
    d->cpu = av_frame_alloc();
    d->drm = av_frame_alloc();
    if (!d->packet || !d->frame || !d->cpu || !d->drm) {
        av_frame_free(&d->drm);
        av_packet_free(&d->packet);
        av_frame_free(&d->frame);
        av_frame_free(&d->cpu);
        SDL_free(d);
        return NULL;
    }
    return d;
}

void lent_free(Lent *l);
void desk_free(Plane *d) {
    if (!d) return;
    if (d->words) lent_free(d->words);
    avcodec_free_context(&d->ctx);
    forget(d);
#ifdef NVIDIA
    cuda_free_functions(&d->cuda);
#endif
    av_buffer_unref(&d->device);
    av_packet_free(&d->packet);
    av_frame_free(&d->frame);
    av_frame_free(&d->cpu);
    av_frame_free(&d->drm);
    if (d->plane) SDL_DestroyTexture(d->plane);
    if (d->scratch) SDL_DestroyTexture(d->scratch);
    if (d->yuv) SDL_DestroyTexture(d->yuv);
    if (d->whole) SDL_DestroyTexture(d->whole);
    SDL_free(d);
}

static SDL_Texture *target(SDL_Renderer *r, int w, int h) {
    SDL_Texture *t = SDL_CreateTexture(r, SDL_PIXELFORMAT_BGRA32, SDL_TEXTUREACCESS_TARGET, w, h);
    if (!t) return NULL;
    SDL_SetTextureBlendMode(t, SDL_BLENDMODE_NONE);
    SDL_SetTextureScaleMode(t, SDL_SCALEMODE_NEAREST);
    // Start transparent black, like a fresh D3D11 texture.
    SDL_Texture *old = SDL_GetRenderTarget(r);
    SDL_SetRenderTarget(r, t);
    SDL_SetRenderDrawColor(r, 0, 0, 0, 0);
    SDL_RenderClear(r);
    SDL_SetRenderTarget(r, old);
    return t;
}

static bool upload(Plane *d, AVFrame *f) {
    SDL_PixelFormat format = f->format == AV_PIX_FMT_NV12 ? SDL_PIXELFORMAT_NV12 : SDL_PIXELFORMAT_IYUV;
    bool bt601 = f->colorspace == AVCOL_SPC_SMPTE170M || f->colorspace == AVCOL_SPC_BT470BG;
    bool full = f->color_range == AVCOL_RANGE_JPEG;
    SDL_Colorspace space = bt601 ? (full ? SDL_COLORSPACE_BT601_FULL : SDL_COLORSPACE_BT601_LIMITED)
                                 : (full ? SDL_COLORSPACE_BT709_FULL : SDL_COLORSPACE_BT709_LIMITED);
    if (!d->yuv || d->yw != f->width || d->yh != f->height || d->yformat != (int)format || d->space != space) {
        if (d->yuv) SDL_DestroyTexture(d->yuv);
        SDL_PropertiesID p = SDL_CreateProperties();
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER, format);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER, SDL_TEXTUREACCESS_STREAMING);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER, f->width);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER, f->height);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER, space);
        d->yuv = SDL_CreateTextureWithProperties(d->renderer, p);
        SDL_DestroyProperties(p);
        if (!d->yuv) return false;
        SDL_SetTextureBlendMode(d->yuv, SDL_BLENDMODE_NONE);
        SDL_SetTextureScaleMode(d->yuv, SDL_SCALEMODE_LINEAR);
        d->yw = f->width;
        d->yh = f->height;
        d->yformat = format;
        d->space = space;
    }
    if (format == SDL_PIXELFORMAT_NV12)
        return SDL_UpdateNVTexture(d->yuv, NULL, f->data[0], f->linesize[0], f->data[1], f->linesize[1]);
    return SDL_UpdateYUVTexture(d->yuv, NULL, f->data[0], f->linesize[0], f->data[1], f->linesize[1],
                                f->data[2], f->linesize[2]);
}

static SDL_Colorspace colorspace(const AVFrame *f) {
    bool bt601 = f->colorspace == AVCOL_SPC_SMPTE170M || f->colorspace == AVCOL_SPC_BT470BG;
    bool full = f->color_range == AVCOL_RANGE_JPEG;
    return bt601 ? (full ? SDL_COLORSPACE_BT601_FULL : SDL_COLORSPACE_BT601_LIMITED)
                 : (full ? SDL_COLORSPACE_BT709_FULL : SDL_COLORSPACE_BT709_LIMITED);
}

// Zero copy needs SDL's OpenGL renderer on an EGL context with dma-buf import.
static void probe_zero(Plane *d) {
    const char *name = SDL_GetRendererName(d->renderer);
    d->zero = -1;
    d->gles = name && strcmp(name, "opengles2") == 0;
    if (name && (d->gles || strcmp(name, "opengl") == 0)) {
        d->active_texture = (void (*)(GLenum))SDL_GL_GetProcAddress("glActiveTexture");
        d->bind_texture = (void (*)(GLenum, GLuint))SDL_GL_GetProcAddress("glBindTexture");
        d->tex_param = (void (*)(GLenum, GLenum, GLint))SDL_GL_GetProcAddress("glTexParameteri");
    }
    if (!d->tex_param || getenv("LAMINAR_NO_ZERO_COPY")) {
        fprintf(stderr, "plane: zero copy off (renderer %s)\n", name ? name : "?");
        return;
    }
    d->egl = SDL_EGL_GetCurrentDisplay();
    const char *ext = d->egl ? ((const char *(*)(EGLDisplay, EGLint))SDL_EGL_GetProcAddress("eglQueryString"))(d->egl, EGL_EXTENSIONS) : NULL;
    if (!ext || !strstr(ext, "EGL_EXT_image_dma_buf_import")) return;
    d->modifiers = strstr(ext, "EGL_EXT_image_dma_buf_import_modifiers") != NULL;
    d->create_image = (PFNEGLCREATEIMAGEPROC)SDL_EGL_GetProcAddress("eglCreateImage");
    d->destroy_image = (PFNEGLDESTROYIMAGEPROC)SDL_EGL_GetProcAddress("eglDestroyImage");
    d->image_target = (void (*)(GLenum, void *))SDL_GL_GetProcAddress("glEGLImageTargetTexture2DOES");
    if (d->create_image && d->destroy_image && d->image_target && d->active_texture && d->bind_texture && d->tex_param) d->zero = 1;
    fprintf(stderr, "plane: zero copy %s (renderer %s)\n", d->zero > 0 ? "on" : "off", name);
}

#define FOURCC(a, b, c, e) ((uint32_t)(a) | ((uint32_t)(b) << 8) | ((uint32_t)(c) << 16) | ((uint32_t)(e) << 24))

// The NV12 texture for pictures like `v`, and its two GL textures.
static bool textures(Plane *d, const AVFrame *v, GLuint tex[2], GLenum *kind) {
    SDL_Colorspace space = colorspace(v);
    if (!d->yuv || d->yw != v->width || d->yh != v->height || d->yformat != SDL_PIXELFORMAT_NV12 || d->space != space) {
        forget(d);
        if (d->yuv) SDL_DestroyTexture(d->yuv);
        SDL_PropertiesID p = SDL_CreateProperties();
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_FORMAT_NUMBER, SDL_PIXELFORMAT_NV12);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_ACCESS_NUMBER, SDL_TEXTUREACCESS_STATIC);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_WIDTH_NUMBER, v->width);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_HEIGHT_NUMBER, v->height);
        SDL_SetNumberProperty(p, SDL_PROP_TEXTURE_CREATE_COLORSPACE_NUMBER, space);
        d->yuv = SDL_CreateTextureWithProperties(d->renderer, p);
        SDL_DestroyProperties(p);
        if (!d->yuv) return false;
        SDL_SetTextureBlendMode(d->yuv, SDL_BLENDMODE_NONE);
        SDL_SetTextureScaleMode(d->yuv, SDL_SCALEMODE_LINEAR);
        d->yw = v->width;
        d->yh = v->height;
        d->yformat = SDL_PIXELFORMAT_NV12;
        d->space = space;
    }
    SDL_PropertiesID props = SDL_GetTextureProperties(d->yuv);
    tex[0] = (GLuint)SDL_GetNumberProperty(props, d->gles ? SDL_PROP_TEXTURE_OPENGLES2_TEXTURE_NUMBER : SDL_PROP_TEXTURE_OPENGL_TEXTURE_NUMBER, 0);
    tex[1] = (GLuint)SDL_GetNumberProperty(props, d->gles ? SDL_PROP_TEXTURE_OPENGLES2_TEXTURE_UV_NUMBER : SDL_PROP_TEXTURE_OPENGL_TEXTURE_UV_NUMBER, 0);
    *kind = (GLenum)SDL_GetNumberProperty(props, d->gles ? SDL_PROP_TEXTURE_OPENGLES2_TEXTURE_TARGET_NUMBER : SDL_PROP_TEXTURE_OPENGL_TEXTURE_TARGET_NUMBER, GL_TEXTURE_2D);
    return tex[0] && tex[1];
}

// SDL made the chroma texture LUMINANCE_ALPHA and its shader reads U and V
// from .r and .a; a GR88 plane carries V in .g and an alpha of 1, which
// turned every picture red and magenta. For the texture bound now.
static void swizzle(Plane *d, GLenum kind) {
    d->tex_param(kind, 0x8E42 /* GL_TEXTURE_SWIZZLE_R */, GL_RED);
    d->tex_param(kind, 0x8E43 /* GL_TEXTURE_SWIZZLE_G */, GL_GREEN);
    d->tex_param(kind, 0x8E45 /* GL_TEXTURE_SWIZZLE_A */, GL_GREEN);
}

#ifdef NVIDIA
// Copy the decoder's picture into the NV12 texture's two GL textures, on the card.
static bool copy(Plane *d) {
    AVFrame *v = d->frame;
    GLuint tex[2];
    GLenum kind;
    if (!textures(d, v, tex, &kind)) return false;
    SDL_FlushRenderer(d->renderer);
    CUcontext old;
    if (d->cuda->cuCtxPushCurrent(d->card)) return false;
    bool ok = true;
    if (d->made != d->yuv) {
        void (*image)(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, const void *) =
            (void (*)(GLenum, GLint, GLint, GLsizei, GLsizei, GLint, GLenum, GLenum, const void *))SDL_GL_GetProcAddress("glTexImage2D");
        d->made = d->yuv;
        for (int i = 0; i < 2 && ok; ++i) {
            d->active_texture(GL_TEXTURE0 + i);
            d->bind_texture(kind, tex[i]);
            image(kind, 0, i ? 0x822B /* GL_RG8 */ : 0x8229 /* GL_R8 */, (v->width + i) >> i, (v->height + i) >> i, 0,
                  i ? 0x8227 /* GL_RG */ : GL_RED, GL_UNSIGNED_BYTE, NULL);
            if (i) swizzle(d, kind);
            ok = !d->cuda->cuGraphicsGLRegisterImage(&d->shared[i], tex[i], kind, CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD);
        }
        d->active_texture(GL_TEXTURE0);
    }
    if (ok && !(ok = !d->cuda->cuGraphicsMapResources(2, d->shared, NULL))) goto out;
    for (int i = 0; i < 2 && ok; ++i) {
        CUDA_MEMCPY2D c = {.srcMemoryType = CU_MEMORYTYPE_DEVICE, .srcDevice = (CUdeviceptr)v->data[i], .srcPitch = v->linesize[i],
                           .dstMemoryType = CU_MEMORYTYPE_ARRAY, .WidthInBytes = (v->width + i) >> i << i, .Height = (v->height + i) >> i};
        ok = !d->cuda->cuGraphicsSubResourceGetMappedArray(&c.dstArray, d->shared[i], 0, 0) && !d->cuda->cuMemcpy2DAsync(&c, NULL);
    }
    if (d->shared[0] && d->shared[1]) ok = !d->cuda->cuGraphicsUnmapResources(2, d->shared, NULL) && ok;
out:
    d->cuda->cuCtxPopCurrent(&old);
    return ok;
}
#endif

// Bind the decoder's surface (two dma-buf planes, R8 and GR88) to the NV12
// texture's two GL textures. The surface stays alive until the draw is flushed.
static bool import(Plane *d) {
    AVFrame *v = d->frame;
#ifdef NVIDIA
    if (v->format == AV_PIX_FMT_CUDA) return copy(d);
#endif
    av_frame_unref(d->drm);
    d->drm->format = AV_PIX_FMT_DRM_PRIME;
    // Without the READ flag, which waits until the picture is decoded. The
    // draw waits for that on the graphics card, and the next unit goes to
    // the decoder meanwhile.
    if (av_hwframe_map(d->drm, v, 0) < 0) return false;
    const AVDRMFrameDescriptor *desc = (const AVDRMFrameDescriptor *)d->drm->data[0];
    int planes = 0;
    for (int i = 0; i < desc->nb_layers; ++i) planes += desc->layers[i].nb_planes;
    if (planes != 2) return false;
    GLuint tex[2];
    GLenum kind;
    if (!textures(d, v, tex, &kind)) return false;
    static const uint32_t formats[2] = {FOURCC('R', '8', ' ', ' '), FOURCC('G', 'R', '8', '8')};
    SDL_FlushRenderer(d->renderer);
    int n = 0;
    bool ok = true;
    for (int i = 0; i < desc->nb_layers && ok; ++i) {
        for (int j = 0; j < desc->layers[i].nb_planes && ok; ++j, ++n) {
            const AVDRMPlaneDescriptor *pl = &desc->layers[i].planes[j];
            const AVDRMObjectDescriptor *ob = &desc->objects[pl->object_index];
            EGLAttrib a[20];
            int k = 0;
            a[k++] = EGL_LINUX_DRM_FOURCC_EXT; a[k++] = formats[n];
            a[k++] = EGL_WIDTH; a[k++] = v->width / (n + 1);
            a[k++] = EGL_HEIGHT; a[k++] = v->height / (n + 1);
            a[k++] = EGL_DMA_BUF_PLANE0_FD_EXT; a[k++] = ob->fd;
            a[k++] = EGL_DMA_BUF_PLANE0_OFFSET_EXT; a[k++] = (EGLAttrib)pl->offset;
            a[k++] = EGL_DMA_BUF_PLANE0_PITCH_EXT; a[k++] = (EGLAttrib)pl->pitch;
            if (d->modifiers && ob->format_modifier != 0x00ffffffffffffffULL) {
                a[k++] = EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT; a[k++] = (EGLAttrib)(ob->format_modifier & 0xffffffff);
                a[k++] = EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT; a[k++] = (EGLAttrib)(ob->format_modifier >> 32);
            }
            a[k++] = EGL_NONE;
            EGLImage image = d->create_image(d->egl, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a);
            if (image == EGL_NO_IMAGE) {
                ok = false;
                break;
            }
            d->active_texture(GL_TEXTURE0 + n);
            d->bind_texture(kind, tex[n]);
            d->image_target(kind, image);
            if (n == 1) swizzle(d, kind);
            // The texture keeps the import; the image handle can go now.
            d->destroy_image(d->egl, image);
        }
    }
    d->active_texture(GL_TEXTURE0);
    return ok;
}

// SDL draws luma and chroma with one set of coordinates, as if each colour
// sample sat in the middle of its four pixels. No host puts it there. Drawn
// 1:1, a shift of nearly half a pixel moves the blended colour and leaves the
// unblended luma on its own pixel.
static bool draw(Plane *d, const AVFrame *f, SDL_Texture *to, const SDL_FRect *dest) {
    bool top = f->chroma_location == AVCHROMA_LOC_TOPLEFT;
    bool left = top || f->chroma_location == AVCHROMA_LOC_LEFT || f->chroma_location == AVCHROMA_LOC_UNSPECIFIED;
    if (!left || !d->tex_param)
        return SDL_SetRenderTarget(d->renderer, to) && SDL_RenderTexture(d->renderer, d->yuv, NULL, dest);
    // A picture that is stretched is first drawn at its own size.
    float w = d->yw, h = d->yh;
    SDL_FRect at = *dest;
    bool stretched = at.w != w || at.h != h;
    if (stretched) {
        if (d->whole && (d->whole->w != d->yw || d->whole->h != d->yh)) {
            SDL_DestroyTexture(d->whole);
            d->whole = NULL;
        }
        if (!d->whole && !(d->whole = target(d->renderer, d->yw, d->yh))) return false;
        SDL_SetTextureScaleMode(d->whole, SDL_SCALEMODE_LINEAR);
        at = (SDL_FRect){0, 0, w, h};
    }
    SDL_PropertiesID p = SDL_GetTextureProperties(d->yuv);
    GLuint luma = (GLuint)SDL_GetNumberProperty(p, d->gles ? SDL_PROP_TEXTURE_OPENGLES2_TEXTURE_NUMBER : SDL_PROP_TEXTURE_OPENGL_TEXTURE_NUMBER, 0);
    GLenum kind = (GLenum)SDL_GetNumberProperty(p, d->gles ? SDL_PROP_TEXTURE_OPENGLES2_TEXTURE_TARGET_NUMBER : SDL_PROP_TEXTURE_OPENGL_TEXTURE_TARGET_NUMBER, GL_TEXTURE_2D);
    if (!SDL_SetRenderTarget(d->renderer, stretched ? d->whole : to)) return false;
    SDL_FlushRenderer(d->renderer);
    d->active_texture(GL_TEXTURE0);
    d->bind_texture(kind, luma);
    d->tex_param(kind, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    d->tex_param(kind, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    const float shift = 15.f / 32;
    float u = shift / w, v = top ? shift / h : 0;
    const SDL_FColor white = {1, 1, 1, 1};
    SDL_Vertex corner[4];
    for (int i = 0; i < 4; ++i)
        corner[i] = (SDL_Vertex){{at.x + (i & 1) * at.w, at.y + (i >> 1) * at.h}, white, {u + (i & 1), v + (i >> 1)}};
    static const int two[6] = {0, 1, 2, 2, 1, 3};
    SDL_SetRenderTextureAddressMode(d->renderer, SDL_TEXTURE_ADDRESS_CLAMP, SDL_TEXTURE_ADDRESS_CLAMP);
    bool ok = SDL_RenderGeometry(d->renderer, d->yuv, corner, 4, two, 6);
    SDL_SetRenderTextureAddressMode(d->renderer, SDL_TEXTURE_ADDRESS_AUTO, SDL_TEXTURE_ADDRESS_AUTO);
    return ok && (!stretched || (SDL_SetRenderTarget(d->renderer, to) &&
                                 SDL_RenderTexture(d->renderer, d->whole, NULL, dest)));
}

// A picture in three steps. The first and the last use the renderer, so they belong on its thread.
// Decoding waits for the card or computes, and may run on another one between them.
void desk_ready(Plane *d) {
    if (d->zero) return;
    probe_zero(d);
    nvidia(d);
}

bool desk_unit(Plane *d, const uint8_t *unit, int n, const unsigned *dims) {
    return decode(d, unit, n, dims[2], dims[3]);
}

bool desk_finish(Plane *d, const unsigned *dims, bool sparse) {
    d->sparse = sparse;
    int w = dims[0], h = dims[1];
    AVFrame *f = d->frame->hw_frames_ctx ? d->cpu : d->frame;
    bool zero = d->frame->hw_frames_ctx && d->zero > 0;
    if (!d->plane || d->width != w || d->height != h) {
        if (d->plane) SDL_DestroyTexture(d->plane);
        if (d->scratch) SDL_DestroyTexture(d->scratch);
        d->scratch = NULL;
        if (!(d->plane = target(d->renderer, w, h))) {
            fprintf(stderr, "plane: target: %s\n", SDL_GetError());
            return false;
        }
        d->width = w;
        d->height = h;
    }
    if (sparse && !d->scratch && !(d->scratch = target(d->renderer, w, h))) return false;
    if (zero && !import(d)) {
        // Fall back to readback for good if the driver refuses the import.
        fprintf(stderr, "plane: zero copy refused, reading back instead\n");
        d->zero = -1;
        forget(d);
        if (d->yuv) SDL_DestroyTexture(d->yuv);
        d->yuv = NULL;
        if (av_hwframe_transfer_data(d->cpu, d->frame, 0) < 0) return false;
        zero = false;
    }
    if (!zero && !upload(d, f)) {
        fprintf(stderr, "plane: upload: %s\n", SDL_GetError());
        return false;
    }
    SDL_Texture *old = SDL_GetRenderTarget(d->renderer);
    SDL_FRect dest = {(float)dims[4], (float)dims[5], (float)dims[6], (float)dims[7]};
    bool ok = draw(d, zero ? d->frame : f, sparse ? d->scratch : d->plane, &dest);
    SDL_SetRenderTarget(d->renderer, old);
    // The draw reads the decoder's surface: finish it before the surface is reused.
    if (zero) SDL_FlushRenderer(d->renderer);
    if (!ok) fprintf(stderr, "plane: draw: %s\n", SDL_GetError());
    // LAMINAR_PLANE_DUMP=PATH: the plane after the 120th picture, as a PPM.
    static int pictures;
    const char *dump = getenv("LAMINAR_PLANE_DUMP");
    if (ok && dump && ++pictures == 120) {
        SDL_SetRenderTarget(d->renderer, d->plane);
        SDL_Surface *s = SDL_RenderReadPixels(d->renderer, NULL);
        SDL_SetRenderTarget(d->renderer, old);
        FILE *out = s ? fopen(dump, "wb") : NULL;
        if (out) {
            fprintf(out, "P6 %d %d 255\n", s->w, s->h);
            SDL_Surface *rgb = SDL_ConvertSurface(s, SDL_PIXELFORMAT_RGB24);
            for (int y = 0; rgb && y < rgb->h; ++y) fwrite((uint8_t *)rgb->pixels + y * rgb->pitch, 3, rgb->w, out);
            SDL_DestroySurface(rgb);
            fclose(out);
        }
        SDL_DestroySurface(s);
    }
    return ok;
}

bool desk_movie(Plane *d, const uint8_t *unit, int n, const unsigned *dims, bool sparse) {
    desk_ready(d);
    return desk_unit(d, unit, n, dims) && desk_finish(d, dims, sparse);
}

// Exact pixels go to the plane (or scratch, before a sparse merge); NULL pixels
// copy that rectangle of the decoded picture from scratch into the plane.
void desk_rect(Plane *d, unsigned x, unsigned y, unsigned w, unsigned h, const uint8_t *pixels) {
    if (pixels) {
        SDL_Rect r = {(int)x, (int)y, (int)w, (int)h};
        SDL_UpdateTexture(d->sparse ? d->scratch : d->plane, &r, pixels, (int)w * 4);
        return;
    }
    SDL_FRect r = {(float)x, (float)y, (float)w, (float)h};
    SDL_Texture *old = SDL_GetRenderTarget(d->renderer);
    if (SDL_SetRenderTarget(d->renderer, d->plane)) SDL_RenderTexture(d->renderer, d->scratch, &r, &r);
    SDL_SetRenderTarget(d->renderer, old);
}

bool desk_draw(Plane *d, float x, float y, float w, float h, bool linear) {
    if (!d->plane) return false;
    SDL_SetTextureScaleMode(d->plane, linear ? SDL_SCALEMODE_LINEAR : SDL_SCALEMODE_NEAREST);
    SDL_FRect r = {x, y, w, h};
    return SDL_RenderTexture(d->renderer, d->plane, NULL, &r);
}

// Whether OpenGL is drawn by the processor here. A shader for every pixel, twice for every picture, then takes longer
// than decoding it: at 1920x1080 on four cores of an i5-10210U 13 ms of 19, where SDL's own drawing takes 8 (23 Dec 2026).
bool desk_slow_gl(SDL_Renderer *r) {
    const char *name = SDL_GetRendererName(r);
    if (!name || strncmp(name, "opengl", 6)) return false;
    const char *(*text)(GLenum) = (const char *(*)(GLenum))SDL_GL_GetProcAddress("glGetString");
    const char *by = text ? text(GL_RENDERER) : NULL;
    return by && (strstr(by, "llvmpipe") || strstr(by, "softpipe") || strstr(by, "Software Rasterizer"));
}

// Present on vblank: SDL's own vsync, one frame queued by the driver.
bool desk_vsync(SDL_Renderer *r) { return SDL_SetRenderVSync(r, 1); }
bool desk_turns(SDL_Renderer *r, bool on) { return SDL_SetRenderVSync(r, on); }
bool desk_vblank_track(SDL_Renderer *r) { (void)r; return false; }
long long desk_vblank_next(void) { return -1; }

// The next present the X server says it finished, by Mesa's count, and how long
// ago that was. Reads events on a connection of its own and never waits.
bool desk_shown(SDL_Renderer *r, unsigned *queued, unsigned *shown, long long *ago) {
    (void)queued;
    static xcb_connection_t *x;
    static xcb_window_t watched;
    SDL_PropertiesID props = SDL_GetWindowProperties(SDL_GetRenderWindow(r));
    xcb_window_t window = (xcb_window_t)SDL_GetNumberProperty(props, SDL_PROP_WINDOW_X11_WINDOW_NUMBER, 0);
    if (!window) return false;
    if (!x) x = xcb_connect(NULL, NULL);
    if (xcb_connection_has_error(x)) return false;
    if (watched != window) {
        const xcb_query_extension_reply_t *present = xcb_get_extension_data(x, &xcb_present_id);
        if (!present || !present->present) return false;
        xcb_present_select_input(x, xcb_generate_id(x), window, XCB_PRESENT_EVENT_MASK_COMPLETE_NOTIFY);
        xcb_flush(x);
        watched = window;
    }
    for (xcb_generic_event_t *e; (e = xcb_poll_for_event(x)); free(e)) {
        xcb_present_complete_notify_event_t *done = (void *)e;
        if ((e->response_type & 127) != XCB_GE_GENERIC || done->event_type != XCB_PRESENT_COMPLETE_NOTIFY ||
            done->kind != XCB_PRESENT_COMPLETE_KIND_PIXMAP || done->mode == XCB_PRESENT_COMPLETE_MODE_SKIP ||
            done->window != window || !done->ust)
            continue;
        struct timespec t;
        clock_gettime(CLOCK_MONOTONIC, &t);
        *ago = t.tv_sec * 1000000000LL + t.tv_nsec - (long long)done->ust * 1000;
        *shown = done->serial;
        free(e);
        return true;
    }
    return false;
}

// The exact picture in memory that the card reads by itself. SDL's own upload copies it
// first, which took the processor 3 ms for a whole page on a Steam Deck and 8 on a
// GeForce RTX 2080 Super.
struct Lent {
    void *pixels;
    GLuint buffer;
    GLsync reads; // set while the card may still read from it
    void (*bind)(GLenum, GLuint);
    void (*bind_texture)(GLenum, GLuint);
    void (*active)(GLenum);
    void (*store)(GLenum, GLint);
    void (*image)(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, const void *);
    void (*flush)(void);
    void (*finish)(void);
    void (*unmake)(GLsizei, const GLuint *);
    GLsync (*fence)(GLenum, GLbitfield);
    GLenum (*wait)(GLsync, GLbitfield, GLuint64);
    void (*forget)(GLsync);
};

void lent_free(Lent *l) {
    if (l->reads) l->forget(l->reads);
    if (l->buffer) l->unmake(1, &l->buffer); // unmaps it
    SDL_free(l);
}

// NULL where the driver can't lend such memory. Only NVIDIA's is asked: with others, such
// as a Steam Deck's, it wasn't compared with the way before.
Lent *lent_create(SDL_Renderer *r, size_t size, void **pixels) {
    const char *name = SDL_GetRendererName(r);
    if (!name || strcmp(name, "opengl") || !SDL_FlushRenderer(r)) return NULL;
    if (!SDL_GL_ExtensionSupported("GL_ARB_buffer_storage") || !SDL_GL_ExtensionSupported("GL_ARB_sync")) return NULL;
    const GLubyte *(*say)(GLenum) = (const GLubyte *(*)(GLenum))SDL_GL_GetProcAddress("glGetString");
    const char *vendor = say ? (const char *)say(GL_VENDOR) : NULL;
    if (!vendor || strncmp(vendor, "NVIDIA", 6)) return NULL;
    Lent *l = SDL_calloc(1, sizeof *l);
    if (!l) return NULL;
    void (*make)(GLsizei, GLuint *) = (void (*)(GLsizei, GLuint *))SDL_GL_GetProcAddress("glGenBuffers");
    void (*hold)(GLenum, ptrdiff_t, const void *, GLbitfield) = (void (*)(GLenum, ptrdiff_t, const void *, GLbitfield))SDL_GL_GetProcAddress("glBufferStorage");
    void *(*map)(GLenum, ptrdiff_t, ptrdiff_t, GLbitfield) = (void *(*)(GLenum, ptrdiff_t, ptrdiff_t, GLbitfield))SDL_GL_GetProcAddress("glMapBufferRange");
    l->bind = (void (*)(GLenum, GLuint))SDL_GL_GetProcAddress("glBindBuffer");
    l->bind_texture = (void (*)(GLenum, GLuint))SDL_GL_GetProcAddress("glBindTexture");
    l->active = (void (*)(GLenum))SDL_GL_GetProcAddress("glActiveTexture");
    l->store = (void (*)(GLenum, GLint))SDL_GL_GetProcAddress("glPixelStorei");
    l->image = (void (*)(GLenum, GLint, GLint, GLint, GLsizei, GLsizei, GLenum, GLenum, const void *))SDL_GL_GetProcAddress("glTexSubImage2D");
    l->flush = (void (*)(void))SDL_GL_GetProcAddress("glFlush");
    l->finish = (void (*)(void))SDL_GL_GetProcAddress("glFinish");
    l->unmake = (void (*)(GLsizei, const GLuint *))SDL_GL_GetProcAddress("glDeleteBuffers");
    l->fence = (GLsync (*)(GLenum, GLbitfield))SDL_GL_GetProcAddress("glFenceSync");
    l->wait = (GLenum (*)(GLsync, GLbitfield, GLuint64))SDL_GL_GetProcAddress("glClientWaitSync");
    l->forget = (void (*)(GLsync))SDL_GL_GetProcAddress("glDeleteSync");
    if (make && hold && map && l->bind && l->bind_texture && l->active && l->store && l->image && l->flush && l->finish && l->unmake && l->fence && l->wait && l->forget) {
        GLbitfield how = GL_MAP_READ_BIT | GL_MAP_WRITE_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT;
        make(1, &l->buffer);
        l->bind(GL_PIXEL_UNPACK_BUFFER, l->buffer);
        hold(GL_PIXEL_UNPACK_BUFFER, (ptrdiff_t)size, NULL, how | GL_CLIENT_STORAGE_BIT);
        l->pixels = map(GL_PIXEL_UNPACK_BUFFER, 0, (ptrdiff_t)size, how);
        l->bind(GL_PIXEL_UNPACK_BUFFER, 0);
    }
    if (!l->pixels) {
        lent_free(l);
        return NULL;
    }
    memset(l->pixels, 0, size);
    *pixels = l->pixels;
    return l;
}

// Whether the card has read the pixels, after `most` ns of waiting for it. Nobody may change
// them before that.
bool lent_back(Lent *l, uint64_t most) {
    if (!l->reads) return true;
    GLenum got = l->wait(l->reads, GL_SYNC_FLUSH_COMMANDS_BIT, most);
    if (got == GL_TIMEOUT_EXPIRED) return false;
    if (got != GL_ALREADY_SIGNALED && got != GL_CONDITION_SATISFIED) l->finish(); // it can't say
    l->forget(l->reads);
    l->reads = NULL;
    return true;
}

// The card was told to read them.
static void lent_out(Lent *l) {
    if (l->reads) l->forget(l->reads);
    l->reads = l->fence(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
    l->reads ? l->flush() : l->finish();
}

// `n` areas (x, y, w, h) of the picture, `width` wide, to the same place in `t`.
bool lent_upload(Lent *l, SDL_Texture *t, int width, const unsigned (*areas)[4], int n) {
    SDL_PropertiesID p = SDL_GetTextureProperties(t);
    GLuint id = (GLuint)SDL_GetNumberProperty(p, SDL_PROP_TEXTURE_OPENGL_TEXTURE_NUMBER, 0);
    GLenum kind = (GLenum)SDL_GetNumberProperty(p, SDL_PROP_TEXTURE_OPENGL_TEXTURE_TARGET_NUMBER, GL_TEXTURE_2D);
    if (!id || !SDL_FlushRenderer(SDL_GetRendererFromTexture(t))) return false;
    l->active(GL_TEXTURE0);
    l->bind_texture(kind, id);
    l->bind(GL_PIXEL_UNPACK_BUFFER, l->buffer);
    l->store(GL_UNPACK_ALIGNMENT, 1);
    l->store(GL_UNPACK_ROW_LENGTH, width);
    for (int i = 0; i < n; ++i) {
        const unsigned *a = areas[i];
        l->image(kind, 0, (GLint)a[0], (GLint)a[1], (GLsizei)a[2], (GLsizei)a[3], GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV,
                 (const void *)(4 * ((size_t)a[1] * width + a[0])));
    }
    l->store(GL_UNPACK_ROW_LENGTH, 0);
    l->bind(GL_PIXEL_UNPACK_BUFFER, 0);
    lent_out(l);
    return true;
}

// Exact pixels of `n` areas, to where desk_rect puts them, without its copies. False if that can't be now.
bool desk_patches(Plane *d, const unsigned (*areas)[4], const uint8_t *const *data, int n) {
    SDL_Texture *t = d->sparse ? d->scratch : d->plane;
    size_t room = 4 * (size_t)d->width * d->height, at = 0;
    if (d->room != room) {
        void *pixels;
        if (d->words) lent_free(d->words);
        d->words = lent_create(d->renderer, room, &pixels);
        d->room = room; // asked once
    }
    Lent *l = d->words;
    if (!l || !lent_back(l, 0)) return false;
    for (int i = 0; i < n; ++i) at += 4 * (size_t)areas[i][2] * areas[i][3];
    if (at > room) return false;
    SDL_PropertiesID p = SDL_GetTextureProperties(t);
    GLuint id = (GLuint)SDL_GetNumberProperty(p, SDL_PROP_TEXTURE_OPENGL_TEXTURE_NUMBER, 0);
    GLenum kind = (GLenum)SDL_GetNumberProperty(p, SDL_PROP_TEXTURE_OPENGL_TEXTURE_TARGET_NUMBER, GL_TEXTURE_2D);
    if (!id || !SDL_FlushRenderer(d->renderer)) return false;
    l->active(GL_TEXTURE0);
    l->bind_texture(kind, id);
    l->bind(GL_PIXEL_UNPACK_BUFFER, l->buffer);
    l->store(GL_UNPACK_ALIGNMENT, 1);
    l->store(GL_UNPACK_ROW_LENGTH, 0);
    at = 0;
    for (int i = 0; i < n; ++i) {
        const unsigned *a = areas[i];
        size_t size = 4 * (size_t)a[2] * a[3];
        memcpy((uint8_t *)l->pixels + at, data[i], size);
        l->image(kind, 0, (GLint)a[0], (GLint)a[1], (GLsizei)a[2], (GLsizei)a[3], GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, (const void *)at);
        at += size;
    }
    l->bind(GL_PIXEL_UNPACK_BUFFER, 0);
    lent_out(l);
    return true;
}
