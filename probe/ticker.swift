import AppKit
// ticker <seconds>: one small window in the corner that changes all the time, so that the screen is never still.
let app = NSApplication.shared; app.setActivationPolicy(.accessory); app.finishLaunching()
let window = NSWindow(contentRect: CGRect(x: 4, y: 4, width: 20, height: 20), styleMask: [.borderless], backing: .buffered, defer: false)
window.level = .floating; window.orderFrontRegardless(); var bright = false
Timer.scheduledTimer(withTimeInterval: 1 / 30, repeats: true) { _ in bright.toggle(); window.backgroundColor = bright ? .white : .gray; window.display() }
DispatchQueue.main.asyncAfter(deadline: .now() + Double(CommandLine.arguments[1])!) { exit(0) }
app.run()
