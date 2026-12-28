import AuthenticationServices
import CryptoKit
import Flutter
import UIKit

/// Passkeys (mobile/lib/services/passkeys.dart, channel "dialog/passkeys"; Android: Passkeys.kt).
/// Shows the system's dialogs and hands over what they return; what the values mean is the core's
/// business (chat-core engine/passkey.rs). Every passkey is asked for a secret of its own (the
/// WebAuthn PRF extension), which exists from iOS 18 on: "available" is false before.
///
/// Binary values go both ways as base64url without padding. Errors: "cancelled" (the user closed
/// the dialog), "no_prf" (the passkey gives no secret), "failed".
///
/// The passkeys belong to dialog.pm: webcredentials: in Runner.entitlements and in the site's
/// apple-app-site-association (site/build.py).
final class Passkeys: NSObject {
  static let shared = Passkeys()

  private var channel: FlutterMethodChannel?
  /// The dialog on screen (PasskeyRequest, iOS 18+); one at a time.
  private var current: AnyObject?

  func attach(_ messenger: FlutterBinaryMessenger) {
    let ch = FlutterMethodChannel(name: "dialog/passkeys", binaryMessenger: messenger)
    ch.setMethodCallHandler { [weak self] call, result in self?.handle(call, result) }
    channel = ch
  }

  private func handle(_ call: FlutterMethodCall, _ result: @escaping FlutterResult) {
    guard #available(iOS 18.0, *) else {
      if call.method == "available" { return result(false) }
      return result(FlutterError(code: "failed", message: "passkeys need iOS 18", details: nil))
    }
    switch call.method {
    case "available":
      result(true)
    case "create", "get":
      guard current == nil else {
        return result(FlutterError(code: "failed", message: "another passkey dialog is open", details: nil))
      }
      let request = PasskeyRequest { [weak self] answer in
        self?.current = nil
        result(answer)
      }
      current = request
      request.start(create: call.method == "create", call.arguments as? [String: Any] ?? [:])
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}

private func base64url(_ data: Data) -> String {
  data.base64EncodedString()
    .replacingOccurrences(of: "+", with: "-")
    .replacingOccurrences(of: "/", with: "_")
    .replacingOccurrences(of: "=", with: "")
}

private func fromBase64url(_ value: Any?) -> Data? {
  guard var s = value as? String else { return nil }
  s = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
  while s.count % 4 != 0 { s += "=" }
  return Data(base64Encoded: s)
}

/// One system dialog, from its request to its answer.
@available(iOS 18.0, *)
private final class PasskeyRequest: NSObject, ASAuthorizationControllerDelegate, ASAuthorizationControllerPresentationContextProviding {
  private var done: ((Any?) -> Void)?
  private var controller: ASAuthorizationController?

  init(_ done: @escaping (Any?) -> Void) {
    self.done = done
  }

  func start(create: Bool, _ args: [String: Any]) {
    guard let rpId = args["rp_id"] as? String,
      let challenge = fromBase64url(args["challenge"]),
      let salt = fromBase64url(args["prf_salt"])
    else { return fail("failed", "missing arguments") }
    let provider = ASAuthorizationPlatformPublicKeyCredentialProvider(relyingPartyIdentifier: rpId)
    let request: ASAuthorizationRequest
    if create {
      guard let userId = fromBase64url(args["user_id"]), let name = args["user_name"] as? String else {
        return fail("failed", "missing arguments")
      }
      let r = provider.createCredentialRegistrationRequest(challenge: challenge, name: name, userID: userId)
      r.userVerificationPreference = .required
      r.prf = .inputValues(.saltInput1(salt))
      request = r
    } else {
      let r = provider.createCredentialAssertionRequest(challenge: challenge)
      r.userVerificationPreference = .required
      r.prf = .inputValues(.saltInput1(salt))
      if let id = fromBase64url(args["credential_id"]) {
        r.allowedCredentials = [ASAuthorizationPlatformPublicKeyCredentialDescriptor(credentialID: id)]
      }
      request = r
    }
    let c = ASAuthorizationController(authorizationRequests: [request])
    c.delegate = self
    c.presentationContextProvider = self
    controller = c
    c.performRequests()
  }

  private func finish(_ answer: Any?) {
    let d = done
    done = nil
    controller = nil
    d?(answer)
  }

  private func fail(_ code: String, _ message: String) {
    finish(FlutterError(code: code, message: message, details: nil))
  }

  private func secret(_ key: SymmetricKey) -> String {
    base64url(key.withUnsafeBytes { Data($0) })
  }

  func authorizationController(controller: ASAuthorizationController, didCompleteWithAuthorization authorization: ASAuthorization) {
    switch authorization.credential {
    case let c as ASAuthorizationPlatformPublicKeyCredentialRegistration:
      guard let attestation = c.rawAttestationObject else { return fail("failed", "no attestation object") }
      guard let prf = c.prf, prf.isSupported else { return fail("no_prf", "the passkey has no PRF support") }
      var answer = ["credential_id": base64url(c.credentialID), "attestation_object": base64url(attestation)]
      // Without it Dart asks the new passkey for its secret with a second dialog.
      if let first = prf.first { answer["prf_output"] = secret(first) }
      finish(answer)
    case let c as ASAuthorizationPlatformPublicKeyCredentialAssertion:
      guard let prf = c.prf else { return fail("no_prf", "the passkey gave no secret") }
      finish([
        "credential_id": base64url(c.credentialID),
        "authenticator_data": base64url(c.rawAuthenticatorData),
        "client_data_json": base64url(c.rawClientDataJSON),
        "signature": base64url(c.signature),
        "prf_output": secret(prf.first),
      ])
    default:
      fail("failed", "unexpected credential")
    }
  }

  func authorizationController(controller: ASAuthorizationController, didCompleteWithError error: Error) {
    // Also what iOS reports when there is no passkey to offer and the user closes its dialog.
    if let e = error as? ASAuthorizationError, e.code == .canceled {
      return fail("cancelled", e.localizedDescription)
    }
    fail("failed", error.localizedDescription)
  }

  func presentationAnchor(for controller: ASAuthorizationController) -> ASPresentationAnchor {
    let windows = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows)
    return windows.first(where: \.isKeyWindow) ?? windows.first ?? ASPresentationAnchor()
  }
}
