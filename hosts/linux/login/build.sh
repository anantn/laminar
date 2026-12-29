#!/bin/bash
set -euo pipefail
cargo build --release --locked -p laminar-linux-login
cc -O2 -Wall -Wextra -Werror -fstack-protector-strong -D_FORTIFY_SOURCE=2 -fPIE -pie \
  -Wl,-z,relro,-z,now hosts/linux/login/{fetch.c,src/rules.c} \
  $(pkg-config --cflags --libs libdrm libsystemd) -o target/release/laminar-fetch
