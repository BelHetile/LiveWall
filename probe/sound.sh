#!/bin/bash
# Sourced by scenario.sh: the recording starts over once the user has allowed it.
echo "=== sound"
data="$root/run/data-sound"; start sound
ctl library add "$root/probe/clock" >/dev/null; ctl apply --item "$(kinds web | tail -1)" --target default >/dev/null; sleep 10; conceal
ffmpeg -y -loglevel error -f lavfi -i "sine=frequency=220:duration=14" -af volume=0.9 run/tone.wav
echo "sound devices: $(system_profiler SPAudioDataType 2>/dev/null | grep -E '^ {8}[^ ].*:$|Default Output' | tr -s ' \n' ' ')"
(afplay run/tone.wav; echo "afplay ended with $?") & sleep 5; shot sound-asked; wait
osascript 2>&1 <<'AS'
tell application "System Events"
  set seen to ""
  repeat with one in (every process whose name is "UserNotificationCenter" or name is "tccd" or name is "SecurityAgent")
    set seen to seen & (name of one) & ": " & (count of windows of one) & " windows; "
    try
      click button "Allow" of window 1 of one
      set seen to seen & "allowed; "
    on error problem
      try
        set seen to seen & (name of every button of window 1 of one as text) & "; "
      end try
    end try
  end repeat
  return seen
end tell
AS
sleep 9; (afplay run/tone.wav; echo "afplay ended with $?") & sleep 5; shot sound-answered; wait; sleep 3; shot sound-silence
log show --last 2m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | grep -i -E "sound|tap" | tail -12
stop