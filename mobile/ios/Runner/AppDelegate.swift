import AVFoundation
import AVKit
import CallKit
import Flutter
import Intents
import NaturalLanguage
import PushKit
import UIKit
import UniformTypeIdentifiers
import UserNotifications
import Network
import WebRTC
import flutter_webrtc

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    // Show local notifications (flutter_local_notifications) while the app is in the foreground.
    UNUserNotificationCenter.current().delegate = self as UNUserNotificationCenterDelegate
    PrivacyScreen.shared.start()
    // At launch, so VoIP pushes reach an app that iOS started in the background for a call.
    VoipCalls.shared.start()
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  // Keyboards installed from other makers are not offered inside the app: such a keyboard sees
  // everything typed and, with "full access", may send it to its maker. Only the system's
  // keyboards come up here (all their languages, dictation included); other apps are unaffected.
  override func application(
    _ application: UIApplication,
    shouldAllowExtensionPointIdentifier extensionPointIdentifier: UIApplication.ExtensionPointIdentifier
  ) -> Bool {
    return extensionPointIdentifier != .keyboard
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogSecurity") {
      let channel = FlutterMethodChannel(name: "dialog/security", binaryMessenger: registrar.messenger())
      channel.setMethodCallHandler(SecurityChannel.handle)
    }
    // A phone short of memory: 3 GB or less (mobile/lib/services/device_class.dart).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogDevice") {
      let channel = FlutterMethodChannel(name: "dialog/device", binaryMessenger: registrar.messenger())
      channel.setMethodCallHandler { call, result in
        switch call.method {
        case "lowMemory": result(ProcessInfo.processInfo.physicalMemory <= 3 * 1024 * 1024 * 1024)
        case "languageNames": result(Languages.names(call.arguments))
        case "languagesOf": result(Languages.of(call.arguments as? String ?? ""))
        default: result(FlutterMethodNotImplemented)
        }
      }
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogIcon") {
      let channel = FlutterMethodChannel(name: "dialog/icon", binaryMessenger: registrar.messenger())
      channel.setMethodCallHandler(AppIconChannel.handle)
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogVoip") {
      VoipCalls.shared.attach(registrar.messenger())
      // Calls asked for from the phone's Recents reach the scene (the app uses scenes).
      registrar.addSceneDelegate(VoipCalls.shared)
    }
    // Username links and group invite links that open the app (LinkChannel below).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogLinks") {
      LinkChannel.shared.attach(registrar.messenger())
      registrar.addSceneDelegate(LinkChannel.shared)
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogVoiceFx") {
      let channel = FlutterMethodChannel(name: "dialog/voicefx", binaryMessenger: registrar.messenger())
      channel.setMethodCallHandler(VoiceFx.shared.handle)
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogAudioRoute") {
      AudioRoutes.shared.attach(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogScreenCapture") {
      ScreenCaptureNotices.shared.attach(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogNetwork") {
      NetworkType.shared.attach(registrar.messenger())
    }
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogVideo") {
      let channel = FlutterMethodChannel(name: "dialog/video", binaryMessenger: registrar.messenger())
      NoteRecorder.shared.attach(registrar.textures(), channel)
      channel.setMethodCallHandler { call, result in
        if !NoteRecorder.shared.handle(call, result) { VideoShrink.handle(call, result) }
      }
    }
    // Direct file transfers: reading and writing in place (TransferFiles.swift).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogTransfers") {
      TransferFiles.shared.attach(registrar.messenger())
    }
    // Passkeys: getting back into the account or adding this phone (Passkeys.swift).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogPasskeys") {
      Passkeys.shared.attach(registrar.messenger())
    }
    // Messages to phones nearby over Bluetooth (NearbyChannel below, NearbyLink.swift).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogNearby") {
      NearbyChannel.shared.attach(registrar.messenger())
    }
    // "Why am I not getting messages?" (DeliveryCheck below).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogDelivery") {
      let channel = FlutterMethodChannel(name: "dialog/delivery", binaryMessenger: registrar.messenger())
      channel.setMethodCallHandler(DeliveryCheck.handle)
    }
    // Picture-in-picture of video calls (CallPictureInPicture below).
    if let registrar = engineBridge.pluginRegistry.registrar(forPlugin: "DialogPip") {
      CallPictureInPicture.shared.attach(registrar.messenger())
    }
  }
}

/// The phone's settings that can hold back messages and calls, for "Why am I not getting
/// messages?" (mobile/lib/services/delivery_check.dart, channel "dialog/delivery"; Android:
/// DeliveryCheck.kt). Only reads them, and opens the app's page in the system settings. iOS
/// tells apps nothing about Focus, so neither does this.
enum DeliveryCheck {
  static func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "read":
      var out: [String: Any] = ["lowPower": ProcessInfo.processInfo.isLowPowerModeEnabled]
      out["backgroundRefresh"] = UIApplication.shared.backgroundRefreshStatus == .available
      UNUserNotificationCenter.current().getNotificationSettings { s in
        let allowed = s.authorizationStatus != .denied && s.authorizationStatus != .notDetermined
        out["notifications"] = allowed
        if allowed {
          // A setting this device does not have (.notSupported) is not one that is off.
          out["style"] = ![s.alertSetting, s.lockScreenSetting, s.soundSetting].contains(.disabled)
        }
        DispatchQueue.main.async { result(out) }
      }
    case "open":
      var address = UIApplication.openSettingsURLString
      if call.arguments as? String == "notifications", #available(iOS 16.0, *) {
        address = UIApplication.openNotificationSettingsURLString
      }
      guard let url = URL(string: address) else { return result(false) }
      UIApplication.shared.open(url, options: [:]) { result($0) }
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}

/// Bluetooth links to phones nearby for Dart (channel "dialog/nearby", events on
/// "dialog/nearby/events"; the same on Android). Only passes calls and events on: the Bluetooth
/// part is NearbyLinks (NearbyLink.swift), which works on its own queue. Nothing is created
/// before the first call that needs Bluetooth, so the permission prompt waits for the user.
final class NearbyChannel: NSObject, FlutterStreamHandler {
  static let shared = NearbyChannel()

  private var channel: FlutterMethodChannel?
  private var events: FlutterEventChannel?
  /// Main thread only.
  private var sink: FlutterEventSink?
  private lazy var links = NearbyLinks { [weak self] event in
    DispatchQueue.main.async { self?.sink?(NearbyChannel.dictionary(event)) }
  }

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/nearby", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in self?.handle(call, result) }
    channel = ch
    let ev = FlutterEventChannel(name: "dialog/nearby/events", binaryMessenger: messenger)
    ev.setStreamHandler(self)
    events = ev
  }

  func onListen(withArguments arguments: Any?, eventSink: @escaping FlutterEventSink) -> FlutterError? {
    sink = eventSink
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    sink = nil
    return nil
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    // Through the main queue like the events, so an answer never overtakes an earlier event.
    let answer: (Any?) -> Void = { value in DispatchQueue.main.async { result(value) } }
    func missing(_ name: String) {
      result(FlutterError(code: "bad_args", message: "\(call.method) needs \(name)", details: nil))
    }
    switch call.method {
    case "state":
      links.state { supported, power in answer(["supported": supported, "power": power]) }
    case "requestPermission":
      links.requestPermission { answer($0) }
    case "requestEnable":
      // iOS lets no app turn Bluetooth on; Dart tells the user where to do it.
      result(false)
    case "start":
      links.start(advertise: args["advertise"] as? Bool ?? false, scan: args["scan"] as? Bool ?? false)
      result(nil)
    case "stop":
      links.stop { answer(nil) }
    case "connect":
      guard let peerId = args["peerId"] as? String else { return missing("peerId") }
      links.connect(peerId: peerId)
      result(nil)
    case "send":
      guard let linkId = args["linkId"] as? String, let data = args["data"] as? FlutterStandardTypedData else {
        return missing("linkId and data")
      }
      links.send(linkId: linkId, data: data.data) { sent in
        answer(sent ? nil : FlutterError(code: "closed", message: "the link is closed", details: nil))
      }
    case "close":
      guard let linkId = args["linkId"] as? String else { return missing("linkId") }
      links.close(linkId: linkId) { answer(nil) }
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private static func dictionary(_ event: NearbyLinks.Event) -> [String: Any] {
    switch event {
    case .power(let power):
      return ["type": "power", "power": power]
    case .found(let peerId, let rssi):
      return ["type": "found", "peerId": peerId, "rssi": rssi]
    case .link(let linkId, let role, let peerId, let mtu):
      return ["type": "link", "linkId": linkId, "role": role.rawValue, "peerId": peerId ?? NSNull(), "mtu": mtu]
    case .data(let linkId, let data):
      return ["type": "data", "linkId": linkId, "data": FlutterStandardTypedData(bytes: data)]
    case .closed(let linkId, let peerId, let reason):
      return ["type": "closed", "linkId": linkId, "peerId": peerId ?? NSNull(), "reason": reason]
    }
  }
}

/// Links that open the app (mobile/lib/services/user_links.dart, channel "dialog/links"; Android:
/// DialogActivity.kt): dialog://u/name and dialog://join/secret (CFBundleURLTypes in Info.plist),
/// https://dialog.pm/@name and https://dialog.pm/join/#secret (applinks: in Runner.entitlements,
/// once iOS fetched the site's apple-app-site-association, site/build.py). Only the address is
/// handed over: Dart parses it, waits until the app is unlocked and signed in, and asks the user.
///
/// The link that started the app is kept until Dart asks for it ("initial"); later ones are sent
/// as "link".
final class LinkChannel: NSObject, FlutterSceneLifeCycleDelegate {
  static let shared = LinkChannel()

  private var channel: FlutterMethodChannel?
  private var launchLink: String?
  /// Dart asked for the first link, so it listens for the next ones.
  private var listening = false

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/links", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in
      guard let self, call.method == "initial" else { return result(FlutterMethodNotImplemented) }
      result(self.launchLink)
      self.launchLink = nil
      self.listening = true
    }
    channel = ch
  }

  /// Whether [url] is one of ours (then no one else handles it); Dart checks it fully.
  private func take(_ url: URL?) -> Bool {
    guard let url, let scheme = url.scheme?.lowercased(), scheme == "dialog" || scheme == "https" else { return false }
    if listening, let channel {
      channel.invokeMethod("link", arguments: url.absoluteString)
    } else {
      launchLink = url.absoluteString
    }
    return true
  }

  private func take(_ activity: NSUserActivity) -> Bool {
    // Not the call intents, which come the same way (VoipCalls).
    guard activity.activityType == NSUserActivityTypeBrowsingWeb else { return false }
    return take(activity.webpageURL)
  }

  // The app was started by the link.
  func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options connectionOptions: UIScene.ConnectionOptions?) -> Bool {
    guard let connectionOptions else { return false }
    var handled = false
    for context in connectionOptions.urlContexts where take(context.url) { handled = true }
    for activity in connectionOptions.userActivities where take(activity) { handled = true }
    return handled
  }

  // The app was already running.
  func scene(_ scene: UIScene, openURLContexts URLContexts: Set<UIOpenURLContext>) -> Bool {
    var handled = false
    for context in URLContexts where take(context.url) { handled = true }
    return handled
  }

  func scene(_ scene: UIScene, continue userActivity: NSUserActivity) -> Bool {
    return take(userActivity)
  }
}

/// Picture-in-picture of video calls, iOS 15+ (mobile/lib/services/call_pip.dart, channel
/// "dialog/pip"; Dart side state/call_pip.dart). While a video call shows the other side's
/// picture, Dart names its WebRTC track; the frames of that track are copied into a sample buffer
/// layer that iOS can float over other apps. iOS starts the window by itself when the app goes to
/// the background during the call, and it closes when the app comes back. The window has no
/// buttons of ours (iOS offers none for calls): the call's system screen (CallKit) still mutes
/// and hangs up.
final class CallPictureInPicture: NSObject, AVPictureInPictureControllerDelegate {
  static let shared = CallPictureInPicture()

