import CoreBluetooth
import Foundation

/// Bluetooth links to phones nearby, for messages when there is no internet (channel
/// "dialog/nearby", NearbyChannel in AppDelegate.swift; the same protocol on Android). Only moves
/// bytes: what they mean, who the other phone is and the encryption are the core's business
/// (chat-core). Nothing here is trusted, nothing here identifies the user.
///
/// Every phone advertises the service and looks for it. A link is one connection from a central
/// (the phone that connected) to a peripheral (the one that was found): the central writes to one
/// characteristic and receives indications from the other. The bytes are a stream, cut into chunks
/// only to fit the connection.
///
/// Everything runs on one serial queue; events and completions are called on that queue.
/// Foreground only: no background modes, no state restoration.
final class NearbyLinks: NSObject {
  enum Role: String { case central, peripheral }

  enum Event {
    case power(String)
    case found(peerId: String, rssi: Int)
    case link(linkId: String, role: Role, peerId: String?, mtu: Int)
    case data(linkId: String, data: Data)
    /// Also how a connection attempt that never became a link ends; [peerId] tells which one.
    case closed(linkId: String, peerId: String?, reason: String)
  }

  private static let service = CBUUID(string: "B318961B-0DCE-49F8-8880-48928EB3D2A7")
  private static let toPeripheral = CBUUID(string: "B318961C-0DCE-49F8-8880-48928EB3D2A7")
  private static let toCentral = CBUUID(string: "B318961D-0DCE-49F8-8880-48928EB3D2A7")

  /// iOS never gives up on a connection by itself.
  private static let connectTimeout: TimeInterval = 20
  private static let foundInterval: TimeInterval = 10
  /// The longest value an attribute may have, whatever the MTU (Bluetooth Core, Vol 3, Part F).
  private static let longestValue = 512

  private let queue = DispatchQueue(label: "dialog.nearby")
  private let onEvent: (Event) -> Void

  // Created only when the feature is turned on: creating them is what shows the permission prompt.
  private var central: CBCentralManager?
  private var peripheral: CBPeripheralManager?

  private var running = false
  private var wantScan = false
  private var wantAdvertise = false
  private var lastPower: String?
  private var permissionWaiters: [(Bool) -> Void] = []
  private var askingAgain = false

  /// Phones found; CoreBluetooth does not keep them alive for us.
  private var peers: [UUID: CBPeripheral] = [:]
  private var lastFound: [UUID: TimeInterval] = [:]
  private var centralLinks: [UUID: CentralLink] = [:]
  /// Connections being taken down, until iOS says they are gone.
  private var leaving: [UUID: CBPeripheral] = [:]

  private var servicePublished = false
  private var indicated: CBMutableCharacteristic?
  private var peripheralLinks: [UUID: PeripheralLink] = [:]

  init(onEvent: @escaping (Event) -> Void) {
    self.onEvent = onEvent
    super.init()
  }

  // MARK: Called from the channel, on any thread

  func state(_ done: @escaping (_ supported: Bool, _ power: String) -> Void) {
    queue.async {
      let power = self.power
      done(power != "unsupported", power)
    }
  }

  func requestPermission(_ done: @escaping (Bool) -> Void) {
    queue.async {
      self.permissionWaiters.append(done)
      self.createManagers()
      self.answerPermission()
    }
  }

  func start(advertise: Bool, scan: Bool) {
    queue.async {
      self.running = true
      self.wantAdvertise = advertise
      self.wantScan = scan
      self.createManagers()
      self.applyScan()
      self.applyAdvertise()
    }
  }

  func stop(_ done: @escaping () -> Void) {
    queue.async {
      self.running = false
      self.wantAdvertise = false
      self.wantScan = false
      self.applyScan()
      for link in Array(self.centralLinks.values) { self.close(link, "stopped") }
      for link in Array(self.peripheralLinks.values) { self.close(link, "stopped") }
      if let manager = self.peripheral, manager.state == .poweredOn {
        manager.stopAdvertising()
        // Also tells the connected centrals that there is nothing left for them here.
        manager.removeAllServices()
      }
      self.servicePublished = false
      self.indicated = nil
      self.peers.removeAll()
      self.lastFound.removeAll()
      done()
    }
  }

