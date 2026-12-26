on run argv
  set wanted to item 1 of argv
  tell application "System Events" to tell process "LiveWall"
    set frontmost to true
    repeat with one in windows
      repeat with part in (entire contents of one)
        try
          if (name of part as text) is wanted then
            click part
            return "pressed"
          end if
        end try
      end repeat
    end repeat
  end tell
  return "not found"
end run