import AppKit
import WebKit
#if CAPTURE
import ScreenCaptureKit
#endif

// What WebKit does in a window of the desktop: access to files, frames, pictures, moves between windows, pauses.
let environment = ProcessInfo.processInfo.environment
let folder = URL(fileURLWithPath: environment["OUT"] ?? ".")
let place = URL(fileURLWithPath: environment["PAGE"] ?? ".")
let shim = (try? String(contentsOfFile: environment["SHIM"] ?? "", encoding: .utf8)) ?? ""
let journal = FileHandle(forWritingAtPath: folder.appendingPathComponent("web.txt").path)!

func say(_ text: String) { journal.write((text + "\n").data(using: .utf8)!) }

final class Listener: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
    var finished: (() -> Void)?
    func end(_ text: String) { say(text); finished?(); finished = nil }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { end("did finish") }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { end("did fail \(error)") }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) { end("did fail early \(error)") }
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { say("the web process died") }
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) { say("told \(message.body)") }
}

@MainActor func wall(_ frame: NSRect) -> (NSWindow, NSView) {
    let window = NSWindow(contentRect: frame, styleMask: .borderless, backing: .buffered, defer: false)
    window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopIconWindow)) - 1)
    window.collectionBehavior = [.stationary, .ignoresCycle, .fullScreenAuxiliary]
    window.ignoresMouseEvents = true
    window.hasShadow = false
    window.isOpaque = true
    window.backgroundColor = .black
    window.canHide = false
    window.isReleasedWhenClosed = false
    let content = NSView(frame: NSRect(origin: .zero, size: frame.size))
    content.wantsLayer = true
    window.contentView = content
    let host = NSView(frame: content.bounds)
    host.wantsLayer = true
    host.layerContentsRedrawPolicy = .never
    host.layer?.backgroundColor = NSColor.purple.cgColor
    content.addSubview(host)
    window.orderFrontRegardless()
    say("host layer \(host.layer != nil) inside \(host.layer?.superlayer === content.layer)")
    return (window, host)
}

@MainActor func rest(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000)) }

@MainActor func ask(_ web: WKWebView, _ script: String) async -> String {
    return await withCheckedContinuation { done in
        web.evaluateJavaScript(script) { value, error in
            if let error { done.resume(returning: "error \(error)") } else { done.resume(returning: "\(value ?? "nothing")") }
        }
    }
}

@MainActor func rate(_ web: WKWebView, _ name: String, _ seconds: Double = 1) async {
    let script = "facts.frames + ' ' + facts.timers + ' ' + facts.film"
    let before = await ask(web, script)
    await rest(seconds)
    let after = await ask(web, script)
    say("\(name): frames, timers, film: \(before) -> \(after) in \(seconds) s")
}

func save(_ image: NSImage, _ name: String) {
    guard let tiff = image.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff), let png = bitmap.representation(using: .png, properties: [:]) else { return }
    try? png.write(to: folder.appendingPathComponent(name + ".png"))
}

@MainActor func snap(_ web: WKWebView, _ name: String) async {
    let start = Date()
    let settings = WKSnapshotConfiguration()
    settings.afterScreenUpdates = false
    let image: NSImage? = await withCheckedContinuation { done in
        web.takeSnapshot(with: settings) { image, error in
            if let error { say("snapshot \(name): \(error)") }
            done.resume(returning: image)
        }
    }
    guard let image else { return }
    say("snapshot \(name): \(image.size) in \(Date().timeIntervalSince(start)) s")
    save(image, name)
}

typealias Shoot = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?

@MainActor func shoot(_ window: NSWindow, _ name: String) {
    guard let address = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else { say("no CGWindowListCreateImage"); return }
    let start = Date()
    let work = unsafeBitCast(address, to: Shoot.self)
    guard let image = work(.null, 8, UInt32(window.windowNumber), 1)?.takeRetainedValue() else { say("window shot \(name): nothing"); return }
    say("window shot \(name): \(image.width)x\(image.height) in \(Date().timeIntervalSince(start)) s")
    save(NSImage(cgImage: image, size: .zero), name)
}

#if CAPTURE
@MainActor func capture(_ window: NSWindow, _ name: String) async {
    let start = Date()
    do {
        let content = try await SCShareableContent.currentProcess
        guard let found = content.windows.first(where: { $0.windowID == CGWindowID(window.windowNumber) }) else {
            say("capture \(name): not among \(content.windows.map { $0.windowID })")
            return
        }
        let settings = SCStreamConfiguration()
        settings.width = Int(window.frame.width)
        settings.height = Int(window.frame.height)
        settings.showsCursor = false
        let image = try await SCScreenshotManager.captureImage(contentFilter: SCContentFilter(desktopIndependentWindow: found), configuration: settings)
        say("capture \(name): \(image.width)x\(image.height) in \(Date().timeIntervalSince(start)) s")
        save(NSImage(cgImage: image, size: .zero), name)
    } catch {
        say("capture \(name): \(error)")
    }
}
#else
@MainActor func capture(_ window: NSWindow, _ name: String) async { say("capture \(name): not built") }
#endif

func spent() -> Double {
    var usage = rusage()
    getrusage(RUSAGE_SELF, &usage)
    let user = Double(usage.ru_utime.tv_sec) + Double(usage.ru_utime.tv_usec) / 1e6
    let system = Double(usage.ru_stime.tv_sec) + Double(usage.ru_stime.tv_usec) / 1e6
    return user + system
}

