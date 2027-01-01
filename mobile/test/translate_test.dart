// Translation of received messages (state/translate.dart and its screens): when the button
// shows, what a tap does, the question and the automatic translation, and the settings.

import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:intl/date_symbol_data_local.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/message_bubble.dart';
import 'package:chatapp/features/conversation/message_list.dart';
import 'package:chatapp/features/conversation/voice_text.dart';
import 'package:chatapp/features/settings/translate_page.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/foreground.dart';
import 'package:chatapp/services/languages.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:chatapp/state/store.dart';
import 'package:chatapp/state/translate.dart';
import 'package:chatapp/state/voice_text.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';

Conversation _conv({bool group = false, String id = 'c1'}) => Conversation.fromJson({
      'id': id, 'kind': group ? 'group' : 'direct', 'title': 'James', 'peer_account_id': 'james', 'is_admin': false, 'left': false, 'unread_count': 0,
      'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
    });

Message _msg(String id, String? text, {bool out = false, int at = 1, String chat = 'c1', String kind = 'text', List<Map<String, dynamic>> mentions = const [], bool deleted = false, Map<String, dynamic>? reply}) => Message.fromJson({
      'id': id, 'conversation_id': chat, 'sender_account_id': out ? 'me' : 'james', 'sender_name': 'James', 'outgoing': out, 'kind': kind, 'text': text,
      'sent_at': at, 'status': 'sent', 'mentions': mentions, 'deleted': deleted, 'reply_to': reply,
      if (kind == 'voice')
        'attachments': [
          {'id': 'a1', 'file_name': 'v.m4a', 'mime': 'audio/mp4', 'size': 10, 'kind': 'voice', 'duration_ms': 4000, 'state': 'downloaded', 'local_path': '/v.m4a'},
        ],
    });

/// The Rust side. It "recognizes" the language by the first word: en:, de:, fr:.
class _Engine {
  final calls = <(String, Map<String, dynamic>)>[];
  final events = StreamController<String>.broadcast(sync: true);
  String? missing;
  final installed = {'en', 'ro'};
  final kept = <String, Map<String, dynamic>>{};
  final ui = <String, String>{};
  double seconds = .2;
  Completer<void>? holdDownload, holdText, holdProbe;
  String? downloadError, textError;
  bool numbersDiffer = false;

  int count(String name) => calls.where((c) => c.$1 == name).length;
  Map<String, dynamic> last(String name) => calls.lastWhere((c) => c.$1 == name).$2;

  Future<String> invoke(String cmd, String req) async {
    final a = jsonDecode(req) as Map<String, dynamic>? ?? {};
    calls.add((cmd, a));
    final Object? r = switch (cmd) {
      'mt_status' => {
          'missing': missing,
          'langs': [for (final l in ['de', 'fr', 'ro', 'ja', 'ar', 'en']) {'code': l, 'on_disk': l != 'en' && installed.contains(l) ? 30000000 : 0}],
        },
      'mt_pair' => installed.containsAll([a['from'], a['to']]) ? {'status': 'installed'} : {'status': 'download', 'bytes': 44000000},
      'mt_download' => await _download(a),
      'mt_delete' => installed.remove(a['lang']) ? null : null,
      'mt_probe' => await _probe(),
      'mt_sample' => a['wide'] == true
          ? ((a['before'] as List).isEmpty ? null : '${(a['before'] as List).first} ${a['text']}')
          : (a['text'] as String).split(' ').length >= 4 ? a['text'] : '',
      'mt_detect' => _detect(a),
      'mt_translate' => await _translate(a),
      'translation_get' => switch (kept[a['message_id']]) {
          final k? when a['to'] == null ? k['picked'] == true : k['to'] == a['to'] => k,
          _ => null,
        },
      'translation_set' => (kept[a['message_id'] as String] = a['translation'] as Map<String, dynamic>).isNotEmpty,
      'local_ui_get' => ui[a['key']],
      'local_ui_set' => (ui[a['key'] as String] = a['value'] as String).isEmpty ? null : null,
      'asr_status' => {
          'missing': null,
          'packs': [
            {'id': 'en', 'size': 1, 'installed': true, 'on_disk': 1, 'partial': 0, 'langs': [{'code': 'en', 'name': 'English'}]},
          ],
          'shared_on_disk': 0,
        },
      'transcript_get' => {'text': 'en: see you at home', 'lang': 'en'},
      _ => null,
    };
    return jsonEncode(r);
  }

  Map<String, String?> _detect(Map<String, dynamic> a) {
    final lang = RegExp(r'^(\w\w): ').firstMatch(a['sample'] as String)?.group(1);
    if (a['picked'] == true) return {'offer': null, 'guess': lang == a['to'] ? null : lang, 'lean': null};
    final other = lang != null && !(a['own'] as List).contains(lang) && lang != a['to'];
    // "unsure en …": a few words that lean to English without being sure.
    final lean = a['lean'] == null && (a['sample'] as String).startsWith('unsure ') ? (a['sample'] as String).split(' ')[1] : null;
    final offer = other && (a['lean'] == null || a['lean'] == lang) ? lang : null;
    return {'offer': offer, 'guess': other ? lang : null, 'lean': lean};
  }

  Future<Object> _probe() async {
    await holdProbe?.future;
    return {'seconds': seconds, 'ok': seconds < 1.5};
  }

  Future<Object?> _download(Map<String, dynamic> a) async {
    await holdDownload?.future;
    if (downloadError != null) throw '$downloadError: x';
    installed.addAll([a['from'] as String, a['to'] as String]);
    return null;
  }

