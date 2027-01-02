import AppKit

// stillfade: whether a fade between two pictures that stand still can be seen, by the size and the level of the window and by what
// else happens on the screen. Looks at the screen, so it needs the permission.
typealias Shoot = @convention(c) (CGDirectDisplayID, CGRect) -> Unmanaged<CGImage>?
let shoot = unsafeBitCast(dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGDisplayCreateImageForRect")!, to: Shoot.self)
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
func wait(_ seconds: Double) { let end = Date().addingTimeInterval(seconds); while Date() < end { if let event = app.nextEvent(matching: .any, until: min(end, Date().addingTimeInterval(0.01)), inMode: .default, dequeue: true) { app.sendEvent(event) } } }
func quietly(_ work: () -> Void) { CATransaction.begin(); CATransaction.setDisableActions(true); work(); CATransaction.commit() }
let screen = CGDisplayBounds(CGMainDisplayID())
func color(_ spot: CGRect) -> String {
    guard let image = shoot(CGMainDisplayID(), spot)?.takeRetainedValue(), let data = image.dataProvider?.data, let bytes = CFDataGetBytePtr(data) else { return "no picture" }
    return "\(bytes[2] / 40).\(bytes[1] / 40).\(bytes[0] / 40)"
}
func solid(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> CGImage {
    let context = CGContext(data: nil, width: 4, height: 4, bitsPerComponent: 8, bytesPerRow: 16, space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.setFillColor(CGColor(srgbRed: r, green: g, blue: b, alpha: 1)); context.fill(CGRect(x: 0, y: 0, width: 4, height: 4)); return context.makeImage()!
}
func watch(_ spot: CGRect, _ seconds: Double) -> String {
    var last = "", changes: [String] = []; let start = Date()
    while Date().timeIntervalSince(start) < seconds {
        let now = color(spot); if now != last { changes.append(String(format: "%.2f:%@", Date().timeIntervalSince(start), now)); last = now }
        wait(0.005)
    }
    return changes.joined(separator: " ")
}
// Keeps one small window in the corner changing, so that the screen is never still.
var ticker: Timer?
func tick(_ on: Bool) {
    ticker?.invalidate(); ticker = nil
    guard on else { return }
    let window = NSWindow(contentRect: CGRect(x: 4, y: 4, width: 20, height: 20), styleMask: [.borderless], backing: .buffered, defer: false)
    window.level = .floating; window.isReleasedWhenClosed = false; window.orderFrontRegardless(); var bright = false
    ticker = Timer(timeInterval: 1 / 30, repeats: true) { _ in bright.toggle(); window.backgroundColor = bright ? .white : .gray; window.display() }
    RunLoop.main.add(ticker!, forMode: .common)
}
func one(_ what: String, full: Bool, below: Bool, busy: Bool, commit: Bool = false, settle: Double = 1) {
    let frame = full ? CGRect(origin: .zero, size: screen.size) : CGRect(x: 100, y: 200, width: 640, height: 400)
    let window = NSWindow(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) + (below ? -1 : 1)); window.backgroundColor = .black; window.isOpaque = true; window.isReleasedWhenClosed = false
    window.collectionBehavior = [.stationary, .ignoresCycle, .fullScreenAuxiliary]; window.ignoresMouseEvents = true; window.hasShadow = false; window.canHide = false
    let view = NSView(frame: CGRect(origin: .zero, size: frame.size)); view.wantsLayer = true; view.layer!.masksToBounds = true
    let container = NSView(frame: view.frame); container.wantsLayer = true; view.autoresizingMask = [.width, .height]; container.addSubview(view)
    window.contentView = container; window.orderFrontRegardless()
    let red = CALayer(), blue = CALayer(); red.frame = view.bounds; red.contents = solid(0.75, 0.125, 0.125); blue.frame = view.bounds; blue.contents = solid(0.0625, 0.1875, 0.375)
    quietly { view.layer!.addSublayer(red) }
    tick(busy); wait(settle)
    let spot = CGRect(x: frame.maxX - 60, y: screen.height - frame.minY - 100, width: 2, height: 2)
    let before = color(spot)
    quietly {
        view.layer!.addSublayer(blue); blue.zPosition = 1
        let fade = CABasicAnimation(keyPath: "opacity"); fade.duration = 1; fade.fillMode = .backwards; fade.fromValue = 0; fade.toValue = 1; blue.add(fade, forKey: nil)
    }
    var beat: Timer?
    if commit { beat = Timer(timeInterval: 1 / 30, repeats: true) { _ in quietly { red.opacity = red.opacity == 1 ? 0.999 : 1 } }; RunLoop.main.add(beat!, forMode: .common) }
    let seen = watch(spot, 1.6); beat?.invalidate()
    quietly { red.removeFromSuperlayer(); blue.zPosition = 0 }
    wait(0.2)
    print("\(what): before \(before); \(seen) | after \(color(spot))"); fflush(stdout)
    tick(false); window.orderOut(nil); window.contentView = nil; wait(0.1)
}
print(ProcessInfo.processInfo.operatingSystemVersionString)
for round in 1...2 {
    print("round \(round)")
    one("small, above the icons", full: false, below: false, busy: false)
    one("small, below the icons", full: false, below: true, busy: false)
    one("full, above the icons", full: true, below: false, busy: false)
    one("full, below the icons", full: true, below: true, busy: false)
    one("full, below the icons, after 4 s of rest", full: true, below: true, busy: false, settle: 4)
    one("full, below the icons, the screen is busy", full: true, below: true, busy: true)
    one("full, below the icons, a commit for every frame", full: true, below: true, busy: false, commit: true)
}
