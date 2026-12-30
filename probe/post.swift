import Foundation

// post <name>...: the notifications macOS sends when the screen is locked and unlocked, without locking it.
for name in CommandLine.arguments.dropFirst() {
    DistributedNotificationCenter.default().postNotificationName(.init(name), object: nil, userInfo: nil, deliverImmediately: true)
    RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.3))
}