  Future<Object> _translate(Map<String, dynamic> a) async {
    await holdText?.future;
    if (textError != null) throw '$textError: x';
    final text = '${a['to']}< ${a['text']}';
    return {
      'text': text,
      'numbers_differ': numbersDiffer,
      'mentions': [for (final m in a['mentions'] as List) [((m as List)[0] as int) + 4, m[1]]],
    };
  }

  void progress(String from, int received, int total) =>
      events.add(jsonEncode({'event': 'mt', 'payload': {'type': 'download', 'from': from, 'to': 'ro', 'received': received, 'total': total}}));
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  late _Engine engine;

  setUpAll(initializeDateFormatting);
  setUp(() {
    container = ProviderContainer();
    engine = _Engine();
    voiceText.debugReset();
    foreground.debugReset();
    debugResetLanguageNames();
  });
  tearDown(() {
    translation.debugReset();
    voiceText.debugReset();
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(const MethodChannel('dialog/network'), null);
  });

  void put(List<Message> messages, {bool group = false}) {
    store.upsertConversation(_conv(group: group));
    store.set((d) => d.copyWith(
          messages: {...d.messages, for (final m in messages) m.id: m},
          convMessages: {...d.convMessages, 'c1': ConvMessages(ids: [for (final m in messages) m.id], hasMore: false, loaded: true)},
        ));
  }

  Future<void> load({bool tested = true, String? speed}) async {
    translation.debugReset();
    // Made in the zone of the test, so that its events come with the test's own clock.
    backend = Backend(engine.invoke, engine.events.stream);
    prefsNotifier.update((p) => p.copyWith(translateTo: 'ro', translateSpeed: speed ?? (tested ? 'ok' : null)));
    await translation.load();
    await translation.loadChats();
  }

  Future<void> settle(WidgetTester tester) async {
    for (var i = 0; i < 12; i++) {
      await tester.pump(const Duration(milliseconds: 40));
    }
  }

