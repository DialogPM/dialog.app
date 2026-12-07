// The phone's secret store for the core (chat-core secrets.rs, reached through
// mobile/rust/src/secrets.rs): the iOS Keychain and the Android Keystore.
//
// Used for one thing only: the database key of an account whose "remember the password on this
// phone" is on (chat-core engine/local_lock.rs). An account that asks for its password at
// startup, which is the default, writes nothing here.
//
// - iOS: a Keychain item readable after the first unlock since the phone started (calls and
//   push keep the app working while the screen is locked), on this device only: it is not
//   part of iCloud Keychain and does not move to another phone with a backup.
// - Android: the value is encrypted with a key that lives in the Android Keystore and cannot
//   be taken out of it; the encrypted value sits in the app's private preferences, which are
//   not backed up (allowBackup is off).

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// Named secrets kept by the operating system.
abstract interface class SecretStorage {
  Future<void> write(String name, String value);
  Future<String?> read(String name);
  Future<void> delete(String name);
}

class SystemSecretStorage implements SecretStorage {
  const SystemSecretStorage();

  static const _storage = FlutterSecureStorage(
    iOptions: IOSOptions(accessibility: KeychainAccessibility.first_unlock_this_device, synchronizable: false),
    aOptions: AndroidOptions(),
  );

  static String _key(String name) => 'dialog.$name';

  @override
  Future<void> write(String name, String value) => _storage.write(key: _key(name), value: value);

  @override
  Future<String?> read(String name) => _storage.read(key: _key(name));

  @override
  Future<void> delete(String name) => _storage.delete(key: _key(name));
}

/// Answers one request of the core (event `secret_store`: `{id, op, name, value}`) with the
/// request of the command `secret_store_reply`: `{id, ok, value}` or `{id, ok: false, error}`.
/// Without a storage every request fails, which the core takes as "no secret store" (the
/// option cannot be turned on; nothing is saved elsewhere).
Future<Map<String, dynamic>> answerSecretStore(SecretStorage? storage, Map<String, dynamic> req) async {
  final id = req['id'];
  final name = req['name'];
  if (storage == null || name is! String || name.isEmpty) {
    return {'id': id, 'ok': false, 'error': 'no secret store'};
  }
  try {
    switch (req['op']) {
      case 'set':
        final value = req['value'];
        if (value is! String) return {'id': id, 'ok': false, 'error': 'no value'};
        await storage.write(name, value);
        return {'id': id, 'ok': true};
      case 'get':
        return {'id': id, 'ok': true, 'value': await storage.read(name)};
      case 'delete':
        await storage.delete(name);
        return {'id': id, 'ok': true};
      default:
        return {'id': id, 'ok': false, 'error': 'unknown operation'};
    }
  } catch (e) {
    // The type only: a platform error message may quote what was being stored.
    return {'id': id, 'ok': false, 'error': 'the secret store failed (${e.runtimeType})'};
  }
}
