// Single render thread. The AVFrame and SDL target share a D3D11 device.
// The decoder's NV12 slice is copied once on the GPU, then a shader makes RGB.
// VideoProcessorBlt would do it alone, but NVIDIA's repeats colour samples
// instead of blending them and ignores where they sit.
// Where the graphics card can't decode, the processor does, and its three
// planes are uploaded for the same shader.
#include <new>
#include <cstring>
#include <d3d11_1.h>
#include <dxgi1_3.h>
#include <initguid.h>
#include <dxva.h>
#include <d3dcompiler.h>
#include <wrl/client.h>
#include <SDL3/SDL.h>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
}
using Microsoft::WRL::ComPtr;

static AVPixelFormat choose(AVCodecContext *, const AVPixelFormat *p) {
    for (; *p != AV_PIX_FMT_NONE; ++p)
        if (*p == AV_PIX_FMT_D3D11) return *p;
    return AV_PIX_FMT_NONE;
}

static const char shader[] = R"(
cbuffer K : register(b0) { float2 shift; float2 luma; float4 colour; float4 part; };
Texture2D<float> y : register(t0);
Texture2D<float2> c : register(t1); // both colours, or only blue with red in the next
Texture2D<float> red : register(t2);
SamplerState s : register(s0);
void corner(uint i : SV_VertexID, out float4 p : SV_Position, out float2 t : TEXCOORD) {
    t = float2(i << 1 & 2, i & 2);
    p = float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}
float4 mix(float l, float2 d) {
    l = (l - luma.x) * luma.y;
    d -= 128.0 / 255;
    return float4(l + colour.x * d.y, l - colour.y * d.x - colour.z * d.y, l + colour.w * d.x, 1);
}
float4 two(float4 p : SV_Position, float2 t : TEXCOORD) : SV_Target {
    t = part.xy + t * part.zw; // the shown area of a part (all of a whole picture)
    return mix(y.Sample(s, t), c.Sample(s, t + shift));
}
float4 three(float4 p : SV_Position, float2 t : TEXCOORD) : SV_Target {
    t = part.xy + t * part.zw;
    return mix(y.Sample(s, t), float2(c.Sample(s, t + shift).x, red.Sample(s, t + shift)));
})";

// Pictures decoded whole and in two parts since the last read (desk_parts).
static unsigned g_parts[2];

struct Decoder {
    SDL_Renderer *renderer;
    SDL_Texture *movie;
    AVBufferRef *device;
    AVD3D11VADeviceContext *hw;
    AVPacket *packet;
    // A picture comes whole, or as two parts from two encoders, side by side
    // or one above the other (VideoSettings.parts). Each has its own decoder.
    struct Part {
        AVCodecContext *codec;
        AVFrame *frame;
        bool soft;   // the processor decodes it
        ComPtr<ID3D11Texture2D> images[3]; // NV12 in the first, or Y, U and V
        ComPtr<ID3D11ShaderResourceView> planes[3];
        UINT w, h;   // what it codes
        RECT shows;  // what is shown of it, in the whole picture
    } parts[2];
    int count;       // parts in the last picture
    bool hard;       // the graphics card may decode
    bool proven;     // and has done so
    // SDL keeps its own pipeline state, so ours lives in a separate block.
    ComPtr<ID3D11DeviceContext1> context;
    ComPtr<ID3DDeviceContextState> state;
    ComPtr<ID3D11Buffer> constants;
    ComPtr<ID3D11PixelShader> two, three; // for NV12, and for Y, U and V
    ComPtr<ID3D11Texture2D> scratch;
    ID3D11Texture2D *plane; // borrowed from movie
    UINT width, height;
    bool sparse;