  Future<void> pump(WidgetTester tester, Widget child, {String lang = 'en', double text = 1, Size size = const Size(390, 844), bool dark = false}) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = size;
    addTearDown(tester.view.reset);
    // The model that tells languages apart is read from the app's files.
    await tester.runAsync(() => rootBundle.load('assets/lang-id/lid.176.ftz'));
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
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 60)));
    await settle(tester);
  }

  const list = Scaffold(body: MessageList(conversationId: 'c1', group: false));
  Finder button(String id) => find.byKey(ValueKey('translate-$id'));
  final question = find.byKey(const ValueKey('translate-question'));
  final autoLine = find.byKey(const ValueKey('translate-auto'));
  Finder shows(String text) => find.text(text, findRichText: true);

  Future<void> tap(WidgetTester tester, Finder f) async {
    await tester.tap(f);
    await settle(tester);
  }

  Future<void> inSight(WidgetTester tester, Finder f) async {
    await Scrollable.ensureVisible(tester.element(f), alignment: .5);
    await settle(tester);
  }

  group('the button', () {
    testWidgets('is under received messages in another language only', (tester) async {
      await load();
      put([
        _msg('en', 'en: how are you today'),
        _msg('ro', 'ro: ce mai faci azi'),
        _msg('mine', 'en: how are you today', out: true),
        _msg('short', 'ok'),
        _msg('gone', 'en: how are you today', deleted: true),
      ]);
      await pump(tester, list);
      expect(button('en'), findsOneWidget);
      for (final id in ['ro', 'mine', 'short', 'gone']) {
        expect(button(id), findsNothing, reason: id);
      }
      // Our own message is not even looked at.
      expect(engine.calls.where((c) => c.$1 == 'mt_sample' && c.$2['text'] == 'en: how are you today'), hasLength(1));
      expect(shows('Translated'), findsNothing);
    });

    testWidgets('is nowhere on a phone that cannot translate, nor is the menu entry', (tester) async {
      for (final (missing, speed) in [('processor', 'ok'), ('memory', 'ok'), (null, 'below $kAppVersion')]) {
        engine.missing = missing;
        await load(speed: speed);
        put([_msg('en', 'en: how are you today')]);
        await pump(tester, list);
        expect(button('en'), findsNothing);
        expect(translation.canAsk(appData.messages['en']!), false);
        expect(engine.count('mt_detect'), 0);
      }
      // Too slow is not the last word: Settings still has the page.
      expect(translation.possible, true);
    });

    testWidgets('goes with the languages the user reads, the chat, and its own switch', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      expect(button('en'), findsOneWidget);
      translation.addOwn('en');
      await settle(tester);
      expect(button('en'), findsNothing);
      translation.removeOwn('en');
      await settle(tester);
      expect(button('en'), findsOneWidget);
      translation.setChat('c1', ChatTranslation.never);
      await settle(tester);
      expect(button('en'), findsNothing);
      translation.setChat('c1', null);
      translation.setButton(false);
      await settle(tester);
      expect(button('en'), findsNothing);
    });

    testWidgets('a short message is judged with what the same person wrote before', (tester) async {
      await load();
      put([_msg('a', 'en: first one'), _msg('m', 'mine', out: true), _msg('b', 'en: second'), _msg('c', 'ok')]);
      await pump(tester, list);
      expect(engine.calls.lastWhere((c) => c.$1 == 'mt_sample' && c.$2['text'] == 'ok').$2['before'], ['en: second', 'en: first one']);
    });

    testWidgets('a few unsure words are judged once more with what the same person wrote before', (tester) async {
      await load();
      put([_msg('a', 'en: see you at the station'), _msg('b', 'unsure en on my way'), _msg('c', 'unsure de on my way')]);
      await pump(tester, list);
      await settle(tester);
      final wide = engine.calls.where((c) => c.$1 == 'mt_sample' && c.$2['wide'] == true).toList();
      expect(wide.map((c) => c.$2['text']), unorderedEquals(['unsure en on my way', 'unsure de on my way']));
      expect(button('b'), findsOneWidget);
      // It leans to another language than the ones before it.
      expect(button('c'), findsNothing);
    });

    testWidgets('is under a reply too, by its own text and not by the one it quotes', (tester) async {
      await load();
      Map<String, dynamic> quote(String text) => {'id': 'mine', 'sender_name': 'You', 'kind': 'text', 'text': text};
      put([
        _msg('mine', 'ro: unde ne vedem azi', out: true),
        _msg('plain', 'en: at the station'),
        _msg('reply', 'en: at the station', reply: quote('ro: unde ne vedem azi')),
        _msg('own', 'ro: la gara mare', reply: quote('en: where do we meet')),
      ]);
      await pump(tester, list);
      expect([for (final id in ['plain', 'reply', 'own']) button(id).evaluate().length], [1, 1, 0]);
      await tap(tester, button('reply'));
      expect(shows('ro< en: at the station'), findsOneWidget);
      expect(shows('ro: unde ne vedem azi'), findsNWidgets(2));
    });

    testWidgets('stays when the user answers, and is under what comes after', (tester) async {
      await load();
      put([_msg('a', 'en: how are you today', at: 1), _msg('b', 'en: are you coming too', at: 2)]);
      await pump(tester, list);
      await tap(tester, button('b'));
      store.setComposing('c1', replyTo: appData.messages['a']);
      await settle(tester);
      expect((button('a').evaluate().length, button('b').evaluate().length), (1, 1));
      store.setComposing('c1', replyTo: null);
      store.upsertMessage(_msg('mine', 'ro: vin imediat acolo', out: true, at: 3, reply: {'id': 'a', 'sender_name': 'James', 'kind': 'text', 'text': 'en: how are you today'}));
      await settle(tester);
      expect((button('a').evaluate().length, button('b').evaluate().length, button('mine').evaluate().length), (1, 1, 0));
      expect(shows('ro< en: are you coming too'), findsOneWidget);
      store.upsertMessage(_msg('c', 'en: see you there then', at: 4, reply: {'id': 'mine', 'sender_name': 'You', 'kind': 'text', 'text': 'ro: vin imediat acolo'}));
      await settle(tester);
      expect([for (final id in ['a', 'b', 'c']) button(id).evaluate().length], [1, 1, 1]);
    });

    testWidgets('answers in a finger-wide area around it and says what it does', (tester) async {
      final semantics = tester.ensureSemantics();
      await load();
      // The question would move the messages.
      prefsNotifier.update((p) => p.copyWith(translateAsked: {'en'}));
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      expect(tester.getSemantics(button('en')), matchesSemantics(
        label: 'Translate to Română. Touch and hold for settings.', isButton: true, hasToggledState: true, isToggled: false, hasTapAction: true, hasLongPressAction: true));
      final box = tester.getRect(button('en'));
      expect(box.height, 28);
      for (final at in [box.topLeft + const Offset(14, -12), box.bottomLeft + const Offset(1, -1), box.centerLeft + const Offset(40, 0)]) {
        await tester.tapAt(at);
        await settle(tester);
        expect(shows('ro< en: how are you today'), findsOneWidget, reason: '$at');
        expect(tester.getSemantics(button('en')), matchesSemantics(
          label: 'Translated from English. Show the original. Touch and hold for settings.', isButton: true, hasToggledState: true, isToggled: true, hasTapAction: true, hasLongPressAction: true));
        await tester.tapAt(at);
        await settle(tester);
        expect(shows('en: how are you today'), findsOneWidget, reason: '$at');
      }
      semantics.dispose();
    });
  });

  testWidgets('a message is judged once, however often it is looked at', (tester) async {
    await load();
    put([_msg('en', 'en: how are you today')]);
    await pump(tester, list);
    await translation.load();
    await settle(tester);
    expect(engine.count('mt_detect'), 1);
    // The settings changed: once more.
    translation.addOwn('de');
    await settle(tester);
    expect(engine.count('mt_detect'), 2);
  });

  group('a tap', () {
    testWidgets('puts the translation in place, the next one the original; it is kept', (tester) async {
      await load();
      put([_msg('en', 'en: hi @Ana how are you', mentions: [{'account_id': 'ana', 'start': 7, 'length': 4}])]);
      await pump(tester, list);
      await tap(tester, button('en'));
      expect(shows('ro< en: hi @Ana how are you'), findsOneWidget);
      expect(shows('Translated'), findsOneWidget);
      expect(tester.widget<RichMessageText>(find.byType(RichMessageText)).mentions.single.start, 11);
      expect(translation.shownOf(appData.messages['en']!)!.text, 'ro< en: hi @Ana how are you');
      expect(engine.last('translation_set')['source'], 'en: hi @Ana how are you');
      await tap(tester, button('en'));
      expect(shows('en: hi @Ana how are you'), findsOneWidget);
      expect(shows('Translated'), findsNothing);
      await tap(tester, button('en'));
      expect(shows('ro< en: hi @Ana how are you'), findsOneWidget);
      expect(engine.count('mt_translate'), 1);

      // After a restart it comes from the database, without the engine.
      translation.debugReset();
      await load();
      await settle(tester);
      expect(shows('en: hi @Ana how are you'), findsOneWidget);
      await tap(tester, button('en'));
      expect(shows('ro< en: hi @Ana how are you'), findsOneWidget);
      expect(engine.count('mt_translate'), 1);
    });

    testWidgets('gets the language first, shows how far it is, tries the phone once', (tester) async {
      await load(tested: false);
      put([_msg('de', 'de: wie geht es dir'), _msg('d2', 'de: noch eine Nachricht hier')]);
      engine.holdDownload = Completer();
      await pump(tester, list);
      await tap(tester, button('de'));
      expect(shows('Downloading the language…'), findsOneWidget);
      engine.progress('de', 11, 44);
      await settle(tester);
      expect(tester.widget<CircularProgressIndicator>(find.byType(CircularProgressIndicator)).value, .25);
      engine.holdDownload!.complete();
      await settle(tester);
      expect(shows('ro< de: wie geht es dir'), findsOneWidget);
      await tap(tester, button('d2'));
      expect(shows('ro< de: noch eine Nachricht hier'), findsOneWidget);
      expect((engine.count('mt_download'), engine.count('mt_probe'), prefs.translateSpeed), (1, 1, 'ok'));
    });

    testWidgets('while it downloads or translates stops it and leaves the original', (tester) async {
      await load();
      put([_msg('de', 'de: wie geht es dir')]);
      engine.holdDownload = Completer();
      await pump(tester, list);
      await tap(tester, button('de'));
      await tap(tester, button('de'));
      expect(engine.count('mt_download_stop'), 1);
      engine.downloadError = 'cancelled';
      engine.holdDownload!.complete();
      await settle(tester);
      expect(shows('de: wie geht es dir'), findsOneWidget);
      expect(find.byType(CircularProgressIndicator), findsNothing);
      expect(engine.count('mt_translate'), 0);

      engine
        ..holdDownload = null
        ..downloadError = null
        ..holdText = Completer();
      await tap(tester, button('de'));
      expect(shows('Translating…'), findsOneWidget);
      await tap(tester, button('de'));
      expect(engine.last('mt_cancel'), {'id': engine.last('mt_translate')['id']});
      engine.holdText!.complete();
      await settle(tester);
      expect(shows('de: wie geht es dir'), findsOneWidget);
      expect(engine.kept, isEmpty);
    });

    testWidgets('that fails keeps the message and says so next to the button', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today')]);
      engine.textError = 'failed';
      await pump(tester, list);
      await tap(tester, button('en'));
      expect(shows('en: how are you today'), findsOneWidget);
      expect(shows('This message could not be translated.'), findsOneWidget);
      expect(find.byType(Dialog), findsNothing);
      expect(question, findsNothing);
      engine.textError = null;
      await tap(tester, button('en'));
      expect(shows('ro< en: how are you today'), findsOneWidget);
      expect(shows('This message could not be translated.'), findsNothing);
    });

    testWidgets('whose download fails says why, and can be repeated', (tester) async {
      await load();
      engine.downloadError = 'network';
      put([_msg('de', 'de: wie geht es dir')]);
      await pump(tester, list);
      await tap(tester, button('de'));
      expect(shows('The download did not finish. Try again: it continues from where it stopped.'), findsOneWidget);
      engine.downloadError = 'no_space';
      await tap(tester, button('de'));
      expect(shows('There is not enough space on the phone.'), findsOneWidget);
    });

    testWidgets('on a phone found too slow: it goes away until it is tried again', (tester) async {
      await load(tested: false);
      engine.seconds = 9;
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      expect(button('en'), findsNothing);
      expect((translation.tooSlow, engine.count('mt_translate')), (true, 0));
      engine.seconds = .3;
      translation.retry();
      await settle(tester);
      await tap(tester, button('en'));
      expect(shows('ro< en: how are you today'), findsOneWidget);
    });

    testWidgets('says that numbers may differ', (tester) async {
      await load();
      engine.numbersDiffer = true;
      put([_msg('en', 'en: it costs 1250 euro')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      expect(shows('Translated · numbers may differ'), findsOneWidget);
    });
  });

  testWidgets('the menu of a message translates also where there is no button', (tester) async {
    await load();
    put([_msg('en', 'en: how are you today'), _msg('short', 'ok'), _msg('mine', 'en: what I wrote here', out: true)]);
    await pump(tester, list);
    await tester.longPress(shows('en: how are you today'));
    await settle(tester);
    await tap(tester, find.text('Translate'));
    expect(shows('ro< en: how are you today'), findsOneWidget);
    await tester.longPress(shows('ro< en: how are you today'));
    await settle(tester);
    expect(find.text('Show original'), findsOneWidget);
    await tester.tapAt(const Offset(10, 10));
    await settle(tester);

    expect(button('short'), findsNothing);
    await tester.longPress(shows('ok'));
    await settle(tester);
    await tap(tester, find.text('Translate'));
    expect(shows('The language of this message was not recognized.'), findsOneWidget);

    await tester.longPress(shows('en: what I wrote here'));
    await settle(tester);
    expect(find.text('Translate'), findsNothing);
  });

  group('into another language', () {
    Future<void> open(WidgetTester tester, String text) async {
      await tester.longPress(shows(text));
      await settle(tester);
      await tester.ensureVisible(find.text('Translate into…'));
      await settle(tester);
      await tap(tester, find.text('Translate into…'));
    }

    Future<void> choose(WidgetTester tester, String lang) async {
      final row = find.byKey(ValueKey('translate-into-$lang'));
      await inSight(tester, row);
      await tap(tester, row);
    }

    testWidgets('a message without a button is translated in place, and back; the default stays', (tester) async {
      await load();
      engine.installed.add('de');
      put([_msg('ro', 'ro: ce mai faci azi'), _msg('mine', 'ro: eu am scris asta', out: true)]);
      await pump(tester, list);
      expect(button('ro'), findsNothing);
      await open(tester, 'ro: ce mai faci azi');
      await choose(tester, 'de');
      expect(shows('de< ro: ce mai faci azi'), findsOneWidget);
      expect(shows('Translated'), findsOneWidget);
      expect([translation.target, prefs.translateTo, prefs.translateSkip], ['ro', 'ro', <String>{}]);
      expect(question, findsNothing);
      expect((engine.last('translation_set')['translation'] as Map)['to'], 'de');
      await tap(tester, button('ro'));
      expect(shows('ro: ce mai faci azi'), findsOneWidget);
      await tap(tester, button('ro'));
      expect(shows('de< ro: ce mai faci azi'), findsOneWidget);
      expect(engine.count('mt_translate'), 1);

      await tester.longPress(shows('ro: eu am scris asta'));
      await settle(tester);
      expect(find.text('Translate into…'), findsNothing);
    });

    testWidgets('is remembered with the message; the default one never shows in its place', (tester) async {
      await load();
      engine.installed.add('de');
      put([_msg('ro', 'ro: ce mai faci azi'), _msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      for (final text in ['ro: ce mai faci azi', 'ro< en: how are you today']) {
        await open(tester, text);
        await choose(tester, 'de');
      }
      expect(shows('de< en: how are you today'), findsOneWidget);
      translation.debugReset();
      await load();
      await settle(tester);
      expect(shows('ro: ce mai faci azi'), findsOneWidget);
      await tap(tester, button('ro'));
      expect(shows('de< ro: ce mai faci azi'), findsOneWidget);
      expect(engine.count('mt_translate'), 3);
      // Back to the default one.
      await tap(tester, button('en'));
      await open(tester, 'de< en: how are you today');
      await choose(tester, 'ro');
      expect(shows('ro< en: how are you today'), findsOneWidget);
    });

    testWidgets('comes before what happens by itself after a restart', (tester) async {
      await load();
      engine.kept['en'] = {'text': 'de< hi', 'from': 'en', 'to': 'de', 'numbers_differ': false, 'mentions': [], 'picked': true};
      translation.setAuto(true);
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      expect(shows('de< hi'), findsOneWidget);
      expect(engine.count('mt_translate'), 0);
    });

    testWidgets('says so when the message is in that language already, or in an unknown one', (tester) async {
      await load();
      put([_msg('ro', 'ro: ce mai faci azi'), _msg('short', 'ok')]);
      await pump(tester, list);
      await open(tester, 'ro: ce mai faci azi');
      await choose(tester, 'ro');
      expect(shows('The language of this message was not recognized.'), findsOneWidget);
      expect(shows('ro: ce mai faci azi'), findsOneWidget);
      await open(tester, 'ok');
      await choose(tester, 'de');
      expect(shows('The language of this message was not recognized.'), findsNWidgets(2));
      expect(engine.count('mt_translate'), 0);
    });

    testWidgets('gets the language first; a failed download is repeated for the same language', (tester) async {
      await load();
      engine.downloadError = 'network';
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await open(tester, 'en: how are you today');
      await choose(tester, 'fr');
      expect(engine.last('mt_download'), {'from': 'en', 'to': 'fr'});
      expect(find.textContaining('The download did not finish'), findsOneWidget);
      engine.downloadError = null;
      await tap(tester, button('en'));
      expect(shows('fr< en: how are you today'), findsOneWidget);
    });

    testWidgets('takes the place of a translation that is going on', (tester) async {
      await load();
      engine.installed.add('de');
      engine.holdText = Completer();
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      final first = engine.last('mt_translate')['id'];
      final t = Translatable.of(appData.messages['en']!)!;
      unawaited(translation.pick(t, 'de'));
      await settle(tester);
      expect(engine.last('mt_cancel'), {'id': first});
      expect(engine.last('mt_translate')['id'], isNot(first));
      engine.holdText!.complete();
      await settle(tester);
      expect(shows('de< en: how are you today'), findsOneWidget);
      expect(engine.kept['en']!['to'], 'de');
    });

    testWidgets('the default language and those picked last come first', (tester) async {
      await load();
      engine.installed.addAll(['de', 'ja']);
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      final t = Translatable.of(appData.messages['en']!)!;
      for (final l in ['de', 'ja', 'de']) {
        await translation.pick(t, l);
      }
      await settle(tester);
      expect(translation.firstPicks, ['ro', 'de', 'ja']);
      await open(tester, 'de< en: how are you today');
      final rows = tester.widgetList<PickRow>(find.byType(PickRow)).toList();
      expect([for (final r in rows.take(3)) (r.key as ValueKey<String>).value], ['translate-into-ro', 'translate-into-de', 'translate-into-ja']);
      expect([rows.length, for (final r in rows) if (r.on) r.title], [6, 'Deutsch']);
    });

    testWidgets('is in the quick settings too', (tester) async {
      await load();
      engine.installed.add('de');
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tester.longPress(button('en'));
      await settle(tester);
      await inSight(tester, find.byKey(const ValueKey('translate-this-into')));
      await tap(tester, find.byKey(const ValueKey('translate-this-into')));
      await choose(tester, 'de');
      expect(shows('de< en: how are you today'), findsOneWidget);
      expect(translation.target, 'ro');
    });

    testWidgets('is there without a default language, and not on a phone that cannot translate', (tester) async {
      await load();
      engine.installed.add('de');
      prefsNotifier.update((p) => p.copyWith(translateTo: 'xx'));
      currentLanguage = 'sw';
      addTearDown(() => currentLanguage = 'en');
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list, lang: 'en');
      final m = appData.messages['en']!;
      expect([translation.target, translation.canAsk(m), translation.canPick(m)], [null, false, true]);
      await translation.pick(Translatable.of(m)!, 'de');
      await settle(tester);
      expect(shows('de< en: how are you today'), findsOneWidget);
      await tap(tester, button('en'));
      expect(shows('en: how are you today'), findsOneWidget);
      engine.missing = 'memory';
      await translation.load();
      expect(translation.canPick(m), false);
    });
  });

  group('always', () {
    testWidgets('is asked once for a language; yes translates what is there and what comes', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today'), _msg('e2', 'en: another one from me', at: 2)]);
      await pump(tester, list);
      expect(question, findsNothing);
      await tap(tester, button('en'));
      expect(find.text('Always translate from English?'), findsOneWidget);
      expect(prefs.translateAsked, {'en'});
      await tap(tester, find.byKey(const ValueKey('translate-always')));
      expect(question, findsNothing);
      expect(shows('ro< en: another one from me'), findsOneWidget);
      expect(find.textContaining('English is translated automatically'), findsOneWidget);
      expect([prefs.translateAlways, prefs.translateAuto], [{'en'}, false]);

      put([appData.messages['en']!, appData.messages['e2']!, _msg('e3', 'en: this one just came', at: 3)]);
      await settle(tester);
      expect(shows('ro< en: this one just came'), findsOneWidget);
    });

    testWidgets('no is for good, for that language alone', (tester) async {
      await load();
      engine.installed.add('de');
      put([_msg('en', 'en: how are you today'), _msg('e2', 'en: another one from me'), _msg('de', 'de: wie geht es dir')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      await tap(tester, find.byKey(const ValueKey('translate-no')));
      expect(question, findsNothing);
      await tap(tester, button('e2'));
      expect(shows('ro< en: another one from me'), findsOneWidget);
      expect(question, findsNothing);
      await tap(tester, button('de'));
      expect(find.text('Always translate from Deutsch?'), findsOneWidget);
      expect(prefs.translateAlways, isEmpty);
    });

    testWidgets('"Stop" ends it: the originals are back, one tap from the translation', (tester) async {
      await load();
      prefsNotifier.update((p) => p.copyWith(translateAlways: {'en'}));
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      expect(shows('ro< en: how are you today'), findsOneWidget);
      expect(shows('Translated'), findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('translate-stop')));
      expect(autoLine, findsNothing);
      expect(shows('en: how are you today'), findsOneWidget);
      expect(prefs.translateAlways, isEmpty);
      await tap(tester, button('en'));
      expect(shows('ro< en: how are you today'), findsOneWidget);
    });

    testWidgets('with every language on, "Stop" leaves out one', (tester) async {
      await load();
      engine.installed.add('de');
      translation.setAuto(true);
      put([_msg('de', 'de: wie geht es dir'), _msg('en', 'en: how are you today', at: 2)]);
      await pump(tester, list);
      expect(shows('ro< de: wie geht es dir'), findsOneWidget);
      expect(find.textContaining('English is translated'), findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('translate-stop')));
      expect([prefs.translateAuto, prefs.translateOff], [true, {'en'}]);
      expect(shows('ro< de: wie geht es dir'), findsOneWidget);
      expect(shows('en: how are you today'), findsOneWidget);
    });

    testWidgets('never downloads a language or shows an error by itself', (tester) async {
      await load();
      translation.setAuto(true);
      put([_msg('de', 'de: wie geht es dir'), _msg('en', 'en: how are you today')]);
      engine.textError = 'failed';
      await pump(tester, list);
      expect(engine.count('mt_download'), 0);
      expect(shows('de: wie geht es dir'), findsOneWidget);
      expect(shows('en: how are you today'), findsOneWidget);
      expect(find.textContaining('could not'), findsNothing);
      expect(engine.count('mt_translate'), 1);
      engine.textError = null;
      // Asked for: the language comes, and with it the other messages in it.
      await tap(tester, button('de'));
      expect(shows('ro< de: wie geht es dir'), findsOneWidget);
    });

    testWidgets('one chat can be left out, or be the only one', (tester) async {
      await load();
      translation.setAuto(true);
      translation.setChat('c1', ChatTranslation.never);
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      expect(engine.count('mt_translate'), 0);
      expect(jsonDecode(engine.ui['translate_chats']!), {'c1': 'never'});
      translation.setAuto(false);
      translation.setChat('c1', ChatTranslation.always);
      await settle(tester);
      expect(shows('ro< en: how are you today'), findsOneWidget);
      expect(autoLine, findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('translate-stop')));
      expect(translation.ofChat('c1'), null);
      expect(shows('en: how are you today'), findsOneWidget);
    });

    test('the rules, in their order', () {
      final p = prefs.copyWith(translateAuto: false);
      expect(translateRule(p, 'en', null), TranslateRule.offer);
      expect(translateRule(p, 'en', ChatTranslation.always), TranslateRule.auto);
      expect(translateRule(p.copyWith(translateAlways: {'en'}), 'en', null), TranslateRule.auto);
      expect(translateRule(p.copyWith(translateAlways: {'en'}), 'de', null), TranslateRule.offer);
      expect(translateRule(p.copyWith(translateAlways: {'en'}), 'en', ChatTranslation.never), TranslateRule.never);
      expect(translateRule(p.copyWith(translateAuto: true, translateOff: {'en'}), 'en', null), TranslateRule.offer);
      expect(translateRule(p.copyWith(translateAuto: true, translateOff: {'en'}), 'de', null), TranslateRule.auto);
    });
  });

  group('the words of a voice message', () {
    Widget section() => Scaffold(
          body: TranscriptSection(message: appData.messages['v']!, a: appData.messages['v']!.attachments.first, c: BubbleColors(ChatTokens.build(Direction.a, dark: false), false)),
        );

    testWidgets('are translated in their place', (tester) async {
      await load();
      prefsNotifier.update((p) => p.copyWith(voiceText: true, voiceTextSpeed: 'ok', voiceTextLang: 'en'));
      await voiceText.load();
      put([_msg('v', null, kind: 'voice')]);
      await pump(tester, section());
      expect(shows('en: see you at home'), findsOneWidget);
      await tap(tester, button('v'));
      expect(shows('ro< en: see you at home'), findsOneWidget);
      expect(shows('Translated'), findsOneWidget);
      await tap(tester, button('v'));
      expect(shows('en: see you at home'), findsOneWidget);
    });

    testWidgets('can be translated into another language', (tester) async {
      await load();
      engine.installed.add('de');
      prefsNotifier.update((p) => p.copyWith(voiceText: true, voiceTextSpeed: 'ok', voiceTextLang: 'en'));
      await voiceText.load();
      put([_msg('v', null, kind: 'voice')]);
      expect(translation.canPick(appData.messages['v']!), false);
      await pump(tester, section());
      expect(translation.canPick(appData.messages['v']!), true);
      await translation.pick(Translatable.of(appData.messages['v']!)!, 'de');
      await settle(tester);
      expect(shows('de< en: see you at home'), findsOneWidget);
    });

    testWidgets('follow the same rule by themselves', (tester) async {
      await load();
      prefsNotifier.update((p) => p.copyWith(voiceText: true, voiceTextSpeed: 'ok', voiceTextLang: 'en', translateAlways: {'en'}));
      await voiceText.load();
      put([_msg('v', null, kind: 'voice')]);
      await pump(tester, section());
      expect(shows('ro< en: see you at home'), findsOneWidget);
    });
  });

  group('forgets', () {
    testWidgets('a deleted message, and an account that was left', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today'), _msg('e2', 'en: another one from me')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      await tap(tester, button('e2'));
      final (a, b) = (Translatable.of(appData.messages['en']!)!, Translatable.of(appData.messages['e2']!)!);
      engine.events.add(jsonEncode({'event': Events.messageDeleted, 'payload': {'message_id': 'en'}}));
      await settle(tester);
      expect((translation.of(a), translation.of(b)?.state), (null, TranslationState.done));
      translation.setChat('c1', ChatTranslation.never);
      translation.leaveAccount();
      expect((translation.of(b), translation.ofChat('c1'), translation.questionIn('c1')), (null, null, null));
      await settle(tester);
    });

    testWidgets('the translation of a text that was edited', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      put([_msg('en', 'en: how are you tomorrow')]);
      await settle(tester);
      expect(shows('en: how are you tomorrow'), findsOneWidget);
      expect(button('en'), findsOneWidget);
    });
  });

  group('settings', () {
    Future<void> hold(WidgetTester tester, String id) async {
      await tester.longPress(button(id));
      await settle(tester);
    }

    testWidgets('a long press opens the quick ones; turning it on translates the message', (tester) async {
      await load();
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await hold(tester, 'en');
      expect(find.text('In the conversation with James'), findsOneWidget);
      expect(find.text('Like everywhere'), findsOneWidget);
      expect(shows('en: how are you today'), findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('translate-auto-switch')));
      expect(prefs.translateAuto, true);
      expect(shows('ro< en: how are you today'), findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('translate-chat')));
      await tap(tester, find.byKey(const ValueKey('translate-chat-never')));
      expect(translation.ofChat('c1'), ChatTranslation.never);
      await tap(tester, find.byKey(const ValueKey('translate-all-settings')));
      expect(find.byType(TranslatePage), findsOneWidget);
    });

    testWidgets('another language to translate into; the one before stays among those the user reads', (tester) async {
      await load();
      engine.installed.add('de');
      put([_msg('en', 'en: how are you today')]);
      await pump(tester, list);
      await tap(tester, button('en'));
      await hold(tester, 'en');
      await tap(tester, find.byKey(const ValueKey('translate-to')));
      await tap(tester, find.byKey(const ValueKey('translate-to-de')));
      expect([translation.target, prefs.translateSkip], ['de', {'ro'}]);
      await tap(tester, find.byTooltip('Close'));
      expect(shows('en: how are you today'), findsOneWidget);
      engine.kept.clear();
      await tap(tester, button('en'));
      expect(shows('de< en: how are you today'), findsOneWidget);
    });

    testWidgets('the page: languages the user reads, the button, and those on the phone', (tester) async {
      await load();
      await pump(tester, const TranslatePage(), size: const Size(390, 1600));
      expect(find.textContaining('do not reach the server'), findsOneWidget);
      expect(find.text('your language'), findsOneWidget);
      await tap(tester, find.byKey(const ValueKey('skip-add')));
      await tap(tester, find.byKey(const ValueKey('own-de')));
      // The language translated into cannot be left out.
      await tap(tester, find.byKey(const ValueKey('own-ro')));
      expect(translation.own, ['ro', 'de']);
      await tester.tapAt(const Offset(10, 10));
      await settle(tester);
      expect(find.byKey(const ValueKey('skip-de')), findsOneWidget);
      await tap(tester, find.byTooltip('Delete: Deutsch'));
      expect(translation.own, ['ro']);
      await tap(tester, find.byKey(const ValueKey('translate-button-switch')));
      expect(prefs.translateButton, false);
      expect(find.byKey(const ValueKey('downloaded-ro')), findsOneWidget);
      await tap(tester, find.byTooltip('Delete Română from this phone'));
      await tap(tester, find.text('Delete').last);
      expect(engine.last('mt_delete'), {'lang': 'ro'});
      expect(find.byKey(const ValueKey('downloaded-ro')), findsNothing);
    });

    testWidgets('the page on a phone found too slow can test it again', (tester) async {
      await load();
      prefsNotifier.update((p) => p.copyWith(translateSpeed: 'below $kAppVersion'));
      await pump(tester, const TranslatePage());
      expect(find.byKey(const ValueKey('translate-auto-switch')), findsNothing);
      await tap(tester, find.byKey(const ValueKey('translate-retry')));
      expect(find.byKey(const ValueKey('translate-auto-switch')), findsOneWidget);
    });

    test('are kept', () {
      final p = prefs.copyWith(translateAuto: true, translateTo: 'ro', translateSkip: {'de'}, translateAlways: {'en'}, translateOff: {'fr'}, translateAsked: {'en'}, translateRecent: ['ja', 'de'], translateButton: false, translateSpeed: 'ok');
      final q = Prefs.fromJson(jsonDecode(jsonEncode(p.toJson())) as Map<String, dynamic>);
      expect((q.translateAuto, q.translateTo, q.translateButton, q.translateSpeed), (true, 'ro', false, 'ok'));
      expect([q.translateSkip, q.translateAlways, q.translateOff, q.translateAsked], [{'de'}, {'en'}, {'fr'}, {'en'}]);
      expect(q.translateRecent, ['ja', 'de']);
    });
  });

  test('every language of the app has every text', () {
    for (final l in kLanguages) {
      for (final key in ['title', 'do', 'into', 'intoThis', 'getting', 'unknown', 'label', 'labelDone', 'ask', 'autoLine', 'autoHint', 'skip', 'chat', 'buttonHint', 'note']) {
        final text = translate(l.code, 'mobile.mt.$key');
        expect(text, isNot(contains('mobile.mt')), reason: l.code);
      }
    }
  });

  testWidgets('language names come from the system, in the language of the app', (tester) async {
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(const MethodChannel('dialog/device'), (c) async => {'en': 'engleză', 'de': 'germană'});
    addTearDown(() => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(const MethodChannel('dialog/device'), null));
    await load();
    await settle(tester);
    expect((languageName('en'), languageTitle('de'), languageName('fr')), ('engleză', 'Germană', 'Français'));
  });

  for (final (lang, scale, dark) in [('ro', 1.0, false), ('de', 2.0, true), ('ar', 1.6, false), ('ta', 1.6, false), ('fr', 2.0, false)]) {
    for (final size in [const Size(320, 568), const Size(390, 844)]) {
      testWidgets('everything fits: $lang at $scale on ${size.width}', (tester) async {
        void fits() => expect(tester.takeException(), isNull);
        await load();
        engine.numbersDiffer = true;
        put([_msg('en', 'en: how are you today 1250'), _msg('e2', 'en: how are you', at: 2), _msg('e4', 'en: and one that is not translated', at: 3)], group: true);
        await pump(tester, const Scaffold(body: MessageList(conversationId: 'c1', group: true)), lang: lang, text: scale, size: size, dark: dark);
        engine.textError = 'too_long';
        await inSight(tester, button('e2'));
        await tap(tester, button('e2'));
        fits();
        engine.textError = null;
        await inSight(tester, button('e2'));
        await tap(tester, button('e2'));
        fits();
        await tester.dragUntilVisible(question, find.byType(ListView), const Offset(0, -60));
        await inSight(tester, question);
        await tap(tester, find.byKey(const ValueKey('translate-always')));
        expect(autoLine, findsOneWidget);
        fits();
        await tester.dragUntilVisible(button('e2'), find.byType(ListView), const Offset(0, 60));
        await inSight(tester, button('e2'));
        // At the side where reading starts.
        final icon = tester.getCenter(find.descendant(of: button('e2'), matching: find.byType(AnimatedContainer))).dx;
        expect(icon, lang == 'ar' ? greaterThan(size.width / 2) : lessThan(size.width / 2));
        await tester.longPress(button('e2'));
        await settle(tester);
        fits();
        final chat = find.byKey(const ValueKey('translate-chat'));
        await tester.scrollUntilVisible(chat, 80, scrollable: find.byType(Scrollable).last);
        await inSight(tester, chat);
        await tap(tester, chat);
        expect(find.byKey(const ValueKey('translate-chat-never')), findsOneWidget);
        fits();
        await tester.tapAt(const Offset(10, 10));
        await settle(tester);
        final into = find.byKey(const ValueKey('translate-this-into'));
        await tester.scrollUntilVisible(into, 80, scrollable: find.byType(Scrollable).last);
        await inSight(tester, into);
        fits();
        await tap(tester, into);
        expect(find.byType(PickRow), findsWidgets);
        fits();
      });

      testWidgets('the page fits: $lang at $scale on ${size.width}', (tester) async {
        await load();
        translation.addOwn('de');
        await pump(tester, const TranslatePage(), lang: lang, text: scale, size: size, dark: dark);
        for (var i = 0; i < 4; i++) {
          await tester.drag(find.byType(ListView).last, const Offset(0, -500));
          await settle(tester);
          expect(tester.takeException(), isNull);
        }
      });
    }
  }
}
