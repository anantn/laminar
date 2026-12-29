#include "frame.h"
#include <linux/dma-buf.h>
#include <libdrm/drm_fourcc.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

static bool copy(const struct plane *f, int fd, uint8_t *out, int w, int h, bool cursor) {
    bool rgb = f->format == DRM_FORMAT_XRGB8888 || f->format == DRM_FORMAT_ARGB8888;
    if (!rgb && f->format != DRM_FORMAT_XBGR8888 && f->format != DRM_FORMAT_ABGR8888) return false;
    if (!f->w || !f->h || f->width > 16384 || f->height > 8192 ||
        f->sx > f->width || f->w > f->width-f->sx || f->sy > f->height || f->h > f->height-f->sy ||
        f->pitch < f->width*4 || f->pitch > 131072 || f->offset > (1<<26) ||
        f->x < -16384 || f->x > 16384 || f->y < -16384 || f->y > 16384) return false;
    size_t size = f->offset+(size_t)(f->height-1)*f->pitch+4*f->width;
    if (lseek(fd,0,SEEK_END) < (off_t)size) return false;
    uint8_t *map = mmap(NULL,size,PROT_READ,MAP_SHARED,fd,0);
    if (map == MAP_FAILED) return false;
    struct dma_buf_sync sync = {.flags=DMA_BUF_SYNC_START|DMA_BUF_SYNC_READ};
    bool ok = !ioctl(fd,DMA_BUF_IOCTL_SYNC,&sync);
    if (ok) {
        for (int y=0; y<(int)f->h; y++) {
            if (y+f->y < 0 || y+f->y >= h) continue;
            const uint8_t *p = map+f->offset+(size_t)(y+f->sy)*f->pitch+4*f->sx;
            for (int x=0; x<(int)f->w; x++,p+=4) {
                if (x+f->x < 0 || x+f->x >= w) continue;
                uint8_t *d = out+4*((y+f->y)*w+x+f->x);
                // DRM cursor colours are premultiplied.
                for (int k=0; k<3; k++) {
                    int value = p[rgb ? k : 2-k] + (cursor ? d[k]*(255-p[3])/255 : 0);
                    d[k] = value > 255 ? 255 : value;
                }
                d[3] = 255;
            }
        }
        sync.flags = DMA_BUF_SYNC_END|DMA_BUF_SYNC_READ;
        ok = !ioctl(fd,DMA_BUF_IOCTL_SYNC,&sync);
    }
    munmap(map,size);
    return ok;
}

uint8_t *picture(int sock, uint16_t *w, uint16_t *h, uint32_t *crtc) {
    struct picture pic;
    union control rights;
    struct iovec io = {&pic,sizeof pic};
    struct msghdr msg = {.msg_iov=&io,.msg_iovlen=1,.msg_control=rights.data,.msg_controllen=sizeof rights};
    if (send(sock,"\1",1,MSG_NOSIGNAL) != 1 ||
        recvmsg(sock,&msg,MSG_CMSG_CLOEXEC) != sizeof pic || msg.msg_flags & (MSG_TRUNC|MSG_CTRUNC))
        _exit(1);
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    if (!pic.count && !c) return NULL;
    if (!c || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS || !pic.count ||
        pic.count > 2 || c->cmsg_len != CMSG_LEN(pic.count*sizeof(int)) || CMSG_NXTHDR(&msg,c)) _exit(1);
    int dma[2];
    memcpy(dma,CMSG_DATA(c),pic.count*sizeof(int));
    struct plane *f = pic.planes;
    if (f->x || f->y || !f->w || !f->h || f->w > 8192 || f->h > 8192 || f->w*f->h > 40000000) _exit(1);
    *w = f->w;
    *h = f->h;
    *crtc = pic.crtc;
    uint8_t *out = malloc(4*f->w*f->h);
    for (unsigned i=0; i<pic.count; i++) {
        if (out && !copy(&pic.planes[i],dma[i],out,*w,*h,i != 0)) {
            free(out);
            out = NULL;
        }
        close(dma[i]);
    }
    return out;
}
