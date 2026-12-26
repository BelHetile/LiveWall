import AppKit
import CoreGraphics

setbuf(stdout, nil)
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()

func windows(_ options: CGWindowListOption) -> [[String: Any]] {
    return (CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]]) ?? []
}

func told(_ window: [String: Any]) -> String {
    let bounds = window[kCGWindowBounds as String] as? [String: Any] ?? [:]
    let value = { (key: CFString) -> Any in window[key as String] ?? "-" }
    return "#\(value(kCGWindowNumber)) \(value(kCGWindowOwnerName)) '\(value(kCGWindowName))' layer \(value(kCGWindowLayer)) alpha \(value(kCGWindowAlpha)) at \(bounds["X"] ?? 0),\(bounds["Y"] ?? 0) size \(bounds["Width"] ?? 0)x\(bounds["Height"] ?? 0)"
}

func pump(_ seconds: Double) {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        while let event = app.nextEvent(matching: .any, until: Date().addingTimeInterval(0.005), inMode: .default, dequeue: true) { app.sendEvent(event) }
    }
}

print("post access \(CGPreflightPostEventAccess()) listen \(CGPreflightListenEventAccess()) accessibility \(AXIsProcessTrusted()) screen \(CGPreflightScreenCaptureAccess())")
let screen = NSScreen.screens[0].frame
print("screen \(screen) visible \(NSScreen.screens[0].visibleFrame) scale \(NSScreen.screens[0].backingScaleFactor)")
print("== windows without desktop elements")
windows([.optionOnScreenOnly, .excludeDesktopElements]).forEach { print("  \(told($0))") }
print("== desktop elements")
let known = Set(windows([.optionOnScreenOnly, .excludeDesktopElements]).compactMap { $0[kCGWindowNumber as String] as? Int })
windows([.optionOnScreenOnly]).filter { !known.contains($0[kCGWindowNumber as String] as? Int ?? 0) }.forEach { print("  \(told($0))") }

func layer(_ number: Int) -> String {
    let found = (CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(number)) as? [[String: Any]])?.first
    return found.map(told) ?? "no window \(number)"
}

final class Catcher: NSView {
    override func mouseDown(with event: NSEvent) { print("  catcher: down at \(event.locationInWindow)") }
    override func mouseUp(with event: NSEvent) { print("  catcher: up at \(event.locationInWindow)") }
    override func mouseDragged(with event: NSEvent) { print("  catcher: dragged to \(event.locationInWindow)") }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { return true }
}

let monitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .leftMouseDragged]) { event in
    print("  monitor: \(event.type.rawValue) window \(event.windowNumber) at \(NSEvent.mouseLocation) under \(event.cgEvent?.getIntegerValueField(.mouseEventWindowUnderMousePointer) ?? -1) handled by \(event.cgEvent?.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent) ?? -1)")
}
print("monitor installed \(monitor != nil)")

let source = CGEventSource(stateID: .hidSystemState)
func send(_ type: CGEventType, _ point: CGPoint) {
    CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
    pump(0.08)
}

func tryAt(_ name: String, _ point: CGPoint) {
    let place = NSPoint(x: point.x, y: screen.height - point.y)
    print("== \(name) \(point)")
    send(.mouseMoved, point)
    print("  pointer \(CGEvent(source: nil)?.location ?? .zero), hit \(layer(NSWindow.windowNumber(at: place, belowWindowWithWindowNumber: 0)))")
    send(.leftMouseDown, point)
    print("  down: combined \(CGEventSource.buttonState(.combinedSessionState, button: .left)) hid \(CGEventSource.buttonState(.hidSystemState, button: .left)) pressed \(NSEvent.pressedMouseButtons)")
    send(.leftMouseDragged, CGPoint(x: point.x + 30, y: point.y + 20))
    send(.leftMouseUp, CGPoint(x: point.x + 30, y: point.y + 20))
    print("  up: combined \(CGEventSource.buttonState(.combinedSessionState, button: .left))")
}

let middle = CGPoint(x: screen.width * 0.3, y: screen.height * 0.5)
tryAt("empty desktop", middle)

let level = Int(CGWindowLevelForKey(.desktopIconWindow)) + 1
let panel = NSPanel(contentRect: NSRect(x: middle.x - 60, y: screen.height - middle.y - 60, width: 120, height: 120), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
panel.level = NSWindow.Level(rawValue: level)
panel.collectionBehavior = [.canJoinAllSpaces, .stationary, .ignoresCycle]
panel.isOpaque = false
panel.backgroundColor = .clear
panel.hasShadow = false
panel.contentView = Catcher(frame: NSRect(x: 0, y: 0, width: 120, height: 120))
panel.ignoresMouseEvents = false
panel.orderFrontRegardless()
pump(0.3)
let front = NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "-"
tryAt("transparent catcher above the icons", middle)
print("  front app before \(front) after \(NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "-")")
panel.ignoresMouseEvents = true
pump(0.2)
tryAt("the same catcher let through", middle)