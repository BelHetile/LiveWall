// Looks at and drives the windows of LiveWall through Accessibility. ax <command> [arguments], one command for a run.
import AppKit
import ApplicationServices

let args = Array(CommandLine.arguments.dropFirst())
let name = "io.github.belhetile.livewall"
guard AXIsProcessTrusted() else { print("no Accessibility permission"); exit(2) }
// A program outside of a bundle has no identifier: AX_PID names its process.
let named = ProcessInfo.processInfo.environment["AX_PID"].flatMap { pid_t($0) }.flatMap { NSRunningApplication(processIdentifier: $0) }
guard let app = named ?? NSRunningApplication.runningApplications(withBundleIdentifier: name).first else { print("LiveWall is not running"); exit(1) }
let root = AXUIElementCreateApplication(app.processIdentifier)
AXUIElementSetMessagingTimeout(root, 5)

func get(_ e: AXUIElement, _ what: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, what as CFString, &value) == .success ? value : nil
}
func text(_ e: AXUIElement, _ what: String) -> String {
    guard let value = get(e, what) else { return "" }
    if let value = value as? String { return value }
    if let value = value as? NSNumber { return value.stringValue }
    if let value = value as? NSAttributedString { return value.string }
    return ""
}
func list(_ e: AXUIElement, _ what: String = "AXChildren") -> [AXUIElement] { (get(e, what) as? [AXUIElement]) ?? [] }
func frame(_ e: AXUIElement) -> CGRect {
    var rect = CGRect.zero
    if let value = get(e, "AXPosition") { AXValueGetValue(value as! AXValue, .cgPoint, &rect.origin) }
    if let value = get(e, "AXSize") { AXValueGetValue(value as! AXValue, .cgSize, &rect.size) }
    return rect
}
func on(_ e: AXUIElement, _ what: String) -> Bool { (get(e, what) as? NSNumber)?.boolValue ?? false }
func line(_ e: AXUIElement) -> String {
    let rect = frame(e)
    var out = text(e, "AXRole").replacingOccurrences(of: "AX", with: "")
    for (mark, what) in [("", "AXTitle"), ("d:", "AXDescription"), ("v:", "AXValue"), ("h:", "AXHelp")] {
        let found = text(e, what)
        if !found.isEmpty { out += " \(mark)\"\(found.prefix(110).replacingOccurrences(of: "\n", with: "|"))\"" }
    }
    if get(e, "AXEnabled") != nil && !on(e, "AXEnabled") { out += " off" }
    if on(e, "AXFocused") { out += " focused" }
    if on(e, "AXSelected") { out += " selected" }
    return out + " [\(Int(rect.minX)),\(Int(rect.minY)) \(Int(rect.width))x\(Int(rect.height))]"
}
var visited = 0
func walk(_ e: AXUIElement, _ depth: Int, _ most: Int, _ visit: (AXUIElement, Int) -> Bool) -> Bool {
    visited += 1
    if visited > 6000 || depth > most { return false }
    if visit(e, depth) { return true }
    for kid in list(e) where walk(kid, depth + 1, most, visit) { return true }
    return false
}
func tops() -> [AXUIElement] {
    let windows = list(root, "AXWindows")
    return windows + list(root).filter { one in !windows.contains(where: { CFEqual($0, one) }) && text(one, "AXRole") != "AXMenuBar" } + list(root).filter { text($0, "AXRole") == "AXMenuBar" } + [get(root, "AXExtrasMenuBar")].compactMap { $0 as! AXUIElement? }
}
func names(_ e: AXUIElement) -> [String] { ["AXTitle", "AXDescription", "AXValue", "AXIdentifier", "AXHelp"].map { text(e, $0) }.filter { !$0.isEmpty } }
/// The n-th element with exactly this name, or else one whose name contains it. "Role:name" asks for a role, "#2" at the end for the second one.
func find(_ asked: String) -> AXUIElement? {
    var wanted = asked, role = "", number = 1
    if let mark = wanted.range(of: #"#\d+$"#, options: .regularExpression) { number = Int(wanted[mark].dropFirst())!; wanted.removeSubrange(mark) }
    if let colon = wanted.firstIndex(of: ":"), wanted[..<colon].allSatisfy({ $0.isLetter }) { role = "AX" + wanted[..<colon]; wanted = String(wanted[wanted.index(after: colon)...]) }
    for exact in [true, false] {
        var found: AXUIElement?, left = number
        for top in tops() {
            visited = 0
            let hit = walk(top, 0, 45) { e, _ in
                if !role.isEmpty && text(e, "AXRole") != role { return false }
                let known = names(e)
                guard wanted.isEmpty || (exact ? known.contains(wanted) : known.contains { $0.contains(wanted) }) else { return false }
                left -= 1
                if left == 0 { found = e; return true }
                return false
            }
            if hit { return found }
        }
    }
    return nil
}
let source = CGEventSource(stateID: .hidSystemState)
func mouse(_ type: CGEventType, _ point: CGPoint, _ clicks: Int64 = 1, _ button: CGMouseButton = .left) {
    let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: point, mouseButton: button)!
    event.setIntegerValueField(.mouseEventClickState, value: clicks); event.flags = []
    event.post(tap: .cghidEventTap); usleep(30_000)
}
func click(_ point: CGPoint, times: Int64 = 1, right: Bool = false) {
    mine(at: point)
    mouse(.mouseMoved, point); usleep(300_000)
    for time in 1...times {
        mouse(right ? .rightMouseDown : .leftMouseDown, point, time, right ? .right : .left)
        mouse(right ? .rightMouseUp : .leftMouseUp, point, time, right ? .right : .left)
    }
}
// Real keyboards press and release the modifiers too; without it macOS goes on with them, so the next click is a command-click.
let modifiers: [(CGEventFlags, CGKeyCode)] = [(.maskCommand, 55), (.maskShift, 56), (.maskAlternate, 58), (.maskControl, 59)]
func post(_ code: CGKeyCode, _ down: Bool, _ flags: CGEventFlags) {
    let event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)!
    event.flags = flags; event.post(tap: .cghidEventTap); usleep(20_000)
}
func key(_ code: CGKeyCode, _ flags: CGEventFlags) {
    var held: CGEventFlags = []
    for (flag, code) in modifiers where flags.contains(flag) { held.insert(flag); post(code, true, held) }
    post(code, true, flags); post(code, false, flags)
    for (flag, code) in modifiers.reversed() where flags.contains(flag) { held.remove(flag); post(code, false, held) }
}
func need(_ index: Int) -> AXUIElement {
    guard let found = find(args[index]) else { print("nothing named \(args[index])"); exit(1) }
    return found
}
// Keys and clicks must never reach anything else on this Mac.
let any = ProcessInfo.processInfo.environment["AX_ANY"] != nil
if let session = CGSessionCopyCurrentDictionary() as? [String: Any], session["CGSSessionScreenIsLocked"] as? Bool == true, ["click", "double", "right", "at", "drag", "path", "key", "type"].contains(args.first ?? "") { print("the screen is locked, nothing done"); exit(4) }
func mine() {
    let front = NSWorkspace.shared.frontmostApplication
    if any || front?.processIdentifier == app.processIdentifier { return }
    print("LiveWall is not in front (\(front?.localizedName ?? "nothing") is), nothing typed"); exit(3)
}
func mine(at point: CGPoint) {
    if any { return }
    let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    for one in list {
        guard let bounds = one[kCGWindowBounds as String] as? NSDictionary, let rect = CGRect(dictionaryRepresentation: bounds), rect.contains(point), (one[kCGWindowAlpha as String] as? Double ?? 1) > 0 else { continue }
        let owner = one[kCGWindowOwnerName as String] as? String ?? "", layer = one[kCGWindowLayer as String] as? Int ?? 0
        // The screenshot tool of macOS lies over the whole screen and lets clicks through.
        if layer > 1000 || owner == "Dock" && layer < 20 || ["Снимок экрана", "Screenshot", "screencaptureui"].contains(owner) { continue }
        if owner.contains("LiveWall") || one[kCGWindowOwnerPID as String] as? Int32 == app.processIdentifier || ["Window Server", "Пункт управления", "Control Center", "coreautha"].contains(owner) { return }
        print("\(owner) is at \(Int(point.x)),\(Int(point.y)), nothing clicked"); exit(3)
    }
    print("the desktop is at \(Int(point.x)),\(Int(point.y)), nothing clicked"); exit(3)
}
func center(_ e: AXUIElement) -> CGPoint { let rect = frame(e); return CGPoint(x: rect.midX, y: rect.midY) }