  func connect(peerId: String) {
    queue.async {
      let linkId = UUID().uuidString
      func fail(_ reason: String) {
        self.onEvent(.closed(linkId: linkId, peerId: peerId, reason: reason))
      }
      guard self.running else { return fail("stopped") }
      guard let manager = self.central, manager.state == .poweredOn else { return fail("bluetooth_off") }
      guard let id = UUID(uuidString: peerId),
        let peer = self.peers[id] ?? manager.retrievePeripherals(withIdentifiers: [id]).first
      else { return fail("unknown_peer") }
      // Already connecting or connected: that attempt has its own events.
      guard self.centralLinks[id] == nil else { return }
      let link = CentralLink(id: linkId, peer: peer)
      self.centralLinks[id] = link
      // An older connection to the same phone must be gone first, or its end would be taken for
      // the end of this one (didDisconnectPeripheral starts it then).
      if self.leaving[id] == nil { self.begin(link, manager) }
      self.queue.asyncAfter(deadline: .now() + Self.connectTimeout) { [weak self, weak link] in
        guard let self, let link, link.phase != .open, self.centralLinks[id] === link else { return }
        if link.phase == .waiting { self.leaving[id] = nil }
        self.close(link, "timeout")
      }
    }
  }

  /// [done] gets false when the link closed before everything was sent.
  func send(linkId: String, data: Data, _ done: @escaping (Bool) -> Void) {
    queue.async {
      if let link = self.centralLinks.values.first(where: { $0.id == linkId && $0.phase == .open }) {
        link.outbox.add(data, done)
        self.pump(link)
      } else if let link = self.peripheralLinks.values.first(where: { $0.id == linkId }) {
        link.outbox.add(data, done)
        self.pump(link)
      } else {
        done(false)
      }
    }
  }

  func close(linkId: String, _ done: @escaping () -> Void) {
    queue.async {
      if let link = self.centralLinks.values.first(where: { $0.id == linkId }) {
        self.close(link, "local")
      } else if let link = self.peripheralLinks.values.first(where: { $0.id == linkId }) {
        // iOS cannot disconnect a central: from now on its writes are refused (didReceiveWrite).
        self.close(link, "local")
      }
      done()
    }
  }

  // MARK: Power and permission

  private var power: String {
    if central?.state == .unsupported { return "unsupported" }
    switch CBManager.authorization {
    case .denied, .restricted, .notDetermined: return "unauthorized"
    default: break
    }
    switch central?.state {
    case .poweredOn: return "on"
    case .poweredOff, .resetting: return "off"
    case .unauthorized: return "unauthorized"
    // Allowed, but iOS has not said yet (or was not asked: only a manager can tell). Not "off",
    // which would ask the user to turn on what is most likely on; the event corrects it.
    default: return "on"
    }
  }

  private func createManagers() {
    // Without iOS's own "turn on Bluetooth" alert: the app says it in its own words.
    if central == nil {
      central = CBCentralManager(
        delegate: self, queue: queue, options: [CBCentralManagerOptionShowPowerAlertKey: false])
    }
    if peripheral == nil {
      peripheral = CBPeripheralManager(
        delegate: self, queue: queue, options: [CBPeripheralManagerOptionShowPowerAlertKey: false])
    }
  }

