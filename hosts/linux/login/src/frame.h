#pragma once
#include <stdint.h>
#include <sys/socket.h>

// One SOCK_SEQPACKET reply with one fd per plane, primary first. Zero planes means unavailable.
struct plane {
    uint32_t width, height, pitch, offset, format;
    int32_t x, y;
    uint32_t w, h, sx, sy;
};
struct picture {
    uint32_t count, crtc;
    struct plane planes[2];
};
union control { struct cmsghdr align; char data[CMSG_SPACE(2*sizeof(int))]; };
