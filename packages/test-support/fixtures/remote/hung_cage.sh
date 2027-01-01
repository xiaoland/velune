#!/bin/sh
[ "$*" = 'agent capabilities' ] && [ ! -t 0 ] || exit 2
printf 'started\n' >> "$VELUNE_HUNG_REMOTE_TEST_ROOT/cage-wire"
while [ ! -f "$VELUNE_HUNG_REMOTE_TEST_ROOT/release" ]; do sleep 0.02; done
exit 2
