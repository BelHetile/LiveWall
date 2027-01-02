import AppKit

// torn: what happens when a control goes away while the mouse is held on it. Run it with NSZombieEnabled=YES and MallocScribble=1.
setvbuf(stdout, nil, _IOLBF, 0)
final class Target: NSObject {
    var calls = 0
    @objc func act(_ sender: NSControl) { calls += 1; print("  action of", type(of: sender), "value", sender.doubleValue, "event", NSApp.currentEvent.map { $0.type.rawValue } ?? 0) }
}
final class Told: NSSlider { deinit { print("  the slider is gone") } }
final class ToldButton: NSButton { deinit { print("  the button is gone") } }
final class ToldSwitch: NSSwitch { deinit { print("  the switch is gone") } }
final class ToldField: NSTextField { deinit { print("  the field is gone") } }
final class ToldWell: NSColorWell { deinit { print("  the color well is gone") } }
final class ToldPop: NSPopUpButton { deinit { print("  the popup is gone") } }
final class ToldSegments: NSSegmentedControl { deinit { print("  the segments are gone") } }

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
let target = Target()
let window = NSWindow(contentRect: NSRect(x: 200, y: 200, width: 400, height: 200), styleMask: [.titled], backing: .buffered, defer: false)
window.isReleasedWhenClosed = false
window.orderFrontRegardless()

func send(_ type: NSEvent.EventType, _ x: CGFloat, _ y: CGFloat) {
    let event = NSEvent.mouseEvent(with: type, location: NSPoint(x: x, y: y), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: type == .leftMouseUp ? 0 : 1)!
    app.postEvent(event, atStart: false)
}
func at(_ seconds: Double, _ work: @escaping () -> Void) {
    let timer = Timer(timeInterval: seconds, repeats: false) { _ in autoreleasepool { work() } }
    RunLoop.main.add(timer, forMode: .common)
}
func pump(_ seconds: Double) {
    let end = Date().addingTimeInterval(seconds)
    while Date() < end {
        autoreleasepool {
            if let event = app.nextEvent(matching: .any, until: Date().addingTimeInterval(0.02), inMode: .default, dequeue: true) { app.sendEvent(event) }
        }
    }
}
func trial(_ name: String, _ make: () -> NSControl) {
    print(name)
    autoreleasepool {
        let control = make()
        control.frame = NSRect(x: 50, y: 80, width: 200, height: 30)
        control.target = target
        control.action = #selector(Target.act(_:))
        window.contentView!.addSubview(control)
    }
    pump(0.2)
    at(0.3) { print("  taken away"); for view in window.contentView!.subviews { view.removeFromSuperview() } }
    at(0.5) { send(.leftMouseDragged, 120, 95) }
    at(0.6) { send(.leftMouseDragged, 200, 95) }
    at(0.7) { send(.leftMouseUp, 200, 95) }
    at(0.9) { send(.leftMouseUp, 200, 95); app.abortModal() }
    send(.leftMouseDown, 100, 95)
    pump(1.5)
}
trial("slider") { let one = Told(frame: .zero); one.minValue = 0; one.maxValue = 10; one.isContinuous = true; return one }
trial("button") { ToldButton(title: "Press", target: nil, action: nil) }
trial("switch") { ToldSwitch(frame: .zero) }
trial("segments") { let one = ToldSegments(labels: ["a", "b"], trackingMode: .selectOne, target: nil, action: nil); return one }
trial("color well") { ToldWell(frame: .zero) }
trial("text field") { let one = ToldField(string: "some words to choose from"); return one }
print("all done, \(target.calls) actions")