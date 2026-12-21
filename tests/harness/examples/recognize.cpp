// Times transcribe.cpp on one machine, apart from the hosts.
// recognize LIBDIR MODEL BACKEND(1 cpu, 2 metal, 3 vulkan) THREADS file.pcm...   (16 kHz mono float32)
// Prints load time, memory, and per file: seconds of sound, milliseconds to recognize (median of 5), text.
#include "transcribe.h"
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>
#ifdef _WIN32
#include <windows.h>
#include <psapi.h>
static double megabytes(){PROCESS_MEMORY_COUNTERS c{};GetProcessMemoryInfo(GetCurrentProcess(),&c,sizeof c);return c.PeakWorkingSetSize/1e6;}
#else
#include <sys/resource.h>
static double megabytes(){rusage r{};getrusage(RUSAGE_SELF,&r);
#ifdef __APPLE__
return r.ru_maxrss/1e6;
#else
return r.ru_maxrss/1e3;
#endif
}
#endif
static double now(){return std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now().time_since_epoch()).count();}
#define CHECK(x) do{auto bad=(x);if(bad!=TRANSCRIBE_OK){printf("%s: %s\n",#x,transcribe_status_string(bad));return 1;}}while(0)
int main(int n,char**v){
  if(n<5)return 2;
  transcribe_log_set([](auto,const char*,void*){},nullptr);
  CHECK(transcribe_init_backends(v[1]));
  for(int i=0;i<transcribe_device_count();i++){transcribe_device_info d;transcribe_device_info_init(&d);
    transcribe_device_get_info(transcribe_device_get(i),&d);printf("device %s %s\n",d.name,d.description);}
  auto began=now();
  transcribe_model_load_params p;transcribe_model_load_params_init(&p);p.backend=(transcribe_backend_request)atoi(v[3]);
  transcribe_model*m=nullptr;CHECK(transcribe_model_load_file(v[2],&p,&m));
  transcribe_session_params q;transcribe_session_params_init(&q);q.n_threads=atoi(v[4]);
  transcribe_session*s=nullptr;CHECK(transcribe_session_init(m,&q,&s));
  printf("backend %s, loaded in %.0f ms, %.0f MB\n",transcribe_model_backend(m),now()-began,megabytes());
  transcribe_run_params r;transcribe_run_params_init(&r);
  for(int i=5;i<n;i++){
    FILE*f=fopen(v[i],"rb");if(!f)return 3;std::vector<float>pcm;float b[4096];
    for(size_t k;(k=fread(b,4,4096,f));)pcm.insert(pcm.end(),b,b+k);fclose(f);
    std::vector<double>t;for(int k=0;k<5;k++){auto a=now();CHECK(transcribe_run(s,pcm.data(),(int)pcm.size(),&r));t.push_back(now()-a);}
    double first=t[0];std::sort(t.begin(),t.end());
    printf("%.1f s: %.0f ms (first %.0f, worst %.0f) | %s\n",pcm.size()/16000.0,t[2],first,t[4],transcribe_full_text(s));
  }
  printf("peak %.0f MB\n",megabytes());
  transcribe_session_free(s);transcribe_model_free(m);
}
