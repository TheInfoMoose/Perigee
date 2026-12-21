## Problem Description
STEP 15C spec gap: POST_GATE checks `! grep -q 'perigee-ui' ... packaging/linux/package-linux.sh ...`, which false-positives on legitimate `60-perigee-uinput.rules` and `perigee-uinput.conf` lines (`perigee-ui` is a substring of `perigee-uinput`). Using `! grep -qw 'perigee-ui'` passes cleanly while still asserting zero `perigee-ui` binary references. Location: `packaging/linux/package-linux.sh:86`.
Lapse: L1 marker grep
Kind: scope-lapse
Found during: STEP 15C (Neon)

## Reproduction Steps
n/a (spec gap)

## Fix Log & Agent Notes
