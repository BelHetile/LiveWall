import CoreGraphics
import Foundation

// gap <seconds>: when the main display shows no wallpaper window of LiveWall.
let seconds = Double(CommandLine.arguments[1])!
let start = Date()
let screen = CGDisplayBounds(CGMainDisplayID())
var looks = 0, empty: Double? = nil, gaps: [String] = [], total = 0.0, most = 0
while Date().timeIntervalSince(start) < seconds {
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
    let mine = list.filter { one in
        guard (one[kCGWindowOwnerName as String] as? String) == "LiveWall", (one[kCGWindowLayer as String] as? Int ?? 0) < 0,
              (one[kCGWindowAlpha as String] as? Double ?? 0) > 0.05, let bounds = one[kCGWindowBounds as String] as? NSDictionary,
              let frame = CGRect(dictionaryRepresentation: bounds) else { return false }
        return frame.intersects(screen)
    }.count
    let time = Date().timeIntervalSince(start)
    looks += 1; most = max(most, mine)
    if mine == 0 { if empty == nil { empty = time } } else if let from = empty { gaps.append(String(format: "%.2f-%.2f", from, time)); total += time - from; empty = nil }
    usleep(2000)
}
if let from = empty { gaps.append(String(format: "%.2f-end", from)); total += seconds - from }
print("\(looks) looks, no wallpaper window for \(String(format: "%.2f", total)) s: \(gaps.isEmpty ? "never" : gaps.joined(separator: " ")); at most \(most) at once")
