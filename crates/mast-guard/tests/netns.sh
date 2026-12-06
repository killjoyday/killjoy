#!/bin/sh
# Runs the guard as root inside an unprivileged user, network, mount and pid
# namespace and checks it against real packets. Needs no root and changes
# nothing on the host: everything it makes lives in the namespaces and goes
# with them.
#
#   rcargo --pull mast-guard --pull mast-guard-nstest build -p mast-guard
#   crates/mast-guard/tests/netns.sh            # binaries from target/debug
#   crates/mast-guard/tests/netns.sh /some/dir  # or from elsewhere
#
# Needs: unprivileged user namespaces, newuidmap with a subuid range for the
# caller (for uids other than root inside), nft, ip.
set -eu
bin=$(realpath "${1:-target/debug}")
exec unshare --user --map-root-user --map-auto --net --mount --pid --fork \
    --kill-child --mount-proc "$bin/mast-guard-nstest" outer "$bin"
