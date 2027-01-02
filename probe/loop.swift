import AVFoundation
import AppKit

// loop <file> <seconds> [range]: macOS alone repeats a video over the whole screen, with "range" only the part that has pictures.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let screen = NSScreen.main!.frame
let window = NSWindow(contentRect: screen, styleMask: [.borderless], backing: .buffered, defer: false)
window.level = .screenSaver; window.backgroundColor = .green; window.contentView!.wantsLayer = true
let asset = AVURLAsset(url: URL(fileURLWithPath: CommandLine.arguments[1]))
let player = AVQueuePlayer(); player.isMuted = true
let item = AVPlayerItem(asset: asset)
var looper: AVPlayerLooper
if CommandLine.arguments.count > 3 {
    let full = asset.tracks(withMediaType: .video)[0].segments.filter { !$0.isEmpty }
    let range = CMTimeRange(start: full.first!.timeMapping.target.start, end: full.last!.timeMapping.target.end)
    print("range \(range.start.seconds)...\(range.end.seconds)")
    looper = AVPlayerLooper(player: player, templateItem: item, timeRange: range)
} else { looper = AVPlayerLooper(player: player, templateItem: item) }
let layer = AVPlayerLayer(player: player); layer.frame = screen; layer.videoGravity = .resize
window.contentView!.layer!.addSublayer(layer); window.orderFrontRegardless(); player.play()
RunLoop.main.run(until: Date().addingTimeInterval(Double(CommandLine.arguments[2])!))
print("loops \(looper.loopCount), ready \(layer.isReadyForDisplay)")