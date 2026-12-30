import CoreGraphics
import Foundation

// flash <seconds>: the colour of one spot near the right edge of the screen over time. A sweep from the left reaches it last,
// so anything but one change means that the new wallpaper was seen before its transition.
typealias Shoot = @convention(c) (CGDirectDisplayID, CGRect) -> Unmanaged<CGImage>?
let shoot = unsafeBitCast(dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGDisplayCreateImageForRect")!, to: Shoot.self)
let screen = CGDisplayBounds(CGMainDisplayID())
let spot = CGRect(x: screen.width - 60, y: screen.height * 0.7, width: 2, height: 2)
let seconds = Double(CommandLine.arguments.dropFirst().first ?? "5") ?? 5
let start = Date()
var last = ""
var changes: [String] = []
var count = 0
while Date().timeIntervalSince(start) < seconds {
    guard let image = shoot(CGMainDisplayID(), spot)?.takeRetainedValue(), let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { continue }
    let color = "\(bytes[2] / 40).\(bytes[1] / 40).\(bytes[0] / 40)"
    count += 1
    if color != last { changes.append(String(format: "%.2f:%@", Date().timeIntervalSince(start), color)); last = color }
    usleep(1500)
}
print("\(count) looks, \(changes.count - 1) changes: \(changes.joined(separator: " "))")
