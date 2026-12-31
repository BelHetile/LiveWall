-- Finds a button anywhere inside the windows of LiveWall by a part of its name and presses it. With a second word: only looks.
on found(box, wanted, depth)
  tell application "System Events"
    set inside to {}
    try
      set inside to UI elements of box
    end try
    repeat with one in inside
      set kind to ""
      try
        set kind to role of one
      end try
      if kind is "AXButton" then
        set title_ to ""
        try
          set title_ to (title of one) as text
        end try
        if title_ contains wanted then return contents of one
      else if depth > 0 then
        set inner to my found(contents of one, wanted, depth - 1)
        if inner is not missing value then return inner
      end if
    end repeat
  end tell
  return missing value
end found

on run argv
  set wanted to item 1 of argv
  set seen to ""
  tell application "System Events" to tell process "LiveWall"
    repeat with frame_ in windows
      set seen to seen & "[" & (name of frame_) & "] "
      set one to my found(contents of frame_, wanted, 14)
      if one is not missing value then
        set enabled_ to enabled of one
        if enabled_ and (count argv) < 2 then perform action "AXPress" of one
        return "button \"" & (title of one) & "\", enabled " & enabled_
      end if
    end repeat
  end tell
  return "no button " & wanted & " in " & seen
end run
