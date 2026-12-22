// Sound both ways, moved from the session's thread as 48 kHz floats.
#include <aaudio/AAudio.h>

// The host's sound in stereo, and this phone's microphone.
static AAudioStream *play, *hear;
// Frames the system really keeps waiting, once asked for `wanted`.
static int wanted, kept;

static void finish(AAudioStream **s) {
    if (*s) AAudioStream_close(*s);
    *s = NULL;
}
void sound_stop(void) { finish(&play); }
void sound_deaf(void) { finish(&hear); }
// Opened again after an error: headphones that come or go end the stream.
static void begin(AAudioStream **s, aaudio_direction_t way, int channels) {
    AAudioStreamBuilder *b;
    if (*s || AAudio_createStreamBuilder(&b)) return;
    AAudioStreamBuilder_setDirection(b, way);
    AAudioStreamBuilder_setFormat(b, AAUDIO_FORMAT_PCM_FLOAT);
    AAudioStreamBuilder_setSampleRate(b, 48000);
    AAudioStreamBuilder_setChannelCount(b, channels);
    AAudioStreamBuilder_setPerformanceMode(b, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    AAudioStreamBuilder_setBufferCapacityInFrames(b, 3840);
    if (AAudioStreamBuilder_openStream(b, s) || AAudioStream_requestStart(*s)) finish(s);
    AAudioStreamBuilder_delete(b);
}
// Both return how many frames moved, without waiting, or a negative number.
// `ahead`: how many to keep waiting, 20 ms as on the desktops unless pictures hold the thread up.
int sound_play(const float *pcm, int frames, int ahead) {
    if (!play) {
        begin(&play, AAUDIO_DIRECTION_OUTPUT, 2);
        wanted = kept = 0;
    }
    if (play && wanted != ahead) kept = AAudioStream_setBufferSizeInFrames(play, wanted = ahead);
    int n = play ? AAudioStream_write(play, pcm, frames, 0) : -1;
    if (n < 0) finish(&play);
    return n;
}
int sound_kept(void) { return kept > 0 ? kept : 0; }
int sound_hear(float *pcm, int frames) {
    begin(&hear, AAUDIO_DIRECTION_INPUT, 1);
    int n = hear ? AAudioStream_read(hear, pcm, frames, 0) : -1;
    if (n < 0) finish(&hear);
    return n;
}