  private var channel: FlutterMethodChannel?
  private var trackId: String?
  private var track: RTCVideoTrack?
  private var renderer: PipFrameRenderer?
  /// AVPictureInPictureController (iOS 15+).
  private var controller: AnyObject?
  private var content: UIViewController?

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/pip", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in
      guard let self else { return result(nil) }
      switch call.method {
      case "supported":
        if #available(iOS 15.0, *) {
          result(AVPictureInPictureController.isPictureInPictureSupported())
        } else {
          result(false)
        }
      case "update":
        let args = call.arguments as? [String: Any] ?? [:]
        let active = args["active"] as? Bool ?? false
        let trackId = args["trackId"] as? String
        if #available(iOS 15.0, *) {
          self.apply(active: active, trackId: trackId)
        }
        result(nil)
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    channel = ch
    NotificationCenter.default.addObserver(
      self, selector: #selector(didBecomeActive), name: UIApplication.didBecomeActiveNotification, object: nil)
  }

  /// Back in the app: the call screen shows the video again, the window goes.
  @objc private func didBecomeActive() {
    renderer?.foreground = true
    if #available(iOS 15.0, *), let c = controller as? AVPictureInPictureController, c.isPictureInPictureActive {
      c.stopPictureInPicture()
    }
  }

  @available(iOS 15.0, *)
  private func apply(active: Bool, trackId: String?) {
    guard active, let trackId, AVPictureInPictureController.isPictureInPictureSupported() else {
      tearDown()
      return
    }
    if trackId == self.trackId, controller != nil { return }
    detachTrack()
    guard let track = FlutterWebRTCPlugin.sharedSingleton()?.remoteTrack(forId: trackId) as? RTCVideoTrack,
      let renderer = setUp()
    else {
      tearDown()
      return
    }
    track.add(renderer)
    self.track = track
    self.trackId = trackId
  }

  /// The window's controller and its picture, once per call.
  @available(iOS 15.0, *)
  private func setUp() -> PipFrameRenderer? {
    if let renderer { return renderer }
    // The window grows out of (and back into) the app's own view.
    guard let source = Self.rootView() else { return nil }
    let content = AVPictureInPictureVideoCallViewController()
    content.preferredContentSize = CGSize(width: 720, height: 1280)
    let view = PipVideoView(frame: content.view.bounds)
    view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
    content.view.addSubview(view)
    content.view.backgroundColor = .black
    let renderer = PipFrameRenderer(view: view) { [weak content] size in
      content?.preferredContentSize = size
    }
    renderer.foreground = UIApplication.shared.applicationState == .active
    let c = AVPictureInPictureController(
      contentSource: AVPictureInPictureController.ContentSource(activeVideoCallSourceView: source, contentViewController: content))
    c.canStartPictureInPictureAutomaticallyFromInline = true
    c.delegate = self
    self.controller = c
    self.content = content
    self.renderer = renderer
    return renderer
  }

  private func detachTrack() {
    if let track, let renderer { track.remove(renderer) }
    track = nil
    trackId = nil
  }

  private func tearDown() {
    detachTrack()
    if #available(iOS 15.0, *), let c = controller as? AVPictureInPictureController {
      c.canStartPictureInPictureAutomaticallyFromInline = false
      if c.isPictureInPictureActive { c.stopPictureInPicture() }
      c.delegate = nil
    }
    controller = nil
    content = nil
    renderer = nil
  }

  private static func rootView() -> UIView? {
    let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap { $0.windows }
    return (windows.first { $0.isKeyWindow } ?? windows.first)?.rootViewController?.view
  }

  func pictureInPictureControllerWillStartPictureInPicture(_ pictureInPictureController: AVPictureInPictureController) {
    renderer?.foreground = false
  }

  func pictureInPictureControllerDidStartPictureInPicture(_ pictureInPictureController: AVPictureInPictureController) {
    channel?.invokeMethod("changed", arguments: true)
  }

  func pictureInPictureControllerDidStopPictureInPicture(_ pictureInPictureController: AVPictureInPictureController) {
    renderer?.foreground = UIApplication.shared.applicationState == .active
    channel?.invokeMethod("changed", arguments: false)
  }
}

/// A view whose layer shows sample buffers.
private final class PipVideoView: UIView {
  override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }
  var displayLayer: AVSampleBufferDisplayLayer { layer as! AVSampleBufferDisplayLayer }

  override init(frame: CGRect) {
    super.init(frame: frame)
    displayLayer.videoGravity = .resizeAspect
    backgroundColor = .black
  }

  required init?(coder: NSCoder) { fatalError("not used") }
}

/// Copies the frames of a WebRTC video track into the window's layer (WebRTC calls it on its
/// decoding thread). In the app (no window) one frame a second is enough to keep the picture the
/// window starts with current.
private final class PipFrameRenderer: NSObject, RTCVideoRenderer {
  private weak var view: PipVideoView?
  private let onSize: (CGSize) -> Void
  private var lastSize = CGSize.zero
  private var lastRotation = RTCVideoRotation._0
  private var lastFrame: CFTimeInterval = 0
  private var pool: CVPixelBufferPool?
  private var poolSize = (0, 0)
  /// Set from the main thread.
  var foreground = true

  init(view: PipVideoView, onSize: @escaping (CGSize) -> Void) {
    self.view = view
    self.onSize = onSize
  }

  func setSize(_ size: CGSize) {}

  func renderFrame(_ frame: RTCVideoFrame?) {
    guard let frame else { return }
    let now = CACurrentMediaTime()
    if foreground && now - lastFrame < 1 { return }
    lastFrame = now
    guard let pixels = pixelBuffer(frame), let sample = sampleBuffer(pixels) else { return }
    let rotated = frame.rotation == ._90 || frame.rotation == ._270
    let size = rotated ? CGSize(width: Int(frame.height), height: Int(frame.width)) : CGSize(width: Int(frame.width), height: Int(frame.height))
    let rotation = frame.rotation
    DispatchQueue.main.async { [weak self] in
      guard let self, let view = self.view else { return }
      if size != self.lastSize, size.width > 0, size.height > 0 {
        self.lastSize = size
        self.onSize(size)
      }
      if rotation != self.lastRotation {
        self.lastRotation = rotation
        let angle: CGFloat
        switch rotation {
        case ._90: angle = .pi / 2
        case ._180: angle = .pi
        case ._270: angle = -.pi / 2
        default: angle = 0
        }
        view.transform = CGAffineTransform(rotationAngle: angle)
        if let parent = view.superview {
          let b = parent.bounds
          let sideways = rotation == ._90 || rotation == ._270
          view.bounds = CGRect(x: 0, y: 0, width: sideways ? b.height : b.width, height: sideways ? b.width : b.height)
          view.center = CGPoint(x: b.midX, y: b.midY)
        }
      }
      let layer = view.displayLayer
      if layer.status == .failed { layer.flush() }
      layer.enqueue(sample)
    }
  }

  /// The frame as a pixel buffer: as it is when the decoder made one, else converted from I420.
  private func pixelBuffer(_ frame: RTCVideoFrame) -> CVPixelBuffer? {
    if let b = frame.buffer as? RTCCVPixelBuffer, b.cropX == 0, b.cropY == 0,
      b.cropWidth == CVPixelBufferGetWidth(b.pixelBuffer), b.cropHeight == CVPixelBufferGetHeight(b.pixelBuffer)
    {
      return b.pixelBuffer
    }
    let i420 = frame.buffer.toI420()
    let width = Int(i420.width)
    let height = Int(i420.height)
    if width <= 0 || height <= 0 { return nil }
    if pool == nil || poolSize != (width, height) {
      let attrs: [String: Any] = [
        kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        kCVPixelBufferWidthKey as String: width,
        kCVPixelBufferHeightKey as String: height,
        kCVPixelBufferIOSurfacePropertiesKey as String: [String: Any](),
      ]
      var p: CVPixelBufferPool?
      CVPixelBufferPoolCreate(nil, nil, attrs as CFDictionary, &p)
      pool = p
      poolSize = (width, height)
    }
    guard let pool else { return nil }
    var out: CVPixelBuffer?
    guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &out) == kCVReturnSuccess, let pb = out else { return nil }
    CVPixelBufferLockBaseAddress(pb, [])
    defer { CVPixelBufferUnlockBaseAddress(pb, []) }
    guard let yDst = CVPixelBufferGetBaseAddressOfPlane(pb, 0)?.assumingMemoryBound(to: UInt8.self),
      let uvDst = CVPixelBufferGetBaseAddressOfPlane(pb, 1)?.assumingMemoryBound(to: UInt8.self)
    else { return nil }
    let yStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
    let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pb, 1)
    let srcY = i420.dataY
    let srcU = i420.dataU
    let srcV = i420.dataV
    let strideY = Int(i420.strideY)
    let strideU = Int(i420.strideU)
    let strideV = Int(i420.strideV)
    for row in 0..<height {
      (yDst + row * yStride).update(from: srcY + row * strideY, count: width)
    }
    let chromaWidth = Int(i420.chromaWidth)
    let chromaHeight = Int(i420.chromaHeight)
    for row in 0..<chromaHeight {
      let dst = uvDst + row * uvStride
      let u = srcU + row * strideU
      let v = srcV + row * strideV
      for col in 0..<chromaWidth {
        dst[2 * col] = u[col]
        dst[2 * col + 1] = v[col]
      }
    }
    return pb
  }

  private func sampleBuffer(_ pixels: CVPixelBuffer) -> CMSampleBuffer? {
    var format: CMVideoFormatDescription?
    guard CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pixels, formatDescriptionOut: &format) == noErr,
      let format
    else { return nil }
    var timing = CMSampleTimingInfo(
      duration: .invalid, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()), decodeTimeStamp: .invalid)
    var sample: CMSampleBuffer?
    guard CMSampleBufferCreateReadyWithImageBuffer(
      allocator: nil, imageBuffer: pixels, formatDescription: format, sampleTiming: &timing, sampleBufferOut: &sample) == noErr,
      let sample
    else { return nil }
    // Shown as it arrives (no clock to wait for).
    if let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true), CFArrayGetCount(attachments) > 0 {
      let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
      CFDictionarySetValue(
        dict, Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
        Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
    }
    return sample
  }
}

/// Screenshot notices (mobile/lib/services/screen_capture.dart, crates/chat-core
/// engine/screen_capture.rs): tells Dart when the user took a screenshot or when the screen
/// started being recorded, mirrored or sent over AirPlay; Dart works out which chat was on
/// screen and the core decides whether that chat is told.
/// A screenshot is reported whatever the "Block screenshots" setting says (keeping the app out
/// of screenshots relies on undocumented UIKit behaviour: the app cannot be sure the picture is
/// black). A recording is reported only while that setting is off: when it is on, PrivacyScreen
/// covers the whole window as soon as the screen is captured. iOS tells after the screenshot is
/// taken; nothing can stop it.
final class ScreenCaptureNotices {
  static let shared = ScreenCaptureNotices()
  private var channel: FlutterMethodChannel?
  private var observers: [NSObjectProtocol] = []
  private var wasCaptured = false

  func attach(_ messenger: FlutterBinaryMessenger) {
    channel = FlutterMethodChannel(name: "dialog/screen_capture", binaryMessenger: messenger)
    guard observers.isEmpty else { return }
    let nc = NotificationCenter.default
    observers.append(nc.addObserver(forName: UIApplication.userDidTakeScreenshotNotification, object: nil, queue: .main) { [weak self] _ in
      self?.report("screenshot")
    })
    observers.append(nc.addObserver(forName: UIScreen.capturedDidChangeNotification, object: nil, queue: .main) { [weak self] n in
      guard let self else { return }
      let captured = (n.object as? UIScreen)?.isCaptured ?? false
      // Only when a capture starts, and only when the app does not cover itself for it.
      if captured && !self.wasCaptured && !PrivacyScreen.shared.enabled {
        self.report("recording")
      }
      self.wasCaptured = captured
    })
  }

  private func report(_ kind: String) {
    // Only while the app is in front: a capture of another app is none of our business.
    guard UIApplication.shared.applicationState == .active else { return }
    channel?.invokeMethod("captured", arguments: kind)
  }
}

// Live voice effects (crates/voice-fx through mobile/rust/src/voice_fx.rs, C ABI).
@_silgen_name("dialog_fx_configure") private func dialog_fx_configure(_ effect: UInt32, _ denoise: UInt32)
@_silgen_name("dialog_fx_new_call") private func dialog_fx_new_call(_ seed: UInt32)
@_silgen_name("dialog_fx_process") private func dialog_fx_process(_ buf: UnsafeMutablePointer<Float>, _ n: UInt32, _ rate: UInt32)

/// Live voice effects and noise reduction of the call microphone, in flutter_webrtc's capture
/// post-processing (after echo cancellation): the other side only receives the processed
/// voice. With no effect and no noise reduction the samples pass through untouched. Native side
/// of mobile/lib/services/voice_fx.dart.
final class VoiceFx: NSObject, ExternalAudioProcessingDelegate {
  static let shared = VoiceFx()
  private var registered = false
  private var rate: UInt32 = 48000