    bool init(SDL_Renderer *r) {
        renderer = r;
        auto dev = static_cast<ID3D11Device *>(SDL_GetPointerProperty(
            SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_DEVICE_POINTER, nullptr));
        if (!dev || !(device = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA))) return false;
        hw = static_cast<AVD3D11VADeviceContext *>(((AVHWDeviceContext *)device->data)->hwctx);
        dev->AddRef();
        hw->device = dev;
        // Without a video device it still sets the context.
        hard = av_hwdevice_ctx_init(device) >= 0 && !SDL_getenv("LAMINAR_NO_HARDWARE");
        return hw->device_context && pipeline() && (parts[0].frame = av_frame_alloc()) &&
               (parts[1].frame = av_frame_alloc()) && (packet = av_packet_alloc());
    }

    bool pipeline() {
        auto dev = hw->device;
        ComPtr<ID3D11Device1> dev1;
        ComPtr<ID3DBlob> vs, ps, ps3;
        ComPtr<ID3D11VertexShader> corner;
        ComPtr<ID3D11SamplerState> linear;
        UINT flags = dev->GetCreationFlags() & D3D11_CREATE_DEVICE_SINGLETHREADED
                         ? D3D11_1_CREATE_DEVICE_CONTEXT_STATE_SINGLETHREADED : 0;
        auto level = dev->GetFeatureLevel();
        D3D11_BUFFER_DESC b = {48, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER, 0, 0, 0};
        D3D11_SAMPLER_DESC d = {};
        d.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
        d.AddressU = d.AddressV = d.AddressW = D3D11_TEXTURE_ADDRESS_CLAMP;
        if (FAILED(dev->QueryInterface(IID_PPV_ARGS(&dev1))) ||
            FAILED(hw->device_context->QueryInterface(IID_PPV_ARGS(&context))) ||
            FAILED(dev1->CreateDeviceContextState(flags, &level, 1, D3D11_SDK_VERSION,
                                                  __uuidof(ID3D11Device1), nullptr, &state)) ||
            FAILED(D3DCompile(shader, sizeof shader - 1, nullptr, nullptr, nullptr, "corner",
                              "vs_4_0", 0, 0, &vs, nullptr)) ||
            FAILED(D3DCompile(shader, sizeof shader - 1, nullptr, nullptr, nullptr, "two",
                              "ps_4_0", 0, 0, &ps, nullptr)) ||
            FAILED(D3DCompile(shader, sizeof shader - 1, nullptr, nullptr, nullptr, "three",
                              "ps_4_0", 0, 0, &ps3, nullptr)) ||
            FAILED(dev->CreateVertexShader(vs->GetBufferPointer(), vs->GetBufferSize(), nullptr, &corner)) ||
            FAILED(dev->CreatePixelShader(ps->GetBufferPointer(), ps->GetBufferSize(), nullptr, &two)) ||
            FAILED(dev->CreatePixelShader(ps3->GetBufferPointer(), ps3->GetBufferSize(), nullptr, &three)) ||
            FAILED(dev->CreateSamplerState(&d, &linear)) ||
            FAILED(dev->CreateBuffer(&b, nullptr, &constants))) return false;
        ComPtr<ID3DDeviceContextState> sdl;
        context->SwapDeviceContextState(state.Get(), &sdl);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context->VSSetShader(corner.Get(), nullptr, 0);
        context->PSSetSamplers(0, 1, linear.GetAddressOf());
        context->PSSetConstantBuffers(0, 1, constants.GetAddressOf());
        context->SwapDeviceContextState(sdl.Get(), nullptr);
        return true;
    }

    ~Decoder() {
        av_packet_free(&packet);
        for (auto &p : parts) {
            av_frame_free(&p.frame);
            avcodec_free_context(&p.codec);
        }
        av_buffer_unref(&device);
        if (movie) SDL_DestroyTexture(movie);
    }

    // Whether the graphics card decodes H.264 (1), HEVC (2) or AV1 (3).
    bool can(int tag) {
        const GUID &want = tag == 1 ? DXVA_ModeH264_E : tag == 2 ? DXVA_ModeHEVC_VLD_Main : DXVA_ModeAV1_VLD_Profile0;
        if (!hard) return false;
        for (UINT i = hw->video_device->GetVideoDecoderProfileCount(); i--;) {
            GUID g;
            BOOL fits = FALSE;
            if (SUCCEEDED(hw->video_device->GetVideoDecoderProfile(i, &g)) && IsEqualGUID(g, want))
                return SUCCEEDED(hw->video_device->CheckVideoDecoderFormat(&g, DXGI_FORMAT_NV12, &fits)) && fits;
        }
        return false;
    }

    bool start(Part &p, int tag, const uint8_t *config, int length) {
        auto &codec = p.codec;
        p.soft = !can(tag);
        avcodec_free_context(&codec);
        const char *names[] = {nullptr, "h264", "hevc", "av1"};
        auto impl = avcodec_find_decoder_by_name(names[tag]);
        if (!impl || !(codec = avcodec_alloc_context3(impl))) return false;
        codec->max_pixels = 4096 * 2304;
        codec->flags |= AV_CODEC_FLAG_LOW_DELAY;
        codec->thread_type = FF_THREAD_SLICE; // by whole pictures would keep some back
        codec->thread_count = p.soft ? SDL_clamp(SDL_GetNumLogicalCPUCores(), 1, 4) : 1;
        if (!p.soft) {
            codec->get_format = choose;
            if (!(codec->hw_device_ctx = av_buffer_ref(device))) return false;
        }
        codec->extradata = (uint8_t *)av_mallocz(length + AV_INPUT_BUFFER_PADDING_SIZE);
        if (!codec->extradata) return false;
        memcpy(codec->extradata, config, length);
        codec->extradata_size = length;
        return avcodec_open2(codec, impl, nullptr) >= 0;
    }

    // One unit to a part's decoder: a tag (0 more of the same, 1-3 a new
    // stream with its configuration) and the coded picture.
    bool send(Part &p, const uint8_t *data, int n) {
        if (n < 2 || data[0] > 3 || (data[0] && n < 4)) return false;
        int tag = data[0], len = tag ? data[1]*256 + data[2] : 0;
        int offset = tag ? 3 + len : 1;
        if (offset >= n || (tag && (!len || !start(p, tag, data+3, len)))) return false;
        av_packet_unref(packet);
        if (!p.codec || av_new_packet(packet, n-offset) < 0) return false;
        memcpy(packet->data, data+offset, n-offset);
        return avcodec_send_packet(p.codec, packet) >= 0;
    }
    bool receive(Part &p) {
        av_frame_unref(p.frame);
        if (avcodec_receive_frame(p.codec, p.frame) < 0) return false;
        auto format = p.frame->format;
        return (p.soft ? format == AV_PIX_FMT_YUV420P || format == AV_PIX_FMT_YUVJ420P : format == AV_PIX_FMT_D3D11) &&
               p.frame->width == (int)p.w && p.frame->height == (int)p.h;
    }

    // A card may refuse a stream that it says it can decode, by its size for
    // one. If that is its first picture, the processor takes over.
    bool decode(const uint8_t *data, int n, int w, int h) {
        bool ok = attempt(data, n, w, h);
        if (!ok && hard && !proven) {
            hard = false;
            ok = attempt(data, n, w, h);
        }
        proven |= ok;
        return ok;
    }
    bool attempt(const uint8_t *data, int n, int w, int h) {
        if (n < 1) return false;
        if (data[0] != 4) {
            parts[0].w = w, parts[0].h = h, parts[0].shows = {0, 0, w, h};
            count = 1;
            bool ok = send(parts[0], data, n) && receive(parts[0]);
            g_parts[0] += ok;
            return ok;
        }
        // Two parts: 4, the pixels both code at the cut (top bit: side by
        // side), the first part's length, then the two units. The cut is
        // where the Mac host puts it (core/engine/Video.swift, Split).
        if (n < 7) return false;
        bool sides = data[1] & 128;
        int shared = (data[1] & 127) << 8 | data[2];
        uint32_t first = (uint32_t)data[3] << 24 | data[4] << 16 | data[5] << 8 | data[6];
        int length = sides ? w : h, cut = (length / 2 + 32) / 64 * 64;
        if (first > (uint32_t)(n - 7) || w % 2 || h % 2 || shared % 4 || shared > 128 || cut < 128 ||
            length - cut < 128) return false;
        const uint8_t *unit[2] = {data + 7, data + 7 + first};
        int size[2] = {(int)first, n - 7 - (int)first};
        int from[2] = {0, cut - shared / 2}, to[2] = {cut + shared / 2, length};
        int shown[2][2] = {{0, cut}, {cut, length}};
        for (int i = 0; i < 2; ++i) {
            auto &p = parts[i];
            UINT pw = sides ? to[i] - from[i] : w, ph = sides ? h : to[i] - from[i];
            p.w = pw, p.h = ph;
            p.shows = sides ? RECT{shown[i][0], 0, shown[i][1], h} : RECT{0, shown[i][0], w, shown[i][1]};
        }
        count = 2;
        // Both go to the decoder before either is waited for, so the second
        // costs no more time than the first.
        bool ok = send(parts[0], unit[0], size[0]) && send(parts[1], unit[1], size[1]) &&
                  receive(parts[0]) && receive(parts[1]);
        // One failed: the other's finished picture must not come out next time,
        // or its half would stay a picture behind.
        if (!ok)
            for (auto &p : parts)
                while (p.codec && avcodec_receive_frame(p.codec, p.frame) >= 0) {}
        g_parts[1] += ok;
        return ok;
    }

    bool prepare(UINT w, UINT h) {
        if (!movie) {
            width = w;
            height = h;
            movie = SDL_CreateTexture(renderer, SDL_PIXELFORMAT_BGRA32, SDL_TEXTUREACCESS_TARGET, w, h);
            if (!movie || !SDL_SetTextureBlendMode(movie, SDL_BLENDMODE_NONE) ||
                !SDL_SetTextureScaleMode(movie, SDL_SCALEMODE_NEAREST)) return false;
            plane = static_cast<ID3D11Texture2D *>(SDL_GetPointerProperty(
                SDL_GetTextureProperties(movie), SDL_PROP_TEXTURE_D3D11_TEXTURE_POINTER, nullptr));
        }
        if (width != w || height != h || !plane) return false;
        if (sparse && !scratch) {
            D3D11_TEXTURE2D_DESC desc;
            plane->GetDesc(&desc);
            if (FAILED(hw->device->CreateTexture2D(&desc, nullptr, &scratch))) return false;
        }
        for (int i = 0; i < count; ++i)
            if (!textures(parts[i])) return false;
        return true;
    }
    bool textures(Part &p) {
        UINT w = p.frame->width, h = p.frame->height;
        D3D11_TEXTURE2D_DESC t = {};
        if (p.images[0]) p.images[0]->GetDesc(&t);
        if (t.Width == w && t.Height == h && t.Format == (p.soft ? DXGI_FORMAT_R8_UNORM : DXGI_FORMAT_NV12)) return true;
        for (int i = 0; i < 3; ++i) {
            p.images[i].Reset();
            p.planes[i].Reset();
        }
        for (int i = 0; i < (p.soft ? 3 : 2); ++i) {
            bool small = p.soft && i;
            if (p.soft || !i) {
                t = {small ? (w + 1) / 2 : w, small ? (h + 1) / 2 : h, 1, 1,
                     p.soft ? DXGI_FORMAT_R8_UNORM : DXGI_FORMAT_NV12, {1, 0},
                     D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, 0};
                if (FAILED(hw->device->CreateTexture2D(&t, nullptr, &p.images[i]))) return false;
            }
            D3D11_SHADER_RESOURCE_VIEW_DESC v = {};
            v.Format = i && !p.soft ? DXGI_FORMAT_R8G8_UNORM : DXGI_FORMAT_R8_UNORM;
            v.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
            v.Texture2D.MipLevels = 1;
            if (FAILED(hw->device->CreateShaderResourceView(p.images[p.soft ? i : 0].Get(), &v, &p.planes[i])))
                return false;
        }
        return true;
    }

    bool convert(RECT dest) {
        ComPtr<ID3D11RenderTargetView> target;
        if (FAILED(hw->device->CreateRenderTargetView(sparse ? scratch.Get() : plane, nullptr, &target)))
            return false;
        ComPtr<ID3DDeviceContextState> sdl;
        for (int i = 0; i < count; ++i) {
            auto &p = parts[i];
            auto frame = p.frame;
            // Where a colour sample sits among its four pixels, from the stream.
            // HEVC that says nothing means left. NVENC's AV1 says nothing either
            // and is nearest to left.
            auto place = frame->chroma_location;
            bool centre = place == AVCHROMA_LOC_CENTER || place == AVCHROMA_LOC_TOP;
            bool top = place == AVCHROMA_LOC_TOPLEFT || place == AVCHROMA_LOC_TOP;
            bool old = frame->colorspace == AVCOL_SPC_SMPTE170M, all = frame->color_range == AVCOL_RANGE_JPEG;
            float k = all ? 1.f : 255.f / 224;
            // The shown area within what the part codes: the pixels past the
            // cut only help it predict, and the two shown areas meet exactly.
            // The colour samples next to the cut come from those pixels too,
            // so no line shows where the parts meet.
            // The second part codes from before the cut, the first from its edge.
            float fw = (float)frame->width, fh = (float)frame->height;
            auto &r = p.shows;
            float x0 = i ? (fw - (r.right - r.left)) / fw : 0.f;
            float y0 = i ? (fh - (r.bottom - r.top)) / fh : 0.f;
            float values[12] = {
                centre ? 0 : .5f / frame->width, top ? .5f / frame->height : 0,
                all ? 0 : 16.f / 255, all ? 1.f : 255.f / 219,
                k * (old ? 1.402f : 1.5748f), k * (old ? .344136f : .187324f),
                k * (old ? .714136f : .468124f), k * (old ? 1.772f : 1.8556f),
                x0, y0, (r.right - r.left) / fw, (r.bottom - r.top) / fh};
            D3D11_BOX crop = {0, 0, 0, (UINT)frame->width, (UINT)frame->height, 1};
            // The whole picture's place in the destination, then this part's.
            // The last part reaches the far corner of the whole picture.
            float W = (float)parts[count - 1].shows.right, H = (float)parts[count - 1].shows.bottom;
            float kx = (dest.right - dest.left) / W, ky = (dest.bottom - dest.top) / H;
            D3D11_VIEWPORT view = {dest.left + r.left * kx, dest.top + r.top * ky, (r.right - r.left) * kx,
                                   (r.bottom - r.top) * ky, 0, 1};
            ID3D11ShaderResourceView *views[] = {p.planes[0].Get(), p.planes[1].Get(), p.planes[2].Get()};
            context->UpdateSubresource(constants.Get(), 0, nullptr, values, 0, 0);
            for (int k = 0; p.soft && k < 3; ++k)
                context->UpdateSubresource(p.images[k].Get(), 0, nullptr, frame->data[k], frame->linesize[k], 0);
            if (!p.soft)
                context->CopySubresourceRegion(p.images[0].Get(), 0, 0, 0, 0, (ID3D11Texture2D *)frame->data[0],
                                               (UINT)(uintptr_t)frame->data[1], &crop);
            context->SwapDeviceContextState(state.Get(), &sdl);
            context->PSSetShader(p.soft ? three.Get() : two.Get(), nullptr, 0);
            context->PSSetShaderResources(0, 3, views);
            context->RSSetViewports(1, &view);
            context->OMSetRenderTargets(1, target.GetAddressOf(), nullptr);
            context->Draw(3, 0);
            context->OMSetRenderTargets(0, nullptr, nullptr);
            ID3D11ShaderResourceView *none[3] = {};
            context->PSSetShaderResources(0, 3, none);
            context->SwapDeviceContextState(sdl.Get(), nullptr);
        }
        return true;
    }
};