  /// Answers once the user chose and iOS told the state, so that "state" right after is exact.
  private func answerPermission() {
    guard !permissionWaiters.isEmpty else { return }
    let authorization = CBManager.authorization
    let answered: Bool
    switch authorization {
    case .denied, .restricted: answered = true
    case .notDetermined: answered = central?.state == .unsupported
    default: answered = central.map { $0.state != .unknown } ?? false
    }
    guard answered else {
      // The state callback normally brings the answer; asking again too, so that a choice that
      // changes no state (still "unauthorized") does not leave the caller waiting.
      if !askingAgain {
        askingAgain = true
        queue.asyncAfter(deadline: .now() + 0.5) { [weak self] in
          self?.askingAgain = false
          self?.answerPermission()
        }
      }
      return
    }
    let waiters = permissionWaiters
    permissionWaiters.removeAll()
    waiters.forEach { $0(authorization == .allowedAlways) }
  }

  private func reportPower() {
    guard let central, central.state != .unknown else { return }
    let now = power
    guard now != lastPower else { return }
    lastPower = now
    onEvent(.power(now))
  }

  // MARK: Finding and being found

  private func applyScan() {
    guard let central, central.state == .poweredOn else { return }
    if wantScan, !central.isScanning {
      // Duplicates, so that a phone that stays near keeps being reported (every foundInterval).
      central.scanForPeripherals(
        withServices: [Self.service], options: [CBCentralManagerScanOptionAllowDuplicatesKey: true])
    } else if !wantScan, central.isScanning {
      central.stopScan()
    }
  }

  private func applyAdvertise() {
    guard let manager = peripheral, manager.state == .poweredOn else { return }
    guard wantAdvertise else {
      // The service stays: the links that exist go on.
      if manager.isAdvertising { manager.stopAdvertising() }
      return
    }
    if indicated == nil {
      let write = CBMutableCharacteristic(
        type: Self.toPeripheral, properties: [.write], value: nil, permissions: [.writeable])
      let indicate = CBMutableCharacteristic(
        type: Self.toCentral, properties: [.indicate], value: nil, permissions: [.readable])
      let service = CBMutableService(type: Self.service, primary: true)
      service.characteristics = [write, indicate]
      indicated = indicate
      manager.add(service)
    } else if servicePublished, !manager.isAdvertising {
      // Only the service: no name, nothing that tells one phone from another.
      manager.startAdvertising([CBAdvertisementDataServiceUUIDsKey: [Self.service]])
    }
  }

  // MARK: Links as central

  private func begin(_ link: CentralLink, _ manager: CBCentralManager) {
    link.phase = .connecting
    link.peer.delegate = self
    manager.connect(link.peer, options: nil)
  }

  /// The link of [peer], when its own connection (not an older one) is what calls back.
  private func link(of peer: CBPeripheral) -> CentralLink? {
    guard let link = centralLinks[peer.identifier], link.phase != .waiting else { return nil }
    return link
  }

  private func close(_ link: CentralLink, _ reason: String) {
    let id = link.peer.identifier
    guard centralLinks[id] === link else { return }
    centralLinks[id] = nil
    if link.phase != .waiting { disconnect(link) }
    link.outbox.fail()
    onEvent(.closed(linkId: link.id, peerId: id.uuidString, reason: reason))
  }

  private func disconnect(_ link: CentralLink) {
    guard let central, central.state == .poweredOn else { return }
    let peer = link.peer
    guard peer.state == .connected else {
      if peer.state == .connecting { central.cancelPeripheralConnection(peer) }
      return
    }
    leaving[peer.identifier] = peer
    guard let indications = link.incoming, indications.isNotifying else {
      return central.cancelPeripheralConnection(peer)
    }
    // Unsubscribe first: iOS keeps the radio connection while anything else uses it (such as the
    // other phone's own link to us), and then the other side would never learn that this ended.
    peer.setNotifyValue(false, for: indications)
    queue.asyncAfter(deadline: .now() + 1) { [weak self] in
      guard let self, self.leaving[peer.identifier] === peer else { return }
      self.cancel(peer)
    }
  }

  private func cancel(_ peer: CBPeripheral) {
    guard let central, central.state == .poweredOn else { return }
    central.cancelPeripheralConnection(peer)
  }

