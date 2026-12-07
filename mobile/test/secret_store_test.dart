import 'dart:async';
import 'dart:convert';

import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/services/secret_store.dart';
import 'package:flutter_test/flutter_test.dart';

/// The phone's secret store, in memory.
class _Memory implements SecretStorage {
  final Map<String, String> entries = {};
  bool broken = false;

  void _check() {
    if (broken) throw StateError('keystore says: ${entries.values.join()}');
  }

  @override
  Future<void> write(String name, String value) async {
    _check();
    entries[name] = value;
  }

  @override
  Future<String?> read(String name) async {
    _check();
    return entries[name];
  }

  @override
  Future<void> delete(String name) async {
    _check();
    entries.remove(name);
  }
}

String _request(int id, String op, String name, [String? value]) => jsonEncode({
      'event': 'secret_store',
      'payload': {'id': id, 'op': op, 'name': name, 'value': value},
    });

void main() {
  group('secret store requests of the core', () {
    test('set, get and delete go to the storage', () async {
      final storage = _Memory();
      expect(await answerSecretStore(storage, {'id': 1, 'op': 'set', 'name': 'auto-unlock.a', 'value': 'S0VZ'}), {'id': 1, 'ok': true});
      expect(storage.entries, {'auto-unlock.a': 'S0VZ'});
      expect(await answerSecretStore(storage, {'id': 2, 'op': 'get', 'name': 'auto-unlock.a'}), {'id': 2, 'ok': true, 'value': 'S0VZ'});
      // A missing entry is an answer (ok, no value), not a failure.
      expect(await answerSecretStore(storage, {'id': 3, 'op': 'get', 'name': 'auto-unlock.b'}), {'id': 3, 'ok': true, 'value': null});
      expect(await answerSecretStore(storage, {'id': 4, 'op': 'delete', 'name': 'auto-unlock.a'}), {'id': 4, 'ok': true});
      expect(storage.entries, isEmpty);
      expect(await answerSecretStore(storage, {'id': 5, 'op': 'delete', 'name': 'auto-unlock.a'}), {'id': 5, 'ok': true});
    });

    test('a failing or missing storage is reported, without the secret in the error', () async {
      final storage = _Memory()
        ..entries['x'] = 'S0VZ'
        ..broken = true;
      final failed = await answerSecretStore(storage, {'id': 1, 'op': 'set', 'name': 'auto-unlock.a', 'value': 'S0VZ'});
      expect(failed['ok'], false);
      expect('${failed['error']}', isNot(contains('S0VZ')));
      expect((await answerSecretStore(null, {'id': 2, 'op': 'get', 'name': 'auto-unlock.a'}))['ok'], false);
      expect((await answerSecretStore(_Memory(), {'id': 3, 'op': 'set', 'name': 'auto-unlock.a'}))['ok'], false);
      expect((await answerSecretStore(_Memory(), {'id': 4, 'op': 'wipe', 'name': 'auto-unlock.a'}))['ok'], false);
      expect((await answerSecretStore(_Memory(), {'id': 5, 'op': 'get', 'name': ''}))['ok'], false);
    });

    test('the backend answers them itself and keeps them from the app listeners', () async {
      final storage = _Memory();
      final events = StreamController<String>();
      final replies = <Map<String, dynamic>>[];
      final replied = StreamController<void>.broadcast();
      final b = Backend((cmd, req) async {
        if (cmd == 'secret_store_reply') {
          replies.add(Map<String, dynamic>.from(jsonDecode(req) as Map));
          replied.add(null);
        }
        return 'null';
      }, events.stream, secrets: storage);
      final seen = <String>[];
      final sub = b.events.listen((e) => seen.add(e.name));

      events.add(_request(7, 'set', 'auto-unlock.a', 'S0VZ'));
      await replied.stream.first;
      events.add(_request(8, 'get', 'auto-unlock.a'));
      await replied.stream.first;
      events.add(jsonEncode({'event': 'conn_state', 'payload': {}}));
      await Future<void>.delayed(Duration.zero);

      expect(replies, [
        {'id': 7, 'ok': true},
        {'id': 8, 'ok': true, 'value': 'S0VZ'},
      ]);
      expect(storage.entries, {'auto-unlock.a': 'S0VZ'});
      expect(seen, ['conn_state'], reason: 'the request (it carries the key) never reaches the app');
      await sub.cancel();
      await b.dispose();
      await events.close();
      await replied.close();
    });

    test('without a storage the core is told there is none', () async {
      final events = StreamController<String>();
      final reply = Completer<Map<String, dynamic>>();
      final b = Backend((cmd, req) async {
        if (cmd == 'secret_store_reply') reply.complete(Map<String, dynamic>.from(jsonDecode(req) as Map));
        return 'null';
      }, events.stream);
      events.add(_request(1, 'set', 'auto-unlock.a', 'S0VZ'));
      expect((await reply.future)['ok'], false);
      await b.dispose();
      await events.close();
    });
  });

  test('the state tells a saved key that is still in a file', () {
    AppState state(Map<String, dynamic> extra) => AppState.fromJson({'status': 'ready', 'default_server_url': '', ...extra});
    expect(state({'auto_unlock': true, 'auto_unlock_plain': true}).autoUnlockPlain, true);
    expect(state({'auto_unlock': true}).autoUnlockPlain, false);
  });
}