extern "C" void desk_parts(unsigned c[2]) {
    for (int i = 0; i < 2; ++i) c[i] = g_parts[i], g_parts[i] = 0;
}
extern "C" Decoder *desk_create(SDL_Renderer *r) {
    void *memory = SDL_malloc(sizeof(Decoder));
    if (!memory) return nullptr;
    auto d = new(memory) Decoder{};
    if (d->init(r)) return d;
    d->~Decoder(); SDL_free(d);
    return nullptr;
}
extern "C" void desk_free(Decoder *d) { d->~Decoder(); SDL_free(d); }

// Whether the graphics card decodes AV1, which the processor doesn't here.
extern "C" bool desk_card_av1(Decoder *d) { return d->can(3); }
// Whether the processor decoded the last picture.
extern "C" bool desk_soft(Decoder *d) { return d->parts[0].soft; }

extern "C" bool desk_movie(Decoder *d, const uint8_t *unit, int n, const UINT *dims, bool sparse) {
    d->sparse = sparse;
    RECT dest = {(LONG)dims[4], (LONG)dims[5], (LONG)(dims[4]+dims[6]), (LONG)(dims[5]+dims[7])};
    if (!SDL_FlushRenderer(d->renderer)) return false;
    ID3D11ShaderResourceView *empty = nullptr;
    d->hw->device_context->PSSetShaderResources(0, 1, &empty);
    return d->decode(unit, n, dims[2], dims[3]) && d->prepare(dims[0], dims[1]) && d->convert(dest);
}