  private func pump(_ link: CentralLink) {
    guard link.phase == .open, link.writing == nil, let characteristic = link.outgoing else { return }
    // For writes with response iOS answers 512 whatever the MTU, and would cut them into
    // "prepared" writes; the other value is the real MTU - 3, which always fits in one packet.
    let room = min(
      link.peer.maximumWriteValueLength(for: .withResponse),
      link.peer.maximumWriteValueLength(for: .withoutResponse), Self.longestValue)
    guard let chunk = link.outbox.next(room) else { return }
    link.writing = chunk.count
    link.peer.writeValue(chunk, for: characteristic, type: .withResponse)
  }

  // MARK: Links as peripheral

  private func close(_ link: PeripheralLink, _ reason: String) {
    let id = link.central.identifier
    guard peripheralLinks[id] === link else { return }
    peripheralLinks[id] = nil
    link.outbox.fail()
    onEvent(.closed(linkId: link.id, peerId: nil, reason: reason))
  }

  private func pump(_ link: PeripheralLink) {
    guard let manager = peripheral, manager.state == .poweredOn, let characteristic = indicated else { return }
    while true {
      let room = min(link.central.maximumUpdateValueLength, Self.longestValue)
      guard let chunk = link.outbox.next(room) else { return }
      // False: the queue is full, peripheralManagerIsReady goes on with the same chunk.
      guard manager.updateValue(chunk, for: characteristic, onSubscribedCentrals: [link.central]) else { return }
      link.outbox.sent(chunk.count)
    }
  }

  /// Development only, and never anything about the other phone.
  private func debug(_ line: @autoclosure () -> String) {
    #if DEBUG
      NSLog("[nearby] %@", line())
    #endif
  }
}

// MARK: - Links

/// What waits to be sent on a link, in order.
private final class Outbox {
  private var items: [(data: Data, done: (Bool) -> Void)] = []
  /// How much of the first item is sent.
  private var offset = 0

  func add(_ data: Data, _ done: @escaping (Bool) -> Void) {
    items.append((data, done))
  }

  /// The next chunk, which stays first until [sent].
  func next(_ room: Int) -> Data? {
    while let first = items.first, first.data.isEmpty {
      items.removeFirst()
      first.done(true)
    }
    guard let first = items.first, room > 0 else { return nil }
    let from = first.data.startIndex + offset
    return first.data.subdata(in: from..<min(from + room, first.data.endIndex))
  }

  func sent(_ count: Int) {
    guard let first = items.first else { return }
    offset += count
    guard offset >= first.data.count else { return }
    items.removeFirst()
    offset = 0
    first.done(true)
  }

  func fail() {
    let left = items
    items.removeAll()
    offset = 0
    left.forEach { $0.done(false) }
  }
}

private final class CentralLink {
  enum Phase { case waiting, connecting, open }

  let id: String
  let peer: CBPeripheral
  let outbox = Outbox()
  var phase = Phase.waiting
  var outgoing: CBCharacteristic?
  var incoming: CBCharacteristic?
  /// How many bytes are on their way; the next write waits for the answer to this one.
  var writing: Int?
  /// Bytes that came before iOS confirmed the subscription.
  var early: [Data] = []

  init(id: String, peer: CBPeripheral) {
    self.id = id
    self.peer = peer
  }
}

private final class PeripheralLink {
  let id = UUID().uuidString
  let central: CBCentral
  let outbox = Outbox()

  init(_ central: CBCentral) {
    self.central = central
  }
}

// MARK: - Central

extension NearbyLinks: CBCentralManagerDelegate, CBPeripheralDelegate {
  func centralManagerDidUpdateState(_ manager: CBCentralManager) {
    if manager.state == .poweredOn {
      applyScan()
    } else if manager.state != .unknown {
      // The connections are gone without a callback for each, and the found phones with them.
      leaving.removeAll()
      peers.removeAll()
      lastFound.removeAll()
      for link in Array(centralLinks.values) { close(link, "bluetooth_off") }
    }
    reportPower()
    answerPermission()
  }

