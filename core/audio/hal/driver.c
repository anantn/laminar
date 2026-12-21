// Fixed topology: plug-in -> "Laminar Mic" (what apps record from) and a hidden
// feed (what the Laminar host plays into), one mono Float32 stream each. Both
// run on one clock, so a sample played at time t is recorded at time t. All
// state lives in this process: the sandbox allows no shared files.
#include <CoreAudio/AudioServerPlugIn.h>
#include <mach/mach_time.h>
#include <stdatomic.h>
#include <string.h>

typedef AudioServerPlugInDriverRef Driver;
typedef AudioObjectID ID;
typedef const AudioObjectPropertyAddress *Address;
typedef const AudioServerPlugInClientInfo *Client;
typedef const AudioServerPlugInIOCycleInfo *Cycle;
enum {
  plugin = kAudioObjectPlugInObject,
  mic = 2,
  micStream = 3,
  feed = 4,
  feedStream = 5,
  period = 16384,
  capacity = 16384
};
#define UID(d) ((d) == mic ? CFSTR("in.kix.laminar.mic.input") : CFSTR("in.kix.laminar.mic.feed"))
static AudioServerPlugInDriverInterface table;
static AudioServerPlugInDriverInterface *interface = &table;
static _Atomic UInt32 refs = 1, clients[2], active[2] = {1, 1};
static double ticks;
static UInt64 epoch;

// Samples at times [begin, end) are valid and the latest `capacity` are kept.
// One writer and one reader thread. Never block or allocate here.
static float data[capacity];
static _Atomic UInt64 begin, end;
static void put(UInt64 t, const float *src, UInt32 n) {
  UInt64 last = end;
  if (!last || t > last + capacity || t + capacity < last)
    begin = last = t;
  for (; last < t; last++) // the writer skipped ahead
    data[last % capacity] = 0;
  for (UInt32 i = 0; i < n; i++)
    data[(t + i) % capacity] = src[i];
  end = t + n;
}
static void take(UInt64 t, float *dst, UInt32 n) {
  const UInt64 last = end, first = begin;
  for (UInt32 i = 0; i < n; i++, t++)
    dst[i] = t >= first && t < last && t + capacity >= last ? data[t % capacity] : 0;
}

static ULONG retain(void *p) { return ++refs; }
static ULONG release(void *p) { return --refs; }
static HRESULT query(void *p, REFIID id, LPVOID *out) {
  if (!out)
    return E_POINTER;
  CFUUIDRef uuid = CFUUIDCreateFromUUIDBytes(NULL, id);
  Boolean ok = CFEqual(uuid, IUnknownUUID) ||
               CFEqual(uuid, kAudioServerPlugInDriverInterfaceUUID);
  CFRelease(uuid);
  *out = ok ? &interface : NULL;
  if (ok)
    retain(p);
  return ok ? S_OK : E_NOINTERFACE;
}
void *LaminarFactory(CFAllocatorRef allocator, CFUUIDRef type) {
  if (!CFEqual(type, kAudioServerPlugInTypeUUID))
    return NULL;
  retain(NULL);
  return &interface;
}
static OSStatus initialize(Driver d, AudioServerPlugInHostRef host) {
  mach_timebase_info_data_t time;
  mach_timebase_info(&time);
  ticks = 1e9 * time.denom / time.numer / 48000.;
  epoch = mach_absolute_time();
  return noErr;
}
static OSStatus create(Driver d, CFDictionaryRef desc, Client c, ID *out) {
  return kAudioHardwareUnsupportedOperationError;
}
static OSStatus destroy(Driver d, ID obj) {
  return kAudioHardwareUnsupportedOperationError;
}
static OSStatus client(Driver d, ID obj, Client c) {
  return obj == mic || obj == feed ? noErr : kAudioHardwareBadDeviceError;
}
static OSStatus change(Driver d, ID obj, UInt64 action, void *info) {
  return kAudioHardwareUnsupportedOperationError;
}

static const AudioStreamBasicDescription format = {
    48000,
    kAudioFormatLinearPCM,
    kAudioFormatFlagsNativeFloatPacked,
    4,
    1,
    4,
    1,
    32,
    0};
static const AudioValueRange rates = {48000, 48000};

