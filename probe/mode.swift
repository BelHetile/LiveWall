import CoreGraphics
import Foundation

// mode list | mode <width> <height>: the sizes of the primary display, or switches to one until the Mac is started again.
let all = CGDisplayCopyAllDisplayModes(CGMainDisplayID(), [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary) as? [CGDisplayMode] ?? []
func text(_ one: CGDisplayMode) -> String { "\(one.width)x\(one.height)@\(one.pixelWidth / max(one.width, 1))" }
if CommandLine.arguments.count < 3 {
    print("now \(CGDisplayCopyDisplayMode(CGMainDisplayID()).map(text) ?? "?"); there are \(Set(all.map(text)).sorted().joined(separator: " "))"); exit(0)
}
let width = Int(CommandLine.arguments[1])!, height = Int(CommandLine.arguments[2])!
guard let wanted = all.filter({ $0.width == width && $0.height == height }).max(by: { $0.pixelWidth < $1.pixelWidth }) else { print("no \(width)x\(height)"); exit(1) }
var change: CGDisplayConfigRef?
CGBeginDisplayConfiguration(&change); CGConfigureDisplayWithDisplayMode(change, CGMainDisplayID(), wanted, nil)
print("to \(text(wanted)): \(CGCompleteDisplayConfiguration(change, .forSession).rawValue)")
