import CoreGraphics
import Foundation

// mouse <x> <y> <to x> <to y>, fractions of the screen counted from its top left corner: hover, press, drag, release.
let numbers = CommandLine.arguments.dropFirst().compactMap(Double.init)
let screen = CGDisplayBounds(CGMainDisplayID())
let place = { (x: Double, y: Double) in CGPoint(x: screen.width * x, y: screen.height * y) }
let source = CGEventSource(stateID: .hidSystemState)
func send(_ type: CGEventType, _ point: CGPoint, _ wait: useconds_t) {
    CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(wait)
}
let (start, end) = (place(numbers[0], numbers[1]), place(numbers[2], numbers[3]))
send(.mouseMoved, CGPoint(x: start.x - 40, y: start.y), 100_000)
send(.mouseMoved, start, 600_000)
send(.leftMouseDown, start, 150_000)
for step in 1...12 {
    let part = Double(step) / 12
    send(.leftMouseDragged, CGPoint(x: start.x + (end.x - start.x) * part, y: start.y + (end.y - start.y) * part), 50_000)
}
send(.leftMouseUp, end, 400_000)
print("dragged \(start) to \(end) on \(screen)")