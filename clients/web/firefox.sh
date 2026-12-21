#!/bin/sh
# Firefox that can reach only this Mac, so macOS has no reason to ask about the
# local network. NIGHTLY is Playwright's Firefox binary, FIREFOX this script:
#   NIGHTLY=.../Nightly.app/Contents/MacOS/firefox FIREFOX=clients/web/firefox.sh node clients/web/test.mjs
# Firefox's own sandboxes can't start inside this one.
export MOZ_DISABLE_CONTENT_SANDBOX=1 MOZ_DISABLE_RDD_SANDBOX=1 MOZ_DISABLE_GMP_SANDBOX=1 \
  MOZ_DISABLE_GPU_SANDBOX=1 MOZ_DISABLE_UTILITY_SANDBOX=1
exec /usr/bin/sandbox-exec -p '(version 1)
(allow default)
(deny network-outbound)
(allow network-outbound (remote ip "localhost:*"))
(allow network-outbound (remote unix))
(deny network-outbound (literal "/private/var/run/mDNSResponder"))
(deny mach-lookup (global-name "com.apple.dnssd.service"))' "$NIGHTLY" "$@"
