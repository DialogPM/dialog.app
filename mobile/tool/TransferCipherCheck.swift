// Holds the iPhone's record cipher for direct file transfers (ios/Runner/TransferCipher.swift) to
// the format of the desktop's (crates/chat-core/src/transfer_crypto.rs, test `known_answer`) and
// of the Android app's (TransferCipherCheck.java). The cipher needs nothing of iOS, so this runs
// on the Mac:
//
//   cd mobile && swiftc -parse-as-library ios/Runner/TransferCipher.swift tool/TransferCipherCheck.swift -o /tmp/transfer-cipher-check && /tmp/transfer-cipher-check

import CryptoKit
import Foundation

@main
struct TransferCipherCheck {
  static let id = "ee866c10-dc2d-4b84-bb56-8e6599eab4d5"
  static let known = "070707070707070707070707670fca300023f790afef76e3f47180e9c032fe15ed8524452e47e203738a86c0f14e147e982a"

  static func hex(_ d: Data) -> String { d.map { String(format: "%02x", $0) }.joined() }

  static func unhex(_ s: String) -> Data {
    var out = Data()
    var i = s.startIndex
    while i < s.endIndex {
      let j = s.index(i, offsetBy: 2)
      out.append(UInt8(s[i..<j], radix: 16)!)
      i = j
    }
    return out
  }

  static func sha(_ d: Data) -> String { hex(Data(SHA256.hash(data: d))) }

  static func check(_ ok: Bool, _ what: String) {
    if !ok {
      print("TransferCipher: FAILED: \(what)")
      exit(1)
    }
  }

  static func cipher(_ key: Data, _ id: String, _ index: Int) -> TransferCipher { TransferCipher(key: key, transferId: id, index: index)! }

  static func main() throws {
    let key = Data((0..<32).map { UInt8($0) })
    let nonce = Data(repeating: 7, count: 12)
    let plain = Data("hello, direct transfer".utf8)

    // The record the desktop makes, byte for byte, and its fingerprint.
    let tx = cipher(key, id, 3)
    tx.absorb(Data("before".utf8))
    let out = try tx.sealWith(nonce: nonce, plain)
    check(out.count == plain.count + TransferCipher.overhead, "record length")
    check(hex(out) == known, "known record: \(hex(out))")
    check(tx.fingerprint() == sha(Data("beforehello, direct transfer".utf8)), "fingerprint")
    let rx = cipher(key, id, 3)
    rx.absorb(Data("before".utf8))
    check(rx.open(unhex(known)) == plain, "opens the desktop's record")

    // Files of sizes around a record go through whole.
    let p = TransferCipher.plain
    for size in [0, 1, p - 1, p, p + 1, 3 * p + 17] {
      let file = Data((0..<size).map { UInt8(truncatingIfNeeded: $0 * 31 + ($0 >> 9)) })
      let a = cipher(key, id, 2), b = cipher(key, id, 2)
      let sealed = try a.seal(file)
      check(sealed.count == size + TransferCipher.overhead * ((size + p - 1) / p), "sealed length \(size)")
      check(b.open(sealed) == file, "round trip \(size)")
      check(b.position == Int64(size) && b.fingerprint() == sha(file) && a.fingerprint() == sha(file), "fingerprint \(size)")
    }

    // A slice of a larger buffer (its indices do not start at 0) is sealed and opened the same.
    let padded = Data(repeating: 9, count: 5) + Data("slice".utf8)
    let s1 = cipher(key, id, 4), s2 = cipher(key, id, 4)
    let sealedSlice = Data(repeating: 1, count: 3) + (try s1.seal(padded[5...]))
    check(s2.open(sealedSlice[3...]) == Data("slice".utf8), "slices")

    // A record is only good in its place.
    let two = Data(count: 2 * p)
    let sealed = try cipher(key, id, 1).seal(two)
    let first = sealed.subdata(in: 0..<TransferCipher.record), second = sealed.subdata(in: TransferCipher.record..<sealed.count)
    let r = cipher(key, id, 1)
    check(r.open(second) == nil && r.position == 0, "out of order")
    check(r.open(first) != nil, "in order")
    let at = r.fingerprint()
    check(r.open(first) == nil && r.fingerprint() == at && r.position == Int64(p), "a record twice")
    check(r.open(second) != nil, "the next one")
    check(cipher(key, id, 0).open(first) == nil, "another file")
    check(cipher(key, "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d", 1).open(first) == nil, "another transfer")
    check(cipher(Data(count: 32), id, 1).open(first) == nil, "another key")
    var bad = first
    bad[100] ^= 1
    check(cipher(key, id, 1).open(bad) == nil, "a changed byte")
    check(cipher(key, id, 1).open(first.subdata(in: 0..<(TransferCipher.record - 1))) == nil, "a cut record")
    check(cipher(key, id, 1).open(first.subdata(in: 0..<TransferCipher.overhead)) == nil, "an empty record")
    check(TransferCipher(key: Data(count: 31), transferId: id, index: 1) == nil, "a short key")
    print("TransferCipher: ok")
  }
}
