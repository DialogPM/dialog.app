import Flutter
import UIKit
import UniformTypeIdentifiers

/// Disk side of direct file transfers on iOS (channel "dialog/transfers", Dart side:
/// mobile/lib/services/transfer_files.dart; the Android side is TransferFiles.kt). The bytes
/// travel over a WebRTC data channel in Dart.
///
/// Files can be far larger than the app's storage, so nothing is copied: a file to send is read
/// in place, where the system's file picker found it, and a received file is written straight
/// into the folder the user chose. A file being received is `<name>.part` and gets its name when
/// it is whole. Dart keeps which `.part` a transfer made (its name), and only that one is
/// continued, cut or removed; one that is merely there is never opened, not even for its length,
/// which the sender would be told: the transfer takes another name.
///
/// Dart never holds a file's bytes in the clear: what it gets to send and what it hands over to
/// be written are sealed records (TransferCipher), made and opened here with the transfer's key,
/// and each file's fingerprint is kept along the way.
///
/// What the pickers give lasts only while the app runs. To go on after a restart, each picked
/// item is also kept as a bookmark: Dart stores it (as `uri`) in the core's encrypted database
/// and hands it back to `restoreSources` / `restoreFolder`.
///
/// iOS runs an app in the background for a short while only, so a transfer goes on while the app
/// is open: the screen is kept awake meanwhile, and a transfer cut by the app going away goes on
/// from what is on disk when the app is opened again.
final class TransferFiles: NSObject, UIDocumentPickerDelegate {
  static let shared = TransferFiles()

  /// File bytes sealed by one read: 16 records, about 1 MiB.
  private static let readBlock = 16 * TransferCipher.plain
  private static let part = ".part"
  private static let bookmarkPrefix = "bookmark:"

