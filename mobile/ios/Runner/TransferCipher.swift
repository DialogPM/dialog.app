import CryptoKit
import Foundation

/// One file of a direct transfer on this side: seals or opens its records in order and keeps the
/// fingerprint of everything before `position`. The format, and why it is there, are those of the
/// desktop app (crates/chat-core/src/transfer_crypto.rs) and of the Android app
/// (TransferCipher.kt): a record is `nonce (12) || AES-256-GCM(file bytes) || tag (16)`, at most
/// `record` bytes, and what is authenticated with it says where it belongs (the transfer, the
/// file's index, the offset of its first byte). mobile/tool/TransferCipherCheck.swift holds this
/// to the same known record as the Rust side.
final class TransferCipher {
  static let record = 65_536
  private static let nonceLength = 12
  private static let tagLength = 16
  static let overhead = nonceLength + tagLength
  static let plain = record - overhead
  private static let label = Array("dialog-file-transfer-v1".utf8)

  private let key: SymmetricKey
  private let transfer: [UInt8]
  private let index: Int32
  private var digest = SHA256()

  /// Bytes of the file gone through so far.
  private(set) var position: Int64 = 0

  /// Nil unless the key is 32 bytes.
  init?(key: Data, transferId: String, index: Int) {
    guard key.count == 32, let index = Int32(exactly: index) else { return nil }
    self.key = SymmetricKey(data: key)
    self.transfer = Array(transferId.utf8)
    self.index = index
  }

  /// Fingerprint (hex) of the file up to `position`.
  func fingerprint() -> String {
    digest.finalize().map { String(format: "%02x", $0) }.joined()
  }

  /// Takes in bytes that are already on this side (the part before a continued transfer).
  func absorb(_ plain: Data) {
    digest.update(data: plain)
    position += Int64(plain.count)
  }

  /// Starts the file over.
  func reset() {
    digest = SHA256()
    position = 0
  }

  private func aad() -> Data {
    var out = Data(TransferCipher.label)
    out.append(0)
    out.append(contentsOf: transfer)
    withUnsafeBytes(of: index.bigEndian) { out.append(contentsOf: $0) }
    withUnsafeBytes(of: position.bigEndian) { out.append(contentsOf: $0) }
    return out
  }

  /// Seals the next bytes of the file as records.
  func seal(_ plain: Data) throws -> Data {
    let size = TransferCipher.plain
    var out = Data(capacity: plain.count + TransferCipher.overhead * ((plain.count + size - 1) / size))
    var from = plain.startIndex
    while from < plain.endIndex {
      let to = min(from + size, plain.endIndex)
      var nonce = Data(count: TransferCipher.nonceLength)
      let status = nonce.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, TransferCipher.nonceLength, $0.baseAddress!) }
      guard status == errSecSuccess else { throw CocoaError(.featureUnsupported) }
      out.append(try sealWith(nonce: nonce, plain.subdata(in: from..<to)))
      from = to
    }
    return out
  }

  /// One record under a given nonce (a fresh random one, except in the known-answer test).
  func sealWith(nonce: Data, _ chunk: Data) throws -> Data {
    let box = try AES.GCM.seal(chunk, using: key, nonce: AES.GCM.Nonce(data: nonce), authenticating: aad())
    absorb(chunk)
    var out = Data(capacity: chunk.count + TransferCipher.overhead)
    out.append(nonce)
    out.append(box.ciphertext)
    out.append(box.tag)
    return out
  }

  /// Opens whole records that follow each other (only the last may be short). Nil, changing
  /// nothing, when one of them is not the next record of this file under this key.
  func open(_ sealed: Data) -> Data? {
    let before = digest
    let start = position
    var out = Data(capacity: max(0, sealed.count))
    var from = sealed.startIndex
    do {
      while from < sealed.endIndex {
        let to = min(from + TransferCipher.record, sealed.endIndex)
        guard to - from > TransferCipher.overhead else { throw CocoaError(.fileReadCorruptFile) }
        let box = try AES.GCM.SealedBox(
          nonce: AES.GCM.Nonce(data: sealed.subdata(in: from..<(from + TransferCipher.nonceLength))),
          ciphertext: sealed.subdata(in: (from + TransferCipher.nonceLength)..<(to - TransferCipher.tagLength)),
          tag: sealed.subdata(in: (to - TransferCipher.tagLength)..<to))
        let chunk = try AES.GCM.open(box, using: key, authenticating: aad())
        absorb(chunk)
        out.append(chunk)
        from = to
      }
    } catch {
      digest = before
      position = start
      return nil
    }
    return out
  }
}
