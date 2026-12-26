#pragma once
#include <sys/socket.h>
#include <sys/wait.h>
// Runs a command once this process is gone or says so, whatever became of it: a crash
// must never leave somebody in front of a dark monitor.
struct Afterwards {
  int to = -1;
  pid_t pid = -1;
  // False if it can't be promised. Then nothing may change.
  bool promise(const std::string &command, const std::string &before = {}, int keep = -1) {
    const auto script = before + "cat >/dev/null; " + command;
    return start(keep, [&] { execl("/bin/sh", "laminar-screen", "-c", script.c_str(), nullptr); });
  }
  bool start(int keep, auto exec, bool reply = false) {
    int ends[2];
    if (pid > 0 || (reply ? socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, ends) : pipe2(ends, O_CLOEXEC))) return false;
    // The same process makes the change. A crash while it is taking effect
    // cannot put the undo ahead of it. Keep an earlier promise until this one ends.
    pid = fork();
    if (!pid) {
      setsid();
      for (int sig : {SIGTERM, SIGINT, SIGHUP, SIGPIPE}) signal(sig, SIG_IGN);
      dup2(ends[0], 0);
      if (keep >= 0 && dup2(keep, 3) < 0) _exit(1);
      close_range(keep >= 0 ? 4 : 3, ~0u, 0);
      exec();
      _exit(1);
    }
    close(ends[0]);
    if (pid < 0) return close(ends[1]), false;
    return to = ends[1], true;
  }
  bool now() {
    if (pid <= 0) return true;
    close(std::exchange(to, -1));
    int status = 1;
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
    pid = -1;
    return WIFEXITED(status) && !WEXITSTATUS(status);
  }
};