// Exact patch uploads precede the GPU-only merge of disjoint dirty rectangles.
// A complete frame goes directly to the retained texture, with no merge.
extern "C" void desk_rect(Decoder *d, UINT x, UINT y, UINT w, UINT h, const uint8_t *pixels) {
    D3D11_BOX box = {x, y, 0, x+w, y+h, 1};
    auto context = d->hw->device_context;
    if (pixels) {
        context->UpdateSubresource(d->sparse ? d->scratch.Get() : d->plane, 0, &box, pixels, w*4, 0);
    } else {
        context->CopySubresourceRegion(d->plane, 0, x, y, 0, d->scratch.Get(), 0, &box);
    }
}
extern "C" bool desk_draw(Decoder *d, float x, float y, float w, float h, bool linear) {
    if (d->movie) SDL_SetTextureScaleMode(d->movie, linear ? SDL_SCALEMODE_LINEAR : SDL_SCALEMODE_NEAREST);
    SDL_FRect target = {x,y,w,h};
    return d->movie && SDL_RenderTexture(d->renderer, d->movie, nullptr, &target);
}

// Present on vblank so moving windows never tear, with at most one frame
// queued so vsync costs no more than a refresh of latency.
extern "C" bool desk_vsync(SDL_Renderer *r) {
    auto dev = static_cast<ID3D11Device *>(SDL_GetPointerProperty(
        SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_DEVICE_POINTER, nullptr));
    Microsoft::WRL::ComPtr<IDXGIDevice1> dxgi;
    if (dev && SUCCEEDED(dev->QueryInterface(IID_PPV_ARGS(&dxgi)))) dxgi->SetMaximumFrameLatency(1);
    return SDL_SetRenderVSync(r, 1);
}

