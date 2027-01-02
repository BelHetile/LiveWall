import CoreGraphics
import Foundation

// onscreen: the windows on the screen from front to back: owner, layer, place, opacity, number.
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for one in all {
    let place = one[kCGWindowBounds as String] as? [String: Double] ?? [:]
    let numbers = ["X", "Y", "Width", "Height"].map { String(Int(place[$0] ?? 0)) }.joined(separator: " ")
    print(one[kCGWindowOwnerName as String] ?? "?", one[kCGWindowLayer as String] ?? "?", numbers, "opacity", one[kCGWindowAlpha as String] ?? "?", "number", one[kCGWindowNumber as String] ?? "?")
}