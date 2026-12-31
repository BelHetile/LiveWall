-- What the small windows and sheets of LiveWall say and which buttons they have. With a name: presses that button.
on told(box, depth)
  set said to ""
  tell application "System Events"
    try
      repeat with one in static texts of box
        set said to said & (value of one) & " / "
      end repeat
    end try
    try
      repeat with one in buttons of box
        set said to said & "<" & (name of one) & "> "
      end repeat
    end try
    try
      repeat with one in progress indicators of box
        set said to said & "(progress " & (value of one) & ") "
      end repeat
    end try
    if depth > 0 then
      try
        repeat with one in groups of box
          set said to said & my told(contents of one, depth - 1)
        end repeat
      end try
    end if
  end tell
  return said
end told

on pressed(box, wanted, depth)
  tell application "System Events"
    try
      repeat with one in buttons of box
        if name of one is wanted then
          perform action "AXPress" of one
          return true
        end if
      end repeat
    end try
    if depth > 0 then
      try
        repeat with one in groups of box
          if my pressed(contents of one, wanted, depth - 1) then return true
        end repeat
      end try
    end if
  end tell
  return false
end pressed

on run argv
  set wanted to ""
  if (count argv) > 0 then set wanted to item 1 of argv
  set report to ""
  tell application "System Events" to tell process "LiveWall"
    repeat with frame_ in windows
      set boxes to {contents of frame_}
      try
        repeat with one in sheets of frame_
          set end of boxes to contents of one
        end repeat
      end try
      repeat with box in boxes
        if wanted is not "" then
          if my pressed(contents of box, wanted, 2) then return "pressed " & wanted
        else
          set title_ to ""
          try
            set title_ to name of box
          end try
          set report to report & "[" & title_ & "] " & my told(contents of box, 2) & linefeed
        end if
      end repeat
    end repeat
  end tell
  if wanted is not "" then return "no button " & wanted
  return report
end run