switch args.first ?? "" {
case "tree":
    let most = args.count > 1 ? Int(args[1]) ?? 45 : 45
    let wanted = args.count > 2 ? args[2] : ""
    for top in tops() where text(top, "AXRole") != "AXMenuBar" || wanted == "menu" {
        visited = 0
        _ = walk(top, 0, most) { e, depth in
            let shown = line(e)
            if wanted.isEmpty || wanted == "menu" || shown.contains(wanted) { print(String(repeating: " ", count: depth) + shown) }
            return false
        }
    }
case "say": print(line(need(1)))
case "has": print(find(args[1]).map(line) ?? "no \(args[1])")
case "press":
    let e = need(1)
    print(AXUIElementPerformAction(e, "AXPress" as CFString) == .success ? "pressed \(line(e))" : "cannot press \(line(e))")
case "show":
    let e = need(1)
    print(AXUIElementPerformAction(e, "AXShowMenu" as CFString) == .success ? "menu of \(line(e))" : "no menu of \(line(e))")
case "click": let e = need(1); click(center(e)); print("clicked \(line(e))")
case "double": let e = need(1); click(center(e), times: 2); print("double-clicked \(line(e))")
case "right": let e = need(1); click(center(e), right: true); print("right-clicked \(line(e))")
case "at": click(CGPoint(x: Double(args[1])!, y: Double(args[2])!)); print("clicked there")
case "drag":
    let from = center(need(1)), to = center(need(2))
    mine(at: from); mine(at: to)
    mouse(.mouseMoved, from); mouse(.leftMouseDown, from); usleep(200_000)
    for step in 1...30 { let t = CGFloat(step) / 30; mouse(.leftMouseDragged, CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)) }
    usleep(UInt32((args.count > 3 ? Double(args[3])! : 0.4) * 1_000_000)); mouse(.leftMouseUp, to); print("dragged")
