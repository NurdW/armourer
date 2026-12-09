#!/usr/bin/env bash
# Ping the operator on the desktop. Used only when work is genuinely blocked on a decision,
# so that a notification always means "come look" rather than "the agent did a thing".
set -euo pipefail
title="${1:-armourer needs you}"
body="${2:-I am stopped and waiting for your input.}"
notify-send -u critical -a armourer "$title" "$body" 2>/dev/null || \
  kdialog --sorry "$title: $body" 2>/dev/null || true
