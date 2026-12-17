// The graphics card behind a DXGI adapter, by its own name, for the session logs.
#pragma once
#ifdef _WIN32
#include <dxgi.h>
#include <string>
#include <windows.h>
static std::string adapter_name(IDXGIAdapter *adapter) {
  DXGI_ADAPTER_DESC d{};
  if (!adapter || FAILED(adapter->GetDesc(&d))) return {};
  char out[256]{};
  WideCharToMultiByte(CP_UTF8, 0, d.Description, -1, out, sizeof out - 1, nullptr, nullptr);
  return out;
}
// The card of a D3D11 device.
static std::string device_adapter_name(IUnknown *device) {
  IDXGIDevice *dxgi = nullptr;
  IDXGIAdapter *adapter = nullptr;
  std::string name;
  if (device && SUCCEEDED(device->QueryInterface(__uuidof(IDXGIDevice), (void **)&dxgi)) &&
      SUCCEEDED(dxgi->GetAdapter(&adapter)))
    name = adapter_name(adapter);
  if (adapter) adapter->Release();
  if (dxgi) dxgi->Release();
  return name;
}
#endif
