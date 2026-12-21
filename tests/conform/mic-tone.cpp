// Windows: play a generated 440 Hz tone into Steam's virtual cable for N
// seconds, so a viewer can record it as a microphone. No speaker is involved.
#include "Live.h"
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <windows.h>
#include <wrl/client.h>
using Microsoft::WRL::ComPtr;
#include <mmdeviceapi.h>
#include <audioclient.h>
#include "../../hosts/windows/mic.h"
int main(int argc, char **argv) {
  timeBeginPeriod(1);
  CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  Cable cable;
  if (!cable.render) return 1;
  const UINT32 ms = cable.format.nSamplesPerSec / 1000;
  const auto end = GetTickCount64() + (argc > 1 ? atoi(argv[1]) : 10) * 1000;
  cable.put(30 * ms, true);
  cable.audio->Start();
  for (int block = 0; GetTickCount64() < end; Sleep(1)) {
    UINT32 queued = 0;
    while (SUCCEEDED(cable.audio->GetCurrentPadding(&queued)) && queued < 40 * ms) {
      float pcm[480];
      for (int i = 0; i < 480; i++) pcm[i] = 0.25f * sinf(((block * 480 + i) % 1200) * 6.2831853f * 440 / 48000);
      block++;
      cable.convert(pcm);
      if (!cable.put(UINT32(cable.samples.size() / cable.format.nBlockAlign), false)) return 1;
    }
  }
  cable.audio->Stop();
}