  /// Hooks into the WebRTC microphone pipeline (once).
  private func register() {
    if registered { return }
    AudioManager.sharedInstance().capturePostProcessingAdapter.addProcessing(self)
    registered = true
  }

  func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any]
    switch call.method {
    case "configure":
      register()
      dialog_fx_configure(UInt32(max(0, args?["effect"] as? Int ?? 0)), (args?["denoise"] as? Bool ?? false) ? 1 : 0)
      result(true)
    case "newCall":
      register()
      dialog_fx_new_call(UInt32(truncatingIfNeeded: args?["seed"] as? Int ?? 1))
      result(true)
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  func audioProcessingInitialize(withSampleRate sampleRateHz: Int, channels: Int) {
    rate = UInt32(sampleRateHz)
  }

  func audioProcessingProcess(_ audioBuffer: RTCAudioBuffer) {
    guard audioBuffer.channels > 0, audioBuffer.frames > 0 else { return }
    // Mono microphone: channel 0 holds the full-band samples (16-bit range floats).
    dialog_fx_process(audioBuffer.rawBuffer(forChannel: 0), UInt32(audioBuffer.frames), rate)
  }

  func audioProcessingRelease() {}
}

/// App icon (mobile/lib/services/app_icon.dart): the alternate icons of the asset catalog, the
/// colour variants (AppIconBlack, AppIconWhite, AppIconCoral, AppIconViolet) and the disguised
/// ones (AppIconWeather, AppIconNotes, AppIconCalc, AppIconClock, AppIconCalendar,
/// AppIconCompass; ASSETCATALOG_COMPILER_ALTERNATE_APPICON_NAMES in the project), drawn by mobile/tool/gen_disguise_icons.py. iOS shows its own alert after
/// every change, and the name under the icon stays the app's name.
enum AppIconChannel {
  private static let names = [
    "black": "AppIconBlack", "white": "AppIconWhite", "coral": "AppIconCoral", "violet": "AppIconViolet",
    "weather": "AppIconWeather", "notes": "AppIconNotes", "calc": "AppIconCalc",
    "clock": "AppIconClock", "calendar": "AppIconCalendar", "compass": "AppIconCompass",
  ]

  static func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "get":
      let current = UIApplication.shared.alternateIconName
      result(names.first(where: { $0.value == current })?.key ?? "default")
    case "set":
      let key = call.arguments as? String ?? "default"
      guard UIApplication.shared.supportsAlternateIcons else {
        result(FlutterError(code: "icon", message: "alternate icons are not supported here", details: nil))
        return
      }
      if key != "default" && names[key] == nil {
        result(FlutterError(code: "icon", message: "unknown icon \(key)", details: nil))
        return
      }
      UIApplication.shared.setAlternateIconName(names[key]) { error in
        DispatchQueue.main.async {
          if let error = error {
            result(FlutterError(code: "icon", message: error.localizedDescription, details: nil))
          } else {
            result(nil)
          }
        }
      }
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}

/// What the system knows about languages (mobile/lib/services/languages.dart): their names, and
/// which one a text is in. That is judged on the phone, nothing is sent.
enum Languages {
  /// `{"in": code, "of": [codes]}` to code and name.
  static func names(_ arguments: Any?) -> [String: String] {
    let request = arguments as? [String: Any]
    let written = Locale(identifier: request?["in"] as? String ?? "en")
    var names: [String: String] = [:]
    for code in request?["of"] as? [String] ?? [] {
      // The script only where it tells two of the app's languages apart.
      names[code] = code.hasPrefix("zh")
        ? written.localizedString(forIdentifier: code == "zh" ? "zh-Hans" : code)
        : written.localizedString(forLanguageCode: String(code.prefix { $0 != "-" }))
    }
    return names
  }

  /// The languages of the app, as far as the system can tell them. Fewer to choose from makes it
  /// surer with short texts.
  private static let known: [NLLanguage] = [
    .amharic, .arabic, .bulgarian, .bengali, .czech, .danish, .german, .greek, .english, .spanish, .persian, .finnish,
    .french, .hebrew, .hindi, .croatian, .hungarian, .indonesian, .italian, .japanese, .korean, .malay, .norwegian,
    .dutch, .polish, .portuguese, .romanian, .russian, .slovak, .swedish, .tamil, .telugu, .thai, .turkish, .ukrainian,
    .urdu, .vietnamese, .simplifiedChinese, .traditionalChinese,
  ]

  static func of(_ text: String) -> [String: Double] {
    let recognizer = NLLanguageRecognizer()
    recognizer.languageConstraints = known
    recognizer.processString(text)
    let found = recognizer.languageHypotheses(withMaximum: known.count)
    return Dictionary(uniqueKeysWithValues: found.map { ($0.key.rawValue, $0.value) })
  }
}

/// Mobile data or not (mobile/lib/services/network_type.dart), for "use less data for calls".
/// The path monitor runs from the first question on; Dart asks again at every call quality check.
/// After "watch" it also tells Dart ("available") when the phone loses its networks, when one is
/// back and when another one takes over (mobile/lib/state/network.dart).
final class NetworkType {
  static let shared = NetworkType()
  private let monitor = NWPathMonitor()
  private let queue = DispatchQueue(label: "dialog.network")
  private let lock = NSLock()
  private var cellular = false
  private var started = false
  /// The last path the monitor reported; nil before the first one.
  private var latest: NWPath?

  // Main thread only.
  private var channel: FlutterMethodChannel?
  private var watching = false
  /// What Dart was last told: whether there is a network, and through which interface.
  private var told: (available: Bool, interface: String?)?

  func attach(_ messenger: FlutterBinaryMessenger) {
    let channel = FlutterMethodChannel(name: "dialog/network", binaryMessenger: messenger)
    channel.setMethodCallHandler(handle)
    self.channel = channel
  }

  private func tell(_ path: NWPath) {
    guard watching else { return }
    // .requiresConnection (a VPN on demand, for example): a connection may bring the network up.
    let now = (available: path.status != .unsatisfied, interface: path.availableInterfaces.first?.name)
    if let told = told, told.available == now.available, !now.available || told.interface == now.interface { return }
    told = now
    channel?.invokeMethod("available", arguments: now.available)
  }

  func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "isCellular":
      lock.lock()
      startIfNeeded()
      let on = cellular
      lock.unlock()
      result(on)
    case "watch":
      watching = true
      told = nil
      lock.lock()
      startIfNeeded()
      let path = latest
      lock.unlock()
      // Otherwise the monitor's first report, which comes right after its start.
      if let path = path { tell(path) }
      result(nil)
    // The type of the network in use, for the call's statistics: wifi, ethernet, cellular,
    // other or none (Wi-Fi or a cable wins when the phone has both).
    case "kind":
      lock.lock()
      startIfNeeded()
      lock.unlock()
      let path = monitor.currentPath
      let kind: String
      if path.status != .satisfied {
        kind = "none"
      } else if path.usesInterfaceType(.wifi) {
        kind = "wifi"
      } else if path.usesInterfaceType(.wiredEthernet) {
        kind = "ethernet"
      } else if path.usesInterfaceType(.cellular) {
        kind = "cellular"
      } else {
        kind = "other"
      }
      result(kind)
    // The phone's model identifier and system for the call's statistics ("iPhone15,2",
    // "iOS 18.2"): nothing that names this phone or its owner (not the device's name).
    case "device":
      var info = utsname()
      uname(&info)
      let model = withUnsafeBytes(of: &info.machine) { raw in
        String(decoding: raw.prefix(while: { $0 != 0 }), as: UTF8.self)
      }
      result(["model": model, "os": "iOS \(UIDevice.current.systemVersion)"])
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  /// Starts the path monitor on the first question (called with the lock held).
  private func startIfNeeded() {
    if started { return }
    started = true
    monitor.pathUpdateHandler = { [weak self] path in
      // Wi-Fi or a cable wins when the phone has both.
      let on = path.status == .satisfied && path.usesInterfaceType(.cellular)
        && !path.usesInterfaceType(.wifi) && !path.usesInterfaceType(.wiredEthernet)
      self?.lock.lock()
      self?.cellular = on
      self?.latest = path
      self?.lock.unlock()
      DispatchQueue.main.async { self?.tell(path) }
    }
    monitor.start(queue: queue)
    let path = monitor.currentPath
    cellular = path.usesInterfaceType(.cellular) && !path.usesInterfaceType(.wifi) && !path.usesInterfaceType(.wiredEthernet)
  }
}

/// Native side of mobile/lib/services/video_shrink.dart: a video sent in standard quality is
/// re-encoded at 720p (H.264 / AAC in MP4) by the system's encoder, with the location and other
/// metadata left out. Anything that fails answers false and the original is sent. Of the video of
/// a story only the piece from "startMs" to "endMs" is kept when they are given, and it is made
/// again with a smaller picture while it is larger than "maxBytes".
enum VideoShrink {
  /// The one in progress (main thread only), for its progress and for cancelling it.
  private static var current: AVAssetExportSession?
  /// Stopped by the user (main thread only): no smaller one is tried then.
  private static var cancelled = false

  static func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "progress":
      result(Double(current?.progress ?? 0))
      return
    case "cancel":
      cancelled = true
      current?.cancelExport()
      result(nil)
      return
    case "frame":
      VideoFrame.handle(call, result)
      return
    default:
      break
    }
    guard call.method == "shrink",
      let args = call.arguments as? [String: Any],
      let input = args["input"] as? String,
      let output = args["output"] as? String
    else {
      result(FlutterMethodNotImplemented)
      return
    }
    let asset = AVURLAsset(url: URL(fileURLWithPath: input))
    var range: CMTimeRange?
    if let start = args["startMs"] as? Int, let end = args["endMs"] as? Int, end > start {
      range = CMTimeRange(
        start: CMTime(value: Int64(start), timescale: 1000), end: CMTime(value: Int64(end), timescale: 1000))
    }
    let maxBytes = args["maxBytes"] as? Int
    let presets =
      maxBytes == nil
      ? [AVAssetExportPreset1280x720]
      : [AVAssetExportPreset1280x720, AVAssetExportPreset960x540, AVAssetExportPreset640x480]
    cancelled = false
    shrink(asset, to: URL(fileURLWithPath: output), presets: presets, range: range, maxBytes: maxBytes, result)
  }

  /// One try for each of `presets`, until one is no larger than `maxBytes`.
  private static func shrink(
    _ asset: AVURLAsset, to out: URL, presets: [String], range: CMTimeRange?, maxBytes: Int?,
    _ result: @escaping FlutterResult
  ) {
    guard let preset = presets.first, let export = AVAssetExportSession(asset: asset, presetName: preset) else {
      result(false)
      return
    }
    try? FileManager.default.removeItem(at: out)
    export.outputURL = out
    export.outputFileType = .mp4
    export.shouldOptimizeForNetworkUse = true
    export.metadataItemFilter = AVMetadataItemFilter.forSharing()
    if let range = range { export.timeRange = range }
    current = export
    export.exportAsynchronously {
      let done = export.status == .completed
      let size = (try? FileManager.default.attributesOfItem(atPath: out.path)[.size] as? Int) ?? 0
      let ok = done && (maxBytes.map { size <= $0 } ?? true)
      if !ok { try? FileManager.default.removeItem(at: out) }
      DispatchQueue.main.async {
        if current === export { current = nil }
        if done && !ok && !cancelled && presets.count > 1 {
          shrink(asset, to: out, presets: Array(presets.dropFirst()), range: range, maxBytes: maxBytes, result)
        } else {
          result(ok)
        }
      }
    }
  }
}

/// Native side of mobile/lib/services/video_frame.dart: a still frame of a video, from a file or
/// from bytes in memory, handed back as a JPEG in memory. Anything that fails answers nil.
enum VideoFrame {
  private static let maxSide: CGFloat = 320
  private static let timeout: TimeInterval = 4