// One property implementation for presence, sizing and reads. String results
// follow the HAL retain convention.
static OSStatus property(ID obj, Address a, UInt32 qsize, const void *q,
                         UInt32 size, UInt32 *used, void *out) {
  if (obj < plugin || obj > feedStream)
    return kAudioHardwareBadObjectError;
  *used = 0;
  const UInt32 sel = a->mSelector;
  const Boolean device = obj == mic || obj == feed;
  // A scope with no stream: the microphone's output or the feed's input.
  const Boolean empty = a->mScope == (obj == mic ? kAudioObjectPropertyScopeOutput
                                                 : kAudioObjectPropertyScopeInput);
  static const UInt32 devices[2] = {mic, feed};
  UInt32 value = 0;
  CFStringRef str = NULL;
  AudioStreamRangedDescription ranged = {format, rates};
  const void *src = &value;
  UInt32 len = sizeof(value);
  switch (sel) {
  case kAudioObjectPropertyBaseClass:
    value = kAudioObjectClassID;
    break;
  case kAudioObjectPropertyClass:
    value = obj == plugin   ? kAudioPlugInClassID
            : device ? kAudioDeviceClassID
                            : kAudioStreamClassID;
    break;
  case kAudioObjectPropertyOwner:
    value = obj == plugin ? kAudioObjectUnknown : device ? plugin : obj - 1;
    break;
  case kAudioObjectPropertyName:
    str = obj < feed ? CFSTR("Laminar Mic") : CFSTR("Laminar Mic Feed");
    break;
  case kAudioObjectPropertyManufacturer:
    str = CFSTR("Laminar");
    break;
  case kAudioObjectPropertyOwnedObjects:
    if (obj == plugin) {
      src = devices;
      len = sizeof(devices);
    } else if (!device || empty)
      return noErr;
    value = obj + 1;
    break;
  default:
    if (obj == plugin) {
      switch (sel) {
      case kAudioPlugInPropertyBundleID:
        str = CFSTR("in.kix.laminar.mic");
        break;
      case kAudioPlugInPropertyResourceBundle:
        str = CFSTR("");
        break;
      case kAudioPlugInPropertyDeviceList:
        src = devices;
        len = sizeof(devices);
        break;
      case kAudioPlugInPropertyTranslateUIDToDevice:
        if (out) {
          if (!q || qsize != sizeof(CFStringRef))
            return kAudioHardwareBadPropertySizeError;
          CFStringRef uid = *(const CFStringRef *)q;
          value = !uid                     ? kAudioObjectUnknown
                  : CFEqual(uid, UID(mic))  ? mic
                  : CFEqual(uid, UID(feed)) ? feed
                                            : kAudioObjectUnknown;
        }
        break;
      default:
        return kAudioHardwareUnknownPropertyError;
      }
    } else if (device) {
      switch (sel) {
      case kAudioDevicePropertyDeviceUID:
        str = UID(obj);
        break;
      case kAudioDevicePropertyModelUID:
        str = CFSTR("in.kix.laminar.mic.model");
        break;
      case kAudioDevicePropertyTransportType:
        value = kAudioDeviceTransportTypeVirtual;
        break;
      case kAudioDevicePropertyRelatedDevices:
        value = obj;
        break;
      case kAudioDevicePropertyDeviceIsAlive:
        value = 1;
        break;
      case kAudioDevicePropertyDeviceIsRunning:
        value = clients[obj == feed] > 0;
        break;
      case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        value = obj == mic && !empty;
        break;
      case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
      case kAudioDevicePropertyLatency:
      case kAudioDevicePropertySafetyOffset:
        value = 0;
        break;
      case kAudioDevicePropertyIsHidden:
        value = obj == feed;
        break;
      case kAudioDevicePropertyClockDomain:
        value = 1; // the two devices never drift apart
        break;
      case kAudioDevicePropertyStreams:
        if (empty)
          return noErr;
        value = obj + 1;
        break;
      case kAudioObjectPropertyControlList:
        return noErr;
      case kAudioDevicePropertyNominalSampleRate:
        src = &format.mSampleRate;
        len = sizeof(Float64);
        break;
      case kAudioDevicePropertyAvailableNominalSampleRates:
        src = &rates;
        len = sizeof(rates);
        break;
      case kAudioDevicePropertyZeroTimeStampPeriod:
        value = period;
        break;
      case kAudioDevicePropertyClockAlgorithm:
        value = kAudioDeviceClockAlgorithmRaw;
        break;
      default:
        return kAudioHardwareUnknownPropertyError;
      }
    } else {
      switch (sel) {
      case kAudioStreamPropertyIsActive:
        value = active[obj == feedStream];
        break;
      case kAudioStreamPropertyDirection:
        value = obj == micStream;
        break;
      case kAudioStreamPropertyStartingChannel:
        value = 1;
        break;
      case kAudioStreamPropertyTerminalType:
        value = obj == micStream ? kAudioStreamTerminalTypeMicrophone
                                 : kAudioStreamTerminalTypeLine;
        break;
      case kAudioStreamPropertyLatency:
        value = 0;
        break;
      case kAudioStreamPropertyVirtualFormat:
      case kAudioStreamPropertyPhysicalFormat:
        src = &format;
        len = sizeof(format);
        break;
      case kAudioStreamPropertyAvailableVirtualFormats:
      case kAudioStreamPropertyAvailablePhysicalFormats:
        src = &ranged;
        len = sizeof(ranged);
        break;
      default:
        return kAudioHardwareUnknownPropertyError;
      }
    }
  }
  if (str) {
    src = &str;
    len = sizeof(str);
  }
  if (out) {
    if (src == devices)
      len = size < len ? size / sizeof(ID) * sizeof(ID) : len;
    else if (size < len)
      return kAudioHardwareBadPropertySizeError;
    if (str)
      CFRetain(str);
    memcpy(out, src, len);
  }
  *used = len;
  return noErr;
}
static Boolean has(Driver d, ID obj, pid_t pid, Address a) {
  UInt32 n;
  return property(obj, a, 0, NULL, 0, &n, NULL) == noErr;
}
static OSStatus settable(Driver d, ID obj, pid_t pid, Address a, Boolean *yes) {
  if (!has(d, obj, pid, a))
    return kAudioHardwareUnknownPropertyError;
  *yes = (obj == micStream || obj == feedStream) && a->mSelector == kAudioStreamPropertyIsActive;
  return noErr;
}
static OSStatus sizeOf(Driver d, ID obj, pid_t pid, Address a, UInt32 n,
                       const void *q, UInt32 *size) {
  return property(obj, a, n, q, 0, size, NULL);
}
static OSStatus get(Driver d, ID obj, pid_t pid, Address a, UInt32 n,
                    const void *q, UInt32 size, UInt32 *used, void *out) {
  return property(obj, a, n, q, size, used, out);
}
static OSStatus set(Driver d, ID obj, pid_t pid, Address a, UInt32 n,
                    const void *q, UInt32 size, const void *src) {
  if ((obj != micStream && obj != feedStream) || a->mSelector != kAudioStreamPropertyIsActive)
    return kAudioHardwareIllegalOperationError;
  if (size != sizeof(UInt32))
    return kAudioHardwareBadPropertySizeError;
  active[obj == feedStream] = *(const UInt32 *)src != 0;
  return noErr;
}
static OSStatus start(Driver d, ID obj, UInt32 id) {
  if (obj != mic && obj != feed)
    return kAudioHardwareBadDeviceError;
  // Each session starts clean: nothing spoken earlier can be recorded later.
  if (++clients[obj == feed] == 1 && obj == feed)
    begin = end = 0;
  return noErr;
}
static OSStatus stop(Driver d, ID obj, UInt32 id) {
  if ((obj != mic && obj != feed) || !clients[obj == feed])
    return kAudioHardwareIllegalOperationError;
  clients[obj == feed]--;
  return noErr;
}
static OSStatus stamp(Driver d, ID dev, UInt32 id, Float64 *sample,
                      UInt64 *host, UInt64 *seed) {
  UInt64 count = (mach_absolute_time() - epoch) / (ticks * period);
  *sample = (Float64)(count * period);
  *host = epoch + (UInt64)(*sample * ticks);
  *seed = 1;
  return noErr;
}
static OSStatus will(Driver d, ID obj, UInt32 id, UInt32 op, Boolean *yes,
                     Boolean *place) {
  *yes = op == (obj == mic ? kAudioServerPlugInIOOperationReadInput
                           : kAudioServerPlugInIOOperationWriteMix);
  *place = true;
  return noErr;
}
static OSStatus boundary(Driver d, ID obj, UInt32 id, UInt32 op, UInt32 n,
                         Cycle cycle) {
  return noErr;
}
static OSStatus io(Driver d, ID obj, ID s, UInt32 id, UInt32 op, UInt32 n,
                   Cycle cycle, void *buf, void *extra) {
  if (!buf || s != obj + 1)
    return kAudioHardwareIllegalOperationError;
  if (obj == mic && op == kAudioServerPlugInIOOperationReadInput) {
    take((UInt64)cycle->mInputTime.mSampleTime, buf, n);
    if (!active[0])
      memset(buf, 0, n * sizeof(float));
  } else if (obj == feed && op == kAudioServerPlugInIOOperationWriteMix) {
    if (active[1])
      put((UInt64)cycle->mOutputTime.mSampleTime, buf, n);
  } else
    return kAudioHardwareIllegalOperationError;
  return noErr;
}
static AudioServerPlugInDriverInterface table = {
    NULL,   query,  retain, release, initialize, create, destroy, client,
    client, change, change, has,     settable,   sizeOf, get,     set,
    start,  stop,   stamp,  will,    boundary,   io,     boundary};
