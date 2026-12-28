// Kotlin's side of lib.rs: the functions of Native in Main.kt.
#include <android/native_window_jni.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

void android_start(const char *request);
char *android_ask(const char *request);
void android_window(ANativeWindow *w, float density);
void android_touch(int kind, const float *xy, int n, double time);
void android_key(uint16_t key, bool special);
void android_pad(int slot, int caps, int kind, int buttons, const float *axes);
void android_hold(uint16_t key, bool down);
bool android_press(uint16_t code, bool down);
bool android_combo(const uint16_t *keys, int n);
bool android_spot(const char *id);
size_t android_ring(int what, const float *a, size_t n, float *out, size_t cap);
void android_mouse(float x, float y, int buttons, float across, float up, double time);
void android_covered(float top, float height);
void android_set(int what, int value);
char *android_mark(void);
char *android_state(void);
char *android_pulse(void);
void android_again(bool signed_in);
void android_stop(void);
bool locked_load(JNIEnv *e);

static void start(JNIEnv *e, jobject o, jstring request) {
    (void)o;
    const char *text = (*e)->GetStringUTFChars(e, request, NULL);
    android_start(text);
    (*e)->ReleaseStringUTFChars(e, request, text);
}
static void window(JNIEnv *e, jobject o, jobject surface, jfloat density) {
    (void)o;
    android_window(surface ? ANativeWindow_fromSurface(e, surface) : NULL, density);
}
static void touch(JNIEnv *e, jobject o, jint kind, jfloatArray xy, jdouble time) {
    (void)o;
    float at[20];
    jsize n = (*e)->GetArrayLength(e, xy);
    if (n > 20) n = 20;
    (*e)->GetFloatArrayRegion(e, xy, 0, n, at);
    android_touch(kind, at, n / 2, time);
}
static void key(JNIEnv *e, jobject o, jint code, jboolean special) {
    (void)e, (void)o;
    android_key((uint16_t)code, special);
}
static void hold(JNIEnv *e, jobject o, jint code, jboolean down) {
    (void)e, (void)o;
    android_hold((uint16_t)code, down);
}
static jboolean press(JNIEnv *e, jobject o, jint code, jboolean down) {
    (void)e, (void)o;
    return android_press((uint16_t)code, down);
}
static jboolean combo(JNIEnv *e, jobject o, jintArray keys) {
    (void)o;
    jsize n = (*e)->GetArrayLength(e, keys);
    if (n <= 0 || n > 8) return false;
    jint got[8];
    uint16_t usages[8];
    (*e)->GetIntArrayRegion(e, keys, 0, n, got);
    for (jsize i = 0; i < n; i++) usages[i] = (uint16_t)got[i];
    return android_combo(usages, n);
}
static jboolean spot(JNIEnv *e, jobject o, jstring id) {
    (void)o;
    const char *text = (*e)->GetStringUTFChars(e, id, NULL);
    bool can = android_spot(text);
    (*e)->ReleaseStringUTFChars(e, id, text);
    return can;
}
static jfloatArray ring(JNIEnv *e, jobject o, jint what, jfloatArray numbers) {
    (void)o;
    float a[16], out[2048];
    jsize n = (*e)->GetArrayLength(e, numbers);
    if (n > 16) n = 16;
    (*e)->GetFloatArrayRegion(e, numbers, 0, n, a);
    jsize made = (jsize)android_ring(what, a, (size_t)n, out, 2048);
    jfloatArray all = (*e)->NewFloatArray(e, made);
    if (all) (*e)->SetFloatArrayRegion(e, all, 0, made, out);
    return all;
}
static void mouse(JNIEnv *e, jobject o, jfloat x, jfloat y, jint buttons, jfloat across, jfloat up, jdouble time) {
    (void)e, (void)o;
    android_mouse(x, y, buttons, across, up, time);
}
static void pad(JNIEnv *e, jobject o, jint slot, jint caps, jint kind, jint buttons, jfloatArray all) {
    (void)o;
    float axes[6];
    (*e)->GetFloatArrayRegion(e, all, 0, 6, axes);
    android_pad(slot, caps, kind, buttons, axes);
}
static void covered(JNIEnv *e, jobject o, jfloat top, jfloat height) {
    (void)e, (void)o;
    android_covered(top, height);
}
static void set(JNIEnv *e, jobject o, jint what, jint value) {
    (void)e, (void)o;
    android_set(what, value);
}
static jstring string(JNIEnv *e, char *text) {
    jstring s = (*e)->NewStringUTF(e, text);
    free(text);
    return s;
}
static jstring ask(JNIEnv *e, jobject o, jstring request) {
    (void)o;
    const char *text = (*e)->GetStringUTFChars(e, request, NULL);
    char *reply = android_ask(text);
    (*e)->ReleaseStringUTFChars(e, request, text);
    return string(e, reply);
}
static jstring mark(JNIEnv *e, jobject o) {
    (void)o;
    return string(e, android_mark());
}
static jstring state(JNIEnv *e, jobject o) {
    (void)o;
    return string(e, android_state());
}
static jstring pulse(JNIEnv *e, jobject o) {
    (void)o;
    return string(e, android_pulse());
}
static void again(JNIEnv *e, jobject o, jboolean signed_in) {
    (void)e, (void)o;
    android_again(signed_in);
}
static void stop(JNIEnv *e, jobject o) {
    (void)e, (void)o;
    android_stop();
}

int android_load(JavaVM *vm) {
    static const JNINativeMethod all[] = {
        {"start", "(Ljava/lang/String;)V", (void *)start},
        {"ask", "(Ljava/lang/String;)Ljava/lang/String;", (void *)ask},
        {"window", "(Landroid/view/Surface;F)V", (void *)window},
        {"touch", "(I[FD)V", (void *)touch},
        {"key", "(IZ)V", (void *)key},
        {"hold", "(IZ)V", (void *)hold},
        {"press", "(IZ)Z", (void *)press},
        {"combo", "([I)Z", (void *)combo},
        {"spot", "(Ljava/lang/String;)Z", (void *)spot},
        {"ring", "(I[F)[F", (void *)ring},
        {"mouse", "(FFIFFD)V", (void *)mouse},
        {"pad", "(IIII[F)V", (void *)pad},
        {"covered", "(FF)V", (void *)covered},
        {"set", "(II)V", (void *)set},
        {"mark", "()Ljava/lang/String;", (void *)mark},
        {"state", "()Ljava/lang/String;", (void *)state},
        {"pulse", "()Ljava/lang/String;", (void *)pulse},
        {"again", "(Z)V", (void *)again},
        {"stop", "()V", (void *)stop},
    };
    JNIEnv *e;
    if ((*vm)->GetEnv(vm, (void **)&e, JNI_VERSION_1_6)) return -1;
    jclass c = (*e)->FindClass(e, "in/kix/laminar/Native");
    return c && !(*e)->RegisterNatives(e, c, all, sizeof all / sizeof *all) && locked_load(e) ? JNI_VERSION_1_6 : -1;
}
