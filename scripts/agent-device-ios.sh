#!/bin/bash
# agent-device on a connected iPad or iPhone, with its XCTest runner signed by
# the team the device trusts.
#
# The agent-device daemon is shared by every caller and reads the runner's
# signing from its own environment when it builds the runner. A daemon that a
# bare `agent-device` call started (it also exits when idle) has no team, signs
# with the tool's sample team, and every later runner build fails. This wrapper
# exports the signing, and restarts such a daemon when no session is open.
#
# Usage: scripts/agent-device-ios.sh <agent-device arguments>
# Needs AGENT_DEVICE_IOS_TEAM_ID and AGENT_DEVICE_IOS_BUNDLE_ID; with
# AGENT_DEVICE_IOS_UDID set, commands go to that device.
set -euo pipefail

: "${AGENT_DEVICE_IOS_TEAM_ID:?set AGENT_DEVICE_IOS_TEAM_ID to the team that signed the runner on the device}"
: "${AGENT_DEVICE_IOS_BUNDLE_ID:?set AGENT_DEVICE_IOS_BUNDLE_ID to the runner bundle id installed on the device}"
export AGENT_DEVICE_IOS_TEAM_ID AGENT_DEVICE_IOS_BUNDLE_ID

daemon_pid() {
    python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["pid"])' \
        "${AGENT_DEVICE_STATE_DIR:-$HOME/.agent-device}/daemon.json" 2>/dev/null || true
}

pid=$(daemon_pid)
if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null \
    && ! ps eww -o command= -p "$pid" | tr ' ' '\n' | grep -qx "AGENT_DEVICE_IOS_TEAM_ID=$AGENT_DEVICE_IOS_TEAM_ID"; then
    open_sessions=$(agent-device session list --json 2>/dev/null \
        | python3 -c 'import json, sys; print(len(json.load(sys.stdin).get("sessions", [])))' 2>/dev/null || echo unknown)
    if [ "$open_sessions" != 0 ]; then
        echo "agent-device daemon $pid was started without this runner signing and has $open_sessions open session(s);" \
             "close them (agent-device session list) before running iOS device commands." >&2
        exit 1
    fi
    echo "Restarting agent-device daemon $pid, which was started without the runner signing." >&2
    kill "$pid"
    for _ in $(seq 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
    if kill -0 "$pid" 2>/dev/null; then
        echo "agent-device daemon $pid did not exit." >&2
        exit 1
    fi
fi

exec agent-device "$@" ${AGENT_DEVICE_IOS_UDID:+--udid "$AGENT_DEVICE_IOS_UDID"}