  static func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any]
    let path = args?["path"] as? String
    let bytes = (args?["bytes"] as? FlutterStandardTypedData)?.data
    let mime = args?["mime"] as? String ?? ""
    // Reading the header blocks: not on the main thread.
    DispatchQueue.global(qos: .userInitiated).async {
      let frame: [String: Any]?
      if let path = path {
        frame = take(AVURLAsset(url: URL(fileURLWithPath: path)))
      } else if let bytes = bytes {
        let source = MemoryVideo(bytes, mime: mime)
        // The asset holds its loader's delegate weakly.
        frame = withExtendedLifetime(source) { take(source.asset) }
      } else {
        frame = nil
      }
      DispatchQueue.main.async { result(frame) }
    }
  }

  private static func take(_ asset: AVURLAsset) -> [String: Any]? {
    guard let track = asset.tracks(withMediaType: .video).first else { return nil }
    // As displayed: a phone held upright records a turned picture.
    let shown = CGRect(origin: .zero, size: track.naturalSize).applying(track.preferredTransform)
    let width = Int(abs(shown.width).rounded())
    let height = Int(abs(shown.height).rounded())
    guard width > 0, height > 0 else { return nil }
    let length = asset.duration.seconds
    let duration = length.isFinite && length > 0 ? length : 0

    let generator = AVAssetImageGenerator(asset: asset)
    generator.appliesPreferredTrackTransform = true
    generator.maximumSize = CGSize(width: maxSide, height: maxSide)
    // Without limits the first key frame may be taken, often black.
    generator.requestedTimeToleranceBefore = CMTime(seconds: 0.5, preferredTimescale: 600)
    generator.requestedTimeToleranceAfter = CMTime(seconds: 0.5, preferredTimescale: 600)
    // Past a fade-in, but inside a very short clip.
    let at = CMTime(seconds: min(1, duration / 2), preferredTimescale: 600)
    let done = DispatchSemaphore(value: 0)
    var jpeg: Data?
    generator.generateCGImagesAsynchronously(forTimes: [NSValue(time: at)]) { _, image, _, _, _ in
      jpeg = image.flatMap { UIImage(cgImage: $0).jpegData(compressionQuality: 0.8) }
      done.signal()
    }
    guard done.wait(timeout: .now() + timeout) == .success else {
      generator.cancelAllCGImageGeneration()
      return nil
    }
    guard let data = jpeg else { return nil }
    return [
      "jpeg": FlutterStandardTypedData(bytes: data),
      "width": width,
      "height": height,
      "durationMs": Int(duration * 1000),
    ]
  }
}

/// A video held in memory, read by AVFoundation through a made-up address: a decrypted video is
/// never written to disk to take a frame of it.
private final class MemoryVideo: NSObject, AVAssetResourceLoaderDelegate {
  let asset: AVURLAsset
  private let data: Data
  private let type: UTType
  private let queue = DispatchQueue(label: "dialog.video-frame")

  init(_ data: Data, mime: String) {
    self.data = data
    type = UTType(mimeType: mime) ?? .mpeg4Movie
    asset = AVURLAsset(url: URL(string: "dialog-memory://video")!)
    super.init()
    asset.resourceLoader.setDelegate(self, queue: queue)
  }

  func resourceLoader(
    _ resourceLoader: AVAssetResourceLoader,
    shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest
  ) -> Bool {
    if let info = request.contentInformationRequest {
      info.contentType = type.identifier
      info.contentLength = Int64(data.count)
      info.isByteRangeAccessSupported = true
    }
    if let wanted = request.dataRequest {
      let from = min(max(0, Int(wanted.currentOffset)), data.count)
      let length = wanted.requestsAllDataToEndOfResource ? data.count - from : wanted.requestedLength
      let to = min(data.count, from + max(0, length))
      if from < to { wanted.respond(with: data.subdata(in: data.startIndex + from..<data.startIndex + to)) }
    }
    request.finishLoading()
    return true
  }
}

