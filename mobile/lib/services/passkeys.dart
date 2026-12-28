// The system's passkey dialogs (ios/Runner/Passkeys.swift, android .../Passkeys.kt, channel
// "dialog/passkeys"). What goes in comes from the core and what comes out goes to it
// (chat-core engine/passkey.rs); nothing is kept or logged here: "prf_output" is a secret.

import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../core/models.dart';

const passkeyChannel = MethodChannel('dialog/passkeys');

/// A passkey dialog that gave nothing usable. [code]: "cancelled" (the user closed it), "none"
/// (no passkey on this phone), "no_prf" (the passkey gives no secret), "failed".
class PasskeyException implements Exception {
  const PasskeyException(this.code);
  final String code;

  @override
  String toString() => 'passkey: $code';
}

/// The platform's name for the server.
String get passkeyPlatform => !kIsWeb && Platform.isIOS ? 'ios' : 'android';

/// Whether this phone can use passkeys that give a secret: iOS 18+, Android 9+ with a provider.
Future<bool> passkeysAvailable() async {
  try {
    return await passkeyChannel.invokeMethod<bool>('available') ?? false;
  } catch (_) {
    return false; // Other platforms have no such channel.
  }
}

Future<Json> _dialog(String method, Json options) async {
  final Map<String, Object?>? answer;
  try {
    answer = await passkeyChannel.invokeMapMethod<String, Object?>(method, options);
  } on PlatformException catch (e) {
    throw PasskeyException(e.code);
  } on MissingPluginException {
    throw const PasskeyException('failed');
  }
  if (answer == null) throw const PasskeyException('failed');
  return Json.from(answer);
}

/// Creates a passkey with the options of `passkey_create_options`: `credential_id`,
/// `attestation_object` and `prf_output`. A passkey that gives its secret only when it is used
/// is used once right away (a second dialog); its signature there is not needed.
Future<Json> createPasskey(Json options) async {
  final created = await _dialog('create', options);
  if (created['prf_output'] == null) {
    final random = Random.secure();
    final used = await _dialog('get', {
      'rp_id': options['rp_id'],
      'prf_salt': options['prf_salt'],
      'challenge': base64Url.encode(List.generate(32, (_) => random.nextInt(256))).replaceAll('=', ''),
      'credential_id': created['credential_id'],
    });
    created['prf_output'] = used['prf_output'];
  }
  if (created['prf_output'] == null) throw const PasskeyException('no_prf');
  return created;
}

/// Asks for one of the user's passkeys, with the options of `passkey_recover_begin`.
Future<Json> usePasskey(Json options) => _dialog('get', options);
