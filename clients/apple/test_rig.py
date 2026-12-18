"""Exercise the process guard without running a host, viewer, or relay."""
from pathlib import Path
import subprocess
import unittest


class RigTests(unittest.TestCase):
    def check_process(self, command, expected, pid=4711):
        script = Path(__file__).parent / "emulation/check-rig.sh"
        result = subprocess.run([
            "bash", "-c",
            'ps() { printf "%s %s %s\\n" "$test_pid" "$PPID" "$test_cmd"; }\n'
            'test_pid=$1; test_cmd=$2; guard=$3; set -- 4710; source "$guard"',
            "guard-test", str(pid), command, str(script),
        ], capture_output=True, text=True)
        self.assertEqual(result.returncode, expected, result.stderr)

    def test_exclude_only_own_scorer(self):
        self.check_process("bash tests/apple/gate.sh", 0, pid=4710)
        self.check_process("bash tests/apple/gate.sh", 1)
        self.check_process("/bin/bash /tmp/other/clients/apple/emulate.sh cell-fit studio", 1)
        self.check_process("/Users/u/Applications/Laminar Trial.app/Contents/MacOS/laminar-host", 1)
        self.check_process("/Users/u/Applications/Laminar Host.app/Contents/MacOS/laminar-host", 0)
        self.check_process("/Users/u/Library/Developer/CoreSimulator/Devices/id/Laminar.app/Laminar", 1)
        self.check_process("/tmp/target/release/examples/relay lte-verizon 1", 1)