case "path":
    // path x,y,rest x,y,rest ...: pressed at the first place, moved through the others with a rest in seconds at each, let go at the last.
    let stops = args.dropFirst().map { $0.split(separator: ",").map { Double($0)! } }
    var at = CGPoint(x: stops[0][0], y: stops[0][1])
    mine(at: at); mouse(.mouseMoved, at); mouse(.leftMouseDown, at); usleep(UInt32(stops[0][2] * 1_000_000))
    for stop in stops.dropFirst() {
        let from = at; at = CGPoint(x: stop[0], y: stop[1])
        for step in 1...20 { let t = CGFloat(step) / 20; mouse(.leftMouseDragged, CGPoint(x: from.x + (at.x - from.x) * t, y: from.y + (at.y - from.y) * t)) }
        usleep(UInt32(stop[2] * 1_000_000)); print("at \(Int(at.x)),\(Int(at.y))")
    }
    mouse(.leftMouseUp, at); print("let go")
case "move":
    let to = args.count > 2 ? CGPoint(x: Double(args[1])!, y: Double(args[2])!) : center(need(1))
    mine(at: to)
    for step in 1...5 { mouse(.mouseMoved, CGPoint(x: to.x + CGFloat(5 - step), y: to.y)) }
    print("the pointer is at \(Int(to.x)),\(Int(to.y))")
case "key":
    mine()
    var flags: CGEventFlags = []
    for one in args.dropFirst(2) { flags.insert(["cmd": .maskCommand, "shift": .maskShift, "opt": .maskAlternate, "ctrl": .maskControl][one]!) }
    key(CGKeyCode(args[1])!, flags); print("key \(args.dropFirst().joined(separator: " "))")
case "type":
    mine()
    for one in args[1].utf16 {
        for down in [true, false] {
            let event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)!
            event.flags = []; var unit = one; event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &unit); event.post(tap: .cghidEventTap); usleep(15_000)
        }
    }
    print("typed \(args[1])")
case "set":
    let e = need(1)
    print(AXUIElementSetAttributeValue(e, "AXValue" as CFString, args[2] as CFString) == .success ? "set" : "cannot set \(line(e))")
case "focus":
    guard let value = get(root, "AXFocusedUIElement") else { print("nothing focused"); break }
    print("focused: " + line(value as! AXUIElement))
case "raise": app.activate(); usleep(500_000); print(app.isActive ? "in front" : "not in front")
case "wait":
    let end = Date().addingTimeInterval(Double(args.count > 2 ? args[2] : "10")!)
    while Date() < end { if let found = find(args[1]) { print("there: \(line(found))"); exit(0) }; usleep(200_000) }
    print("never came: \(args[1])")
default: print("unknown command")
}
