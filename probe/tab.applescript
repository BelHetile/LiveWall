-- Presses the radio button or button of LiveWall with this name, wherever it is. With a second word: only looks.
on found(box, wanted, depth)
  set inside to {}
  try
    tell application "System Events" to set inside to UI elements of box
  end try
  repeat with one in inside
    set role_ to ""
    set names_ to ""
    try
      tell application "System Events" to set role_ to (role of one) as text
    end try
    try
      tell application "System Events" to set names_ to (title of one) as text
    end try
    try
      tell application "System Events" to set names_ to names_ & "/" & (description of one)
    end try
    if (role_ is "AXRadioButton" or role_ is "AXButton") and names_ contains wanted then return contents of one
    if depth > 0 then
      set inner to my found(contents of one, wanted, depth - 1)
      if inner is not missing value then return inner
    end if
  end repeat
  return missing value
end found

on run argv
  tell application "System Events" to tell process "LiveWall" to set frames to windows
  repeat with one in frames
    set it_ to my found(contents of one, item 1 of argv, 14)
    if it_ is not missing value then
      tell application "System Events"
        set state_ to enabled of it_
        if state_ and (count argv) < 2 then perform action "AXPress" of it_
      end tell
      return "found, enabled " & state_
    end if
  end repeat
  return "nothing named " & (item 1 of argv)
end run