  func centralManager(
    _ manager: CBCentralManager, didDiscover peer: CBPeripheral,
    advertisementData: [String: Any], rssi: NSNumber
  ) {
    // 127: iOS could not measure this one; the next comes in a moment.
    guard wantScan, rssi.intValue != 127 else { return }
    let id = peer.identifier
    let now = ProcessInfo.processInfo.systemUptime
    if let last = lastFound[id], now - last < Self.foundInterval { return }
    lastFound[id] = now
    peers[id] = peer
    onEvent(.found(peerId: id.uuidString, rssi: rssi.intValue))
  }

  func centralManager(_ manager: CBCentralManager, didConnect peer: CBPeripheral) {
    guard let link = link(of: peer), link.phase == .connecting else {
      // Given up in the meantime.
      return manager.cancelPeripheralConnection(peer)
    }
    peer.discoverServices([Self.service])
  }

  func centralManager(_ manager: CBCentralManager, didFailToConnect peer: CBPeripheral, error: Error?) {
    if let link = link(of: peer) { close(link, "connect_failed") }
  }

  func centralManager(_ manager: CBCentralManager, didDisconnectPeripheral peer: CBPeripheral, error: Error?) {
    if leaving.removeValue(forKey: peer.identifier) != nil {
      if let next = centralLinks[peer.identifier], next.phase == .waiting { begin(next, manager) }
      return
    }
    if let link = link(of: peer) { close(link, "disconnected") }
  }

  func peripheral(_ peer: CBPeripheral, didDiscoverServices error: Error?) {
    guard let link = link(of: peer), link.phase == .connecting else { return }
    guard error == nil, let service = peer.services?.first(where: { $0.uuid == Self.service }) else {
      return close(link, "no_service")
    }
    peer.discoverCharacteristics([Self.toPeripheral, Self.toCentral], for: service)
  }

  func peripheral(_ peer: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
    guard let link = link(of: peer), link.phase == .connecting, service.uuid == Self.service else { return }
    guard error == nil,
      let outgoing = service.characteristics?.first(where: { $0.uuid == Self.toPeripheral }),
      let incoming = service.characteristics?.first(where: { $0.uuid == Self.toCentral })
    else { return close(link, "no_service") }
    link.outgoing = outgoing
    link.incoming = incoming
    peer.setNotifyValue(true, for: incoming)
  }

  func peripheral(
    _ peer: CBPeripheral, didUpdateNotificationStateFor characteristic: CBCharacteristic, error: Error?
  ) {
    guard characteristic.uuid == Self.toCentral else { return }
    if leaving[peer.identifier] != nil { return cancel(peer) }
    guard let link = link(of: peer) else { return }
    guard error == nil, characteristic.isNotifying else { return close(link, "subscribe_failed") }
    guard link.phase == .connecting else { return }
    link.phase = .open
    onEvent(
      .link(
        linkId: link.id, role: .central, peerId: peer.identifier.uuidString,
        mtu: peer.maximumWriteValueLength(for: .withoutResponse) + 3))
    for data in link.early { onEvent(.data(linkId: link.id, data: data)) }
    link.early.removeAll()
  }

  func peripheral(_ peer: CBPeripheral, didUpdateValueFor characteristic: CBCharacteristic, error: Error?) {
    guard characteristic.uuid == Self.toCentral, let link = link(of: peer) else { return }
    // A chunk that is lost breaks the stream, so the link ends rather than go on with a hole.
    guard error == nil, let data = characteristic.value else { return close(link, "read_failed") }
    if link.phase == .open {
      onEvent(.data(linkId: link.id, data: data))
    } else {
      link.early.append(data)
    }
  }

  func peripheral(_ peer: CBPeripheral, didWriteValueFor characteristic: CBCharacteristic, error: Error?) {
    guard characteristic.uuid == Self.toPeripheral, let link = link(of: peer), let count = link.writing else { return }
    guard error == nil else { return close(link, "write_failed") }
    link.writing = nil
    link.outbox.sent(count)
    pump(link)
  }

