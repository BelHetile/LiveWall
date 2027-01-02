import AVFoundation
import AppKit

// layerleak <video> <rounds>: what stays behind when players come and go, without LiveWall. Every way in a new window.
let file = URL(fileURLWithPath: CommandLine.arguments[1]), rounds = Int(CommandLine.arguments[2])!
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let window = NSWindow(contentRect: CGRect(x: 30, y: 120, width: 160, height: 90), styleMask: [.borderless], backing: .buffered, defer: false)
window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopWindow)) + 1); window.contentView!.wantsLayer = true; window.orderFrontRegardless()
func wait(_ seconds: Double) { RunLoop.main.run(until: Date().addingTimeInterval(seconds)) }
func leaks() -> String {
    let process = Process(); process.executableURL = URL(fileURLWithPath: "/usr/bin/leaks"); process.arguments = ["\(ProcessInfo.processInfo.processIdentifier)"]
    let pipe = Pipe(); process.standardOutput = pipe; process.standardError = FileHandle.nullDevice
    try! process.run(); let text = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self); process.waitUntilExit()
    let lines = text.split(separator: "\n"), total = lines.first { $0.contains("total leaked bytes") } ?? "no answer"
    var kinds: [String: Int] = [:]
    for line in lines { if let start = line.range(of: "ROOT LEAK: <") ?? line.range(of: "ROOT CYCLE: <") { kinds[String(line[start.upperBound...].prefix { $0 != " " }), default: 0] += 1 } }
    return "\(total) \(kinds.sorted { $0.value > $1.value }.prefix(4).map { "\($0.value) x \($0.key)" })"
}
func video(_ look: (AVQueuePlayer, CALayer) -> Void) {
    autoreleasepool {
        let player = AVQueuePlayer(); player.isMuted = true
        let looper = AVPlayerLooper(player: player, templateItem: AVPlayerItem(url: file))
        look(player, window.contentView!.layer!); player.play(); wait(0.4); player.pause()
        window.contentView!.layer!.sublayers?.forEach { ($0 as? AVPlayerLayer)?.player = nil; $0.removeFromSuperlayer() }
        looper.disableLooping(); player.removeAllItems(); wait(0.05)
    }
}
print("macOS \(ProcessInfo.processInfo.operatingSystemVersionString)"); fflush(stdout)
video { player, host in let layer = AVPlayerLayer(player: player); layer.frame = host.bounds; host.addSublayer(layer) }
wait(2); print("after one: \(leaks())"); fflush(stdout)
for _ in 0..<rounds { video { _, _ in } }
wait(2); print("\(rounds) players without a layer: \(leaks())"); fflush(stdout)
for _ in 0..<rounds { video { player, host in let layer = AVPlayerLayer(player: player); layer.frame = host.bounds; host.addSublayer(layer) } }
wait(2); print("\(rounds) players with a layer: \(leaks())"); fflush(stdout)
for _ in 0..<rounds { autoreleasepool { let layer = AVPlayerLayer(); layer.frame = window.contentView!.bounds; window.contentView!.layer!.addSublayer(layer); wait(0.1); layer.removeFromSuperlayer() } }
wait(2); print("\(rounds) layers without a player: \(leaks())")