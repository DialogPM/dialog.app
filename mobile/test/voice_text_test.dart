// Voice to text (state/voice_text.dart and its screens): when it shows, getting a language, the
// text of a voice message, and dictation into the message field.

import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:record/record.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/voice.dart';
import 'package:chatapp/features/conversation/voice_text.dart';
import 'package:chatapp/features/settings/voice_text_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/device_class.dart';
import 'package:chatapp/services/foreground.dart';
import 'package:chatapp/services/microphone.dart';
import 'package:chatapp/state/voice_text.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/ui.dart';

Conversation _conv() => Conversation.fromJson({
      'id': 'c1', 'kind': 'direct', 'title': 'Ana', 'peer_account_id': 'ana', 'is_admin': false, 'left': false, 'unread_count': 0,
      'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
    });

/// The Rust side: remembers what was asked and answers like it.
class _Engine {
  final calls = <(String, Map<String, dynamic>)>[];
  final events = StreamController<String>.broadcast(sync: true);
  String? missing;
  final installed = <String>{};
  final kept = <String, Map<String, dynamic>>{};

  /// How many times faster than speech the phone is: the full pass, and dictation.
  (double, double) speed = (41, 6.2);
  Completer<void>? holdProbe;

  /// What the next download fails with.
  String? downloadError;
  Completer<void>? holdDownload;
  Completer<String>? holdText;
  String finished = 'Ajung la șapte.';
  bool dictationFails = false;

  static const _packs = [
    ('en', 100, [('en', 'English')]),
    ('ro-sq', 200, [('ro', 'Română'), ('sq', 'Shqip')]),
    ('de', 300, [('de', 'Deutsch')]),
  ];

  Iterable<String> get names => calls.map((c) => c.$1);
  Map<String, dynamic> last(String name) => calls.lastWhere((c) => c.$1 == name).$2;

  Future<String> invoke(String cmd, String req) async {
    final a = jsonDecode(req) as Map<String, dynamic>? ?? {};
    calls.add((cmd, a));
    final Object? r = switch (cmd) {
      'asr_status' => {
          'missing': missing,
          'packs': [
            for (final (id, size, langs) in _packs)
              {
                'id': id, 'size': size, 'installed': installed.contains(id), 'on_disk': installed.contains(id) ? size * 2 : 0, 'partial': 0,
                'langs': [for (final (code, name) in langs) {'code': code, 'name': name}],
              },
          ],
          'shared_on_disk': 0,
        },
      'asr_download' => await _download(a['id'] as String),
      'asr_delete' => installed.remove(a['id']) ? null : null,
      'asr_probe' => await _probe(),
      'asr_transcribe' => await (holdText?.future ?? Future.value('Ne vedem acasă.')),
      'transcript_get' => kept[a['message_id']],
      'transcript_set' => (kept[a['message_id'] as String] = a) == a,
      'asr_dictate' => dictationFails ? throw 'failed: no' : null,
      'asr_finish' => finished,
      _ => null,
    };
    return jsonEncode(r);
  }

  Future<Object?> _probe() async {
    final (full, live) = speed;
    await holdProbe?.future;
    return {'full': full, 'live': live, 'transcribes': full >= 3, 'dictates': full >= 3 && live >= 2};
  }

  Future<Object?> _download(String id) async {
    await holdDownload?.future;
    if (downloadError != null) throw '$downloadError: x';
    installed.add(id);
    return null;
  }

  void send(Map<String, dynamic> payload) => events.add(jsonEncode({'event': 'asr', 'payload': payload}));
}

class _Recorder implements AudioRecorder {
  late final sound = StreamController<Uint8List>();
  RecordConfig? config;
  bool allowed = true;
  bool stopped = false;

  @override
  Future<bool> hasPermission({bool request = true}) async => allowed;
  @override
  Future<Stream<Uint8List>> startStream(RecordConfig config) async {
    this.config = config;
    return sound.stream;
  }

  @override
  Future<String?> stop() async {
    stopped = true;
    return null;
  }

  @override
  Future<void> cancel() async {}
  @override
  Future<void> start(RecordConfig config, {required String path}) async {}
  @override
  Stream<Amplitude> onAmplitudeChanged(Duration interval) => const Stream.empty();
  @override
  Future<void> dispose() async {}
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

Message _voice({bool outgoing = false}) => Message.fromJson({
      'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'ana', 'outgoing': outgoing, 'kind': 'voice', 'text': null, 'sent_at': 1, 'status': 'sent',
      'attachments': [
        {'id': 'a1', 'file_name': 'v.m4a', 'mime': 'audio/mp4', 'size': 10, 'kind': 'voice', 'duration_ms': 4000, 'state': 'downloaded', 'local_path': '/v.m4a'},
      ],
    });

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late _Engine engine;
  late _Recorder recorder;

  setUp(() {
    container = ProviderContainer();
    engine = _Engine();
    backend = Backend(engine.invoke, engine.events.stream);
    store.upsertConversation(_conv());
    recorder = _Recorder();
    debugNewRecorder = () => recorder;
    voiceText.debugReset();
    foreground.debugReset();
  });
  tearDown(() {
    deviceClassOverride = null;
    debugNewRecorder = AudioRecorder.new;
    voiceText.debugReset();
    foreground.debugReset();
  });

