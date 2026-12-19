// Private Xvfb fixture. Render a moving, lit tunnel on a real EGL device.
// Xvfb has no GPU drawable, so the demo itself presents via MIT-SHM.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XShm.h>
#include <X11/keysym.h>
#include <sys/shm.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <string_view>
#include <thread>

static constexpr int W = 1920, H = 1080;
static void check(bool ok, const char *op) {
  if (!ok) {
    fprintf(stderr, "GPU fixture failed: %s\n", op);
    exit(1);
  }
}
static void shader(GLuint program, GLenum type, const char *src) {
  auto s = glCreateShader(type);
  glShaderSource(s, 1, &src, nullptr);
  glCompileShader(s);
  GLint ok;
  glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
  if (!ok) {
    char log[2048]{};
    glGetShaderInfoLog(s, sizeof(log), nullptr, log);
    check(false, log);
  }
  glAttachShader(program, s);
  glDeleteShader(s);
}

int main(int argc, char **argv) {
  using namespace std::chrono;
  int hz = argc == 2 ? atoi(argv[1]) : 60;
  check(hz == 60 || hz == 120, "rate");
  auto query = (PFNEGLQUERYDEVICESEXTPROC)eglGetProcAddress("eglQueryDevicesEXT");
  auto display = (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
  EGLDeviceEXT devices[16];
  EGLint n;
  check(query && display && query(16, devices, &n), "EGL devices");
  EGLDisplay e = EGL_NO_DISPLAY;
  for (int i = 0; i < n; ++i) {
    e = display(EGL_PLATFORM_DEVICE_EXT, devices[i], nullptr);
    if (eglInitialize(e, nullptr, nullptr) &&
        std::string_view(eglQueryString(e, EGL_VENDOR)).find("NVIDIA") != std::string_view::npos)
      break;
    e = EGL_NO_DISPLAY;
  }
  check(e != EGL_NO_DISPLAY, "NVIDIA EGL");
  EGLConfig config;
  EGLint attrs[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES3_BIT,
                    EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8, EGL_NONE};
  check(eglChooseConfig(e, attrs, &config, 1, &n) && n, "config");
  EGLint dims[] = {EGL_WIDTH, W, EGL_HEIGHT, H, EGL_NONE};
  EGLint version[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE};
  auto surface = eglCreatePbufferSurface(e, config, dims);
  auto ctx = eglCreateContext(e, config, EGL_NO_CONTEXT, version);
  check(ctx && surface && eglMakeCurrent(e, surface, surface, ctx), "context");
  fprintf(stderr, "EGL %s %d Hz\n", glGetString(GL_RENDERER), hz);
  auto program = glCreateProgram();
  shader(program, GL_VERTEX_SHADER, R"(#version 300 es
    void main() { gl_Position=vec4(gl_VertexID==1?3.:-1., gl_VertexID==2?3.:-1., 0., 1.); }
  )");
  shader(program, GL_FRAGMENT_SHADER, R"(#version 300 es
    precision highp float;
    uniform float time;
    uniform bool hit;
    out vec4 color;
    void main() {
      vec2 uv=(gl_FragCoord.xy-vec2(960.,540.))/720.;
      vec3 ray=normalize(vec3(uv,1.));
      vec3 p=vec3(0.,0.,time*3.);
      float glow=0.;
      for(int i=0;i<48;i++){
        vec2 q=p.xy+0.55*sin(p.z*vec2(.31,.43));
        float ring=length(vec2(length(q)-2.8,mod(p.z,2.)-1.))-.14;
        float d=min(ring,3.-length(q));
        glow+=.012/(.06+abs(ring));
        if(d<.002)break;
        p+=ray*d*.76;
      }
      float a=atan(p.y,p.x);
      vec3 tint=.52+.45*cos(vec3(.3,2.,4.)+p.z*.22+sin(a*5.+time));
      vec3 rgb=tint*(.24+.6*glow+.14*cos(a*24.));
      if(all(lessThan(gl_FragCoord.xy,vec2(128.))))rgb=hit?vec3(0,0,1):vec3(1,0,0);
      color=vec4(rgb.bgr,1.);
    }
  )");
  glLinkProgram(program);
  glUseProgram(program);
  auto time = glGetUniformLocation(program, "time"), hit = glGetUniformLocation(program, "hit");
  check(time >= 0 && hit >= 0, "uniforms");
  auto d = XOpenDisplay(nullptr);
  check(d, "display");
  auto w = XCreateSimpleWindow(d, DefaultRootWindow(d), 0, 0, W, H, 0, 0, 0);
  XSelectInput(d, w, KeyPressMask | ButtonPressMask | PointerMotionMask);
  XMapWindow(d, w);
  XSetInputFocus(d, w, RevertToParent, CurrentTime);
  check(XGrabPointer(d, w, True, PointerMotionMask | ButtonPressMask, GrabModeAsync,
                     GrabModeAsync, w, None, CurrentTime) == GrabSuccess, "grab");
  XShmSegmentInfo shm{};
  auto im = XShmCreateImage(d, DefaultVisual(d, 0), 24, ZPixmap, nullptr, &shm, W, H);
  check(im && im->bytes_per_line == W * 4, "image");
  shm.shmid = shmget(IPC_PRIVATE, W * H * 4, IPC_CREAT | 0600);
  shm.shmaddr = im->data = (char *)shmat(shm.shmid, nullptr, 0);
  bool ok = im->data != (char *)-1 && XShmAttach(d, &shm);
  XSync(d, False);
  shmctl(shm.shmid, IPC_RMID, nullptr);
  check(ok, "shm");
  bool button = false, key = false, moved = false;
  int x = 0, y = 0;
  auto start = steady_clock::now();
  for (int t = 0; t < 60 * hz; ++t) {
    while (XPending(d)) {
      XEvent event;
      XNextEvent(d, &event);
      if (event.type == ButtonPress) {
        auto b = event.xbutton;
        button = b.button == 1 && b.x == 479 && b.y == 539;
        x = b.x;
        y = b.y;
      }
      if (event.type == MotionNotify && button) {
        int dx = event.xmotion.x - x, dy = event.xmotion.y - y;
        fprintf(stderr, "grabbed delta %d %d\n", dx, dy);
        moved = dx == 3 && dy == -2;
      }
      if (event.type == KeyPress) key = XLookupKeysym(&event.xkey, 0) == XK_a;
    }
    glUniform1f(time, float(t) / hz);
    glUniform1i(hit, button && moved && key);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    glReadPixels(0, 0, W, H, GL_RGBA, GL_UNSIGNED_BYTE, im->data);
    check(glGetError() == GL_NO_ERROR, "draw");
    XShmPutImage(d, w, DefaultGC(d, 0), im, 0, 0, 0, 0, W, H, False);
    XSync(d, False);
    if ((t + 1) % hz == 0)
      fprintf(stderr, "drawn %d in %ld ms\n", t + 1, duration_cast<milliseconds>(steady_clock::now()-start).count());
    std::this_thread::sleep_until(start + nanoseconds((t + 1) * 1000000000LL / hz));
  }
}
