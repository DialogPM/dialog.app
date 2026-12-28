// The buttons of an incoming-call notification count only with the tag this app gave them: any
// other app can send "answer" for a call to the exported activity (services/call_action_tag.dart).

import 'dart:convert';
import 'dart:io';
import 'dart:ui';

import 'package:chatapp/services/call_action_tag.dart';
import 'package:chatapp/services/notifications.dart';
import 'package:chatapp/services/push.dart';
import 'package:flutter/services.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:flutter_test/flutter_test.dart';

const _id = '3f2b8c1e-0000-4000-8000-00000000000a';
const _other = '3f2b8c1e-0000-4000-8000-00000000000b';

NotificationResponse _pressed(String payload, String? action) => NotificationResponse(
      notificationResponseType: action == null ? NotificationResponseType.selectedNotification : NotificationResponseType.selectedNotificationAction,
      actionId: action,
      payload: payload,
    );

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late Directory dir;

  setUp(() async {
    dir = Directory.systemTemp.createTempSync('call_tag');
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(const MethodChannel('plugins.flutter.io/path_provider'), (_) async => dir.path);
    CallActionTags.directory = dir.path;
    await CallActionTags.prepare();
  });

  tearDown(() {
    CallActionTags.directory = null;
    dir.deleteSync(recursive: true);
  });

  /// Payloads that must not act on [_id].
  List<String> forged() {
    final tag = splitCallPayload(CallActionTags.payload(_other))!.$2;
    return [
      'call:',
      'call:$_id',
      'call:$_id:',
      'call::$tag',
      'call:$_id:${'0' * 64}',
      'call:$_id:$tag',
      'call:$_id:${computeCallTag(List.filled(32, 0), _id)}',
      '${CallActionTags.payload(_id)}0',
      CallActionTags.payload(_id).toUpperCase().replaceFirst('CALL:', 'call:'),
    ];
  }

  test('the tag is HMAC-SHA256 (RFC 4231, test case 2)', () {
    expect(computeCallTag(utf8.encode('Jefe'), 'what do ya want for nothing?'), '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843');
  });

  test('constant-time comparison', () {
    expect(constantTimeEquals('abc', 'abc'), isTrue);
    expect(constantTimeEquals('abc', 'abd'), isFalse);
    expect(constantTimeEquals('abc', 'ab'), isFalse);
  });

  test('payload parsing', () {
    expect(splitCallPayload('call:$_id:ff'), (_id, 'ff'));
    expect(splitCallPayload('call:a:b:ff'), ('a:b', 'ff'));
    for (final p in ['', 'profiles', _id, 'call:', 'call:$_id', 'call:$_id:', 'call::ff']) {
      expect(splitCallPayload(p), isNull, reason: p);
    }
  });

  test('a payload of ours is accepted, anything else is not', () {
    expect(CallActionTags.verify(CallActionTags.payload(_id))?.$1, _id);
    expect(CallActionTags.verify(CallActionTags.payload('a:b'))?.$1, 'a:b');
    for (final p in forged()) {
      expect(CallActionTags.verify(p), isNull, reason: p);
    }
  });

  test('the secret stays the same after a restart, and is random per install', () async {
    final p = CallActionTags.payload(_id);
    final key = File('${dir.path}/$kCallActionKeyFile');
    expect(key.lengthSync(), 32);
    CallActionTags.directory = null;
    expect(CallActionTags.verify(p), isNull, reason: 'not prepared');
    CallActionTags.directory = dir.path;
    await CallActionTags.prepare();
    expect(CallActionTags.verify(p)?.$1, _id);
    key.deleteSync();
    expect(CallActionTags.verify(p), isNull);
    expect(key.existsSync(), isFalse, reason: 'checking makes no secret');
    expect(CallActionTags.payload(_id), isNot(p));
  });

  test('an incomplete secret is replaced', () {
    File('${dir.path}/$kCallActionKeyFile').writeAsBytesSync([1, 2, 3]);
    expect(CallActionTags.verify('call:$_id:${computeCallTag([1, 2, 3], _id)}'), isNull);
    expect(CallActionTags.verify(CallActionTags.payload(_id))?.$1, _id);
  });

  test('without a place for the secret nothing is accepted', () {
    CallActionTags.directory = '/dev/null/none';
    expect(CallActionTags.payload(_id), 'call:$_id');
    expect(CallActionTags.verify('call:$_id'), isNull);
    expect(CallActionTags.verify('call:$_id:${computeCallTag(const [], _id)}'), isNull);
  });

  test('the running app acts only on its own notification', () {
    final n = Notifications.instance;
    final actions = <(String, String)>[];
    final opened = <String>[];
    n.onCallAction = (a, id) => actions.add((a, id));
    n.onOpen = opened.add;
    addTearDown(() {
      n.onCallAction = null;
      n.onOpen = null;
    });
    for (final p in forged()) {
      for (final a in ['answer', 'decline', null]) {
        n.onResponse(_pressed(p, a));
      }
    }
    expect(actions, isEmpty);
    final p = CallActionTags.payload(_id);
    n.onResponse(_pressed(p, 'answer'));
    n.onResponse(_pressed(p, 'decline'));
    n.onResponse(_pressed(p, null));
    expect(actions, [('answer', _id), ('decline', _id), ('', _id)]);
    expect(opened, isEmpty);
  });

  test('the background handler hands over only our own buttons', () async {
    final actions = <(String, String)>[];
    Push.instance.onCallAction = (a, id) => actions.add((a, id));
    Push.instance.openPorts();
    addTearDown(() {
      Push.instance.dispose();
      Push.instance.onCallAction = null;
    });
    for (final p in forged()) {
      await notificationActionBackground(_pressed(p, 'decline'));
    }
    await notificationActionBackground(_pressed(CallActionTags.payload(_id), 'decline'));
    await Future<void>.delayed(const Duration(milliseconds: 50));
    expect(actions, [('decline', _id)]);
  });

  test('a decline while the app was not running is stored with its tag and checked again', () async {
    expect(IsolateNameServer.lookupPortByName(kCallActionPortName), isNull);
    final f = File('${dir.path}/$kCallActionsFile');
    for (final p in forged()) {
      await notificationActionBackground(_pressed(p, 'decline'));
    }
    await notificationActionBackground(_pressed(CallActionTags.payload(_id), 'answer'));
    expect(f.existsSync(), isFalse);

    await notificationActionBackground(_pressed(CallActionTags.payload(_id), 'decline'));
    final m = jsonDecode(f.readAsStringSync()) as Map<String, dynamic>;
    final entry = m[_id] as Map<String, dynamic>;
    final at = entry['at'] as int;
    expect(storedDeclines(m, now: at + 1000), [_id]);
    expect(storedDeclines(m, now: at + 120000), isEmpty);
    expect(storedDeclines({_other: entry}, now: at), isEmpty, reason: 'tag of another call');
    expect(storedDeclines({_id: {'action': 'decline', 'at': at}}, now: at), isEmpty, reason: 'no tag');
    expect(storedDeclines({_id: {...entry, 'action': 'answer'}}, now: at), isEmpty);
    expect(storedDeclines('x', now: at), isEmpty);
  });
}
