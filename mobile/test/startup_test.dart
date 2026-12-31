// The order the app starts in (app/startup.dart, app/app.dart): the splash is on screen before
// the core is there, nothing reads the core before it is ready, and what started the app (a
// notification) is opened once its account is.

import 'dart:async';
import 'dart:convert';

import 'package:chatapp/app/app.dart';
import 'package:chatapp/app/globals.dart';
import 'package:chatapp/app/startup.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/features/lock/lock_screen.dart';
import 'package:chatapp/features/notices/notices_page.dart';
import 'package:chatapp/features/onboarding/onboarding.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/services/device_class.dart';
import 'package:chatapp/services/media.dart';
import 'package:chatapp/services/notifications.dart';
import 'package:chatapp/state/events.dart' show appInForeground;
import 'package:chatapp/widgets/app_icon.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final commands = <String>[];

  Backend fakeBackend() => Backend((cmd, req) async {
        commands.add(cmd);
        return jsonEncode(switch (cmd) {
          'profiles_check_revoked' => {'wiped': []},
          'profiles_list' => [],
          _ => null,
        });
      }, const Stream.empty());

  setUp(() {
    commands.clear();
    appInForeground = true;
    startup
      ..error = null
      ..phase.value = StartPhase.starting;
    container = ProviderContainer();
  });

  Future<void> pumpApp(WidgetTester tester) async {
    await tester.binding.setSurfaceSize(const Size(420, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    addTearDown(() => tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed));
    await tester.pumpWidget(UncontrolledProviderScope(container: container, child: const ChatApp()));
  }

  final splash = find.byWidgetPredicate((w) => w is AppIcon && w.name == 'chat');

  void life(WidgetTester tester, List<AppLifecycleState> states) => states.forEach(tester.binding.handleAppLifecycleStateChanged);
  const leave = [AppLifecycleState.inactive, AppLifecycleState.hidden, AppLifecycleState.paused];
  const comeBack = [AppLifecycleState.hidden, AppLifecycleState.inactive, AppLifecycleState.resumed];

  // First, while `backend` was never set: reading it throws.
  testWidgets('the splash shows, then the start screen; the core is not read before it is there', (tester) async {
    life(tester, [AppLifecycleState.resumed]);
    await pumpApp(tester);
    expect(splash, findsOneWidget);
    expect(() => backend, throwsA(isA<Error>()));
    // Left and opened again while it starts.
    life(tester, leave);
    expect(appInForeground, isFalse);
    life(tester, comeBack);
    expect(appInForeground, isTrue);
    expect(tester.takeException(), isNull);

    final core = Completer<void>(), services = Completer<void>();
    final steps = <String>[];
    unawaited(startup.run(
      startCore: () async {
        steps.add('core');
        await core.future;
        backend = fakeBackend();
      },
      startServices: () {
        steps.add('services');
        return services.future;
      },
      open: () {
        steps.add('open');
        store.set((d) => d.copyWith(appState: const AppState(status: 'no_account', defaultServerUrl: kDefaultServer)));
      },
    ));
    expect(steps, isEmpty, reason: 'not before a frame');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 1));
    expect(steps, ['core']);
    expect(splash, findsOneWidget);
    core.complete();
    await tester.pump();
    expect(steps, ['core', 'services']);
    expect(startup.ready, isFalse);
    services.complete();
    await tester.pump();
    expect(steps, ['core', 'services', 'open']);
    expect(startup.ready, isTrue);
    await tester.pump();
    expect(find.byType(Onboarding), findsOneWidget);
    // Nothing was hidden when it became ready: the core heard nothing about it.
    expect(commands, isNot(contains('set_presence_active')));
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 1));
  });

  testWidgets('left while it starts: the core hears of it once it is there', (tester) async {
    life(tester, [AppLifecycleState.resumed]);
    await pumpApp(tester);
    life(tester, leave);
    backend = fakeBackend();
    expect(commands, isEmpty);
    startup.phase.value = StartPhase.ready;
    await tester.pump();
    expect(appInForeground, isFalse);
    expect(commands, contains('set_presence_active'));
    commands.clear();
    life(tester, comeBack);
    await tester.pump();
    expect(appInForeground, isTrue);
    expect(commands, contains('set_presence_active'));
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('a core that cannot start is told to the user, and nothing else starts', (tester) async {
    await pumpApp(tester);
    var more = 0;
    unawaited(startup.run(
      startCore: () async => throw StateError('no core'),
      startServices: () async => more++,
      open: () => more++,
    ));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 1));
    await tester.pump();
    expect(find.textContaining('no core'), findsOneWidget);
    expect(more, 0);
  });

  testWidgets('without a frame (a start in the background) and without services it starts too', (tester) async {
    var opened = false;
    unawaited(startup.run(startCore: () async {}, startServices: () async => throw StateError('x'), open: () => opened = true));
    await tester.binding.delayed(const Duration(milliseconds: 301));
    expect(opened, isTrue);
  });

  group('started from a notification', () {
    late void Function() finish;

    Future<void> start(WidgetTester tester, {required bool locked}) async {
      backend = fakeBackend();
      await pumpApp(tester);
      // What Notifications.init found.
      Notifications.instance.launchConversation = kNoticesPayload;
      finish = () => Notifications.instance.launchConversation = null;
      // An account whose words are still to be confirmed keeps the home screen out of the test.
      final s = AppState.fromJson({
        'status': 'ready',
        'account': {'account_id': 'me', 'number': '1234', 'server_url': 'https://x.test'},
        'local_protected': false,
      });
      startup.phase.value = StartPhase.ready;
      store.set((d) => d.copyWith(appState: s, locked: locked));
      sessionStarted();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 301));
      await tester.pump(const Duration(milliseconds: 400));
    }

    testWidgets('it opens with the account', (tester) async {
      await start(tester, locked: false);
      expect(find.byType(NoticesPage), findsOneWidget);
      expect(Notifications.instance.launchConversation, isNull);
      finish();
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });

    testWidgets('an answered call is answered once the account is open', (tester) async {
      Notifications.instance.launchCallAction = ('answer', 'call-1');
      await start(tester, locked: false);
      expect(Notifications.instance.launchCallAction, isNull);
      expect(commands, contains('push_wake'), reason: 'the offer is fetched');
      finish();
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 11));
    });

    testWidgets('behind the app lock it waits for the unlock', (tester) async {
      await start(tester, locked: true);
      expect(find.byType(LockScreen), findsOneWidget);
      expect(find.byType(NoticesPage), findsNothing);
      store.set((d) => d.copyWith(locked: false));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 400));
      expect(find.byType(NoticesPage), findsOneWidget);
      finish();
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });
  });

  testWidgets('short of memory: the caches are emptied', (tester) async {
    await pumpApp(tester);
    backend = Backend((cmd, req) async => jsonEncode(base64Encode(Uint8List(1000))), const Stream.empty());
    await loadMedia('/media/a');
    expect(mediaCacheBytes, 1000);
    final cache = PaintingBinding.instance.imageCache;
    await tester.runAsync(() => precacheImage(MemoryImage(kTransparentImage), tester.element(find.byType(ChatApp))));
    expect(cache.currentSize, greaterThan(0));
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
        'flutter/system', const JSONMessageCodec().encodeMessage({'type': 'memoryPressure'}), (_) {});
    expect(mediaCacheBytes, 0);
    expect(cache.currentSize, 0);
    expect(deviceClass, DeviceClass.normal);
    await tester.pump(const Duration(milliseconds: 1));
  });
}

final kTransparentImage = base64Decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==');
