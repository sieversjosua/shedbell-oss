#!/usr/bin/env bash
# Installs dist/Shedbell.app in /Applications on the shed (the MCP path agents store) and (re)starts it.
# The menu-bar app starts the daemon itself; log: ~/.shedbell/daemon.log there. (pkill, not osascript:
# Apple Events from an SSH session wait for an Automation prompt nobody sees.)
set -euo pipefail
cd "$(dirname "$0")/.."
SHED=${SHEDBELL_SHED:?Set SHEDBELL_SHED}
ssh -o BatchMode=yes "$SHED" 'pkill -x Shedbell || true; pkill -f "Shedbell.app/Contents/(MacOS|Helpers)/shedbell( daemon)?$" || true; mkdir -p ~/.shedbell; rm -rf /Applications/Shedbell.app ~/Applications/Shedbell.app'
scp -rq dist/Shedbell.app "$SHED":/Applications/
ssh -o BatchMode=yes "$SHED" 'open /Applications/Shedbell.app; sleep 3; tail -5 ~/.shedbell/daemon.log'
