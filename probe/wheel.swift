import CoreGraphics
import Foundation
let a = CommandLine.arguments.dropFirst().map { Double($0)! }
let source = CGEventSource(stateID: .hidSystemState)
let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: CGPoint(x: a[0], y: a[1]), mouseButton: .left)!; move.flags = []; move.post(tap: .cghidEventTap); usleep(300_000)
for _ in 0..<Int(abs(a[2])) { let e = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: a[2] > 0 ? 40 : -40, wheel2: 0, wheel3: 0)!; e.flags = []; e.post(tap: .cghidEventTap); usleep(15_000) }
