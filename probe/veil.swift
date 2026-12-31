// Does a video or a web page draw its first frame in a window that cannot be seen yet?
import AVFoundation
import AppKit
import WebKit

func makeVideo(_ url: URL) {
    try? FileManager.default.removeItem(at: url)
    let writer = try! AVAssetWriter(outputURL: url, fileType: .mp4)
    let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
        AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 1920, AVVideoHeightKey: 1080,
    ])
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        kCVPixelBufferWidthKey as String: 1920, kCVPixelBufferHeightKey as String: 1080,
    ])
    writer.add(input)
    writer.startWriting()
    writer.startSession(atSourceTime: .zero)
    for index in 0..<90 {
        while !input.isReadyForMoreMediaData { usleep(1000) }
        var buffer: CVPixelBuffer?
        CVPixelBufferPoolCreatePixelBuffer(nil, adaptor.pixelBufferPool!, &buffer)
        CVPixelBufferLockBaseAddress(buffer!, [])
        memset(CVPixelBufferGetBaseAddress(buffer!)!, Int32(40 + index), CVPixelBufferGetDataSize(buffer!))
        CVPixelBufferUnlockBaseAddress(buffer!, [])
        adaptor.append(buffer!, withPresentationTime: CMTime(value: CMTimeValue(index), timescale: 30))
    }
    input.markAsFinished()
    let done = DispatchSemaphore(value: 0)
    writer.finishWriting { done.signal() }
    done.wait()
}

final class Heard: NSObject, WKScriptMessageHandler {
    var at: Date?
    var state = ""
    func userContentController(_ c: WKUserContentController, didReceive message: WKScriptMessage) {
        at = at ?? Date()
        state = "\(message.body)"
    }
}

func window(_ alpha: CGFloat) -> NSWindow {
    let window = NSWindow(contentRect: NSScreen.main!.frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) - 1)
    window.collectionBehavior = [.stationary, .ignoresCycle, .fullScreenAuxiliary]
    window.ignoresMouseEvents = true
    window.isReleasedWhenClosed = false
    window.backgroundColor = .black
    window.alphaValue = alpha
    let view = NSView(frame: NSRect(origin: .zero, size: window.frame.size))
    view.wantsLayer = true
    window.contentView = view
    return window
}

func spin(_ seconds: Double, until: () -> Bool = { false }) {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end && !until() {
        if let event = NSApp.nextEvent(matching: .any, until: Date().addingTimeInterval(0.005), inMode: .default, dequeue: true) {
            NSApp.sendEvent(event)
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
spin(0.5)
let movie = FileManager.default.temporaryDirectory.appendingPathComponent("veil.mp4")
makeVideo(movie)

for alpha in [1.0, 0.0, 0.004, 0.01, 1.0, 0.0] as [CGFloat] {
    let target = window(alpha)
    let player = AVQueuePlayer()
    player.isMuted = true
    player.automaticallyWaitsToMinimizeStalling = false
    let layer = AVPlayerLayer(player: player)
    layer.frame = target.contentView!.bounds
    target.contentView!.layer!.addSublayer(layer)
    let looper = AVPlayerLooper(player: player, templateItem: AVPlayerItem(asset: AVURLAsset(url: movie)))
    let began = Date()
    target.orderFrontRegardless()
    player.play()
    spin(3) { layer.isReadyForDisplay }
    let ready = layer.isReadyForDisplay ? String(format: "%.0f ms", Date().timeIntervalSince(began) * 1000) : "never"
    spin(1)
    print("video alpha \(alpha): first frame \(ready), visible \(target.occlusionState.contains(.visible)), time \(String(format: "%.2f", player.currentTime().seconds))")
    looper.disableLooping()
    player.removeAllItems()
    target.close()
    spin(0.3)
}

let page = """
<body style="background:#246"><script>
let n = 0; function f() { n += 1; if (n === 3) webkit.messageHandlers.lw.postMessage(document.visibilityState); requestAnimationFrame(f) }
requestAnimationFrame(f)</script></body>
"""
for alpha in [1.0, 0.0, 0.004, 0.01] as [CGFloat] {
    let target = window(alpha)
    let heard = Heard()
    let settings = WKWebViewConfiguration()
    settings.userContentController.add(heard, name: "lw")
    let web = WKWebView(frame: target.contentView!.bounds, configuration: settings)
    target.contentView!.addSubview(web)
    let began = Date()
    target.orderFrontRegardless()
    web.loadHTMLString(page, baseURL: nil)
    spin(4) { heard.at != nil }
    let drawn = heard.at.map { String(format: "%.0f ms", $0.timeIntervalSince(began) * 1000) } ?? "never"
    var frames = "?"
    web.evaluateJavaScript("String(n)") { value, _ in frames = "\(value ?? "?")" }
    spin(0.3)
    print("page alpha \(alpha): third frame \(drawn) (\(heard.state)), visible \(target.occlusionState.contains(.visible)), frames \(frames)")
    target.close()
    spin(0.3)
}