  private struct Failure: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
  }

  private final class Source {
    let url: URL
    let size: Int64
    var handle: FileHandle?
    var cipher: TransferCipher?
    init(url: URL, size: Int64) {
      self.url = url
      self.size = size
    }
  }

  private final class Incoming {
    let folder: URL
    let url: URL
    let name: String
    let size: Int64
    let handle: FileHandle
    let cipher: TransferCipher
    var written: Int64
    init(folder: URL, url: URL, name: String, size: Int64, handle: FileHandle, cipher: TransferCipher, written: Int64) {
      self.folder = folder
      self.url = url
      self.name = name
      self.size = size
      self.handle = handle
      self.cipher = cipher
      self.written = written
    }
  }

  /// Everything on disk happens here, one thing at a time; so does every use of the tables below.
  private let io = DispatchQueue(label: "pm.dialog.chat.transfers")
  private var sources = [String: Source]()
  private var folders = [String: URL]()
  private var incoming = [String: Incoming]()
  // Main thread only.
  private var pending: (result: FlutterResult, folder: Bool)?
  private var running = false
  private var backgroundTask = UIBackgroundTaskIdentifier.invalid

  func attach(_ messenger: FlutterBinaryMessenger) {
    FlutterMethodChannel(name: "dialog/transfers", binaryMessenger: messenger).setMethodCallHandler(handle)
    NotificationCenter.default.addObserver(self, selector: #selector(foreground), name: UIApplication.willEnterForegroundNotification, object: nil)
  }

  private func id() -> String { UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased() }

  // MARK: - names

  /// A received name as a plain file name (the rules of transfers.rs and TransferFiles.kt).
  static func cleanName(_ name: String) -> String {
    let base = name.split(omittingEmptySubsequences: false, whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? ""
    var cleaned = String(base.unicodeScalars.map { s -> Character in
      let control = s.value < 0x20 || (0x7F...0x9F).contains(s.value)
      return control || "/\\:*?\"<>|".unicodeScalars.contains(s) ? "_" : Character(s)
    }.prefix(200)).trimmingCharacters(in: .whitespacesAndNewlines)
    while cleaned.hasSuffix(".") { cleaned.removeLast() }
    if cleaned.isEmpty || cleaned == "." || cleaned == ".." { return "file" }
    return cleaned.hasSuffix(part) ? cleaned + "_" : cleaned
  }

  /// `name`, or `name (1)`, `name (2)`... when taken.
  static func freeName(_ name: String, taken: Set<String>) -> String {
    if !taken.contains(name) { return name }
    var stem = name, ext = ""
    if let dot = name.lastIndex(of: "."), dot != name.startIndex {
      stem = String(name[..<dot])
      ext = String(name[dot...])
    }
    for n in 1..<10_000 {
      let candidate = "\(stem) (\(n))\(ext)"
      if !taken.contains(candidate) { return candidate }
    }
    return name
  }

  // MARK: - the channel

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    func string(_ name: String) -> String { args[name] as? String ?? "" }
    func number(_ name: String) -> Int64 { (args[name] as? NSNumber)?.int64Value ?? 0 }
    switch call.method {
    case "pickSources": pick(result, folder: false)
    case "pickFolder": pick(result, folder: true)
    case "forget":
      background(result) {
        for sourceId in args["ids"] as? [String] ?? [] {
          guard let source = self.sources.removeValue(forKey: sourceId) else { continue }
          try? source.handle?.close()
          source.url.stopAccessingSecurityScopedResource()
        }
        return nil
      }
    case "forgetFolder":
      background(result) {
        self.folders.removeValue(forKey: string("folder"))?.stopAccessingSecurityScopedResource()
        return nil
      }
    case "restoreSources":
      background(result) { self.restoreSources(args["sources"] as? [[String: Any]] ?? []) }
    case "restoreFolder":
      background(result) { self.restoreFolder(string("uri")) }
    case "sealBegin":
      background(result) {
        try self.sealBegin(string("id"), key: try self.key(args), transfer: string("transfer"), index: Int(number("index")), offset: number("offset"))
      }
    case "sealNext":
      background(result) { FlutterStandardTypedData(bytes: try self.sealNext(string("id"))) }
    case "sealEnd":
      background(result) { try self.sealEnd(string("id")) }
    case "begin":
      background(result) {
        try self.begin(string("folder"), rawName: string("name"), size: number("size"), made: args["made"] as? String, key: try self.key(args), transfer: string("transfer"), index: Int(number("index")))
      }
    case "write":
      background(result) { NSNumber(value: try self.write(string("file"), (args["bytes"] as? FlutterStandardTypedData)?.data ?? Data())) }
    case "restart":
      background(result) {
        try self.restart(string("file"))
        return nil
      }
    case "finish":
      background(result) { try self.finish(string("file"), hash: string("hash")) }
    case "close":
      background(result) {
        self.closeIncoming(string("file"), discard: args["discard"] as? Bool ?? false)
        return nil
      }
    case "startService":
      setRunning(true)
      result(nil)
    case "stopService":
      setRunning(false)
      result(nil)
    default: result(FlutterMethodNotImplemented)
    }
  }

  /// The transfer's key (base64 of 32 bytes), as the core gave it to Dart.
  private func key(_ args: [String: Any]) throws -> Data {
    guard let key = Data(base64Encoded: args["key"] as? String ?? "", options: .ignoreUnknownCharacters), key.count == 32 else {
      throw Failure("no key for this transfer")
    }
    return key
  }

  private func background(_ result: @escaping FlutterResult, _ work: @escaping () throws -> Any?) {
    io.async {
      do {
        let value = try work()
        DispatchQueue.main.async { result(value) }
      } catch {
        NSLog("TransferFiles: operation failed: %@", error.localizedDescription)
        DispatchQueue.main.async { result(FlutterError(code: "io", message: error.localizedDescription, details: nil)) }
      }
    }
  }

  // MARK: - while a transfer runs

  /// The screen stays awake while a transfer runs, and iOS is asked for the little time it
  /// gives an app that leaves the screen (enough to end a small transfer or to say goodbye).
  private func setRunning(_ on: Bool) {
    running = on
    UIApplication.shared.isIdleTimerDisabled = on
    if on { askForTime() } else { endTime() }
  }

  private func askForTime() {
    guard backgroundTask == .invalid else { return }
    backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "dialog-transfer") { [weak self] in self?.endTime() }
  }

  private func endTime() {
    guard backgroundTask != .invalid else { return }
    UIApplication.shared.endBackgroundTask(backgroundTask)
    backgroundTask = .invalid
  }

  @objc private func foreground() {
    if running { askForTime() }
  }

  // MARK: - the pickers

  private func presenter() -> UIViewController? {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    let window = scenes.flatMap { $0.windows }.first { $0.isKeyWindow } ?? scenes.flatMap { $0.windows }.first
    var top = window?.rootViewController
    while let next = top?.presentedViewController { top = next }
    return top
  }

  private func pick(_ result: @escaping FlutterResult, folder: Bool) {
    if pending != nil { return result(FlutterError(code: "busy", message: "a picker is already open", details: nil)) }
    guard let presenter = presenter() else { return result(FlutterError(code: "io", message: "nothing to show the picker on", details: nil)) }
    let picker = UIDocumentPickerViewController(forOpeningContentTypes: [folder ? UTType.folder : UTType.item], asCopy: false)
    picker.allowsMultipleSelection = !folder
    picker.delegate = self
    pending = (result, folder)
    presenter.present(picker, animated: true)
  }

  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
    guard let asked = pending else { return }
    pending = nil
    asked.result(asked.folder ? nil : [Any]())
  }

  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
    guard let asked = pending else { return }
    pending = nil
    if asked.folder {
      guard let url = urls.first else { return asked.result(nil) }
      background(asked.result) {
        _ = url.startAccessingSecurityScopedResource()
        guard let address = self.bookmark(url) else {
          url.stopAccessingSecurityScopedResource()
          throw Failure("the folder cannot be kept")
        }
        let token = "transfer-folder:\(self.id())"
        self.folders[token] = url
        return ["token": token, "name": url.lastPathComponent, "uri": address]
      }
      return
    }
    background(asked.result) {
      var out = [[String: Any]]()
      for url in urls {
        _ = url.startAccessingSecurityScopedResource()
        // Without a known size (or for a folder) the item cannot be offered.
        guard let size = self.fileSize(url), let address = self.bookmark(url) else {
          url.stopAccessingSecurityScopedResource()
          continue
        }
        let sourceId = self.id()
        self.sources[sourceId] = Source(url: url, size: size)
        out.append(["id": sourceId, "name": url.lastPathComponent, "size": NSNumber(value: size), "uri": address])
      }
      return out
    }
  }

  /// The size of a plain file; nil for a folder or when the system does not tell.
  private func fileSize(_ url: URL) -> Int64? {
    guard let values = try? url.resourceValues(forKeys: [.fileSizeKey, .isDirectoryKey]), values.isDirectory != true, let size = values.fileSize else {
      return nil
    }
    return Int64(size)
  }

  // MARK: - going on after a restart

  /// What finds a picked item again after the app was restarted (the item must be in use).
  private func bookmark(_ url: URL) -> String? {
    guard let data = try? url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) else { return nil }
    return TransferFiles.bookmarkPrefix + data.base64EncodedString()
  }

  /// The item behind a bookmark, in use again; nil when it is gone.
  private func resolve(_ address: String) -> URL? {
    guard address.hasPrefix(TransferFiles.bookmarkPrefix),
      let data = Data(base64Encoded: String(address.dropFirst(TransferFiles.bookmarkPrefix.count)))
    else { return nil }
    var stale = false
    guard let url = try? URL(resolvingBookmarkData: data, options: [], relativeTo: nil, bookmarkDataIsStale: &stale) else { return nil }
    guard url.startAccessingSecurityScopedResource() else { return nil }
    return url
  }

  /// The files of an offer made before a restart, as sources again; nil if one of them changed.
  private func restoreSources(_ list: [[String: Any]]) -> [[String: Any]]? {
    var found = [(url: URL, name: String, size: Int64, address: String)]()
    func giveUp() -> [[String: Any]]? {
      found.forEach { $0.url.stopAccessingSecurityScopedResource() }
      return nil
    }
    for item in list {
      guard let address = item["uri"] as? String, let size = (item["size"] as? NSNumber)?.int64Value, let url = resolve(address) else { return giveUp() }
      found.append((url, item["name"] as? String ?? "file", size, address))
      if fileSize(url) != size { return giveUp() }
    }
    return found.map { item in
      let sourceId = id()
      sources[sourceId] = Source(url: item.url, size: item.size)
      return ["id": sourceId, "name": item.name, "size": NSNumber(value: item.size), "uri": item.address]
    }
  }

  /// The folder chosen before a restart, as a token again; nil if it is gone or no longer ours.
  private func restoreFolder(_ address: String) -> String? {
    guard let url = resolve(address) else { return nil }
    var isFolder: ObjCBool = false
    guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isFolder), isFolder.boolValue else {
      url.stopAccessingSecurityScopedResource()
      return nil
    }
    let token = "transfer-folder:\(id())"
    folders[token] = url
    return token
  }

  // MARK: - sending

  /// Reads `length` bytes of `handle` from `from` into the cipher's fingerprint.
  private func absorb(_ handle: FileHandle, _ cipher: TransferCipher, from: Int64, length: Int64) throws {
    try handle.seek(toOffset: UInt64(from))
    var left = length
    while left > 0 {
      let block: Data? = try autoreleasepool { try handle.read(upToCount: Int(min(1 << 20, left))) }
      guard let block, !block.isEmpty else { throw Failure("the file is shorter than it was") }
      cipher.absorb(block)
      left -= Int64(block.count)
    }
  }

  /// Gets a source ready to be sent from `offset`: the fingerprint of what comes before (the
  /// receiver names its own; they must be the same for the transfer to continue there).
  private func sealBegin(_ sourceId: String, key: Data, transfer: String, index: Int, offset: Int64) throws -> [String: Any] {
    guard let source = sources[sourceId] else { throw Failure("no such source") }
    if source.handle == nil {
      // Coordinated, so that a file kept in a cloud folder is brought to the phone first.
      var opened: FileHandle?
      var failure: Error?
      var coordination: NSError?
      NSFileCoordinator().coordinate(readingItemAt: source.url, options: [], error: &coordination) { url in
        do { opened = try FileHandle(forReadingFrom: url) } catch { failure = error }
      }
      guard let handle = opened else { throw failure ?? coordination ?? Failure("cannot open the file") }
      source.handle = handle
    }
    guard let cipher = TransferCipher(key: key, transferId: transfer, index: index) else { throw Failure("no key for this transfer") }
    try absorb(source.handle!, cipher, from: 0, length: offset)
    source.cipher = cipher
    return ["hash": cipher.fingerprint()]
  }

  /// The next sealed records of a source: whole records, the file's last one short; empty at its end.
  private func sealNext(_ sourceId: String) throws -> Data {
    guard let source = sources[sourceId] else { throw Failure("no such source") }
    guard let handle = source.handle, let cipher = source.cipher else { throw Failure("source not begun") }
    try handle.seek(toOffset: UInt64(cipher.position))
    var block = Data(capacity: TransferFiles.readBlock)
    while block.count < TransferFiles.readBlock {
      let more: Data? = try autoreleasepool { try handle.read(upToCount: TransferFiles.readBlock - block.count) }
      guard let more, !more.isEmpty else { break }
      block.append(more)
    }
    return try cipher.seal(block)
  }

  /// The source was read to its end: its fingerprint, for the receiver to compare.
  private func sealEnd(_ sourceId: String) throws -> [String: Any] {
    guard let source = sources[sourceId] else { throw Failure("no such source") }
    guard let cipher = source.cipher else { throw Failure("source not begun") }
    source.cipher = nil
    return ["hash": cipher.fingerprint(), "size": NSNumber(value: cipher.position)]
  }

  // MARK: - receiving

  /// The `.part` named `made`, which this transfer made earlier, if it is still a plain file in
  /// the folder.
  private func ownPart(_ tree: URL, _ made: String?) -> URL? {
    guard let made, made.hasSuffix(TransferFiles.part), (made as NSString).lastPathComponent == made else { return nil }
    let url = tree.appendingPathComponent(made, isDirectory: false)
    // Of the item itself: a link in its place is not followed.
    let kind = (try? FileManager.default.attributesOfItem(atPath: url.path))?[.type] as? FileAttributeType
    return kind == .typeRegular ? url : nil
  }

  /// Makes a new `.part` under the first free name; never opens one that is there.
  private func newPart(_ tree: URL, _ name: String) throws -> URL {
    let there = (try? FileManager.default.contentsOfDirectory(atPath: tree.path)) ?? []
    var taken = Set(there.filter { $0.hasSuffix(TransferFiles.part) }.map { String($0.dropLast(TransferFiles.part.count)) })
    // More than one try only when a name is taken in between, or differs from one there by case.
    for _ in 0..<100 {
      let free = TransferFiles.freeName(name, taken: taken)
      let url = tree.appendingPathComponent(free + TransferFiles.part, isDirectory: false)
      do {
        try Data().write(to: url, options: .withoutOverwriting)
        return url
      } catch let error as CocoaError where error.code == .fileWriteFileExists {
        taken.insert(free)
      }
    }
    throw Failure("no free name for the file in this folder")
  }

  /// Opens the `.part` to receive a file into: `made`, the one this transfer made for it earlier,
  /// else a new one.
  private func begin(_ folder: String, rawName: String, size: Int64, made: String?, key: Data, transfer: String, index: Int) throws -> [String: Any] {
    guard let tree = folders[folder] else { throw Failure("the folder must come from the folder picker") }
    guard let cipher = TransferCipher(key: key, transferId: transfer, index: index) else { throw Failure("no key for this transfer") }
    let name = TransferFiles.cleanName(rawName)
    let url = try ownPart(tree, made) ?? newPart(tree, name)
    let handle = try FileHandle(forUpdating: url)
    var have = Int64(try handle.seekToEnd())
    // More than the whole file: start over.
    if have > size {
      try handle.truncate(atOffset: 0)
      have = 0
    }
    // What is there is read once, for its fingerprint; writing goes on right after it.
    do {
      if have > 0 { try absorb(handle, cipher, from: 0, length: have) }
    } catch {
      // It cannot be read back: the file starts over rather than continue on trust.
      NSLog("TransferFiles: the partial file cannot be read, starting over: %@", error.localizedDescription)
      cipher.reset()
      try handle.truncate(atOffset: 0)
      have = 0
    }
    try handle.seek(toOffset: UInt64(have))
    // The file keeps its folder in use by itself, whatever happens to the folder's token.
    _ = tree.startAccessingSecurityScopedResource()
    let fileId = id()
    incoming[fileId] = Incoming(folder: tree, url: url, name: name, size: size, handle: handle, cipher: cipher, written: have)
    return ["file": fileId, "offset": NSNumber(value: have), "hash": cipher.fingerprint(), "part": url.lastPathComponent]
  }

  /// Opens sealed records and appends them; returns the bytes of the file written so far.
  private func write(_ fileId: String, _ sealed: Data) throws -> Int64 {
    guard let inc = incoming[fileId] else { throw Failure("no such file") }
    guard let bytes = inc.cipher.open(sealed) else { throw Failure("not the next record of this file") }
    if inc.written + Int64(bytes.count) > inc.size { throw Failure("more bytes than announced") }
    try inc.handle.write(contentsOf: bytes)
    inc.written += Int64(bytes.count)
    return inc.written
  }

  /// What is on disk is not the beginning of the sender's file: the file starts over.
  private func restart(_ fileId: String) throws {
    guard let inc = incoming[fileId] else { throw Failure("no such file") }
    try inc.handle.truncate(atOffset: 0)
    try inc.handle.seek(toOffset: 0)
    inc.cipher.reset()
    inc.written = 0
  }

  private func release(_ inc: Incoming) {
    try? inc.handle.close()
    inc.folder.stopAccessingSecurityScopedResource()
  }

  /// The file is whole and its fingerprint is the sender's: it gets its name.
  private func finish(_ fileId: String, hash: String) throws -> String {
    guard let inc = incoming.removeValue(forKey: fileId) else { throw Failure("no such file") }
    defer { release(inc) }
    if inc.written != inc.size { throw Failure("the file is not whole") }
    if inc.cipher.fingerprint().caseInsensitiveCompare(hash) != .orderedSame {
      try? inc.handle.close()
      try? FileManager.default.removeItem(at: inc.url)
      throw Failure("fingerprint: the file is not the one that was sent")
    }
    try? inc.handle.synchronize()
    try? inc.handle.close()
    let taken = Set((try? FileManager.default.contentsOfDirectory(atPath: inc.folder.path)) ?? [])
    let name = TransferFiles.freeName(inc.name, taken: taken)
    do {
      try FileManager.default.moveItem(at: inc.url, to: inc.folder.appendingPathComponent(name, isDirectory: false))
    } catch {
      throw Failure("cannot name the file")
    }
    return name
  }

  private func closeIncoming(_ fileId: String, discard: Bool) {
    guard let inc = incoming.removeValue(forKey: fileId) else { return }
    defer { release(inc) }
    if discard {
      try? inc.handle.close()
      do {
        try FileManager.default.removeItem(at: inc.url)
      } catch {
        NSLog("TransferFiles: cannot remove the partial file: %@", error.localizedDescription)
      }
    }
  }
}
