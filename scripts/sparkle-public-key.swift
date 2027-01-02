import CryptoKit
import Foundation

// Derive the public key from a modern Sparkle 32-byte seed. There is no
// Keychain access, on-disk key file, generation or printing of private material.
let input = FileHandle.standardInput.readData(ofLength: 4097)
guard let encoded = String(data: input, encoding: .utf8),
      let seed = Data(base64Encoded: encoded), seed.count == 32,
      seed.base64EncodedString() == encoded,
      let privateKey = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed) else {
    exit(1)
}
print(privateKey.publicKey.rawRepresentation.base64EncodedString())
