import Foundation

// switch: to the login window, as "Login Window..." in the menu of fast user switching.
let library = dlopen("/System/Library/PrivateFrameworks/login.framework/Versions/Current/login", RTLD_LAZY)
guard library != nil, let found = dlsym(library, CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "SACSwitchToLoginWindow") else { print("no such function"); exit(1) }
typealias Call = @convention(c) () -> Int32
print("answer \(unsafeBitCast(found, to: Call.self)())")