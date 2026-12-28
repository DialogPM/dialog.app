// Opening an account clears the notifications shown before, the same with the account's password,
// the emergency password (chat-core guard.rs) and biometrics (state/profiles.dart).

import 'dart:convert';
import 'dart:io';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/lock/lock_screen.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/notifications.dart';
import 'package:chatapp/state/profiles.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

const _plugin = MethodChannel('dexterous.com/flutter/local_notifications');
const _paths = MethodChannel('plugins.flutter.io/path_provider');

// Message, incoming call, keep-alive service, server notice.
const _shown = [(id: 4711, channel: 'messages'), (id: 2, channel: 'calls'), (id: 7303, channel: 'keep_alive'), (id: 3, channel: 'messages')];

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  late List<Object> cleared;
  late bool listFails;
  late Directory dir;

  setUp(() {
    // The plugin's Android side, answered here (widget tests run as Android).
    AndroidFlutterLocalNotificationsPlugin.registerWith();
    cleared = [];
    listFails = false;
    dir = Directory.systemTemp.createTempSync('unlock');
    messenger.setMockMethodCallHandler(_paths, (_) async => dir.path);
    messenger.setMockMethodCallHandler(_plugin, (call) async {
      switch (call.method) {
        case 'getActiveNotifications':
          if (listFails) throw PlatformException(code: 'x');
          return [for (final n in _shown) {'id': n.id, 'channelId': n.channel}];
        case 'cancel':
          cleared.add((call.arguments as Map)['id'] as int);
        case 'cancelAll':
          cleared.add('all');
      }
      return null;
    });
    Notifications.instance.ready = true;
    container = ProviderContainer();
    store.set((d) => d.copyWith(
          locked: true,
          appState: AppState.fromJson({
            'status': 'ready',
            'account': {'account_id': 'me', 'number': '1234', 'server_url': 'https://x.test'},
          }),
        ));
    prefsNotifier.update((p) => p.copyWith(lockedAccounts: {'me', 'other'}, biometricAccounts: {'me'}));
  });

  tearDown(() {
    Notifications.instance.ready = false;
    messenger.setMockMethodCallHandler(_plugin, null);
    messenger.setMockMethodCallHandler(_paths, null);
    dir.deleteSync(recursive: true);
  });

  /// A core that answers the app lock with [unlock] and a password on the start screen with
  /// [open] (null: accepted).
  void core({Map<String, bool> unlock = const {}, String? open}) => backend = Backend((cmd, req) async {
        switch (cmd) {
          case 'app_lock_unlock':
            return jsonEncode(unlock);
          case 'profile_open' || 'profile_open_by_number':
            if (open != null) throw open;
            return 'null';
          case 'get_state':
            return jsonEncode({'status': 'no_account'});
        }
        return 'null';
      }, const Stream.empty());

  test('a ringing call and running services stay', () {
    final l = notificationsToClear([for (final n in _shown) ActiveNotification(id: n.id, channelId: n.channel)]);
    expect(l.map((n) => n.id), [4711, 3]);
  });

  testWidgets('the app lock: the password, the emergency password, a wrong one', (tester) async {
    Future<void> enter(Map<String, bool> answer) async {
      cleared.clear();
      core(unlock: answer);
      await tester.pumpWidget(UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
          home: const L10n(lang: 'en', child: LockScreen()),
        ),
      ));
      await tester.enterText(find.byType(TextField), 'secret');
      await tester.pump();
      // The closed account's files are deleted for real.
      await tester.runAsync(() async {
        await tester.tap(find.byType(Btn).first);
        await Future<void>.delayed(const Duration(milliseconds: 300));
      });
      await tester.pump();
      await tester.pumpWidget(const SizedBox());
    }

    await enter({'unlocked': false, 'closed': false});
    expect(cleared, isEmpty);
    expect(appData.locked, isTrue);

    await enter({'unlocked': true, 'closed': false});
    expect(cleared, [4711, 3]);
    expect(appData.locked, isFalse);

    store.set((d) => d.copyWith(locked: true));
    await enter({'unlocked': true, 'closed': true});
    // The account is gone, so its calls and connection are too.
    expect(cleared, [4711, 3, 'all']);
    expect(appData.appState?.status, 'no_account');
    expect(prefs.lockedAccounts, {'other'});
    expect(prefs.biometricAccounts, isEmpty);
  });

  test('biometrics clear them too, and everything goes when they cannot be listed', () async {
    core();
    listFails = true;
    await appLockOpened(closed: false);
    expect(cleared, ['all']);
    expect(appData.locked, isFalse);
  });

  test('the start screen: cleared whatever the answer to the password', () async {
    core();
    await openProfile('p', 'right');
    expect(cleared, [4711, 3]);
    cleared.clear();
    core(open: 'invalid_password: wrong password');
    await expectLater(openProfile('p', 'emergency'), throwsA(anything));
    expect(cleared, [4711, 3]);
    cleared.clear();
    await expectLater(openProfileByNumber('1', 'emergency'), throwsA(anything));
    expect(cleared, [4711, 3]);
  });
}
