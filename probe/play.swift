import AppKit
import AVFoundation
import VideoToolbox

// play FILE...: whether macOS itself shows a video, in a window of its own, without anything of LiveWall.
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
for path in CommandLine.arguments.dropFirst() {
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 320, height: 180), styleMask: .borderless, backing: .buffered, defer: false)
    let player = AVPlayer(url: URL(fileURLWithPath: path)), layer = AVPlayerLayer(player: player)
    window.contentView!.wantsLayer = true; layer.frame = window.contentView!.bounds; window.contentView!.layer!.addSublayer(layer); window.orderFront(nil)
    player.isMuted = true; player.play()
    let began = Date()
    while Date().timeIntervalSince(began) < 12 && !layer.isReadyForDisplay { RunLoop.main.run(until: Date().addingTimeInterval(0.05)) }
    print("\((path as NSString).lastPathComponent): ready \(layer.isReadyForDisplay) after \(String(format: "%.2f", Date().timeIntervalSince(began))) s, status \(player.status.rawValue), item \(player.currentItem?.status.rawValue ?? -1), rate \(player.rate), waiting \(player.reasonForWaitingToPlay?.rawValue ?? "no"), error \(player.currentItem?.error.map(String.init(describing:)) ?? "none")")
    window.orderOut(nil)
}
print("HEVC in hardware: \(VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC)), H.264: \(VTIsHardwareDecodeSupported(kCMVideoCodecType_H264))")
