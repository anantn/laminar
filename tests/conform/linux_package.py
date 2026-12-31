"""Only a person starting sharing for the first time gets the question."""
import os
import pty
import subprocess
import tempfile
from pathlib import Path

wrapper = Path(__file__).resolve().parents[2] / "hosts/linux/package/laminar"
question = "Share this computer's screen with your own devices, now and after every sign-in? [Y/n]"


def check(*args, answer="n", enabled=False, stdin=True, stdout=True, ask=False, start=True):
    with tempfile.TemporaryDirectory() as home:
        for name, body in [
            ("systemctl", '''echo "$@" >>"$HOME/calls"
case $2 in
  is-enabled) test "$enabled" = True ;;
  restart) exit 42 ;;
esac'''),  # Stop before the wrapper waits for the service.
            ("laminar-wayland", 'echo "$@" >>"$HOME/calls"'),
        ]:
            stub = Path(home, name)
            stub.write_text("#!/bin/sh\n" + body + "\n")
            stub.chmod(0o755)
        env = dict(HOME=home, PATH=f"{home}:/usr/bin:/bin", LAMINAR_LIB=home,
                   WAYLAND_DISPLAY="wayland-0", enabled=str(enabled))
        master, slave = pty.openpty()
        try:
            if stdin:
                os.write(master, (answer + "\n").encode() if answer is not None else b"\x04")
            run = subprocess.run(["sh", wrapper, *args], env=env, timeout=5,
                                 stdin=slave if stdin else subprocess.DEVNULL,
                                 stdout=slave if stdout else subprocess.PIPE)
            if stdout:
                os.write(slave, b"\0")
                output = b""
                while not output.endswith(b"\0"):
                    output += os.read(master, 4096)
            else:
                output = run.stdout
            said = output.decode()
        finally:
            os.close(master)
            os.close(slave)
        calls = Path(home, "calls").read_text().splitlines()
        assert (question in said) == ask, said
        if ask:
            assert 0 <= said.find("Open Laminar to use another computer") < said.index(question), said
        if start:
            assert run.returncode == 42 and "--user enable --quiet laminar.service" in calls, calls
        else:
            assert run.returncode == 0 and calls == ["--user is-enabled --quiet laminar.service"], calls
        assert ("--ask" in calls) == (args == ("ask",)), calls


for reply in ("n", "No", "maybe", None):
    check(answer=reply, ask=True, start=False)
for reply in ("", "Y", "yes"):
    check(answer=reply, ask=True)
check(enabled=True)
check("on")
check("ask")
check(stdin=False)
check(stdout=False)