/// Native side of mobile/lib/services/note_recorder.dart: records a video message, the same as on
/// Android (NoteRecorder.kt). The camera's pictures go to the preview and to the encoder (H.264 /
/// AAC in MP4), which cuts them to a square, so the file needs no second pass and the camera can
/// be changed while recording. It writes only the file it was given; the app deletes it. One at
/// a time.
final class NoteRecorder: NSObject, FlutterTexture, AVCaptureVideoDataOutputSampleBufferDelegate,
  AVCaptureAudioDataOutputSampleBufferDelegate
{
  static let shared = NoteRecorder()

  private static let side = 480
  /// The camera gave no picture for this long: given up.
  private static let startTimeout: TimeInterval = 6

  private var textures: FlutterTextureRegistry?
  private var channel: FlutterMethodChannel?

  /// Everything below runs on this queue, except where it says otherwise.
  private let queue = DispatchQueue(label: "dialog.video-note")
  private var session: AVCaptureSession?
  private var camera: AVCaptureDeviceInput?
  private var videoOutput: AVCaptureVideoDataOutput?
  private var audioOutput: AVCaptureAudioDataOutput?
  private var writer: AVAssetWriter?
  private var videoInput: AVAssetWriterInput?
  private var audioInput: AVAssetWriterInput?
  private var file: URL?
  private var front = true
  private var orientation = AVCaptureVideoOrientation.portrait
  private var textureId: Int64 = 0
  /// Grows with every recording: what an earlier one still reports is ignored.
  private var turn = 0
  private var starting: FlutterResult?
  private var flipping: FlutterResult?
  private var paused = false
  /// Set by resuming: the next picture goes on where the recording was paused.
  private var resumed = false
  /// The paused stretches, taken out of the times of what follows.
  private var skipped = CMTime.zero
  private var lastVideo = CMTime.invalid
  private var lastAudio = CMTime.invalid
  /// How the app's audio was set up before, put back afterwards.
  private var audioBefore: (AVAudioSession.Category, AVAudioSession.Mode, AVAudioSession.CategoryOptions)?

  /// The latest picture, also read by Flutter's own thread.
  private let lock = NSLock()
  private var latest: CVPixelBuffer?

  #if targetEnvironment(simulator)
    private var pattern: DispatchSourceTimer?
  #endif

  func attach(_ textures: FlutterTextureRegistry, _ channel: FlutterMethodChannel) {
    self.textures = textures
    self.channel = channel
    for name in [Notification.Name.AVCaptureSessionWasInterrupted, .AVCaptureSessionRuntimeError] {
      NotificationCenter.default.addObserver(self, selector: #selector(interrupted), name: name, object: nil)
    }
  }

  /// True when the call was one of ours. On the main thread.
  func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) -> Bool {
    let args = call.arguments as? [String: Any]
    let answer: FlutterResult = { value in DispatchQueue.main.async { result(value) } }
    switch call.method {
    case "notePermission":
      AVCaptureDevice.requestAccess(for: .video) { video in
        guard video else { return answer(false) }
        AVCaptureDevice.requestAccess(for: .audio) { answer($0) }
      }
    case "noteStart":
      guard let path = args?["path"] as? String else {
        result(nil)
        return true
      }
      let front = args?["front"] as? Bool ?? true
      let orientation = Self.interfaceOrientation()
      queue.async { self.start(URL(fileURLWithPath: path), front: front, orientation: orientation, answer) }
    case "notePause", "noteResume":
      let pause = call.method == "notePause"
      queue.async {
        guard self.writer != nil, self.starting == nil else { return answer(false) }
        if self.paused, !pause { self.resumed = true }
        self.paused = pause
        answer(true)
      }
    case "noteFlip":
      queue.async { self.flip(answer) }
    case "noteStop":
      queue.async { self.stop(answer) }
    case "noteCancel":
      queue.async {
        self.discard()
        answer(nil)
      }
    // Voice messages (mobile/lib/services/microphone.dart). On this queue: a video message that
    // is still being closed has let go of the microphone when these answer.
    case "micPrepare":
      queue.async { answer(self.prepareMicrophone()) }
    case "micReset":
      let error = args?["error"] as? String ?? ""
      queue.async { answer(self.resetMicrophone(after: error)) }
    case "micGiveUp":
      let error = args?["error"] as? String ?? ""
      queue.async {
        self.giveUpMicrophone(after: error)
        answer(nil)
      }
    default:
      return false
    }
    return true
  }

  private static func interfaceOrientation() -> AVCaptureVideoOrientation {
    let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
    switch scene?.interfaceOrientation {
    case .landscapeLeft: return .landscapeLeft
    case .landscapeRight: return .landscapeRight
    case .portraitUpsideDown: return .portraitUpsideDown
    default: return .portrait
    }
  }

  private static func device(front: Bool) -> AVCaptureDevice? {
    AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: front ? .front : .back)
  }

  private func start(_ url: URL, front: Bool, orientation: AVCaptureVideoOrientation, _ answer: @escaping FlutterResult) {
    discard()
    turn += 1
    let mine = turn
    self.front = front
    self.orientation = orientation
    file = url
    starting = answer
    do {
      try prepareAudio()
      try prepareWriter(url)
      try prepareSession()
    } catch {
      return fail()
    }
    textureId = textures?.register(self) ?? 0
    session?.startRunning()
    #if targetEnvironment(simulator)
      if camera == nil { startPattern() }
    #endif
    queue.asyncAfter(deadline: .now() + Self.startTimeout) {
      if self.turn == mine, self.starting != nil { self.fail() }
    }
  }

  /// The microphone, with the sound of the app on the loudspeaker as for voice messages.
  private func prepareAudio() throws {
    let audio = AVAudioSession.sharedInstance()
    audioBefore = (audio.category, audio.mode, audio.categoryOptions)
    try audio.setCategory(.playAndRecord, mode: .videoRecording, options: [.defaultToSpeaker, .allowBluetooth])
    try audio.setActive(true)
  }

  private func prepareWriter(_ url: URL) throws {
    let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
    // Nothing of it outside its own protected folder.
    writer.directoryForTemporaryFiles = url.deletingLastPathComponent()
    let video = AVAssetWriterInput(
      mediaType: .video,
      outputSettings: [
        AVVideoCodecKey: AVVideoCodecType.h264,
        AVVideoWidthKey: Self.side,
        AVVideoHeightKey: Self.side,
        // Cut to the square, not squeezed into it.
        AVVideoScalingModeKey: AVVideoScalingModeResizeAspectFill,
        AVVideoCompressionPropertiesKey: [
          AVVideoAverageBitRateKey: 1_000_000,
          AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
        ],
      ])
    let audio = AVAssetWriterInput(
      mediaType: .audio,
      outputSettings: [
        AVFormatIDKey: kAudioFormatMPEG4AAC,
        AVSampleRateKey: 44_100,
        AVNumberOfChannelsKey: 1,
        AVEncoderBitRateKey: 64_000,
      ])
    for input in [video, audio] {
      input.expectsMediaDataInRealTime = true
      guard writer.canAdd(input) else { throw CocoaError(.featureUnsupported) }
      writer.add(input)
    }
    guard writer.startWriting() else { throw writer.error ?? CocoaError(.fileWriteUnknown) }
    try? FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: url.path)
    self.writer = writer
    videoInput = video
    audioInput = audio
  }

  private func prepareSession() throws {
    let session = AVCaptureSession()
    // Set up here (prepareAudio) and put back afterwards.
    session.automaticallyConfiguresApplicationAudioSession = false
    session.beginConfiguration()
    if session.canSetSessionPreset(.vga640x480) { session.sessionPreset = .vga640x480 }
    // An iPad or iPhone with one camera only records with that one.
    if let device = Self.device(front: front) ?? Self.device(front: !front) {
      let input = try AVCaptureDeviceInput(device: device)
      guard session.canAddInput(input) else { throw CocoaError(.featureUnsupported) }
      session.addInput(input)
      camera = input
      front = device.position == .front
    } else {
      #if !targetEnvironment(simulator)
        throw CocoaError(.featureUnsupported)
      #endif
    }
    if let microphone = AVCaptureDevice.default(for: .audio) {
      let input = try AVCaptureDeviceInput(device: microphone)
      if session.canAddInput(input) { session.addInput(input) }
    }
    let video = AVCaptureVideoDataOutput()
    video.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
    video.setSampleBufferDelegate(self, queue: queue)
    if session.canAddOutput(video) { session.addOutput(video) }
    let audio = AVCaptureAudioDataOutput()
    audio.setSampleBufferDelegate(self, queue: queue)
    if session.canAddOutput(audio) { session.addOutput(audio) }
    videoOutput = video
    audioOutput = audio
    aim()
    session.commitConfiguration()
    self.session = session
  }

  /// Upright pictures, and never mirrored: others see the person as they are (the app mirrors
  /// the preview by itself).
  private func aim() {
    guard let connection = videoOutput?.connection(with: .video) else { return }
    if connection.isVideoOrientationSupported { connection.videoOrientation = orientation }
    if connection.isVideoMirroringSupported {
      connection.automaticallyAdjustsVideoMirroring = false
      connection.isVideoMirrored = false
    }
  }

  /// The other camera; answers once its picture is there.
  private func flip(_ answer: @escaping FlutterResult) {
    guard let session = session, let old = camera, starting == nil, flipping == nil,
      let device = Self.device(front: !front), let input = try? AVCaptureDeviceInput(device: device)
    else { return answer(nil) }
    session.beginConfiguration()
    session.removeInput(old)
    if session.canAddInput(input) {
      session.addInput(input)
      camera = input
      front.toggle()
    } else {
      session.addInput(old)
    }
    aim()
    session.commitConfiguration()
    flipping = answer
  }

  func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
    if output === videoOutput {
      took(picture: sample)
    } else if output === audioOutput, starting == nil, !paused, !resumed {
      append(sample, to: audioInput, last: &lastAudio)
    }
  }

  private func took(picture sample: CMSampleBuffer) {
    guard let writer = writer, let pixels = CMSampleBufferGetImageBuffer(sample) else { return }
    lock.lock()
    latest = pixels
    lock.unlock()
    let id = textureId
    DispatchQueue.main.async { self.textures?.textureFrameAvailable(id) }
    let time = CMSampleBufferGetPresentationTimeStamp(sample)
    if starting != nil {
      // From the first picture on: no black start.
      writer.startSession(atSourceTime: time)
    } else if resumed {
      resumed = false
      if lastVideo.isValid {
        // One picture after the last one before the pause.
        let next = CMTimeAdd(lastVideo, CMTime(value: 1, timescale: 30))
        skipped = CMTimeSubtract(time, next)
      }
    }
    if !paused { append(sample, to: videoInput, last: &lastVideo) }
    if writer.status == .failed { return fail() }
    let answer: [String: Any] = [
      "texture": id, "width": CVPixelBufferGetWidth(pixels), "height": CVPixelBufferGetHeight(pixels), "front": front,
    ]
    starting?(answer)
    starting = nil
    flipping?(answer)
    flipping = nil
  }

  private func append(_ sample: CMSampleBuffer, to input: AVAssetWriterInput?, last: inout CMTime) {
    guard let input = input, input.isReadyForMoreMediaData else { return }
    var timing = CMSampleTimingInfo()
    guard CMSampleBufferGetSampleTimingInfo(sample, at: 0, timingInfoOut: &timing) == noErr else { return }
    timing.presentationTimeStamp = CMTimeSubtract(timing.presentationTimeStamp, skipped)
    timing.decodeTimeStamp = .invalid
    // Sound from the paused stretch that arrives late.
    if last.isValid, timing.presentationTimeStamp <= last { return }
    var moved: CMSampleBuffer?
    CMSampleBufferCreateCopyWithNewTiming(
      allocator: kCFAllocatorDefault, sampleBuffer: sample, sampleTimingEntryCount: 1, sampleTimingArray: &timing,
      sampleBufferOut: &moved)
    if let moved = moved, input.append(moved) { last = timing.presentationTimeStamp }
  }

  private func stop(_ answer: @escaping FlutterResult) {
    guard let writer = writer, let file = file, lastVideo.isValid, writer.status == .writing else {
      discard()
      return answer(false)
    }
    videoInput?.markAsFinished()
    audioInput?.markAsFinished()
    self.writer = nil
    self.file = nil
    release()
    writer.finishWriting {
      let ok = writer.status == .completed
      if !ok { try? FileManager.default.removeItem(at: file) }
      answer(ok)
    }
  }

  /// The recording is given up and its file deleted.
  private func discard() {
    if writer?.status == .writing { writer?.cancelWriting() }
    writer = nil
    if let file = file { try? FileManager.default.removeItem(at: file) }
    file = nil
    release()
  }

  /// The camera or the encoder gave up: nothing is kept.
  private func fail() {
    guard let path = file?.path else { return }
    let told = starting == nil
    discard()
    if told { DispatchQueue.main.async { self.channel?.invokeMethod("noteFailed", arguments: path) } }
  }

  /// The app was left, or a call took the camera or the microphone.
  @objc private func interrupted(_ note: Notification) {
    queue.async {
      if let session = self.session, note.object as? AVCaptureSession === session { self.fail() }
    }
  }

  private func release() {
    starting?(nil)
    starting = nil
    flipping?(nil)
    flipping = nil
    #if targetEnvironment(simulator)
      pattern?.cancel()
      pattern = nil
    #endif
    closeSession()
    camera = nil
    videoOutput = nil
    audioOutput = nil
    videoInput = nil
    audioInput = nil
    paused = false
    resumed = false
    skipped = .zero
    lastVideo = .invalid
    lastAudio = .invalid
    if textureId != 0 {
      let id = textureId
      textureId = 0
      DispatchQueue.main.async { self.textures?.unregisterTexture(id) }
    }
    lock.lock()
    latest = nil
    lock.unlock()
    if let before = audioBefore {
      audioBefore = nil
      restoreAudio(before)
    }
  }

  /// Stops the capture and takes it apart, so that the microphone is free when this returns and
  /// not whenever the session object goes away.
  private func closeSession() {
    guard let session = session else { return }
    self.session = nil
    videoOutput?.setSampleBufferDelegate(nil, queue: nil)
    audioOutput?.setSampleBufferDelegate(nil, queue: nil)
    session.stopRunning()
    session.beginConfiguration()
    session.inputs.forEach { session.removeInput($0) }
    session.outputs.forEach { session.removeOutput($0) }
    session.commitConfiguration()
  }

  /// As voice messages are recorded (features/conversation/voice.dart).
  private static let voiceOptions: AVAudioSession.CategoryOptions = [.defaultToSpeaker, .allowBluetooth, .allowBluetoothA2DP]

  /// Whether CallKit knows a call, and whether that call has the audio session.
  private static func call() -> (known: Bool, audio: Bool) {
    DispatchQueue.main.sync { (VoipCalls.shared.hasCalls, VoipCalls.shared.hasAudio) }
  }

  /// Puts the app's audio back as it was before the video message.
  private func restoreAudio(_ before: (AVAudioSession.Category, AVAudioSession.Mode, AVAudioSession.CategoryOptions)) {
    let audio = AVAudioSession.sharedInstance()
    let call = Self.call()
    if call.audio {
      // The call took the session over: it stays active and keeps its category. Only the mode
      // of the video message goes, where the call did not set its own.
      guard audio.mode == .videoRecording else { return }
      let rtc = RTCAudioSession.sharedInstance()
      rtc.lockForConfiguration()
      defer { rtc.unlockForConfiguration() }
      Self.attempt("call mode") { try audio.setMode(.voiceChat) }
      return
    }
    // Music of another app goes on. (The session is inactive afterwards even when this throws.)
    Self.attempt("deactivate") { try audio.setActive(false, options: .notifyOthersOnDeactivation) }
    if call.known {
      // Ringing: WebRTC keeps a category that can record as it finds it, so one that cannot
      // would leave the call without a microphone.
      Self.attempt("before call") { try audio.setCategory(.playAndRecord, mode: .default, options: Self.voiceOptions) }
      return
    }
    let (category, mode, options) = before
    // The mode of a video recording is never what to go back to.
    let restored = Self.attempt("restore") {
      try audio.setCategory(category, mode: mode == .videoRecording ? .default : mode, options: options)
    }
    if !restored { Self.attempt("playback") { try audio.setCategory(.playback, mode: .default, options: []) } }
  }

  /// Before a voice message: true once the microphone is free. The recorder's plugin sets the
  /// category but not the mode, so a mode left by something else (a camera) is cleared here.
  private func prepareMicrophone() -> Bool {
    guard session == nil, !Self.call().known else { return false }
    let audio = AVAudioSession.sharedInstance()
    if audio.mode != .default {
      Self.attempt("clear mode") { try audio.setCategory(.playAndRecord, mode: .default, options: Self.voiceOptions) }
    }
    return true
  }

  /// A voice message could not start: the audio session is closed and set up again from
  /// scratch. False when it is not ours to touch (a call) or still refuses.
  private func resetMicrophone(after error: String) -> Bool {
    Self.log("recording failed: \(error)")
    guard session == nil, !Self.call().known else { return false }
    let audio = AVAudioSession.sharedInstance()
    Self.attempt("reset: deactivate") { try audio.setActive(false) }
    Self.attempt("reset: input") { try audio.setPreferredInput(nil) }
    let set = Self.attempt("reset: category") { try audio.setCategory(.playAndRecord, mode: .default, options: Self.voiceOptions) }
    let active = Self.attempt("reset: activate") { try audio.setActive(true) }
    return set && active
  }

  /// The second try failed too: music of another app goes on.
  private func giveUpMicrophone(after error: String) {
    Self.log("recording failed again: \(error)")
    guard session == nil, !Self.call().known else { return }
    Self.attempt("give up: deactivate") {
      try AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
  }

  /// Runs one step on the audio session; a failure is logged and answered with false.
  @discardableResult
  private static func attempt(_ step: String, _ block: () throws -> Void) -> Bool {
    do {
      try block()
      return true
    } catch {
      let e = error as NSError
      log("\(step) failed: \(e.domain) \(e.code)")
      return false
    }
  }

  /// Failures only, in every build (the system log), with the state of the audio session: no
  /// names, ids or content. Test builds also keep them in CallAudioLog's file.
  private static func log(_ line: String) {
    let s = AVAudioSession.sharedInstance()
    let ins = s.currentRoute.inputs.map { $0.portType.rawValue }.joined(separator: ",")
    let text = "MIC \(line) | category=\(s.category.rawValue) mode=\(s.mode.rawValue) options=\(s.categoryOptions.rawValue) "
      + "in=[\(ins)] inputAvailable=\(s.isInputAvailable) channels=\(s.inputNumberOfChannels) rate=\(Int(s.sampleRate)) "
      + "otherAudio=\(s.isOtherAudioPlaying)"
    NSLog("[audio] %@", text)
    DispatchQueue.main.async { CallAudioLog.add(text) }
  }

  func copyPixelBuffer() -> Unmanaged<CVPixelBuffer>? {
    lock.lock()
    defer { lock.unlock() }
    return latest.map { Unmanaged.passRetained($0) }
  }

  #if targetEnvironment(simulator)
    /// Simulators have no camera: a moving pattern stands in for it, so that everything after
    /// the camera can be tried there.
    private func startPattern() {
      let timer = DispatchSource.makeTimerSource(queue: queue)
      var n = 0
      timer.schedule(deadline: .now(), repeating: 1.0 / 30)
      timer.setEventHandler { [weak self] in
        n += 1
        var made: CVPixelBuffer?
        let options = [kCVPixelBufferIOSurfacePropertiesKey: [:], kCVPixelBufferMetalCompatibilityKey: true] as CFDictionary
        CVPixelBufferCreate(nil, 480, 640, kCVPixelFormatType_32BGRA, options, &made)
        guard let self = self, let pixels = made else { return }
        CVPixelBufferLockBaseAddress(pixels, [])
        let row = CVPixelBufferGetBytesPerRow(pixels)
        let bytes = CVPixelBufferGetBaseAddress(pixels)!.assumingMemoryBound(to: UInt8.self)
        for y in 0..<640 {
          for x in 0..<480 {
            let at = y * row + x * 4
            let ball = (x - 240) * (x - 240) + (y - 320) * (y - 320) < 14400
            bytes[at] = UInt8(x * 255 / 480)
            bytes[at + 1] = ball ? 230 : UInt8(y * 255 / 640)
            bytes[at + 2] = UInt8((x + n * 6) % 480 * 255 / 480)
            bytes[at + 3] = 255
          }
        }
        CVPixelBufferUnlockBaseAddress(pixels, [])
        var format: CMVideoFormatDescription?
        CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pixels, formatDescriptionOut: &format)
        var timing = CMSampleTimingInfo(
          duration: CMTime(value: 1, timescale: 30), presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
          decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(
          allocator: nil, imageBuffer: pixels, formatDescription: format!, sampleTiming: &timing, sampleBufferOut: &sample)
        if let sample = sample { self.took(picture: sample) }
      }
      timer.resume()
      pattern = timer
    }
  #endif
}