func processes(_ name: String) {
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/bin/ps")
    task.arguments = ["-Ao", "pid,rss,%cpu,time,comm"]
    let pipe = Pipe()
    task.standardOutput = pipe
    try? task.run()
    let text = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    task.waitUntilExit()
    for line in text.split(separator: "\n") where line.contains("com.apple.WebKit") { say("\(name): \(line)") }
}

@MainActor func meet(_ name: String) async {
    say("MEET \(name)")
    let answer = folder.appendingPathComponent("go-\(name)").path
    for _ in 0..<80 {
        if FileManager.default.fileExists(atPath: answer) { return }
        await rest(0.1)
    }
}

@MainActor func run() async {
    let screen = NSScreen.screens[0].frame
    say("os \(ProcessInfo.processInfo.operatingSystemVersionString) screen \(screen) x\(NSScreen.screens[0].backingScaleFactor) shim \(shim.count)")
    let listener = Listener()
    let (first, hostA) = wall(screen)
    let settings = WKWebViewConfiguration()
    settings.mediaTypesRequiringUserActionForPlayback = []
    settings.websiteDataStore = WKWebsiteDataStore(forIdentifier: UUID(uuidString: "6D4F4A6E-6D1B-4E0C-9E43-0D7C0E5C1A11")!)
    settings.userContentController.addUserScript(WKUserScript(source: shim, injectionTime: .atDocumentStart, forMainFrameOnly: true))
    settings.userContentController.add(listener, name: "livewall")
    if settings.preferences.responds(to: Selector(("_setAllowFileAccessFromFileURLs:"))) {
        settings.preferences.setValue(true, forKey: "allowFileAccessFromFileURLs")
        say("file access is allowed")
    }
    if settings.responds(to: Selector(("_setAllowUniversalAccessFromFileURLs:"))) {
        settings.setValue(true, forKey: "allowUniversalAccessFromFileURLs")
        say("universal access is allowed")
    }
    for name in ["_setMediaDataLoadsAutomatically:", "_setAllowsMediaPlaybackWhenHidden:"] { say("\(name) \(settings.responds(to: Selector((name))))") }
    let web = WKWebView(frame: hostA.bounds, configuration: settings)
    web.autoresizingMask = [.width, .height]
    web.navigationDelegate = listener
    web.alphaValue = 0
    hostA.addSubview(web)
    let start = Date()
    await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
        listener.finished = { done.resume() }
        web.loadFileURL(place.appendingPathComponent("index.html"), allowingReadAccessTo: place)
    }
    say("loaded in \(Date().timeIntervalSince(start)) s")
    let greeting = await ask(web, "__livewall.start({ users: { speed: { value: 1 } }, folders: {}, fps: 30, loudness: 0, paused: false }); 'started'")
    say(greeting)
    await rate(web, "clear")
    await snap(web, "web-clear")
    web.alphaValue = 1
    await rate(web, "shown", 2)
    let facts = await ask(web, "JSON.stringify(facts)")
    say("facts \(facts)")
    await snap(web, "web-snapshot")
    await capture(first, "web-capture")
    shoot(first, "web-window")
    await meet("shown")

    let levels = (0..<128).map { "\(Double($0 % 64) / 64)" }.joined(separator: ",")
    let before = spent()
    for _ in 0..<90 {
        web.evaluateJavaScript("__livewall.hear([\(levels)])", completionHandler: nil)
        await rest(0.0333)
    }
    say("sound for 3 s took \(spent() - before) s of this process")
    for script in ["move\", 60, 320", "down\", 60, 320", "up\", 60, 320", "move\", 400, 400"] { _ = await ask(web, "__livewall.point(\"\(script)); 1") }
    let heard = await ask(web, "JSON.stringify([facts.heard, facts.levels, facts.events, facts.said, facts.errors])")
    say("heard \(heard)")
    processes("running")

    web.isHidden = true
    await rate(web, "hidden", 3)
    web.isHidden = false
    await rate(web, "back")
    web.setAllMediaPlaybackSuspended(true, completionHandler: nil)
    _ = await ask(web, "__livewall.pause(true); 1")
    await rate(web, "paused by the script")
    web.setAllMediaPlaybackSuspended(false, completionHandler: nil)
    _ = await ask(web, "__livewall.pause(false); 1")
    await rate(web, "going on")

    let (second, hostB) = wall(screen)
    await rest(1)
    say("the second window hides the first: \(!first.occlusionState.contains(.visible))")
    await rate(web, "covered by another desktop", 2)
    let moved = Date()
    hostB.addSubview(web)
    web.frame = hostB.bounds
    let count = await ask(web, "facts.frames")
    for _ in 0..<40 {
        let now = await ask(web, "facts.frames")
        if now != count { break }
        await rest(0.02)
    }
    say("drawing again \(Date().timeIntervalSince(moved)) s after the move")
    await capture(second, "web-moved")
    await capture(first, "web-left")
    await rate(web, "after the move")
    await meet("moved")

    let cover = NSWindow(contentRect: screen, styleMask: .borderless, backing: .buffered, defer: false)
    cover.backgroundColor = .darkGray
    cover.isReleasedWhenClosed = false
    cover.orderFrontRegardless()
    await rest(1)
    say("covered: \(!second.occlusionState.contains(.visible))")
    await rate(web, "covered by an app", 3)
    await snap(web, "web-covered")
    cover.orderOut(nil)
    await rate(web, "uncovered")
    let looks = await ask(web, "JSON.stringify([facts.looks, facts.said, facts.errors])")
    say("looks \(looks)")
    web.removeFromSuperview()
    processes("still there")
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
DispatchQueue.main.asyncAfter(deadline: .now() + 100) { say("took too long"); exit(1) }
Task { @MainActor in
    await run()
    say("done")
    exit(0)
}
app.run()
