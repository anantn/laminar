#pragma once
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <linux/sched.h>
#include <stddef.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <errno.h>

// The unit restricts the architecture and syscall set. Once connected to
// logind, no child needs another socket or process. Only pthreads may clone.
static int confine(int door) {
#define DENY(n) BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,__NR_##n,0,1), BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM)
#define LOAD(field) BPF_STMT(BPF_LD|BPF_W|BPF_ABS,offsetof(struct seccomp_data,field))
    struct sock_filter rules[] = {
        LOAD(nr),
        DENY(socket), DENY(socketpair), DENY(connect), DENY(bind), DENY(listen),
        DENY(execve), DENY(execveat), DENY(setsid), DENY(setpgid),
#ifdef __NR_creat
        DENY(creat),
#endif
        // The keyboard is ready. No UI_DEV_DESTROY or changing its keys.
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,__NR_ioctl,0,4),
        LOAD(args[1]),
        BPF_STMT(BPF_ALU|BPF_AND|BPF_K,0xff00),
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,'U'<<8,0,1),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM),
        LOAD(nr),
#ifdef __NR_fork
        DENY(fork), DENY(vfork),
#endif
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,__NR_clone3,0,1),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|ENOSYS),
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,__NR_clone,0,4),
        LOAD(args[0]),
        BPF_JUMP(BPF_JMP|BPF_JSET|BPF_K,CLONE_THREAD,1,0),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ALLOW),
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,door ? __NR_openat : __NR_accept,0,1),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM),
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,door ? __NR_openat2 : __NR_accept4,0,1),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM),
#ifdef __NR_open
        BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,door ? __NR_open : __NR_creat,0,1),
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ERRNO|EPERM),
#endif
        BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ALLOW),
    };
    struct sock_fprog p = {sizeof rules / sizeof *rules, rules};
    return prctl(PR_SET_SECCOMP,SECCOMP_MODE_FILTER,&p);
#undef LOAD
#undef DENY
}