/// Native side of mobile/lib/services/security.dart.
enum SecurityChannel {
  static func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "setScreenSecurity":
      PrivacyScreen.shared.enabled = (call.arguments as? Bool) ?? true
      result(nil)
    case "copySensitive":
      let args = call.arguments as? [String: Any]
      let text = args?["text"] as? String ?? ""
      let seconds = args?["seconds"] as? Int ?? 60
      // Local only (no Universal Clipboard to the user's other devices) and removed by the
      // system after `seconds`, without the app having to read the pasteboard back.
      UIPasteboard.general.setItems(
        [["public.utf8-plain-text": text]],
        options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(TimeInterval(seconds))]
      )
      result(nil)
    case "protectDirectory":
      let args = call.arguments as? [String: Any]
      guard let path = args?["path"] as? String else {
        result(nil)
        return
      }
      let level: FileProtectionType
      switch args?["level"] as? String {
      case "complete": level = .complete
      case "completeUnlessOpen": level = .completeUnlessOpen
      default: level = .completeUntilFirstUserAuthentication
      }
      try? FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
      try? FileManager.default.setAttributes([.protectionKey: level], ofItemAtPath: path)
      // Never in iCloud or computer backups (like Android's allowBackup="false"). The key
      // saved by "remember on this phone" is in the Keychain, on this device only.
      var url = URL(fileURLWithPath: path, isDirectory: true)
      var values = URLResourceValues()
      values.isExcludedFromBackup = true
      try? url.setResourceValues(values)
      result(nil)
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}

/// Screen security (setting "Block screenshots", on by default): covers the app while it is
/// inactive (so the app switcher snapshot shows no content) and while the screen is recorded,
/// mirrored or captured, and keeps the app's windows out of screenshots (they come out black).
/// iOS has no API to block screenshots. What it has is a per-layer flag, set by a secure text
/// field on the layer that draws its text, which makes the system leave that layer and
/// everything below it out of screenshots, recordings and mirroring. Here the flag is put
/// straight on each window's layer: a throwaway secure field is lent the window's layer for the
/// instant in which it sets or clears the flag. The layer tree is never rearranged (moving the
/// window's layer inside a field's layer, as done here before, is undone or broken by UIKit on
/// current iOS). It relies on UIKit behaviour rather than a documented contract: should a
/// future iOS change it, screenshots show the app again, nothing else breaks.
final class PrivacyScreen {
  static let shared = PrivacyScreen()

  var enabled = true {
    didSet { update() }
  }

  private var inactive = false
  private var cover: UIView?
  /// Windows whose layer carries the flag now (so turning the setting off clears exactly those).
  private let hidden = NSHashTable<UIWindow>.weakObjects()
  /// Windows UIKit made by itself (text effects, keyboard host): not all are listed by the scene.
  private let seen = NSHashTable<UIWindow>.weakObjects()

  func start() {
    let nc = NotificationCenter.default
    nc.addObserver(forName: UIScene.willDeactivateNotification, object: nil, queue: .main) { [weak self] _ in
      self?.inactive = true
      self?.update()
    }
    nc.addObserver(forName: UIScene.didActivateNotification, object: nil, queue: .main) { [weak self] _ in
      self?.inactive = false
      self?.update()
    }
    nc.addObserver(forName: UIScreen.capturedDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
      self?.update()
    }
    // Every window of the app, also the ones UIKit creates by itself (menus, text effects).
    nc.addObserver(forName: UIWindow.didBecomeVisibleNotification, object: nil, queue: .main) { [weak self] n in
      guard let self, let window = n.object as? UIWindow else { return }
      self.seen.add(window)
      if self.enabled { self.setHidden(true, window: window) }
    }
  }

  private var windows: [UIWindow] {
    UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap { $0.windows }
  }

  private func update() {
    if enabled {
      windows.forEach { seen.add($0) }
      seen.allObjects.forEach { setHidden(true, window: $0) }
    } else {
      hidden.allObjects.forEach { setHidden(false, window: $0) }
    }
    let all = windows
    guard let window = all.first(where: { $0.isKeyWindow }) ?? all.first else { return }
    let show = enabled && (inactive || window.screen.isCaptured)
    if show {
      if cover == nil {
        // Opaque (a blur would still let shapes and colors through).
        let v = UIView(frame: window.bounds)
        v.backgroundColor = .systemBackground
        v.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        window.addSubview(v)
        cover = v
      }
      if let cover = cover { window.bringSubviewToFront(cover) }
    } else {
      cover?.removeFromSuperview()
      cover = nil
    }
  }

  /// Sets or clears the "leave out of captures" flag on the window's layer. Does nothing when
  /// UIKit's secure field is not built the way this expects.
  private func setHidden(_ on: Bool, window: UIWindow) {
    let field = UITextField()
    guard let canvas = field.subviews.first(where: { String(describing: type(of: $0)).contains("TextLayoutCanvasView") })
    else { return }
    let own = canvas.layer
    let layer = window.layer
    let delegate = layer.delegate
    canvas.setValue(layer, forKey: "layer")
    // Both ways, so the field has a change to apply whatever state it started in.
    field.isSecureTextEntry = !on
    field.isSecureTextEntry = on
    // The field's view gets its own layer back before it goes away.
    canvas.setValue(own, forKey: "layer")
    if layer.delegate !== delegate { layer.delegate = delegate }
    if on { hidden.add(window) } else { hidden.remove(window) }
  }
}

/// Test builds only: started by Dart in debug mode alone (services/callkit.dart), so in the
/// App Store build it never runs and writes nothing. What happens to the call's audio when the
/// screen locks: writes the audio session's events (interruptions,
/// route changes, CallKit activation) and, every 3 s while a call is known to CallKit, its state
/// and that of WebRTC's audio engine, to Library/Caches/call-audio.log (and NSLog). No names,
/// ids or content: only audio and app state.
enum CallAudioLog {
  private static var enabled = false
  private static var handle: FileHandle?
  private static var timer: Timer?
  private static let stamp: DateFormatter = {
    let f = DateFormatter()
    f.dateFormat = "HH:mm:ss.SSS"
    return f
  }()

  static func start() {
    guard !enabled,
          let dir = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
    else { return }
    let url = dir.appendingPathComponent("call-audio.log")
    // One file per launch, readable with the phone locked.
    FileManager.default.createFile(atPath: url.path, contents: nil, attributes: [.protectionKey: FileProtectionType.none])
    handle = try? FileHandle(forWritingTo: url)
    enabled = true
    let nc = NotificationCenter.default
    nc.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { n in
      let type = n.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt ?? 99
      let reason = n.userInfo?[AVAudioSessionInterruptionReasonKey] as? UInt ?? 99
      let options = n.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 99
      add("INTERRUPTION type=\(type == 1 ? "began" : "ended") reason=\(reason) options=\(options)")
      state()
    }
    nc.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { n in
      add("ROUTE CHANGE reason=\(n.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt ?? 99)")
      state()
    }
    nc.addObserver(forName: AVAudioSession.mediaServicesWereLostNotification, object: nil, queue: .main) { _ in add("MEDIA SERVICES LOST") }
    nc.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: .main) { _ in add("MEDIA SERVICES RESET") }
    nc.addObserver(forName: NSNotification.Name.AVAudioEngineConfigurationChange, object: nil, queue: .main) { _ in
      add("ENGINE CONFIGURATION CHANGE")
      state()
    }
    for (name, label) in [
      (UIApplication.willResignActiveNotification, "APP will resign active"),
      (UIApplication.didEnterBackgroundNotification, "APP did enter background"),
      (UIApplication.willEnterForegroundNotification, "APP will enter foreground"),
      (UIApplication.didBecomeActiveNotification, "APP did become active"),
      (UIApplication.protectedDataWillBecomeUnavailableNotification, "DEVICE locked (protected data unavailable)"),
      (UIApplication.protectedDataDidBecomeAvailableNotification, "DEVICE unlocked (protected data available)"),
    ] {
      nc.addObserver(forName: name, object: nil, queue: .main) { _ in
        add(label)
        state()
      }
    }
    add("log started")
  }

  /// One line (CallKit and call events are added by VoipCalls).
  static func add(_ line: String) {
    guard enabled else { return }
    let text = "\(stamp.string(from: Date())) \(line)"
    NSLog("[call-audio] %@", line)
    if let data = (text + "\n").data(using: .utf8) { handle?.write(data) }
  }

  /// The audio session and WebRTC's audio engine, now.
  static func state() {
    guard enabled else { return }
        let s = AVAudioSession.sharedInstance()
    let rtc = RTCAudioSession.sharedInstance()
    let adm = FlutterWebRTCPlugin.sharedSingleton()?.peerConnectionFactory?.audioDeviceModule
    let app: String
    switch UIApplication.shared.applicationState {
    case .active: app = "active"
    case .inactive: app = "inactive"
    case .background: app = "background"
    @unknown default: app = "?"
    }
    let outs = s.currentRoute.outputs.map { $0.portType.rawValue }.joined(separator: ",")
    let ins = s.currentRoute.inputs.map { $0.portType.rawValue }.joined(separator: ",")
    var engine = "engine=none"
    if let adm = adm {
      engine = "engineRunning=\(adm.isEngineRunning) recording=\(adm.isRecording) playing=\(adm.isPlaying) micMuted=\(adm.isMicrophoneMuted)"
    }
    add("STATE app=\(app) category=\(s.category.rawValue) mode=\(s.mode.rawValue) options=\(s.categoryOptions.rawValue) "
      + "in=[\(ins)] out=[\(outs)] inputAvailable=\(s.isInputAvailable) otherAudio=\(s.isOtherAudioPlaying) "
      + "rtcActive=\(rtc.isActive) rtcManual=\(rtc.useManualAudio) rtcEnabled=\(rtc.isAudioEnabled) \(engine) "
      + "remaining=\(Int(min(UIApplication.shared.backgroundTimeRemaining, 99999)))")
  }

  /// Every 3 s while a call is in progress.
  static func follow(_ on: Bool) {
    guard enabled, on != (timer != nil) else { return }
    timer?.invalidate()
    timer = nil
    add(on ? "CALL known to CallKit" : "NO call left")
    state()
    if on {
      timer = Timer.scheduledTimer(withTimeInterval: 3, repeats: true) { _ in state() }
    }
  }
}

/// Where the sound of a call goes: earpiece, loudspeaker, Bluetooth headset or wired headset
/// (mobile/lib/state/audio_route.dart, channel "dialog/audio_route"). Dart decides which route
/// to use; this side lists the routes, switches to the one asked for and reports every change.
///
/// Only the route is touched here. CallKit activates and deactivates the audio session
/// (VoipCalls), and flutter_webrtc sets its category (playAndRecord, voice chat mode, Bluetooth
/// allowed): the loudspeaker is an output override and a headset a preferred input, which both
/// leave the session as it is. iOS itself moves the sound to a headset that connects, and back
/// when it goes; Dart follows the reports and puts back the user's earpiece / loudspeaker choice.
final class AudioRoutes {
  static let shared = AudioRoutes()

