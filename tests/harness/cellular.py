"""Fetch the recorded LTE links of tests/profiles/lte-*.toml, from Mahimahi, into out/cellular."""
import hashlib
from pathlib import Path
from urllib.request import urlopen

TRACES = {
    'TMobile-LTE-short.up': '1c0d1bf5417b07597724fd64afe676af3c1f337a4ccdde90106bf96b1bcf18b2',
    'TMobile-LTE-short.down': '4f33dce8dd811b5702272af64aaf64d3913719919abd776edf1e0f7c0965da43',
    'Verizon-LTE-short.up': 'f6cd9049f58d70f12545772a3482ded085b6d50f06a2f4ff4afcfb6fe7976dcc',
    'Verizon-LTE-short.down': 'c918436fbd6246af134c76585d9395881fdd27203c59a8902b9a7c675b8a8e3e',
}


def fetch():
    root = Path(__file__).resolve().parents[2] / 'out/cellular'
    root.mkdir(parents=True, exist_ok=True)
    for name, digest in TRACES.items():
        path = root / name
        if path.exists() and hashlib.sha256(path.read_bytes()).hexdigest() == digest:
            continue
        with urlopen('https://raw.githubusercontent.com/ravinet/mahimahi/master/traces/' + name,
                     timeout=30) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != digest:
            raise ValueError('Unexpected trace digest for ' + name)
        path.write_bytes(data)


if __name__ == '__main__':
    fetch()
