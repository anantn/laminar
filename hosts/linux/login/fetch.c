// One packet in, one picture out. Never maps a buffer.
#include "src/frame.h"
#include "src/gate.h"
#include "src/restrict.h"
#include <fcntl.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <drm_fourcc.h>

static uint32_t output(int fd, uint32_t *w, uint32_t *h) {
    drmModeRes *res = drmModeGetResources(fd);
    if (!res) return 0;
    uint32_t id = 0;
    for (int i=0; !id && i<res->count_connectors; i++) {
        drmModeConnector *port = drmModeGetConnectorCurrent(fd,res->connectors[i]);
        if (!port) break;
        if (port->connection == DRM_MODE_CONNECTED && port->encoder_id) {
            drmModeEncoder *encoder = drmModeGetEncoder(fd,port->encoder_id);
            drmModeCrtc *c = encoder && encoder->crtc_id ? drmModeGetCrtc(fd,encoder->crtc_id) : NULL;
            if (c && c->mode_valid) {
                id = c->crtc_id;
                *w = c->width;
                *h = c->height;
            }
            if (c) drmModeFreeCrtc(c);
            if (encoder) drmModeFreeEncoder(encoder);
        }
        drmModeFreeConnector(port);
    }
    drmModeFreeResources(res);
    return id;
}

static bool plane(int fd, drmModePlane *p, struct picture *pic, int dma[2]) {
    drmModeObjectProperties *ps = drmModeObjectGetProperties(fd,p->plane_id,DRM_MODE_OBJECT_PLANE);
    if (!ps) return false;
    struct plane f = {0};
    uint32_t type = ~0u, rotation = DRM_MODE_ROTATE_0, src[4] = {0};
    for (unsigned i=0; i<ps->count_props; i++) {
        drmModePropertyRes *prop = drmModeGetProperty(fd,ps->props[i]);
        if (!prop) { drmModeFreeObjectProperties(ps); return false; }
#define GET(name_,field) if (!strcmp(prop->name,name_)) field = ps->prop_values[i]
        GET("type",type); GET("rotation",rotation);
        GET("CRTC_X",f.x); GET("CRTC_Y",f.y); GET("CRTC_W",f.w); GET("CRTC_H",f.h);
        GET("SRC_X",src[0]); GET("SRC_Y",src[1]); GET("SRC_W",src[2]); GET("SRC_H",src[3]);
#undef GET
        drmModeFreeProperty(prop);
    }
    drmModeFreeObjectProperties(ps);
    int i = type == DRM_PLANE_TYPE_CURSOR;
    if ((!i && type != DRM_PLANE_TYPE_PRIMARY) || dma[i] >= 0 || rotation != DRM_MODE_ROTATE_0 ||
        !f.w || !f.h || f.w > 8192 || f.h > 8192 || ((src[0]|src[1]) & 65535) ||
        src[2] != f.w<<16 || src[3] != f.h<<16) return false;
    f.sx = src[0]>>16;
    f.sy = src[1]>>16;
    drmModeFB2 *fb = drmModeGetFB2(fd,p->fb_id);
    if (!fb) return false;
    f.width = fb->width;
    f.height = fb->height;
    f.format = fb->pixel_format;
    f.pitch = fb->pitches[0];
    f.offset = fb->offsets[0];
    bool ok = fb->handles[0] && !fb->handles[1] && fb->modifier == DRM_FORMAT_MOD_LINEAR &&
              !drmPrimeHandleToFD(fd,fb->handles[0],DRM_CLOEXEC,&dma[i]);
    for (int j=0; j<4; j++)
        if (fb->handles[j]) drmCloseBufferHandle(fd,fb->handles[j]);
    drmModeFreeFB2(fb);
    pic->planes[i] = f;
    return ok;
}

static bool capture(int fd, struct picture *pic, int dma[2]) {
    uint32_t w = 0, h = 0;
    pic->crtc = output(fd,&w,&h);
    if (!pic->crtc) return false;
    drmModePlaneRes *ps = drmModeGetPlaneResources(fd);
    if (!ps) return false;
    bool ok = true;
    for (unsigned j=0; ok && j<ps->count_planes; j++) {
        drmModePlane *p = drmModeGetPlane(fd,ps->planes[j]);
        if (!p) { ok = false; break; }
        if (p->crtc_id == pic->crtc && p->fb_id) ok = plane(fd,p,pic,dma);
        drmModeFreePlane(p);
    }
    drmModeFreePlaneResources(ps);
    struct plane *f = pic->planes;
    return ok && dma[0] >= 0 && !f->x && !f->y && f->w == w && f->h == h;
}

int main(int argc, char **argv) {
    const char *first = getenv("SESSION_PATH"), *card = getenv("CARD_FD");
    if (argc != 2 || !first || !*first || !card) return 2;
    int sock = atoi(argv[1]), fd = atoi(card);
    char path[256];
    if (!greeter(first,path) || confine(0)) return 1;
    drmDropMaster(fd);
    bool ready = !drmIsMaster(fd) && !drmSetClientCap(fd,DRM_CLIENT_CAP_UNIVERSAL_PLANES,1) &&
                 !drmSetClientCap(fd,DRM_CLIENT_CAP_ATOMIC,1);
#ifdef DRM_CLIENT_CAP_CURSOR_PLANE_HOTSPOT
    if (ready && drmSetClientCap(fd,DRM_CLIENT_CAP_CURSOR_PLANE_HOTSPOT,1) && errno != EOPNOTSUPP)
        ready = false;
#endif
    for (;;) {
        unsigned char request;
        struct iovec io = {&request,1};
        struct msghdr msg = {.msg_iov=&io,.msg_iovlen=1};
        ssize_t n = recvmsg(sock,&msg,0);
        if (!next_picture(&request,n,msg.msg_flags) || !greeter(first,path)) return 1;
        int dma[2] = {-1,-1};
        struct picture pic = {0};
        union control rights = {0};
        if (ready && capture(fd,&pic,dma)) {
            pic.count = dma[1] >= 0 ? 2 : 1;
            size_t size = pic.count*sizeof(int);
            msg.msg_control = rights.data;
            msg.msg_controllen = CMSG_SPACE(size);
            struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
            c->cmsg_level = SOL_SOCKET;
            c->cmsg_type = SCM_RIGHTS;
            c->cmsg_len = CMSG_LEN(size);
            memcpy(CMSG_DATA(c),dma,size);
        }
        io = (struct iovec){&pic,sizeof pic};
        if (!greeter(first,path) || sendmsg(sock,&msg,MSG_NOSIGNAL) != sizeof pic) return 1;
        for (int i=0; i<2; i++) if (dma[i] >= 0) close(dma[i]);
    }
}
