// Keep FFmpeg ABI-dependent struct access behind the distribution's headers.
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libswscale/swscale.h>
#include <stdbool.h>
#include <string.h>

#define DEVICE AV_HWDEVICE_TYPE_VAAPI
#define SURFACE AV_PIX_FMT_VAAPI

typedef struct {
    AVCodecContext *ctx;
    AVBufferRef *device;
    struct SwsContext *scale;
    bool software;
} Decoder;

bool desk_av1(void) { return avcodec_find_decoder_by_name("libdav1d") != NULL; }

void desk_cpu_free(Decoder *d) {
    if (!d) return;
    avcodec_free_context(&d->ctx);
    av_buffer_unref(&d->device);
    sws_freeContext(d->scale);
    av_free(d);
}

static enum AVPixelFormat choose(AVCodecContext *ctx, const enum AVPixelFormat *formats) {
    (void)ctx;
    for (; *formats != AV_PIX_FMT_NONE; ++formats)
        if (*formats == SURFACE) return *formats;
    return AV_PIX_FMT_NONE; // retry this random access unit with a CPU decoder
}

static bool start(Decoder *d, int tag, const uint8_t *config, int len) {
    static const char *names[] = {NULL, "h264", "hevc", "av1"};
    avcodec_free_context(&d->ctx);
    if (!d->software && !d->device)
        d->software = av_hwdevice_ctx_create(&d->device, DEVICE, NULL, NULL, 0) < 0;
    const char *name = d->software && tag == 3 ? "libdav1d" : names[tag];
    const AVCodec *codec = avcodec_find_decoder_by_name(name);
    if (!codec || !(d->ctx = avcodec_alloc_context3(codec))) return false;
    AVCodecContext *c = d->ctx;
    c->max_pixels = 4096 * 2304;
    c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    c->thread_count = d->software ? 4 : 1;
    c->thread_type = FF_THREAD_SLICE;
    c->extradata = av_mallocz(len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!c->extradata) return false;
    memcpy(c->extradata, config, len);
    c->extradata_size = len;
    if (!d->software) {
        if (!(c->hw_device_ctx = av_buffer_ref(d->device))) return false;
        c->get_format = choose;
    }
    return avcodec_open2(c, codec, NULL) >= 0;
}

static bool picture(Decoder *d, AVPacket *packet, AVFrame *frame, AVFrame *cpu,
                    int w, int h, uint8_t *bgra) {
    if (!d->ctx || avcodec_send_packet(d->ctx, packet) < 0 ||
        avcodec_receive_frame(d->ctx, frame) < 0) return false;
    if (frame->hw_frames_ctx) {
        if (av_hwframe_transfer_data(cpu, frame, 0) < 0) return false;
        frame = cpu;
    }
    if (frame->width != w || frame->height != h) return false;
    d->scale = sws_getCachedContext(d->scale, w, h, frame->format, w, h,
                                    AV_PIX_FMT_BGRA, SWS_BILINEAR, NULL, NULL, NULL);
    uint8_t *dst[4] = {bgra};
    int pitch[4] = {w * 4};
    return d->scale && sws_scale(d->scale, (const uint8_t *const *)frame->data,
                                  frame->linesize, 0, h, dst, pitch) == h;
}

bool desk_decode(Decoder **slot, int w, int h, const uint8_t *unit, int n, uint8_t *bgra) {
    if (n < 2 || unit[0] > 3 || (unit[0] && n < 4)) return false;
    int tag = unit[0], len = tag ? unit[1] * 256 + unit[2] : 0;
    int offset = tag ? 3 + len : 1;
    if (offset >= n || (tag && !len)) return false;
    if (!*slot && !(*slot = av_mallocz(sizeof(Decoder)))) return false;
    Decoder *d = *slot;
    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc(), *cpu = av_frame_alloc();
    bool ok = false;
    if (pkt && frame && cpu && av_new_packet(pkt, n - offset) >= 0) {
        memcpy(pkt->data, unit + offset, n - offset);
        for (;;) {
            ok = (!tag || start(d, tag, unit + 3, len)) &&
                 picture(d, pkt, frame, cpu, w, h, bgra);
            if (ok || !tag || d->software) break;
            av_frame_unref(frame);
            av_frame_unref(cpu);
            d->software = true;
        }
        if (ok && tag)
            fprintf(stderr, "Decoded %s %dx%d via %s\n", d->ctx->codec->name, w, h,
                    d->software ? "CPU" : av_hwdevice_get_type_name(DEVICE));
    }
    av_packet_free(&pkt);
    av_frame_free(&cpu);
    av_frame_free(&frame);
    return ok;
}