  /// Turned on earlier, with Romanian on the phone.
  Future<void> on({bool auto = false}) async {
    // Made in the zone of the test, so that its events come with the test's own clock.
    backend = Backend(engine.invoke, engine.events.stream);
    engine.installed.add('ro-sq');
    prefsNotifier.update((p) => p.copyWith(voiceText: true, voiceTextSpeed: 'ok', voiceTextAuto: auto, voiceTextLang: 'ro'));
    await voiceText.load();
  }

  Future<void> pump(WidgetTester tester, Widget child, {bool dark = false, String lang = 'en', double text = 1, Size size = const Size(390, 844)}) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = size;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        scaffoldMessengerKey: messengerKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)),
        builder: (c, child) => L10n(
          lang: lang,
          child: MediaQuery(
            data: MediaQuery.of(c).copyWith(textScaler: TextScaler.linear(text)),
            child: Directionality(textDirection: lang == 'ar' ? TextDirection.rtl : TextDirection.ltr, child: child!),
          ),
        ),
        home: child,
      ),
    ));
    await tester.pump();
  }

  Widget composer() => Scaffold(body: Column(children: [const Spacer(), Composer(conv: _conv())]));
  Widget bubble({bool outgoing = false}) => Scaffold(
        body: Builder(
          builder: (context) => TranscriptSection(message: _voice(outgoing: outgoing), a: _voice().attachments.first, c: BubbleColors(context.tk, outgoing)),
        ),
      );
  final mic = find.byWidgetPredicate((w) => w is GestureDetector && w.onLongPressStart != null && w.onLongPressEnd != null);
  final button = find.byKey(const ValueKey('transcribe-m1'));
  final panel = find.byKey(const ValueKey('dictation'));
  String field(WidgetTester tester) => tester.widget<TextField>(find.byType(TextField)).controller!.text;

  Future<void> dictate(WidgetTester tester) async {
    await tester.longPress(mic);
    await tester.pump();
    await tester.tap(find.text('Dictation'));
    await tester.pump();
    await tester.pump();
  }

  Future<void> close(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 10));
  }

  group('when it shows', () {
    test('off by default: at start only what the phone can do is asked, and not where that is known', () async {
      await voiceText.start();
      expect(engine.names, ['asr_status']);
      expect((voiceText.ready, voiceText.canDictate, voiceText.offered), (false, false, true));
      voiceText.debugReset();
      foreground.debugReset();
      engine.calls.clear();
      deviceClassOverride = DeviceClass.lowMemory;
      await voiceText.start();
      expect(engine.calls, isEmpty);
      expect(voiceText.offered, false);
    });

    test('needs the switch, a language, a fast phone with enough memory and the right processor', () async {
      await on();
      expect((voiceText.ready, voiceText.canDictate), (true, true));

      deviceClassOverride = DeviceClass.lowMemory;
      expect((voiceText.capable, voiceText.ready), (false, false));
      deviceClassOverride = null;

      engine.missing = 'dotprod';
      await voiceText.load();
      expect((voiceText.capable, voiceText.ready), (false, false));
      engine.missing = null;

      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'below $kAppVersion'));
      await voiceText.load();
      expect((voiceText.capable, voiceText.ready), (false, false));
      // Found slow by another version of the app: it may be tried again, but is not on.
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'below 0.0.1'));
      expect((voiceText.capable, voiceText.ready), (true, false));

      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'ok', voiceTextDictation: false));
      expect((voiceText.ready, voiceText.canDictate), (true, false));

      engine.installed.clear();
      await voiceText.load();
      expect(voiceText.ready, false);
    });

    testWidgets('the bubble has no transcript and holding the mic records, as before, while it is off', (tester) async {
      await pump(tester, bubble());
      expect(button, findsNothing);
      await pump(tester, composer());
      final hold = await tester.startGesture(tester.getCenter(mic));
      await tester.pump(const Duration(milliseconds: 700));
      expect(find.text('Dictation'), findsNothing);
      expect(find.byType(VoiceRecorder), findsOneWidget);
      await hold.up();
      await close(tester);
    });

    testWidgets('Settings has one explaining line on a phone that cannot do it', (tester) async {
      deviceClassOverride = DeviceClass.lowMemory;
      await pump(tester, const VoiceTextPage());
      await tester.pump();
      expect(find.textContaining('not available on this phone'), findsOneWidget);
      expect(find.byKey(const ValueKey('voice-text-on')), findsNothing);
    });
  });

  group('languages', () {
    test('turning it on gets the language of the app, tries the phone and remembers', () async {
      await voiceText.load();
      expect(await voiceText.turnOn(), VoiceTextResult.ok);
      expect(engine.last('asr_download'), {'id': 'en'});
      expect(engine.last('asr_probe'), {'lang': 'en'});
      expect((prefs.voiceText, prefs.voiceTextSpeed, voiceText.ready), (true, 'ok', true));
      voiceText.turnOff();
      engine.calls.clear();
      expect(await voiceText.turnOn(), VoiceTextResult.ok);
      expect(engine.names, isNot(contains('asr_download')));
      expect(engine.names, isNot(contains('asr_probe')));
    });

    test('a slow phone stays off, keeps its languages, and can be tried again', () async {
      engine.speed = (1.5, .7);
      await voiceText.load();
      expect(await voiceText.turnOn(), VoiceTextResult.slow);
      expect(engine.installed, {'en'});
      expect(engine.names, isNot(contains('asr_delete')));
      expect((prefs.voiceText, voiceText.capable, voiceText.offered, voiceText.tooSlow), (false, false, false, true));
      expect((prefs.voiceTextFull, prefs.voiceTextLive), (1.5, .7));

      engine.speed = (41, 6.2);
      voiceText.forgetSlow();
      expect((voiceText.capable, voiceText.offered), (true, true));
      expect(await voiceText.turnOn(), VoiceTextResult.ok);
      expect((voiceText.ready, voiceText.canDictate), (true, true));
      expect(engine.names.where((n) => n == 'asr_download'), hasLength(1));
    });

    test('what an earlier test found, which could be wrong, is not believed', () async {
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'slow $kAppVersion'));
      await voiceText.load();
      expect((voiceText.capable, voiceText.offered, voiceText.ready), (true, true, false));
      expect(await voiceText.turnOn(), VoiceTextResult.ok);
      expect(engine.names, contains('asr_probe'));
      expect((prefs.voiceTextSpeed, voiceText.ready), ('ok', true));
    });

    test('fast enough for voice messages only: no dictation, until another test finds it is', () async {
      engine.speed = (9, 1.9);
      await voiceText.load();
      expect(await voiceText.turnOn(), VoiceTextResult.ok);
      expect((voiceText.ready, voiceText.noDictation, voiceText.canDictate), (true, true, false));
      // Not tested again by itself.
      voiceText.turnOff();
      await voiceText.turnOn();
      expect(engine.names.where((n) => n == 'asr_probe'), hasLength(1));
      // A worse result does not take away what worked.
      engine.speed = (2, .5);
      await voiceText.retryDictation();
      expect((voiceText.ready, voiceText.canDictate), (true, false));
      engine.speed = (41, 6.2);
      await voiceText.retryDictation();
      expect((voiceText.ready, voiceText.noDictation, voiceText.canDictate), (true, false, true));
    });

    test('a test during which the app was left does not count and is made again on return', () async {
      await voiceText.load();
      engine.speed = (1.5, .7);
      final first = engine.holdProbe = Completer();
      final result = voiceText.turnOn();
      await pumpEventQueue();
      foreground.visible(false);
      first.complete();
      await pumpEventQueue();
      expect((voiceText.testing, prefs.voiceTextSpeed, prefs.voiceTextFull), (true, null, null));
      expect(engine.names.where((n) => n == 'asr_probe'), hasLength(1), reason: 'not while the app is away');
      expect(engine.installed, {'en'});

      engine.speed = (41, 6.2);
      engine.holdProbe = null;
      foreground.visible(true);
      expect(await result, VoiceTextResult.ok);
      expect(engine.names.where((n) => n == 'asr_probe'), hasLength(2));
      expect((prefs.voiceTextSpeed, prefs.voiceTextFull, voiceText.ready), ('ok', 41, true));
    });

    test('also when the app is back before that test ends, or the test failed', () async {
      for (final fails in [false, true]) {
        voiceText.debugReset();
        foreground.debugReset();
        prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: '', voiceText: false));
        engine.calls.clear();
        await voiceText.load();
        engine.speed = (1.5, .7);
        final first = engine.holdProbe = Completer();
        final result = voiceText.turnOn();
        await pumpEventQueue();
        foreground.visible(false);
        foreground.visible(true);
        engine.speed = (41, 6.2);
        engine.holdProbe = null;
        fails ? first.completeError('cancelled: x') : first.complete();
        expect(await result, VoiceTextResult.ok);
        expect(engine.names.where((n) => n == 'asr_probe'), hasLength(2));
      }
    });

    test('a download that ends while the app is away is tested on return', () async {
      await voiceText.load();
      engine.holdDownload = Completer();
      final result = voiceText.turnOn();
      await pumpEventQueue();
      foreground.visible(false);
      engine.holdDownload!.complete();
      await pumpEventQueue();
      expect(engine.names, isNot(contains('asr_probe')));
      foreground.visible(true);
      expect(await result, VoiceTextResult.ok);
    });

    testWidgets('Settings of a slow phone: the figures, another try, and its languages to delete', (tester) async {
      engine.installed.add('en');
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'below $kAppVersion', voiceTextFull: 2.41, voiceTextLive: .7));
      await pump(tester, const VoiceTextPage(), size: const Size(390, 2000));
      await tester.pumpAndSettle();
      expect(find.textContaining('not available on this phone'), findsOneWidget);
      expect(find.text('Speed on this phone: 2.4× / live 0.7×'), findsOneWidget);
      expect(find.byKey(const ValueKey('installed-en')), findsOneWidget);
      expect(find.byKey(const ValueKey('voice-text-on')), findsNothing);
      await tester.tap(find.byKey(const ValueKey('voice-text-retry')));
      await tester.pumpAndSettle();
      expect(find.text('Speed on this phone: 41× / live 6.2×'), findsOneWidget);
      expect((voiceText.ready, find.byKey(const ValueKey('voice-text-on')).evaluate().length), (true, 1));
      expect(engine.names, isNot(contains('asr_download')));
    });

    testWidgets('Settings of a phone too slow for dictation says so in its place; the mic only records', (tester) async {
      await on();
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'text', voiceTextFull: 9, voiceTextLive: 1.9));
      await pump(tester, const VoiceTextPage(), size: const Size(390, 2000));
      await tester.pumpAndSettle();
      expect(find.text('This phone is not fast enough for dictation.'), findsOneWidget);
      expect(find.text('Hold the microphone and choose Dictation.'), findsNothing);
      await pump(tester, composer());
      final hold = await tester.startGesture(tester.getCenter(mic));
      await tester.pump(const Duration(milliseconds: 700));
      expect(find.text('Dictation'), findsNothing);
      await hold.up();
      await close(tester);
      await pump(tester, bubble());
      expect(button, findsOneWidget);
      await pump(tester, const VoiceTextPage(), size: const Size(390, 2000));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('no-dictation')));
      await tester.pumpAndSettle();
      expect(find.text('Hold the microphone and choose Dictation.'), findsOneWidget);
      expect(voiceText.canDictate, true);
    });

    test('a file that is not the expected one is refused and leaves the feature off', () async {
      for (final (code, result) in [('bad_file', VoiceTextResult.failed), ('no_space', VoiceTextResult.noSpace), ('cancelled', VoiceTextResult.stopped)]) {
        engine.downloadError = code;
        await voiceText.load();
        expect(await voiceText.turnOn(), result);
        expect((prefs.voiceText, voiceText.downloading), (false, null));
        expect(engine.names, isNot(contains('asr_probe')));
      }
    });

    test('progress, one download at a time, and stopping', () async {
      await voiceText.load();
      engine.holdDownload = Completer();
      final first = voiceText.download('ro');
      await pumpEventQueue();
      expect((voiceText.downloading, voiceText.total), ('ro-sq', 200));
      engine.send({'type': 'download', 'id': 'ro-sq', 'received': 50, 'total': 220});
      engine.send({'type': 'download', 'id': 'de', 'received': 1, 'total': 2});
      await pumpEventQueue();
      expect((voiceText.received, voiceText.total), (50, 220));
      expect(await voiceText.download('de'), VoiceTextResult.failed);
      await voiceText.stopDownload();
      expect(engine.last('asr_download_stop'), {'id': 'ro-sq'});
      engine.downloadError = 'cancelled';
      engine.holdDownload!.complete();
      expect(await first, VoiceTextResult.stopped);
    });

    test('the default language: the chosen one, else the one on the phone', () async {
      await on();
      expect((voiceText.lang, voiceText.nameOf('sq')), ('ro', 'Shqip'));
      voiceText.setLang('de');
      expect((voiceText.preferred, voiceText.lang), ('de', 'ro'));
      expect([for (final l in voiceText.others) l.code], ['en', 'de']);
      await voiceText.delete(voiceText.installed.first);
      expect(prefs.voiceText, false);
    });

    testWidgets('Settings asks before the first download, then offers the languages', (tester) async {
      await pump(tester, const VoiceTextPage(), size: const Size(390, 2000));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('voice-text-on')));
      await tester.pumpAndSettle();
      expect(find.text('Download English?'), findsOneWidget);
      expect(engine.names, isNot(contains('asr_download')));
      await tester.tap(find.text('Download').last);
      await tester.pumpAndSettle();
      expect(prefs.voiceText, true);
      expect(find.byKey(const ValueKey('installed-en')), findsOneWidget);
      expect(find.byKey(const ValueKey('pack-ro')), findsOneWidget);
    });

    for (final (lang, dark, text) in [('ro', false, 1.0), ('ar', true, 1.0), ('de', false, 1.6)]) {
      testWidgets('Settings and the language sheet fit in $lang, text x$text', (tester) async {
        await on();
        prefsNotifier.update((p) => p.copyWith(voiceTextFull: 41, voiceTextLive: 6.2));
        for (final speed in ['below $kAppVersion', 'text', 'ok']) {
          prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: speed));
          await pump(tester, const VoiceTextPage(), lang: lang, dark: dark, text: text, size: const Size(340, 3000));
          await tester.pumpAndSettle();
          expect(tester.takeException(), isNull, reason: speed);
          expect(find.byKey(const ValueKey('voice-text-speed')), findsOneWidget);
          await tester.pumpWidget(const SizedBox());
        }
        await pump(tester, const VoiceTextPage(), lang: lang, dark: dark, text: text, size: const Size(340, 3000));
        await tester.pumpAndSettle();
        unawaited(pickSpokenLanguage(navigatorKey.currentContext!, selected: 'ro'));
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull);
        expect(find.byKey(const ValueKey('speak-ro')), findsOneWidget);
      });
    }

    test('every language of the app has every text', () {
      for (final l in kLanguages) {
        for (final key in ['title', 'on', 'menuHint', 'discard', 'slowPhone', 'licences', 'offerTitle', 'enable', 'once', 'soon', 'noDictation', 'speed']) {
          final s = translate(l.code, 'mobile.asr.$key');
          expect(s, isNot(contains('mobile.asr')));
          if (l.code != 'en' && (key == 'discard' || key == 'noDictation' || key == 'speed')) expect(s, isNot(translate('en', 'mobile.asr.$key')), reason: l.code);
        }
      }
    });
  });

  group('the text of a voice message', () {
    testWidgets('is written on request, shown, kept, folded, and written again in another language', (tester) async {
      await on();
      engine.holdText = Completer();
      await pump(tester, bubble());
      expect(engine.names, isNot(contains('asr_transcribe')));
      await tester.tap(button);
      await tester.pump();
      expect(engine.last('asr_transcribe'), {'id': 'm1', 'path': '/v.m4a', 'lang': 'ro'});
      expect(find.text('Transcribing…'), findsOneWidget);
      engine.send({'type': 'progress', 'id': 'm1', 'text': 'Ne vedem', 'part': .5});
      await tester.pump();
      await tester.pump();
      expect(find.text('Ne vedem'), findsOneWidget);
      engine.holdText!.complete('Ne vedem acasă.');
      await tester.pump();
      await tester.pump();
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
      expect(find.text('Transcribed on the phone · Română'), findsOneWidget);
      expect(engine.kept['m1'], {'message_id': 'm1', 'text': 'Ne vedem acasă.', 'lang': 'ro'});
      await tester.tap(button);
      await tester.pumpAndSettle();
      expect(find.text('Ne vedem acasă.'), findsNothing);
      await tester.tap(button);
      await tester.pumpAndSettle();
      await tester.tap(find.text('Another language'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('speak-sq')));
      await tester.pumpAndSettle();
      expect(engine.last('asr_transcribe')['lang'], 'sq');
    });

    testWidgets('comes back from the store without transcribing again', (tester) async {
      await on(auto: true);
      engine.kept['m1'] = {'text': 'De ieri.', 'lang': 'ro'};
      await pump(tester, bubble());
      await tester.pumpAndSettle();
      expect(find.text('De ieri.'), findsOneWidget);
      expect(engine.names, isNot(contains('asr_transcribe')));
    });

    testWidgets('appears by itself only under received messages, and only if wanted', (tester) async {
      await on(auto: true);
      await pump(tester, bubble(outgoing: true));
      await tester.pumpAndSettle();
      expect(engine.names, isNot(contains('asr_transcribe')));
      await tester.pumpWidget(const SizedBox());
      voiceText.debugReset();
      foreground.debugReset();
      await voiceText.load();
      await pump(tester, bubble());
      await tester.pumpAndSettle();
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
    });

    testWidgets('a failure says so and can be tried again; a deleted message takes its text along', (tester) async {
      await on();
      engine.holdText = Completer();
      await pump(tester, bubble());
      await tester.tap(button);
      await tester.pump();
      engine.holdText!.completeError('failed: x');
      await tester.pump();
      await tester.pump();
      expect(find.textContaining('could not be transcribed'), findsOneWidget);
      engine.holdText = null;
      await tester.tap(button);
      await tester.pumpAndSettle();
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
      engine.events.add(jsonEncode({'event': Events.messageDeleted, 'payload': {'message_id': 'm1'}}));
      await tester.pump();
      await tester.pump();
      expect(voiceText.transcriptOf('m1'), isNull);
    });
  });

  group('turning it on from a voice message', () {
    final offer = find.byKey(const ValueKey('transcribe-offer-m1'));
    final enable = find.byKey(const ValueKey('voice-text-enable'));
    final enabling = find.byKey(const ValueKey('enabling-m1'));

    /// The whole message, as the chat shows it.
    Widget message({bool outgoing = false, Message? m}) => Scaffold(
          body: Builder(builder: (context) {
            final msg = m ?? _voice(outgoing: outgoing);
            final (a, c) = (msg.attachments.first, BubbleColors(context.tk, outgoing));
            return Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              VoicePlayer(
                message: msg, a: a, playBg: c.playBg, playFg: c.playFg, waveOn: c.waveOn, waveOff: c.waveOff, meta: c.meta,
                trailing: TranscribeOffer(message: msg, a: a, c: c),
              ),
              TranscriptSection(message: msg, a: a, c: c),
            ]);
          }),
        );

    Future<void> off() async {
      backend = Backend(engine.invoke, engine.events.stream);
      await voiceText.start();
    }

    /// Opens the sheet and says yes; the download is under way.
    Future<void> accept(WidgetTester tester) async {
      await tester.tap(offer);
      await tester.pumpAndSettle();
      await tester.tap(enable);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 500));
    }

    for (final outgoing in [false, true]) {
      testWidgets('the button is there while it is off, on a ${outgoing ? 'sent' : 'received'} message', (tester) async {
        await off();
        await pump(tester, message(outgoing: outgoing));
        expect(offer, findsOneWidget);
        expect(button, findsNothing);
        expect(tester.takeException(), isNull);
      });
    }

    testWidgets('the message bubble of the chat has it', (tester) async {
      await off();
      store.upsertMessage(_voice());
      await pump(tester, const Scaffold(body: SingleChildScrollView(child: MessageRow(id: 'm1', first: true, group: false, selecting: false, selected: false, highlighted: false))));
      expect(offer, findsOneWidget);
      expect(tester.takeException(), isNull);
      await close(tester);
    });

    testWidgets('no button on a phone that cannot do it, and none once it is on', (tester) async {
      engine.missing = 'dotprod';
      await off();
      await pump(tester, message());
      expect(offer, findsNothing);
      engine.missing = null;
      await voiceText.load();
      await tester.pump();
      expect(offer, findsOneWidget);
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'below $kAppVersion'));
      await voiceText.load();
      await tester.pump();
      expect(offer, findsNothing);
      deviceClassOverride = DeviceClass.lowMemory;
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: 'below 0.0.1'));
      await voiceText.load();
      await tester.pump();
      expect(offer, findsNothing);
      deviceClassOverride = null;
      await on();
      await tester.pump();
      expect((offer.evaluate().length, button.evaluate().length), (0, 1));
    });

    testWidgets('a phone found unable only when the button is tapped says so', (tester) async {
      engine.missing = 'dotprod';
      backend = Backend(engine.invoke, engine.events.stream);
      await pump(tester, message());
      await tester.tap(offer);
      await tester.pump();
      await tester.pump();
      expect(find.textContaining('not available on this phone'), findsOneWidget);
      expect((enable.evaluate().length, offer.evaluate().length), (0, 0));
      await close(tester);
    });

    testWidgets('the sheet says what it is and what is downloaded; leaving it does nothing', (tester) async {
      await off();
      await pump(tester, message());
      for (final leave in [find.text('Not now'), find.byTooltip('Close')]) {
        await tester.tap(offer);
        await tester.pumpAndSettle();
        for (final s in ['Read voice messages', 'Everything happens on the phone, nothing reaches the server', 'English', 'Download only on Wi-Fi']) {
          expect(find.text(s), findsOneWidget, reason: s);
        }
        expect(find.textContaining('One-time download: English'), findsOneWidget);
        await tester.tap(leave);
        await tester.pumpAndSettle();
        expect(enable, findsNothing);
      }
      expect(engine.names.toSet(), {'asr_status'});
      expect((prefs.voiceText, prefs.voiceTextLang, voiceText.isWaiting('m1')), (false, null, false));
      expect(offer, findsOneWidget);
    });

    testWidgets('a yes downloads the chosen language, tries the phone, and writes the message', (tester) async {
      engine.holdDownload = Completer();
      await off();
      await pump(tester, message());
      await tester.tap(offer);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('voice-text-language')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('choose-ro')));
      await tester.pumpAndSettle();
      expect(find.textContaining('One-time download: Română'), findsOneWidget);
      expect(engine.names, isNot(contains('asr_download')));
      await tester.tap(enable);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 500));
      expect(engine.last('asr_download'), {'id': 'ro-sq'});
      engine.send({'type': 'download', 'id': 'ro-sq', 'received': 92, 'total': 200});
      await tester.pump();
      await tester.pump();
      expect((enabling.evaluate().length, offer.evaluate().length), (1, 0));
      expect(find.text('Downloading Română…'), findsOneWidget);
      expect(find.text('46%'), findsOneWidget);
      engine.holdDownload!.complete();
      await tester.pump();
      await tester.pumpAndSettle();
      expect(engine.last('asr_probe'), {'lang': 'ro'});
      expect(engine.last('asr_transcribe'), {'id': 'm1', 'path': '/v.m4a', 'lang': 'ro'});
      expect(engine.names.where((n) => n == 'asr_transcribe'), hasLength(1));
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
      expect(enabling, findsNothing);
      expect((prefs.voiceText, prefs.voiceTextSpeed, prefs.voiceTextLang), (true, 'ok', 'ro'));
    });

    testWidgets('leaving the chat meanwhile: it ends up on, and nothing is written', (tester) async {
      engine.holdDownload = Completer();
      await off();
      await pump(tester, message());
      await accept(tester);
      await tester.pumpWidget(const SizedBox());
      engine.holdDownload!.complete();
      await tester.pump();
      await tester.pump();
      expect((voiceText.ready, voiceText.isWaiting('m1')), (true, false));
      expect(engine.names, isNot(contains('asr_transcribe')));
      await pump(tester, message());
      await tester.pumpAndSettle();
      expect(engine.names, isNot(contains('asr_transcribe')));
    });

    testWidgets('coming back before it is done shows the download again, then the text', (tester) async {
      engine.holdDownload = Completer();
      await off();
      await pump(tester, message());
      await accept(tester);
      await tester.pumpWidget(const SizedBox());
      await pump(tester, message());
      expect(enabling, findsOneWidget);
      engine.holdDownload!.complete();
      await tester.pump();
      await tester.pumpAndSettle();
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
    });

    testWidgets('a recording that is not on the phone yet is fetched and written when it is there', (tester) async {
      Message at(String? path) => Message.fromJson({
            'id': 'm1', 'conversation_id': 'c1', 'sender_account_id': 'ana', 'outgoing': false, 'kind': 'voice', 'text': null, 'sent_at': 1, 'status': 'sent',
            'attachments': [
              {'id': 'a1', 'file_name': 'v.m4a', 'mime': 'audio/mp4', 'size': 10, 'kind': 'voice', 'duration_ms': 4000, 'state': path == null ? 'remote' : 'downloaded', 'local_path': path},
            ],
          });
      await off();
      await pump(tester, message(m: at(null)));
      await accept(tester);
      await tester.pumpAndSettle();
      expect(engine.names, contains('download_attachment'));
      expect(engine.names, isNot(contains('asr_transcribe')));
      expect(voiceText.ready, true);
      await pump(tester, message(m: at('/v.m4a')));
      await tester.pumpAndSettle();
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
    });

    for (final (code, said) in [('no_space', 'There is not enough space on the phone.'), ('failed', 'The download did not finish'), ('cancelled', null)]) {
      testWidgets('a download that ends with $code leaves it off, and the button is back', (tester) async {
        engine.holdDownload = Completer();
        engine.downloadError = code;
        await off();
        await pump(tester, message());
        await accept(tester);
        await tester.tap(find.byTooltip('Stop the download'));
        await tester.pump();
        expect(engine.last('asr_download_stop'), {'id': 'en'});
        engine.holdDownload!.complete();
        await tester.pump();
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 300));
        expect((prefs.voiceText, voiceText.busy, voiceText.isWaiting('m1')), (false, false, false));
        expect((offer.evaluate().length, enabling.evaluate().length), (1, 0));
        for (final s in ['There is not enough space on the phone.', 'The download did not finish']) {
          expect(find.textContaining(s), s == said ? findsOneWidget : findsNothing);
        }
        expect(engine.names, isNot(contains('asr_transcribe')));
        await close(tester);
      });
    }

    testWidgets('a phone found too slow says so and loses the button', (tester) async {
      engine.speed = (1.5, .7);
      await off();
      await pump(tester, message());
      await accept(tester);
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.textContaining('not available on this phone'), findsOneWidget);
      expect((offer.evaluate().length, enabling.evaluate().length, button.evaluate().length), (0, 0, 0));
      expect((engine.installed.isEmpty, prefs.voiceText), (false, false));
      await close(tester);
    });

    testWidgets('turned off in Settings with a language here: asks again, downloads nothing', (tester) async {
      await on();
      voiceText.turnOff();
      await pump(tester, message());
      await tester.tap(offer);
      await tester.pumpAndSettle();
      expect(find.textContaining('One-time download'), findsNothing);
      await tester.tap(enable);
      await tester.pumpAndSettle();
      expect(engine.names, isNot(contains('asr_download')));
      expect(find.text('Ne vedem acasă.'), findsOneWidget);
    });

    for (final (lang, dark) in [('ro', false), ('ar', true), ('de', false)]) {
      for (final text in [1.0, 1.5]) {
        testWidgets('the button, the sheets and the progress fit in $lang, text x$text', (tester) async {
          engine.holdDownload = Completer();
          await off();
          await pump(tester, message(), lang: lang, dark: dark, text: text, size: const Size(340, 740));
          expect(tester.takeException(), isNull);
          await tester.tap(offer);
          await tester.pumpAndSettle();
          expect(tester.takeException(), isNull);
          await tester.ensureVisible(find.byKey(const ValueKey('voice-text-language')));
          await tester.tap(find.byKey(const ValueKey('voice-text-language')));
          await tester.pumpAndSettle();
          expect(tester.takeException(), isNull);
          await tester.tap(find.byKey(const ValueKey('choose-de')));
          await tester.pumpAndSettle();
          await tester.ensureVisible(enable);
          await tester.pumpAndSettle();
          await tester.tap(enable);
          await tester.pump();
          await tester.pump(const Duration(milliseconds: 500));
          expect(enabling, findsOneWidget);
          expect(tester.takeException(), isNull);
          engine.holdDownload!.complete();
          await tester.pumpAndSettle();
          expect(tester.takeException(), isNull);
        });
      }
    }
  });

  group('the menu of the mic', () {
    testWidgets('opens when the mic is held, and stays open for a tap', (tester) async {
      await on();
      await pump(tester, composer(), lang: 'ro');
      await tester.longPress(mic);
      await tester.pump();
      for (final s in ['Mesaj vocal', 'Dictare', 'Limba în care vorbești', 'Română']) {
        expect(find.text(s), findsOneWidget, reason: s);
      }
      await tester.tapAt(const Offset(20, 20));
      await tester.pump();
      expect(find.text('Dictare'), findsNothing);
      expect(panel, findsNothing);
      await close(tester);
    });

    testWidgets('the finger can slide to an option and be lifted there', (tester) async {
      await on();
      await pump(tester, composer());
      final finger = await tester.startGesture(tester.getCenter(mic));
      await tester.pump(const Duration(milliseconds: 700));
      await finger.moveTo(tester.getCenter(find.text('Dictation')));
      await tester.pump();
      await finger.up();
      await tester.pump();
      expect(panel, findsOneWidget);
      await close(tester);
    });

    testWidgets('a voice message is still one choice away', (tester) async {
      await on();
      await pump(tester, composer());
      await tester.longPress(mic);
      await tester.pump();
      await tester.tap(find.text('Voice message'));
      await tester.pump();
      expect(find.byType(VoiceRecorder), findsOneWidget);
      await close(tester);
    });
  });

  group('dictation', () {
    testWidgets('the mic keeps the last choice: after dictation is picked a tap dictates, until a voice message is picked', (tester) async {
      await on();
      await pump(tester, composer());
      expect(prefs.voiceTextMicDictates, isFalse);
      await dictate(tester);
      expect(panel, findsOneWidget);
      expect(prefs.voiceTextMicDictates, isTrue);
      await tester.tap(find.byTooltip('Discard the dictation'));
      await tester.pump();
      await tester.pump();
      expect(panel, findsNothing);

      // A plain tap now starts dictation directly, without the menu.
      final before = engine.calls.where((c) => c.$1 == 'asr_dictate').length;
      recorder = _Recorder();
      await tester.tap(mic);
      await tester.pump();
      await tester.pump();
      expect(panel, findsOneWidget);
      expect(find.text('Dictation'), findsNothing);
      expect(engine.calls.where((c) => c.$1 == 'asr_dictate').length, before + 1);
      await tester.tap(find.byTooltip('Discard the dictation'));
      await tester.pump();
      await tester.pump();

      // Holding it still opens the menu; a voice message picked there becomes what a tap does.
      await tester.longPress(mic);
      await tester.pump();
      await tester.tap(find.text('Voice message'));
      await tester.pump();
      expect(prefs.voiceTextMicDictates, isFalse);
      await close(tester);
    });

    testWidgets('writes as one speaks; stopping puts the text in the field and sends nothing', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      expect(engine.last('asr_dictate')['lang'], 'ro');
      expect((recorder.config!.encoder, recorder.config!.sampleRate, recorder.config!.numChannels), (AudioEncoder.pcm16bits, 16000, 1));
      recorder.sound.add(Uint8List.fromList([1, 0, 2, 0]));
      await tester.pump();
      await tester.pump();
      expect(engine.last('asr_hear')['pcm'], base64Encode([1, 0, 2, 0]));
      engine.send({'type': 'dictation', 'id': engine.last('asr_dictate')['id'], 'done': 'Ajung.', 'open': 'La șap'});
      await tester.pump();
      await tester.pump();
      expect(tester.widget<Text>(find.byKey(const ValueKey('dictation-text'))).textSpan!.toPlainText(), startsWith('Ajung. La șap'));
      await tester.tap(find.byKey(const ValueKey('dictation-stop')));
      await tester.pump();
      await tester.pump();
      expect(panel, findsNothing);
      expect(field(tester), 'Ajung la șapte.');
      expect(recorder.stopped, true);
      expect(engine.names.where((n) => n.startsWith('send_') && n != 'send_typing'), isEmpty);
      await close(tester);
    });

    testWidgets('its Send button sends the text, as text', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      engine.send({'type': 'dictation', 'id': engine.last('asr_dictate')['id'], 'done': 'Ajung', 'open': ''});
      await tester.pump();
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('dictation-send')));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
      final sent = engine.calls.where((c) => jsonEncode(c.$2).contains('Ajung la șapte.') && c.$1.contains('send')).toList();
      expect(sent, hasLength(1), reason: '${engine.names.toList()}');
      await close(tester);
    });

    testWidgets('discarding leaves the field empty', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      await tester.tap(find.byTooltip('Discard the dictation'));
      await tester.pump();
      expect((panel.evaluate().isEmpty, field(tester)), (true, ''));
      expect(engine.names, contains('asr_drop'));
      expect(engine.names, isNot(contains('asr_finish')));
      await close(tester);
    });

    testWidgets('without the microphone it closes and says so', (tester) async {
      recorder.allowed = false;
      await on();
      await pump(tester, composer());
      await dictate(tester);
      await tester.pump();
      expect(panel, findsNothing);
      expect(recorder.config, isNull);
      await close(tester);
    });

    testWidgets('what was said is kept when the recognizer fails or the app is left', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      engine.send({'type': 'dictation', 'id': engine.last('asr_dictate')['id'], 'done': 'Ajung', 'open': ''});
      await tester.pump();
      await tester.pump();
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      await tester.pump();
      await tester.pump();
      expect(recorder.stopped, true);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      expect((panel.evaluate().isEmpty, field(tester)), (true, 'Ajung la șapte.'));
      await close(tester);
    });

    testWidgets('leaving the chat keeps it as the draft', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      engine.send({'type': 'dictation', 'id': engine.last('asr_dictate')['id'], 'done': 'Ajung', 'open': 'acum'});
      await tester.pump();
      await tester.pump();
      await close(tester);
      expect(jsonEncode(engine.last('set_draft')), contains('Ajung acum'));
    });

    testWidgets('another language goes on after what was said', (tester) async {
      await on();
      await pump(tester, composer());
      await dictate(tester);
      final first = engine.last('asr_dictate')['id'];
      await tester.tap(find.byKey(const ValueKey('dictation-language')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('speak-sq')));
      await tester.pumpAndSettle();
      expect(engine.last('asr_finish')['id'], first);
      expect(engine.last('asr_dictate')['lang'], 'sq');
      engine.finished = 'Mirë.';
      await tester.tap(find.byKey(const ValueKey('dictation-stop')));
      await tester.pumpAndSettle();
      expect(field(tester), 'Ajung la șapte. Mirë.');
      await close(tester);
    });

    for (final (lang, dark, text) in [('ro', false, 1.0), ('ar', true, 1.0), ('de', false, 1.5)]) {
      testWidgets('the menu and the panel fit in $lang, text x$text', (tester) async {
        await on();
        await pump(tester, composer(), lang: lang, dark: dark, text: text, size: const Size(340, 740));
        await tester.longPress(mic);
        await tester.pump();
        expect(tester.takeException(), isNull);
        await tester.tap(find.text(translate(lang, 'mobile.asr.dictation')));
        await tester.pump();
        await tester.pump();
        expect(panel, findsOneWidget);
        expect(tester.takeException(), isNull);
        await close(tester);
      });
    }
  });
}