  private var channel: FlutterMethodChannel?
  private var active = false
  private var observer: NSObjectProtocol?
  private var lastSent: NSDictionary?

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/audio_route", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in
      guard let self = self else {
        result(nil)
        return
      }
      self.handle(call, result)
    }
    channel = ch
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    switch call.method {
    case "start":
      start()
      result(sent(state()))
    case "stop":
      stop()
      result(nil)
    case "state":
      result(state())
    case "select":
      let args = call.arguments as? [String: Any] ?? [:]
      select(kind: args["kind"] as? String ?? "", id: args["id"] as? String ?? "")
      result(sent(state()))
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private func start() {
    guard !active else { return }
    active = true
    lastSent = nil
    observer = NotificationCenter.default.addObserver(
      forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main
    ) { [weak self] _ in
      self?.report()
    }
  }

  private func stop() {
    guard active else { return }
    active = false
    if let o = observer { NotificationCenter.default.removeObserver(o) }
    observer = nil
    // The next call starts from the system's own route: no override or preferred input left.
    let session = AVAudioSession.sharedInstance()
    let rtc = RTCAudioSession.sharedInstance()
    rtc.lockForConfiguration()
    try? session.overrideOutputAudioPort(.none)
    try? session.setPreferredInput(nil)
    rtc.unlockForConfiguration()
  }

  private static func kind(ofInput type: AVAudioSession.Port) -> String? {
    switch type {
    case .bluetoothHFP: return "bluetooth"
    case .headsetMic, .usbAudio: return "wired"
    default: return nil
    }
  }

  private static func route(_ kind: String, _ id: String = "", _ name: String = "") -> [String: String] {
    // Only a headset's name is shown.
    ["kind": kind, "id": id, "name": kind == "bluetooth" ? name : ""]
  }

  private func state() -> [String: Any] {
    let session = AVAudioSession.sharedInstance()
    var routes: [[String: String]] = []
    for port in session.availableInputs ?? [] {
      if let kind = Self.kind(ofInput: port.portType) { routes.append(Self.route(kind, port.uid, port.portName)) }
    }
    // With headphones plugged in the sound cannot be sent to the earpiece (iPads have none).
    let wired = routes.contains { $0["kind"] == "wired" }
    var builtIn: [[String: String]] = []
    if UIDevice.current.userInterfaceIdiom == .phone && !wired { builtIn.append(Self.route("earpiece")) }
    builtIn.append(Self.route("speaker"))
    routes = builtIn + routes

    var current: [String: String]?
    if let out = session.currentRoute.outputs.first {
      let input = session.currentRoute.inputs.first
      switch out.portType {
      case .builtInReceiver:
        current = Self.route("earpiece")
      case .builtInSpeaker:
        current = Self.route("speaker")
      case .bluetoothHFP, .bluetoothA2DP, .bluetoothLE:
        if let i = input, i.portType == .bluetoothHFP {
          // The headset as listed among the inputs (its microphone has its own port id).
          current = Self.route("bluetooth", i.uid, i.portName)
        } else if let listed = routes.first(where: { $0["kind"] == "bluetooth" && $0["name"] == out.portName }) {
          current = listed
        } else {
          // Headphones without a microphone are only seen while they play.
          let r = Self.route("bluetooth", out.uid, out.portName)
          routes.append(r)
          current = r
        }
      case .headphones, .usbAudio:
        if let listed = routes.first(where: { $0["kind"] == "wired" }) {
          current = listed
        } else {
          let r = Self.route("wired", out.uid)
          routes.removeAll { $0["kind"] == "earpiece" }
          routes.append(r)
          current = r
        }
      default:
        current = nil
      }
    }
    return ["routes": routes, "current": current.map { $0 as Any } ?? NSNull()]
  }

  private func select(kind: String, id: String) {
    guard active else { return }
    let session = AVAudioSession.sharedInstance()
    let rtc = RTCAudioSession.sharedInstance()
    rtc.lockForConfiguration()
    defer { rtc.unlockForConfiguration() }
    let inputs = session.availableInputs ?? []
    let builtInMic = inputs.first { $0.portType == .builtInMic }
    do {
      switch kind {
      case "speaker":
        try session.setPreferredInput(builtInMic)
        try session.overrideOutputAudioPort(.speaker)
      case "earpiece":
        // "Default to speaker" (left by flutter_webrtc's loudspeaker switch) would keep the
        // sound on the loudspeaker.
        if session.categoryOptions.contains(.defaultToSpeaker) {
          try session.setCategory(.playAndRecord, mode: session.mode, options: session.categoryOptions.subtracting(.defaultToSpeaker))
        }
        try session.overrideOutputAudioPort(.none)
        try session.setPreferredInput(builtInMic)
      default:
        try session.overrideOutputAudioPort(.none)
        let port = inputs.first { $0.uid == id } ?? inputs.first { Self.kind(ofInput: $0.portType) == kind }
        // No such microphone: headphones without one, which iOS plays to by itself.
        try session.setPreferredInput(port)
      }
    } catch {
      NSLog("audio route \(kind): \(error)")
    }
  }

  /// Sends the state to Dart (once per change).
  private func report() {
    guard active, let ch = channel else { return }
    let s = state()
    let dict = NSDictionary(dictionary: s)
    if let last = lastSent, last.isEqual(dict) { return }
    lastSent = dict
    ch.invokeMethod("changed", arguments: s)
  }

  /// What Dart got in a reply, so the same state is not reported again right after.
  private func sent(_ s: [String: Any]) -> [String: Any] {
    lastSent = NSDictionary(dictionary: s)
    return s
  }
}

/// The app's name as shown on the home screen (Info.plist, set by scripts/brand.mjs); used on
/// the system call screen when the caller's name is not shown.
let appDisplayName = Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
  ?? Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String ?? ""

/// Calls on iOS through CallKit: incoming calls from VoIP pushes (PushKit), and every other
/// call too (outgoing, incoming while the app runs, group calls), reported by Dart. A call that
/// CallKit knows keeps the app running with the screen locked, and CallKit owns the audio
/// session: WebRTC is told when it is activated / deactivated (manual audio), which is what
/// keeps the call's audio going in the background and after interruptions.
/// Dart side: mobile/lib/services/callkit.dart (channel "dialog/voip"); docs/PUSH-SETUP.md.
///
/// A VoIP push carries only a call id and the push tag of the account it is for, never the
/// caller. iOS requires every VoIP push to be reported to CallKit at once (otherwise it stops
/// delivering them), so the call is shown under the app's name (appDisplayName) before Dart
/// runs; Dart then fetches and decrypts the offer and puts the caller's name on the call screen
/// (with "Show who is calling"). The app's own do-not-disturb (prefs.json "dndUntil", written by
/// Dart) ends the reported call right away: it never rings, and the core records it as missed.
///
/// "Calls in the phone's call history" (mobile/lib/state/call_identity.dart): when on, the
/// provider lists our calls in the phone's Recents and a one-to-one call carries a generic
/// handle naming the peer (their account number or account id, from Dart); a tap there starts
/// the app with a call intent (INStartCallIntent), handed to Dart as "callBack". When off, the
/// handle is the app's name and Recents are off. Dart keeps the two settings in effect here
/// (UserDefaults), so a VoIP push that starts the app finds them before Dart runs.
final class VoipCalls: NSObject, PKPushRegistryDelegate, CXProviderDelegate, FlutterSceneLifeCycleDelegate {
  static let shared = VoipCalls()

  private var registry: PKPushRegistry?
  private let provider: CXProvider
  private let controller = CXCallController()
  private var channel: FlutterMethodChannel?
  private var dartReady = false
  /// Events for Dart until it says it is ready (e.g. the app was started by a VoIP push).
  private var pending: [(String, [String: Any])] = []
  private var token: String?
  /// Call id -> CallKit call.
  private var calls: [String: UUID] = [:] {
    didSet { if calls.isEmpty != oldValue.isEmpty { CallAudioLog.follow(!calls.isEmpty) } }
  }
  /// Calls answered on the system screen (or in the app), and our outgoing calls.
  private var answered = Set<String>()
  private var outgoing = Set<String>()
  private var timers: [String: Timer] = [:]
  /// CallKit activated the audio session (and WebRTC audio runs).
  private var audioActive = false
  private var audioTimer: Timer?

  /// For NoteRecorder, on the main thread: a call is known to CallKit; it has the audio session.
  var hasCalls: Bool { !calls.isEmpty }
  var hasAudio: Bool { audioActive }

  private static let showCallerKey = "dialog.callShowCaller"
  private static let historyKey = "dialog.callSystemHistory"

  /// "Calls in the phone's call history" as Dart last said (on until it said otherwise).
  private static var historyOn: Bool {
    UserDefaults.standard.object(forKey: historyKey) as? Bool ?? true
  }

  private static func configuration(history: Bool) -> CXProviderConfiguration {
    let config = CXProviderConfiguration()
    config.supportsVideo = true
    config.maximumCallGroups = 1
    config.maximumCallsPerCallGroup = 1
    config.supportedHandleTypes = [.generic]
    // Calls are listed in the phone's Recents only with the setting (that list may sync to the
    // phone's cloud account).
    config.includesCallsInRecents = history
    return config
  }

  private override init() {
    provider = CXProvider(configuration: VoipCalls.configuration(history: VoipCalls.historyOn))
    super.init()
    provider.setDelegate(self, queue: nil)
  }

