// Kotlin's side of core/live/src/locked.rs: the functions of LockedCore in Locked.kt.
// Texts come as UTF-8 that ends with a zero, as Java's own differs.
#include <jni.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

#include "Live.h"

struct heard {
    JNIEnv *e;
    jobject by;
    jmethodID it;
};
// On the thread that runs `open` or `join`, which is one of Java's.
static size_t call(void *context, const LockedShow *s, uint8_t *out, size_t room) {
    struct heard *h = context;
    JNIEnv *e = h->e;
    jbyteArray bytes = NULL;
    if (s->n) {
        if (!(bytes = (*e)->NewByteArray(e, (jsize)s->n))) return (*e)->ExceptionClear(e), 0;
        (*e)->SetByteArrayRegion(e, bytes, 0, (jsize)s->n, (const jbyte *)s->bytes);
    }
    const jint about[] = {s->kind, s->x, s->y, s->width, s->height, s->last, (jint)s->picture};
    jintArray all = (*e)->NewIntArray(e, 7);
    if (!all) return (*e)->ExceptionClear(e), (*e)->DeleteLocalRef(e, bytes), 0;
    (*e)->SetIntArrayRegion(e, all, 0, 7, about);
    jbyteArray back = (*e)->CallObjectMethod(e, h->by, h->it, (jint)s->what, all, bytes);
    size_t n = 0;
    if ((*e)->ExceptionCheck(e)) (*e)->ExceptionClear(e);
    else if (back && out && (n = (size_t)(*e)->GetArrayLength(e, back)) <= room)
        (*e)->GetByteArrayRegion(e, back, 0, (jsize)n, (jbyte *)out);
    else n = 0;
    // This thread doesn't go back to Java until the end, which would free them.
    (*e)->DeleteLocalRef(e, back);
    (*e)->DeleteLocalRef(e, all);
    (*e)->DeleteLocalRef(e, bytes);
    return n;
}
static struct heard hears(JNIEnv *e, jobject by) {
    jclass c = (*e)->GetObjectClass(e, by);
    return (struct heard){e, by, (*e)->GetMethodID(e, c, "heard", "(I[I[B)[B")};
}
static char *text(JNIEnv *e, jbyteArray a) {
    jsize n = (*e)->GetArrayLength(e, a);
    char *s = calloc(1, (size_t)n + 1);
    if (s) (*e)->GetByteArrayRegion(e, a, 0, n, (jbyte *)s);
    return s;
}
// Volatile, as a compiler may leave out a memset that nobody reads after.
static void wipe(void *p, size_t n) {
    for (volatile char *c = p; n--; c++) *c = 0;
}
static void gone(JNIEnv *e, jbyteArray a, char *s) {
    if (s) wipe(s, (size_t)(*e)->GetArrayLength(e, a));
    free(s);
}

static jlong make(JNIEnv *e, jobject o) {
    (void)e, (void)o;
    return (jlong)live_locked_new();
}
static void finish(JNIEnv *e, jobject o, jlong l) {
    (void)e, (void)o;
    live_locked_free((struct Locked *)l);
}
static void stop(JNIEnv *e, jobject o, jlong l) {
    (void)e, (void)o;
    live_locked_stop((struct Locked *)l);
}
extern int32_t android_login(const char *, const char *, bool, char *, size_t);

// With no host this just asks which entry to use. Zero and -3 allow an existing code.
static jint login(JNIEnv *e, jobject o, jlong l, jbyteArray dir, jbyteArray address, jboolean prompt, jbyteArray host, jobject by) {
    (void)o;
    char kept[1024] = "";
    char *folder = text(e, dir), *id = text(e, address);
    jint result = folder && id ? android_login(folder, id, prompt, kept, sizeof kept) : -2;
    free(folder), free(id);
    if (host && result == 1) {
        struct heard h = hears(e, by);
        char *at = text(e, host);
        result = at && h.it ? live_locked_open((struct Locked *)l, kept, at, call, &h) : LockedEnd_Stopped;
        free(at);
    }
    wipe(kept, sizeof kept);
    return result;
}
static jint start(JNIEnv *e, jobject o, jlong l, jbyteArray kept, jbyteArray host, jobject by) {
    (void)o;
    struct heard h = hears(e, by);
    if (!h.it) return LockedEnd_Stopped;
    char *k = text(e, kept), *at = text(e, host);
    jint end = k && at ? live_locked_open((struct Locked *)l, k, at, call, &h) : LockedEnd_Stopped;
    gone(e, kept, k), free(at);
    return end;
}
static jint join(JNIEnv *e, jobject o, jlong l, jbyteArray host, jbyteArray name, jbyteArray key, jobject by, jbyteArray kept) {
    (void)o;
    struct heard h = hears(e, by);
    if (!h.it) return LockedEnd_Stopped;
    char out[4096] = "";
    char *at = text(e, host), *my = text(e, name), *public = text(e, key);
    jint end = at && my && public
        ? live_locked_join((struct Locked *)l, at, my, 0, (const uint8_t *)public, (size_t)(*e)->GetArrayLength(e, key), call, &h, out, sizeof out)
        : LockedEnd_Stopped;
    free(at), free(my), free(public);
    jsize n = (jsize)strlen(out), room = (*e)->GetArrayLength(e, kept);
    if (n < room) (*e)->SetByteArrayRegion(e, kept, 0, n, (const jbyte *)out);
    else if (end == LockedEnd_Joined) end = LockedEnd_Lost;
    wipe(out, sizeof out);
    return end;
}
static void shown(JNIEnv *e, jobject o, jlong l, jint picture) {
    (void)e, (void)o;
    live_locked_shown((struct Locked *)l, (uint32_t)picture);
}
static jboolean ready(JNIEnv *e, jobject o, jlong l) {
    (void)e, (void)o;
    return live_locked_ready((struct Locked *)l) == 1;
}
static void answer(JNIEnv *e, jobject o, jlong l, jboolean yes) {
    (void)e, (void)o;
    live_locked_answer((struct Locked *)l, yes);
}
static jint type(JNIEnv *e, jobject o, jlong l, jbyteArray words) {
    (void)o;
    char *s = text(e, words);
    jint sent = s ? live_locked_type((struct Locked *)l, s, 1) : 0;
    gone(e, words, s);
    return sent;
}
static jint click(JNIEnv *e, jobject o, jlong l, jint x, jint y) {
    (void)e, (void)o;
    return live_locked_click((struct Locked *)l, (uint16_t)x, (uint16_t)y, 0, 0);
}

bool locked_load(JNIEnv *e) {
    static const JNINativeMethod all[] = {
        {"make", "()J", (void *)make},
        {"finish", "(J)V", (void *)finish},
        {"stop", "(J)V", (void *)stop},
        {"login", "(J[B[BZ[BLin/kix/laminar/Hears;)I", (void *)login},
        {"open", "(J[B[BLin/kix/laminar/Hears;)I", (void *)start},
        {"join", "(J[B[B[BLin/kix/laminar/Hears;[B)I", (void *)join},
        {"shown", "(JI)V", (void *)shown},
        {"ready", "(J)Z", (void *)ready},
        {"answer", "(JZ)V", (void *)answer},
        {"type", "(J[B)I", (void *)type},
        {"click", "(JII)I", (void *)click},
    };
    jclass c = (*e)->FindClass(e, "in/kix/laminar/LockedCore");
    return c && !(*e)->RegisterNatives(e, c, all, sizeof all / sizeof *all);
}