// How pictures reach the screen (`--present=`, or the command key V):
//   0 tear:  SDL's default, sync interval 0 with ALLOW_TEARING. Lowest delay,
//            but a picture flipped mid-scanout tears where the window owns
//            the screen (full screen, or an overlay plane).
//   1 next:  sync interval 0 WITHOUT ALLOW_TEARING. A flip-model present then
//            waits for the next vblank, and a newer present replaces one
//            still waiting, so no queue builds: half a refresh on average.
//            While somebody only watches a film, sync interval 1: each picture
//            has a refresh of its own (desk_turns, turns.rs).
//   2 vsync, 3 paced: sync interval 1 (desk_vsync), as before.
// Tear counting: at each present, the scanline of the window's output. A
// present allowed to tear that lands outside vertical blank, on a swap chain
// the DWM does not compose, is a tear on screen.
typedef UINT KMT_HANDLE;
struct KMT_OPEN { WCHAR DeviceName[32]; KMT_HANDLE hAdapter; LUID AdapterLuid; UINT VidPnSourceId; };
struct KMT_SCANLINE { KMT_HANDLE hAdapter; UINT VidPnSourceId; BOOLEAN InVerticalBlank; UINT ScanLine; };
typedef LONG (APIENTRY *KmtOpen)(KMT_OPEN *);
typedef LONG (APIENTRY *KmtScan)(KMT_SCANLINE *);
static struct {
    HMONITOR monitor;
    KMT_SCANLINE scan;
    bool scan_ok;
    unsigned presents, outside, tears, composed, overlay, unknown, low, high;
} g_tear;
static int g_present_mode;
static bool g_turns;
extern "C" bool desk_turns(SDL_Renderer *, bool on) { g_turns = on; return true; }
// Looked up once, on the render thread (no function statics: no C++ runtime).
static HMODULE g_gdi;
static KmtOpen g_kmt_open;
static KmtScan g_kmt_scan;
static void kmt_load() {
    if (g_gdi) return;
    g_gdi = LoadLibraryW(L"gdi32.dll");
    if (!g_gdi) return;
    g_kmt_open = (KmtOpen)(void *)GetProcAddress(g_gdi, "D3DKMTOpenAdapterFromGdiDisplayName");
    g_kmt_scan = (KmtScan)(void *)GetProcAddress(g_gdi, "D3DKMTGetScanLine");
}
static void tear_output(IDXGISwapChain *sc) {
    ComPtr<IDXGIOutput> out;
    DXGI_OUTPUT_DESC d;
    if (FAILED(sc->GetContainingOutput(&out)) || FAILED(out->GetDesc(&d))) return;
    if (d.Monitor == g_tear.monitor) return;
    g_tear.monitor = d.Monitor;
    g_tear.scan_ok = false;
    kmt_load();
    auto open = g_kmt_open;
    KMT_OPEN o = {};
    wcsncpy(o.DeviceName, d.DeviceName, 31);
    if (open && open(&o) == 0) {  // the adapter handle is kept for the process
        g_tear.scan.hAdapter = o.hAdapter;
        g_tear.scan.VidPnSourceId = o.VidPnSourceId;
        g_tear.scan_ok = true;
    }
}
extern "C" void desk_present_mode(SDL_Renderer *r, int mode) {
    g_present_mode = mode;
    g_turns = false;
    if (mode >= 2) {
        desk_vsync(r);
    } else {
        SDL_SetRenderVSync(r, 0);
        // Next refresh: one picture may wait for its vblank while the next
        // is drawn into the third buffer, and replaces it if newer.
        auto dev = static_cast<ID3D11Device *>(SDL_GetPointerProperty(
            SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_DEVICE_POINTER, nullptr));
        ComPtr<IDXGIDevice1> dxgi;
        if (dev && SUCCEEDED(dev->QueryInterface(IID_PPV_ARGS(&dxgi)))) dxgi->SetMaximumFrameLatency(mode == 1 ? 2 : 1);
    }
}
// Buffers in the window's swap chain (3 since SDL is built with three).
extern "C" unsigned desk_buffers(SDL_Renderer *r) {
    auto sc = static_cast<IDXGISwapChain *>(SDL_GetPointerProperty(
        SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_SWAPCHAIN_POINTER, nullptr));
    DXGI_SWAP_CHAIN_DESC d;
    return sc && SUCCEEDED(sc->GetDesc(&d)) ? d.BufferCount : 0;
}
// Present as the mode says, and count tears. False when the present failed.
extern "C" bool desk_present(SDL_Renderer *r) {
    auto props = SDL_GetRendererProperties(r);
    auto sc = static_cast<IDXGISwapChain *>(SDL_GetPointerProperty(props, SDL_PROP_RENDERER_D3D11_SWAPCHAIN_POINTER, nullptr));
    bool tearing = g_present_mode == 0;
    bool ok;
    if (g_present_mode == 1 && sc) {
        // SDL's own present always asks for tearing at interval 0: present
        // here instead. A present unbinds the back buffer, so bind back what
        // SDL thinks is still bound.
        SDL_FlushRenderer(r);
        auto dev = static_cast<ID3D11Device *>(SDL_GetPointerProperty(props, SDL_PROP_RENDERER_D3D11_DEVICE_POINTER, nullptr));
        ComPtr<ID3D11DeviceContext> cx;
        ID3D11RenderTargetView *rtv = nullptr;
        ID3D11DepthStencilView *dsv = nullptr;
        if (dev) {
            dev->GetImmediateContext(&cx);
            cx->OMGetRenderTargets(1, &rtv, &dsv);
        }
        HRESULT hr = sc->Present(g_turns ? 1 : 0, 0);
        if (cx) cx->OMSetRenderTargets(1, &rtv, dsv);
        if (rtv) rtv->Release();
        if (dsv) dsv->Release();
        ok = SUCCEEDED(hr) || hr == DXGI_ERROR_WAS_STILL_DRAWING;
    } else {
        ok = SDL_RenderPresent(r);
    }
    if (!sc) return ok;
    if ((g_tear.presents & 63) == 0) tear_output(sc);
    g_tear.presents++;
    ComPtr<IDXGISwapChainMedia> media;
    DXGI_FRAME_STATISTICS_MEDIA m;
    bool composed = false, known = false;
    if (SUCCEEDED(sc->QueryInterface(IID_PPV_ARGS(&media))) && SUCCEEDED(media->GetFrameStatisticsMedia(&m))) {
        known = true;
        composed = m.CompositionMode == DXGI_FRAME_PRESENTATION_MODE_COMPOSED;
        (composed ? g_tear.composed : g_tear.overlay)++;
    } else {
        g_tear.unknown++;
    }
    auto scan = g_kmt_scan;
    if (g_tear.scan_ok && scan && scan(&g_tear.scan) == 0 && !g_tear.scan.InVerticalBlank) {
        g_tear.outside++;
        if (tearing && known && !composed) {
            unsigned line = g_tear.scan.ScanLine;
            if (!g_tear.tears || line < g_tear.low) g_tear.low = line;
            if (!g_tear.tears || line > g_tear.high) g_tear.high = line;
            g_tear.tears++;
        }
    }
    return ok;
}
// A present not yet on screen: one waits for its vblank (next, vsync). With
// two buffers, presenting again now would block the loop until it flips.
extern "C" bool desk_pending(SDL_Renderer *r) {
    auto sc = static_cast<IDXGISwapChain *>(SDL_GetPointerProperty(
        SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_SWAPCHAIN_POINTER, nullptr));
    UINT last;
    DXGI_FRAME_STATISTICS s;
    if (!sc || FAILED(sc->GetLastPresentCount(&last)) || FAILED(sc->GetFrameStatistics(&s))) return false;
    return last > s.PresentCount;
}
// Presents since the last call: total, landing outside vertical blank, torn
// on screen, composed by the DWM, not composed (overlay or own plane), mode
// unknown, and the highest and lowest scanline a tear fell on. Resets them.
extern "C" void desk_tear_counts(unsigned *c) {
    c[0] = g_tear.presents; c[1] = g_tear.outside; c[2] = g_tear.tears;
    c[3] = g_tear.composed; c[4] = g_tear.overlay; c[5] = g_tear.unknown; c[6] = g_tear.low; c[7] = g_tear.high;
    g_tear.presents = g_tear.outside = g_tear.tears = g_tear.composed = g_tear.overlay = g_tear.unknown = g_tear.low = g_tear.high = 0;
}

