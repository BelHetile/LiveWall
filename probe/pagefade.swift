import AppKit
import WebKit

// pagefade: whether a page is seen while it fades in over the picture before it. The same layers as in LiveWall: a picture as a
// plain layer and a page in a view of its own, both in the view of the window. Looks at the screen, so it needs the permission.
typealias Shoot = @convention(c) (CGDirectDisplayID, CGRect) -> Unmanaged<CGImage>?
let shoot = unsafeBitCast(dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGDisplayCreateImageForRect")!, to: Shoot.self)
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
func wait(_ seconds: Double) { let end = Date().addingTimeInterval(seconds); while Date() < end { if let event = app.nextEvent(matching: .any, until: min(end, Date().addingTimeInterval(0.01)), inMode: .default, dequeue: true) { app.sendEvent(event) } } }
let begin = Date()
func say(_ text: String) { print(String(format: "%6.2f s: ", Date().timeIntervalSince(begin)) + text); fflush(stdout) }
func quietly(_ work: () -> Void) { CATransaction.begin(); CATransaction.setDisableActions(true); work(); CATransaction.commit() }
let size = CGSize(width: 640, height: 400), screen = CGDisplayBounds(CGMainDisplayID())
let place = CGPoint(x: 100, y: 200)
let spot = CGRect(x: place.x + 500, y: screen.height - place.y - 100, width: 2, height: 2)
func color() -> String {
    guard let image = shoot(CGMainDisplayID(), spot)?.takeRetainedValue(), let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { return "no picture" }
    return "\(bytes[2] / 40).\(bytes[1] / 40).\(bytes[0] / 40)"
}
func solid(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> CGImage {
    let context = CGContext(data: nil, width: 4, height: 4, bitsPerComponent: 8, bytesPerRow: 16, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.setFillColor(CGColor(srgbRed: r, green: g, blue: b, alpha: 1)); context.fill(CGRect(x: 0, y: 0, width: 4, height: 4)); return context.makeImage()!
}
func watch(_ seconds: Double) -> String {
    var last = "", changes: [String] = []; let start = Date()
    while Date().timeIntervalSince(start) < seconds {
        let now = color(); if now != last { changes.append(String(format: "%.2f:%@", Date().timeIntervalSince(start), now)); last = now }
        wait(0.005)
    }
    return changes.joined(separator: " ")
}
func one(_ what: String, page: Bool, lift: Bool = true, fade: Bool = true, out: Bool = false, clear: Bool = true, late: Bool = false, own: Bool = false) {
    let window = NSWindow(contentRect: CGRect(origin: place, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) + 1); window.backgroundColor = .black; window.isOpaque = true; window.isReleasedWhenClosed = false
    let view = NSView(frame: CGRect(origin: .zero, size: size)); view.wantsLayer = true; view.layer!.masksToBounds = true
    let container = NSView(frame: view.frame); container.wantsLayer = true; view.autoresizingMask = [.width, .height]; container.addSubview(view)
    window.contentView = container; window.orderFrontRegardless()
    let red = CALayer(); red.frame = view.bounds; red.contents = solid(0.75, 0.125, 0.125)
    quietly { view.layer!.addSublayer(red) }
    wait(0.5)
    let host = NSView(frame: view.bounds); host.wantsLayer = true; host.layerContentsRedrawPolicy = .never
    var web: WKWebView?
    func order() -> [String] { view.layer!.sublayers!.map { $0 === red ? "red" : $0 === host.layer ? "host" : "?" } }
    view.addSubview(host)
    if page {
        web = WKWebView(frame: host.bounds, configuration: WKWebViewConfiguration()); if clear { web!.alphaValue = 0 }; host.addSubview(web!)
        web!.loadHTMLString("<!doctype html><style>*{margin:0}html{background:#103060}body{height:100vh}</style><body></body>", baseURL: nil)
        wait(1.5)
    }
    let before = "\(color()) \(order())"
    quietly {
        if !late { host.layer!.contentsGravity = .resize; host.layer!.contents = solid(0.0625, 0.1875, 0.375); web?.alphaValue = 1 }
        let target = own ? web!.layer! : host.layer!
        if lift { target.zPosition = 1 }
        if fade {
            let fade = CABasicAnimation(keyPath: "opacity"); fade.duration = 1; fade.fillMode = .backwards; fade.fromValue = out ? 1 : 0; fade.toValue = out ? 0 : 1
            if out { red.zPosition = 2; red.opacity = 0; red.add(fade, forKey: nil) } else { target.add(fade, forKey: nil) }
        }
    }
    let seen = watch(0.5), middle = "z \(host.layer!.zPosition), opacity \(host.layer!.presentation()?.opacity ?? -1), animations \(host.layer!.animationKeys()?.count ?? 0), \(order())"
    let rest = watch(1.2)
    say("\(what): before \(before); \(seen) | \(middle) | \(rest)")
    quietly { red.removeFromSuperlayer(); host.layer!.zPosition = 0 }
    wait(0.3); say("   without the old one: \(color())")
    window.orderOut(nil); window.contentView = nil; wait(0.1)
}
say(ProcessInfo.processInfo.operatingSystemVersionString)
one("page as in LiveWall", page: true)
one("picture in a view", page: false)
one("page, no animation", page: true, fade: false)
one("page, no animation, not lifted", page: true, lift: false, fade: false)
one("page, not lifted", page: true, lift: false)
one("page never clear", page: true, clear: false)
one("the old one fades out", page: true, out: true)
one("the page itself fades in", page: true, own: true)
one("page as in LiveWall again", page: true)
say("end")
