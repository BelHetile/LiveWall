-- Finds a button anywhere inside the windows of LiveWall by a part of its name, shows it and presses it. With a second
-- word: only looks. The names of the variables avoid the words of System Events, "kind" for one is taken.
on foundButton(theBox, theWanted, theDepth)
  set theInside to {}
  try
    tell application "System Events" to set theInside to UI elements of theBox
  end try
  repeat with theItem in theInside
    set theRole to ""
    try
      tell application "System Events" to set theRole to (role of theItem) as text
    end try
    if theRole is "AXButton" then
      set theTitle to ""
      try
        tell application "System Events" to set theTitle to (title of theItem) as text
      end try
      if theTitle contains theWanted then return contents of theItem
    else if theDepth > 0 then
      set theInner to my foundButton(contents of theItem, theWanted, theDepth - 1)
      if theInner is not missing value then return theInner
    end if
  end repeat
  return missing value
end foundButton

on run argv
  set theWanted to item 1 of argv
  set theFrames to {}
  tell application "System Events" to tell process "LiveWall" to set theFrames to windows
  repeat with theFrame in theFrames
    set theButton to my foundButton(contents of theFrame, theWanted, 14)
    if theButton is not missing value then
      tell application "System Events"
        try
          perform action "AXScrollToVisible" of theButton
        end try
        set theState to enabled of theButton
        set theTitle to title of theButton
        if theState and (count argv) < 2 then perform action "AXPress" of theButton
      end tell
      return "button \"" & theTitle & "\", enabled " & theState
    end if
  end repeat
  return "no button " & theWanted & " in " & (count theFrames) & " windows"
end run