// Vblank clock for paced presents: a thread waits on the window's output and
// stamps each vblank, so the render loop can present just before the next one.
// Present(1) then queues instead of blocking, and network receive keeps running.
static IDXGIOutput *volatile g_vblank_out;
static volatile LONG64 g_vblank_qpc, g_vblank_period;
static DWORD WINAPI vblank_main(void *) {
    LARGE_INTEGER f, t;
    QueryPerformanceFrequency(&f);
    LONG64 last = 0, period = 0;
    for (;;) {
        IDXGIOutput *o = g_vblank_out;
        if (!o || FAILED(o->WaitForVBlank())) {
            Sleep(5);
            continue;
        }
        QueryPerformanceCounter(&t);
        LONG64 now = t.QuadPart * 1000000 / f.QuadPart; // microseconds
        LONG64 d = now - last;
        last = now;
        if (d > 2000 && d < 50000) period = period ? (period * 7 + d) / 8 : d;
        InterlockedExchange64(&g_vblank_period, period);
        InterlockedExchange64(&g_vblank_qpc, now);
    }
}

// Track the output the window is on; call again when the window may have moved.
extern "C" bool desk_vblank_track(SDL_Renderer *r) {
    auto sc = static_cast<IDXGISwapChain *>(SDL_GetPointerProperty(
        SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_SWAPCHAIN_POINTER, nullptr));
    IDXGIOutput *out = nullptr;
    if (!sc || FAILED(sc->GetContainingOutput(&out))) return false;
    IDXGIOutput *old = g_vblank_out;
    if (old) {
        DXGI_OUTPUT_DESC a, b;
        if (SUCCEEDED(old->GetDesc(&a)) && SUCCEEDED(out->GetDesc(&b)) && a.Monitor == b.Monitor) {
            out->Release();
            return true;
        }
    }
    g_vblank_out = out; // the old output is leaked: the waiter may still hold it
    static bool started;
    if (!started) {
        started = true;
        CloseHandle(CreateThread(nullptr, 0, vblank_main, nullptr, 0, nullptr));
    }
    return true;
}

