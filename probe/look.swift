import CoreGraphics
import Foundation

// look: the colour of one spot of every display, away from the menu bar, the Dock and the icons.
typealias Shoot = @convention(c) (CGDirectDisplayID, CGRect) -> Unmanaged<CGImage>?
let shoot = unsafeBitCast(dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGDisplayCreateImageForRect")!, to: Shoot.self)
var ids = [CGDirectDisplayID](repeating: 0, count: 8), count: UInt32 = 0
CGGetActiveDisplayList(8, &ids, &count)
var parts: [String] = []
for id in ids.prefix(Int(count)) {
    let screen = CGDisplayBounds(id)
    let spot = CGRect(x: screen.width - 60, y: screen.height * 0.7, width: 4, height: 4)
    guard let image = shoot(id, spot)?.takeRetainedValue(), let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { parts.append("no picture"); continue }
    parts.append("\(id == CGMainDisplayID() ? "main" : "other") \(bytes[2]).\(bytes[1]).\(bytes[0])")
}
print(parts.joined(separator: " | "))
