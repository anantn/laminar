// Loads the driver in this process, never into the system audio daemon.
#include <CoreAudio/AudioServerPlugIn.h>
#include <assert.h>
#include <stdio.h>
#include <string.h>

static AudioServerPlugInDriverRef d;
static UInt32 get(AudioObjectID obj, UInt32 selector, UInt32 scope, UInt32 size, void *out) {
  AudioObjectPropertyAddress a = {selector, scope, 0};
  UInt32 used = 0, need = 0;
  assert((*d)->HasProperty(d, obj, 0, &a));
  assert(!(*d)->GetPropertyDataSize(d, obj, 0, &a, 0, NULL, &need));
  assert(!(*d)->GetPropertyData(d, obj, 0, &a, 0, NULL, size, &used, out));
  assert(used <= size && used <= need);
  return used;
}
static UInt32 number(AudioObjectID obj, UInt32 selector, UInt32 scope) {
  UInt32 v = 0;
  assert(get(obj, selector, scope, 4, &v) == 4);
  return v;
}
static AudioObjectID find(CFStringRef uid) {
  AudioObjectPropertyAddress a = {kAudioPlugInPropertyTranslateUIDToDevice,
                                  kAudioObjectPropertyScopeGlobal, 0};
  UInt32 used;
  AudioObjectID id = 0;
  assert(!(*d)->GetPropertyData(d, 1, 0, &a, sizeof(uid), &uid, 4, &used, &id));
  return id;
}
enum { global = kAudioObjectPropertyScopeGlobal,
       in = kAudioObjectPropertyScopeInput,
       out = kAudioObjectPropertyScopeOutput };
static AudioObjectID mic, feed, micStream, feedStream;
static float src[512], dst[512];
static void play(double t) {
  AudioServerPlugInIOCycleInfo c = {0};
  c.mOutputTime.mSampleTime = t;
  assert(!(*d)->DoIOOperation(d, feed, feedStream, 0, kAudioServerPlugInIOOperationWriteMix, 512,
                              &c, src, NULL));
}
static int record(double t) { // 1 the played samples, 0 silence, -1 anything else
  AudioServerPlugInIOCycleInfo c = {0};
  c.mInputTime.mSampleTime = t;
  memset(dst, 0x7f, sizeof(dst));
  assert(!(*d)->DoIOOperation(d, mic, micStream, 0, kAudioServerPlugInIOOperationReadInput, 512,
                              &c, dst, NULL));
  static const float zero[512];
  return !memcmp(src, dst, sizeof(dst)) ? 1 : !memcmp(zero, dst, sizeof(dst)) ? 0 : -1;
}

int main(int argc, char **argv) {
  assert(argc == 2);
  CFURLRef url = CFURLCreateFromFileSystemRepresentation(NULL, (const UInt8 *)argv[1],
                                                         strlen(argv[1]), true);
  CFPlugInRef bundle = CFPlugInCreate(NULL, url);
  assert(bundle);
  CFArrayRef factories =
      CFPlugInFindFactoriesForPlugInTypeInPlugIn(kAudioServerPlugInTypeUUID, bundle);
  assert(factories && CFArrayGetCount(factories) == 1);
  d = CFPlugInInstanceCreate(NULL, CFArrayGetValueAtIndex(factories, 0),
                             kAudioServerPlugInTypeUUID);
  AudioServerPlugInHostInterface host = {0};
  assert(d && !(*d)->Initialize(d, &host));

  // Apps see one microphone and nothing else.
  AudioObjectID list[2] = {0};
  assert(get(1, kAudioPlugInPropertyDeviceList, global, 8, list) == 8);
  mic = find(CFSTR("in.kix.laminar.mic.input"));
  feed = find(CFSTR("in.kix.laminar.mic.feed"));
  assert(mic == list[0] && feed == list[1] && !find(CFSTR("other")));
  assert(!number(mic, kAudioDevicePropertyIsHidden, global));
  assert(number(feed, kAudioDevicePropertyIsHidden, global));
  assert(number(mic, kAudioDevicePropertyDeviceCanBeDefaultDevice, in));
  assert(!number(mic, kAudioDevicePropertyDeviceCanBeDefaultDevice, out));
  assert(!number(feed, kAudioDevicePropertyDeviceCanBeDefaultDevice, out));
  assert(!get(mic, kAudioDevicePropertyStreams, out, 4, list));
  assert(!get(feed, kAudioDevicePropertyStreams, in, 4, list));
  micStream = number(mic, kAudioDevicePropertyStreams, in);
  feedStream = number(feed, kAudioDevicePropertyStreams, out);
  assert(number(micStream, kAudioStreamPropertyDirection, global) == 1);
  assert(number(feedStream, kAudioStreamPropertyDirection, global) == 0);
  assert(number(micStream, kAudioObjectPropertyOwner, global) == mic);
  assert(number(feed, kAudioObjectPropertyOwner, global) == 1);
  AudioStreamBasicDescription fmt;
  for (int i = 0; i < 2; i++) {
    get(i ? feedStream : micStream, kAudioStreamPropertyVirtualFormat, global, sizeof(fmt), &fmt);
    assert(fmt.mChannelsPerFrame == 1 && fmt.mSampleRate == 48000 && fmt.mBytesPerFrame == 4);
  }

  // One clock for both.
  Float64 a, b;
  UInt64 ta, tb, seed;
  assert(!(*d)->StartIO(d, mic, 0));
  assert(!(*d)->GetZeroTimeStamp(d, mic, 0, &a, &ta, &seed) && seed);
  assert(!(*d)->GetZeroTimeStamp(d, feed, 0, &b, &tb, &seed) && seed);
  assert(b >= a && ((b == a) == (ta == tb)));

  for (int i = 0; i < 512; i++)
    src[i] = (i + 1) / 513.f;
  assert(record(100000) == 0); // nobody has played yet
  assert(!(*d)->StartIO(d, feed, 0));
  for (int i = 0; i < 100; i++) { // several times around the buffer
    play(100000 + 512 * i);
    if (i)
      assert(record(100000 + 512 * (i - 1)) == 1);
  }
  assert(record(100000) == 0);            // long overwritten
  assert(record(100000 + 512 * 100) == 0); // not played yet
  play(100000 + 512 * 102);               // the writer skipped a gap
  assert(record(100000 + 512 * 101) == 0);
  assert(record(100000 + 512 * 102) == 1);
  // Off and on again: the last words of one session never reach the next.
  assert(!(*d)->StopIO(d, feed, 0) && (*d)->StopIO(d, feed, 0));
  assert(!(*d)->StartIO(d, feed, 0));
  assert(record(100000 + 512 * 102) == 0);
  play(200000);
  assert(record(200000) == 1 && record(200000 - 512) == 0);
  assert(!(*d)->StopIO(d, feed, 0) && !(*d)->StopIO(d, mic, 0));
  puts("Laminar Mic: devices, properties, shared clock, loopback and off switch passed");
}