// Microseconds until the next predicted vblank, or -1 when unknown.
extern "C" long long desk_vblank_next() {
    LONG64 last = g_vblank_qpc, period = g_vblank_period;
    if (!last || !period) return -1;
    LARGE_INTEGER f, t;
    QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&t);
    LONG64 now = t.QuadPart * 1000000 / f.QuadPart;
    if (now - last > 4 * period) return -1; // the waiter stalled
    LONG64 into = (now - last) % period;
    return period - into;
}

// Presents queued so far, the newest one the display has shown, and how many
// nanoseconds ago it was shown. Asks the swap chain; never waits.
//
// The statistics describe the latest vblank (SyncQPCTime, SyncRefreshCount);
// PresentCount went on screen at PresentRefreshCount, which is earlier when
// nothing new was presented since. That gap is taken off at the measured
// refresh period; with no period yet, a gap means the time is unknown.
extern "C" bool desk_shown(SDL_Renderer *r, unsigned *queued, unsigned *shown, long long *ago) {
    auto sc = static_cast<IDXGISwapChain *>(SDL_GetPointerProperty(
        SDL_GetRendererProperties(r), SDL_PROP_RENDERER_D3D11_SWAPCHAIN_POINTER, nullptr));
    DXGI_FRAME_STATISTICS s;
    if (!sc || FAILED(sc->GetLastPresentCount(queued))) return false;
    *shown = 0;
    *ago = -1;
    if (FAILED(sc->GetFrameStatistics(&s)) || !s.SyncQPCTime.QuadPart) return true;
    LARGE_INTEGER f, t;
    QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&t);
    *shown = s.PresentCount;
    LONG64 refreshes = (LONG64)s.SyncRefreshCount - (LONG64)s.PresentRefreshCount;
    LONG64 period = g_vblank_period; // microseconds
    if (refreshes < 0 || (refreshes > 0 && !period)) return true;
    *ago = (t.QuadPart - s.SyncQPCTime.QuadPart) * 1000000000 / f.QuadPart + refreshes * period * 1000;
    return true;
}