  func start() {
    guard registry == nil else { return }
    let r = PKPushRegistry(queue: .main)
    r.delegate = self
    r.desiredPushTypes = [.voIP]
    registry = r
  }

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/voip", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in
      self?.handle(call, result) ?? result(nil)
    }
    channel = ch
    dartReady = false
  }

  private func send(_ method: String, _ args: [String: Any]) {
    guard dartReady, let ch = channel else {
      pending.append((method, args))
      return
    }
    ch.invokeMethod(method, arguments: args)
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    let callId = args["call_id"] as? String ?? ""
    switch call.method {
    case "ready":
      dartReady = true
      let events = pending
      pending = []
      for (method, a) in events { channel?.invokeMethod(method, arguments: a) }
      result(nil)
    case "audioLog":
      CallAudioLog.start()
      CallAudioLog.follow(!calls.isEmpty)
      result(nil)
    case "getVoipToken":
      result(token)
    case "updateCall":
      if let uuid = calls[callId] {
        let update = CXCallUpdate()
        update.localizedCallerName = args["name"] as? String ?? appDisplayName
        update.hasVideo = args["video"] as? Bool ?? false
        if let handle = peerHandle(args) { update.remoteHandle = handle }
        provider.reportCall(with: uuid, updated: update)
      }
      result(nil)
    case "setSystemPrefs":
      let history = args["history"] as? Bool ?? true
      let changed = history != VoipCalls.historyOn
      UserDefaults.standard.set(args["show_caller"] as? Bool ?? true, forKey: VoipCalls.showCallerKey)
      UserDefaults.standard.set(history, forKey: VoipCalls.historyKey)
      // Recents on or off from the next call on (the provider's configuration can be replaced).
      if changed { provider.configuration = VoipCalls.configuration(history: history) }
      result(nil)
    case "answerCall":
      // Answered in the app: the system screen follows (no "answer" event back to Dart).
      cancelTimer(callId)
      if let uuid = calls[callId], !answered.contains(callId) {
        answered.insert(callId)
        controller.request(CXTransaction(action: CXAnswerCallAction(call: uuid))) { _ in }
        ensureAudioSoon()
      }
      result(nil)
    case "callConnected":
      // The media is up: an outgoing call is shown as connected; the audio must be running.
      if let uuid = calls[callId] {
        if outgoing.contains(callId) { provider.reportOutgoingCall(with: uuid, connectedAt: nil) }
        ensureAudioSoon()
      }
      result(nil)
    case "startCall":
      startCall(callId, args, result)
    case "reportIncoming":
      reportIncoming(callId, args, result)
    case "setMuted":
      if let uuid = calls[callId] {
        let muted = args["muted"] as? Bool ?? false
        controller.request(CXTransaction(action: CXSetMutedCallAction(call: uuid, muted: muted))) { _ in }
      }
      result(nil)
    case "setProximity":
      // Voice call on the earpiece: the screen goes dark at the ear (the app stays active, the
      // call is not touched), so the cheek presses nothing and the phone need not be locked,
      // which on the earpiece ends a call (the side button, an iOS rule for CallKit calls).
      UIDevice.current.isProximityMonitoringEnabled = args["on"] as? Bool ?? false
      result(nil)
    case "endCall":
      if let uuid = calls.removeValue(forKey: callId) {
        cancelTimer(callId)
        answered.remove(callId)
        outgoing.remove(callId)
        if args["local"] as? Bool ?? false {
          // Ended in the app: the system ends it as a user action (falls back to a report).
          controller.request(CXTransaction(action: CXEndCallAction(call: uuid))) { [weak self] error in
            if error != nil {
              DispatchQueue.main.async { self?.provider.reportCall(with: uuid, endedAt: nil, reason: .remoteEnded) }
            }
          }
        } else {
          let reason: CXCallEndedReason = (args["failed"] as? Bool ?? false) ? .failed : .remoteEnded
          provider.reportCall(with: uuid, endedAt: nil, reason: reason)
        }
        releaseAudioIfIdle()
      }
      result(nil)
    default:
      result(FlutterMethodNotImplemented)
    }
  }

  /// The handle naming the peer that Dart sent, while calls go to the phone's Recents; nil
  /// otherwise.
  private func peerHandle(_ args: [String: Any]) -> CXHandle? {
    guard VoipCalls.historyOn, let value = args["handle"] as? String, !value.isEmpty else { return nil }
    return CXHandle(type: .generic, value: value)
  }

  private func callUpdate(name: String, video: Bool, handle: CXHandle? = nil) -> CXCallUpdate {
    let update = CXCallUpdate()
    // Generic handle: the app's name, unless the call is listed in Recents under the peer.
    update.remoteHandle = handle ?? CXHandle(type: .generic, value: appDisplayName)
    update.localizedCallerName = name
    update.hasVideo = video
    update.supportsHolding = false
    update.supportsGrouping = false
    update.supportsUngrouping = false
    update.supportsDTMF = false
    return update
  }

  /// An outgoing call (1:1 or group) placed in the app. Result: whether CallKit took it.
  private func startCall(_ callId: String, _ args: [String: Any], _ result: @escaping FlutterResult) {
    guard !callId.isEmpty else { return result(false) }
    if calls[callId] != nil { return result(true) }
    let video = args["video"] as? Bool ?? false
    let name = args["name"] as? String ?? appDisplayName
    let handle = peerHandle(args)
    let uuid = UUID()
    calls[callId] = uuid
    answered.insert(callId)
    outgoing.insert(callId)
    useCallKitAudio()
    let action = CXStartCallAction(call: uuid, handle: handle ?? CXHandle(type: .generic, value: appDisplayName))
    action.isVideo = video
    controller.request(CXTransaction(action: action)) { [weak self] error in
      DispatchQueue.main.async {
        guard let self = self else { return }
        if let error = error {
          CallAudioLog.add("CALLKIT start call refused")
          NSLog("CallKit start call failed: \(error)")
          if self.calls[callId] == uuid {
            self.calls.removeValue(forKey: callId)
            self.answered.remove(callId)
            self.outgoing.remove(callId)
          }
          // Without CallKit, WebRTC drives the audio session itself (as before).
          self.releaseAudioIfIdle(now: true)
          result(false)
          return
        }
        self.provider.reportCall(with: uuid, updated: self.callUpdate(name: name, video: video, handle: handle))
        result(true)
      }
    }
  }

  /// An incoming call (1:1 or group) that reached the running app without a VoIP push. A call
  /// already reported by the push is only updated. Result: whether CallKit shows it.
  private func reportIncoming(_ callId: String, _ args: [String: Any], _ result: @escaping FlutterResult) {
    guard !callId.isEmpty else { return result(false) }
    let video = args["video"] as? Bool ?? false
    let name = args["name"] as? String ?? appDisplayName
    let handle = peerHandle(args)
    if let uuid = calls[callId] {
      provider.reportCall(with: uuid, updated: callUpdate(name: name, video: video, handle: handle))
      return result(true)
    }
    let uuid = UUID(uuidString: callId) ?? UUID()
    calls[callId] = uuid
    useCallKitAudio()
    provider.reportNewIncomingCall(with: uuid, update: callUpdate(name: name, video: video, handle: handle)) { [weak self] error in
      DispatchQueue.main.async {
        guard let self = self else { return }
        if let error = error {
          // Refused by the system (Focus, blocked): the app rings by itself.
          NSLog("CallKit incoming call refused: \(error)")
          if self.calls[callId] == uuid { self.calls.removeValue(forKey: callId) }
          self.releaseAudioIfIdle(now: true)
          result(false)
          return
        }
        // Dart ends it earlier (ring timeout, answer elsewhere, hang-up).
        if self.calls[callId] == uuid, !self.answered.contains(callId) {
          self.endLater(callId, after: 50, reason: .unanswered)
        }
        result(true)
      }
    }
  }

  // MARK: audio session (CallKit owns it, WebRTC follows)

  /// From now on WebRTC starts its audio only when CallKit has activated the session.
  private func useCallKitAudio() {
    audioTimer?.invalidate()
    audioTimer = nil
    let rtc = RTCAudioSession.sharedInstance()
    if !rtc.useManualAudio {
      rtc.useManualAudio = true
      rtc.isAudioEnabled = audioActive
    }
  }

  /// Safety net: the call is live but CallKit did not activate the audio session (it should
  /// within a moment): WebRTC then starts it itself rather than leaving the call silent.
  private func ensureAudioSoon() {
    audioTimer?.invalidate()
    audioTimer = Timer.scheduledTimer(withTimeInterval: 2.5, repeats: false) { [weak self] _ in
      guard let self = self else { return }
      self.audioTimer = nil
      if !self.audioActive && !self.calls.isEmpty {
        CallAudioLog.add("CALLKIT did not activate the audio session within 2.5 s")
        NSLog("CallKit did not activate the audio session: starting WebRTC audio anyway")
        RTCAudioSession.sharedInstance().isAudioEnabled = true
      }
    }
  }

  /// No call left: WebRTC manages its audio by itself again (after CallKit's deactivation).
  private func releaseAudioIfIdle(now: Bool = false) {
    guard calls.isEmpty else { return }
    audioTimer?.invalidate()
    audioTimer = nil
    let reset = { [weak self] in
      guard let self = self, self.calls.isEmpty else { return }
      let rtc = RTCAudioSession.sharedInstance()
      rtc.useManualAudio = false
      rtc.isAudioEnabled = true
    }
    if now {
      reset()
    } else {
      audioTimer = Timer.scheduledTimer(withTimeInterval: 2, repeats: false) { [weak self] _ in
        self?.audioTimer = nil
        reset()
      }
    }
  }

  private func callId(for uuid: UUID) -> String? {
    calls.first { $0.value == uuid }?.key
  }

  private func cancelTimer(_ callId: String) {
    timers.removeValue(forKey: callId)?.invalidate()
  }

  /// Ends the call on the system screen after `seconds` unless Dart took it over.
  private func endLater(_ callId: String, after seconds: TimeInterval, reason: CXCallEndedReason) {
    cancelTimer(callId)
    timers[callId] = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in
      guard let self = self, let uuid = self.calls.removeValue(forKey: callId) else { return }
      self.timers.removeValue(forKey: callId)
      self.answered.remove(callId)
      self.outgoing.remove(callId)
      self.provider.reportCall(with: uuid, endedAt: nil, reason: reason)
      self.releaseAudioIfIdle()
    }
  }

  /// The app's do-not-disturb, mirrored by Dart in Application Support/prefs.json.
  private func dndActive() -> Bool {
    guard let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first,
          let data = try? Data(contentsOf: dir.appendingPathComponent("prefs.json")),
          let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
          let until = (json["dndUntil"] as? NSNumber)?.doubleValue
    else { return false }
    return until > Date().timeIntervalSince1970 * 1000
  }

  // MARK: PKPushRegistryDelegate

  func pushRegistry(_ registry: PKPushRegistry, didUpdate pushCredentials: PKPushCredentials, for type: PKPushType) {
    let hex = pushCredentials.token.map { String(format: "%02x", $0) }.joined()
    token = hex
    send("voipToken", ["token": hex])
  }

  func pushRegistry(_ registry: PKPushRegistry, didInvalidatePushTokenFor type: PKPushType) {
    token = nil
  }

  func pushRegistry(
    _ registry: PKPushRegistry,
    didReceiveIncomingPushWith payload: PKPushPayload,
    for type: PKPushType,
    completion: @escaping () -> Void
  ) {
    let data = payload.dictionaryPayload
    let callId = (data["call_id"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? UUID().uuidString
    let tag = data["p"] as? String ?? ""
    let known = calls[callId] != nil
    let uuid = calls[callId] ?? UUID(uuidString: callId) ?? UUID()
    calls[callId] = uuid
    if !known { useCallKitAudio() }
    let update = callUpdate(name: appDisplayName, video: false)
    // Reported before anything else (iOS requirement), also when do-not-disturb is on.
    provider.reportNewIncomingCall(with: uuid, update: update) { [weak self] error in
      defer { completion() }
      guard let self = self else { return }
      if error != nil {
        // Already shown (same call pushed twice, or reported by the running app), or refused
        // by the system (Focus, blocked).
        if !known {
          self.calls.removeValue(forKey: callId)
          self.releaseAudioIfIdle(now: true)
        }
        return
      }
      if self.dndActive() {
        self.calls.removeValue(forKey: callId)
        self.provider.reportCall(with: uuid, endedAt: nil, reason: .unanswered)
        self.releaseAudioIfIdle()
        return
      }
      // The caller stops ringing after 45 s; Dart ends it earlier once it has the offer.
      self.endLater(callId, after: 50, reason: .unanswered)
      self.send("incoming", ["call_id": callId, "p": tag])
    }
  }

  // MARK: calls asked for from the phone's Recents (FlutterSceneLifeCycleDelegate)

  /// The peer's handle and whether video was asked for, from a call intent (a tap in Recents,
  /// or a call request from the system's other call surfaces).
  private static func callRequest(_ activity: NSUserActivity) -> (handle: String, video: Bool)? {
    guard let intent = activity.interaction?.intent else { return nil }
    let person: INPerson?
    let video: Bool
    if let i = intent as? INStartCallIntent {
      person = i.contacts?.first
      video = i.callCapability == .videoCall
    } else if let i = intent as? INStartVideoCallIntent {
      person = i.contacts?.first
      video = true
    } else if let i = intent as? INStartAudioCallIntent {
      person = i.contacts?.first
      video = false
    } else {
      return nil
    }
    guard let value = person?.personHandle?.value, !value.isEmpty else { return nil }
    return (value, video)
  }

  /// Handed to Dart (kept until it is ready: a cold start, a locked app), which resolves the
  /// handle, opens the chat and starts the call.
  private func takeCallRequest(_ activity: NSUserActivity) -> Bool {
    guard let r = VoipCalls.callRequest(activity) else { return false }
    send("callBack", ["handle": r.handle, "video": r.video])
    return true
  }

  func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options connectionOptions: UIScene.ConnectionOptions?) -> Bool {
    var handled = false
    for activity in connectionOptions?.userActivities ?? [] {
      if takeCallRequest(activity) { handled = true }
    }
    return handled
  }

  func scene(_ scene: UIScene, continue userActivity: NSUserActivity) -> Bool {
    return takeCallRequest(userActivity)
  }

  // MARK: CXProviderDelegate

  func providerDidReset(_ provider: CXProvider) {
    CallAudioLog.add("CALLKIT provider reset")
    for t in timers.values { t.invalidate() }
    timers.removeAll()
    for id in calls.keys { send("end", ["call_id": id]) }
    calls.removeAll()
    answered.removeAll()
    outgoing.removeAll()
    releaseAudioIfIdle()
  }

  func provider(_ provider: CXProvider, perform action: CXStartCallAction) {
    // Placed in the app, which is already connecting it.
    provider.reportOutgoingCall(with: action.callUUID, startedConnectingAt: nil)
    action.fulfill()
  }

  func provider(_ provider: CXProvider, perform action: CXAnswerCallAction) {
    if let id = callId(for: action.callUUID), !answered.contains(id) {
      answered.insert(id)
      send("answer", ["call_id": id])
      // Dart connects once the account is open; without it the call cannot go on.
      endLater(id, after: 90, reason: .failed)
    }
    action.fulfill()
  }

  func provider(_ provider: CXProvider, perform action: CXEndCallAction) {
    CallAudioLog.add("CALLKIT end call action (system screen or side button)")
    // Ended on the system screen (or "End & Accept" for another call): the app hangs up.
    // Calls the app ended itself are already gone from `calls`.
    if let id = callId(for: action.callUUID) {
      calls.removeValue(forKey: id)
      cancelTimer(id)
      answered.remove(id)
      outgoing.remove(id)
      send("end", ["call_id": id])
      releaseAudioIfIdle()
    }
    action.fulfill()
  }

  func provider(_ provider: CXProvider, perform action: CXSetMutedCallAction) {
    // Mute button of the system call screen; the app's mute requests come back here too and
    // change nothing there.
    CallAudioLog.add("CALLKIT mute action muted=\(action.isMuted)")
    if let id = callId(for: action.callUUID) {
      send("mute", ["call_id": id, "muted": action.isMuted])
    }
    action.fulfill()
  }

  func provider(_ provider: CXProvider, perform action: CXSetHeldCallAction) {
    // Calls cannot be held ("Hold & Accept" for another call): held means muted here; the
    // audio session itself goes to the other call and comes back with didActivate.
    CallAudioLog.add("CALLKIT hold action held=\(action.isOnHold)")
    if let id = callId(for: action.callUUID) {
      send("mute", ["call_id": id, "muted": action.isOnHold])
    }
    action.fulfill()
  }

  func provider(_ provider: CXProvider, didActivate audioSession: AVAudioSession) {
    audioActive = true
    CallAudioLog.add("CALLKIT did activate audio session")
    let rtc = RTCAudioSession.sharedInstance()
    rtc.audioSessionDidActivate(audioSession)
    rtc.isAudioEnabled = true
  }

  func provider(_ provider: CXProvider, didDeactivate audioSession: AVAudioSession) {
    audioActive = false
    CallAudioLog.add("CALLKIT did deactivate audio session")
    let rtc = RTCAudioSession.sharedInstance()
    rtc.audioSessionDidDeactivate(audioSession)
    rtc.isAudioEnabled = false
  }
}