  /// The other phone took its service away: it stopped, or its Bluetooth restarted.
  func peripheral(_ peer: CBPeripheral, didModifyServices invalidated: [CBService]) {
    guard let link = link(of: peer), invalidated.contains(where: { $0.uuid == Self.service }) else { return }
    link.incoming = nil
    close(link, "disconnected")
  }
}

// MARK: - Peripheral

extension NearbyLinks: CBPeripheralManagerDelegate {
  func peripheralManagerDidUpdateState(_ manager: CBPeripheralManager) {
    guard manager.state != .unknown else { return }
    // Off and on again, iOS may or may not have kept the service: publish it anew.
    for link in Array(peripheralLinks.values) { close(link, "bluetooth_off") }
    servicePublished = false
    indicated = nil
    if manager.state == .poweredOn {
      manager.removeAllServices()
      applyAdvertise()
    }
  }

  func peripheralManager(_ manager: CBPeripheralManager, didAdd service: CBService, error: Error?) {
    if let error {
      debug("service not published: \(error.localizedDescription)")
      // The next start tries again.
      indicated = nil
      return
    }
    // Stopped in the meantime.
    guard indicated != nil else { return }
    servicePublished = true
    applyAdvertise()
  }

  func peripheralManagerDidStartAdvertising(_ manager: CBPeripheralManager, error: Error?) {
    if let error { debug("not advertising: \(error.localizedDescription)") }
  }

  func peripheralManager(
    _ manager: CBPeripheralManager, central: CBCentral, didSubscribeTo characteristic: CBCharacteristic
  ) {
    guard running, characteristic.uuid == Self.toCentral else { return }
    // The same phone again without having left: the old stream cannot be continued.
    if let old = peripheralLinks[central.identifier] { close(old, "replaced") }
    let link = PeripheralLink(central)
    peripheralLinks[central.identifier] = link
    // Shorter pauses between packets while a link is open.
    manager.setDesiredConnectionLatency(.low, for: central)
    onEvent(
      .link(linkId: link.id, role: .peripheral, peerId: nil, mtu: central.maximumUpdateValueLength + 3))
  }

  /// Also what iOS calls when the central disconnects or goes out of reach.
  func peripheralManager(
    _ manager: CBPeripheralManager, central: CBCentral, didUnsubscribeFrom characteristic: CBCharacteristic
  ) {
    guard characteristic.uuid == Self.toCentral else { return }
    if let link = peripheralLinks[central.identifier] { close(link, "disconnected") }
  }

  /// One write, or the pieces of one long write (each with its offset): answered once, on the
  /// first, and taken whole or not at all.
  func peripheralManager(_ manager: CBPeripheralManager, didReceiveWrite requests: [CBATTRequest]) {
    guard let first = requests.first else { return }
    // Refused rather than ignored, so that the other phone learns that the link is over. Not an
    // authentication error: that would make its system offer to pair.
    guard let link = peripheralLinks[first.central.identifier] else {
      return manager.respond(to: first, withResult: .unlikelyError)
    }
    var data = Data()
    var length = 0
    for request in requests {
      guard request.characteristic.uuid == Self.toPeripheral else {
        return manager.respond(to: first, withResult: .writeNotPermitted)
      }
      // Offset 0 starts a value; the others go on where the previous piece ended.
      if request.offset == 0 { length = 0 }
      guard request.offset == length else {
        return manager.respond(to: first, withResult: .invalidOffset)
      }
      let piece = request.value ?? Data()
      data.append(piece)
      length += piece.count
    }
    if !data.isEmpty { onEvent(.data(linkId: link.id, data: data)) }
    manager.respond(to: first, withResult: .success)
  }

  func peripheralManagerIsReady(toUpdateSubscribers manager: CBPeripheralManager) {
    for link in Array(peripheralLinks.values) { pump(link) }
  }
}
