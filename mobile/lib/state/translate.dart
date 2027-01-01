// Translation of received messages: texts, and what a voice message says once it is written down
// (state/voice_text.dart). All of it happens on the phone, in the Rust side of the bridge
// (mobile/rust/src/mt.rs, crates/translate-text); only the languages are downloaded.
//
// The app never translates or sends anything in the user's name.
//
// Nothing of it shows before there is a message in a language the user does not read. That is
// judged on the phone when such a message comes on screen ([Translate.look]); then it gets a
// small button. A message is translated when the user asks for it, or by itself for the languages
// the user said so ([translateRule]). The first translation from a language is followed by that
// question, once ([Translate.questionIn]).
//
// For a single message the user can pick another language to translate into, whatever language the
// message is in ([Translate.pick]). That changes nothing for the others, and is remembered with
// the message.
//
// It is not offered on a phone that lacks what the engine needs, or that a short test, run with
// the first language, found too slow.
//
// Translations are kept by the core next to the message, on this phone only (chat-core
// engine/translations.rs), and here while the app runs. So are the choices made for single chats,
// which are nobody's business: they are in the encrypted database, not among the preferences.

import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../services/foreground.dart';
import '../services/languages.dart';
import '../services/network_type.dart';
import '../util/mentions.dart' show shownMentions;
import 'prefs.dart';
import 'voice_text.dart';

/// What happens with messages in some language in some chat.
enum TranslateRule {
  /// Never translated, and no button.
  never,

  /// A button, for the user to ask.
  offer,

  /// Translated by themselves.
  auto,
}

/// The user's choice for one chat; without one it is as everywhere.
enum ChatTranslation { always, never }

/// The chat's own choice counts first, then the one for the language, then the general one.
TranslateRule translateRule(Prefs p, String lang, ChatTranslation? chat) => switch (chat) {
      ChatTranslation.never => TranslateRule.never,
      ChatTranslation.always => TranslateRule.auto,
      null when p.translateAlways.contains(lang) => TranslateRule.auto,
      null when p.translateAuto && !p.translateOff.contains(lang) => TranslateRule.auto,
      null => TranslateRule.offer,
    };

/// A text that can be translated: a message, or the words of a voice message.
@immutable
class Translatable {
  const Translatable({required this.id, required this.chat, required this.at, required this.text, this.mentions = const []});
  final String id;
  final String chat;
  final int at;
  final String text;
  final List<Mention> mentions;

  /// Null for what is never translated: our own messages, deleted ones, those for one look only,
  /// and texts that are not a person's words to us (polls, notes of the app).
  static Translatable? of(Message m) {
    if (m.outgoing || m.deleted || m.isViewOnce || m.kind == 'system' || m.isAssistantNotice || m.poll != null || m.prompt != null) return null;
    if (m.kind == 'voice') {
      final t = voiceText.transcriptOf(m.id);
      if (t == null || t.state != TranscriptState.done || t.text.trim().isEmpty) return null;
      return Translatable(id: m.id, chat: m.conversationId, at: m.sentAt, text: t.text);
    }
    if (m.text?.trim().isEmpty ?? true) return null;
    return Translatable(id: m.id, chat: m.conversationId, at: m.sentAt, text: m.text!, mentions: shownMentions(m));
  }
}

enum TranslationState { loading, working, done, failed }

@immutable
class Translation {
  const Translation(this.state, {required this.source, required this.from, required this.to, this.picked = false, this.text = '', this.mentions = const [], this.numbersDiffer = false, this.shown = false, this.alone = false, this.note});
  final TranslationState state;

  /// The text it belongs to: an edited message has another one.
  final String source;
  final String from;
  final String to;

  /// The user chose [to] for this text alone.
  final bool picked;
  final String text;
  final List<Mention> mentions;
  final bool numbersDiffer;

  /// In place of the message now; else the message is shown as it was written.
  final bool shown;

  /// Made without being asked for.
  final bool alone;

  /// Failed: why, a key of the strings.
  final String? note;

  Translation show(bool shown) =>
      Translation(state, source: source, from: from, to: to, picked: picked, text: text, mentions: mentions, numbersDiffer: numbersDiffer, shown: shown, alone: alone, note: note);
}

/// What was found out about the language of a text: the one to offer a translation from, and the
/// likeliest one when the user asks for it anyway.
typedef _Judged = ({String source, String? offer, String? guess});

final translation = Translate();

class Translate extends ChangeNotifier {
  bool _loaded = false;
  String? _missing;

  /// The space each language takes on this phone; 0: not here.
  Map<String, int> _langs = const {};
  Backend? _bound;
  StreamSubscription<CoreEvent>? _events;

  /// The languages being downloaded for a translation, and how far that is.
  ({String from, String to})? downloading;
  int received = 0;
  int total = 0;
  Future<void> _downloads = Future.value();
  bool testing = false;

  final _judged = <String, _Judged>{};
  final _translations = <String, Translation>{};
  Map<String, ChatTranslation> _chats = const {};

  /// Texts to translate by themselves, on screen now.
  final _queue = <String, (Translatable, String)>{};
  bool _running = false;

  /// Those that did not work by themselves: not tried again without being asked for.
  final _gaveUp = <String>{};

  /// By message: the answer to whether a language was picked for it before, asked once.
  final _remembered = <String, ({String source, Future<void> answer})>{};

  /// By chat: the question that is open, and the language last translated by itself.
  final _questions = <String, String>{};
  final _alone = <String, (int, String)>{};

  Future<bool>? _detector;

  static const _slow = 'below $kAppVersion';

  /// The speed test found this phone too slow. Forgotten with the next version, and by [retry].
  bool get tooSlow => prefs.translateSpeed == _slow;
  bool get loaded => _loaded;

  /// Whether this phone can translate, as far as is known.
  bool get capable => _loaded && _missing == null && !tooSlow;

  /// Whether it may still turn out to: a phone found too slow can be tested again.
  bool get possible => _loaded && _missing == null;

  /// The languages there are.
  Iterable<String> get languages => _langs.keys;
  Map<String, int> get onPhone => {for (final e in _langs.entries) if (e.value > 0) e.key: e.value};

  /// The language to translate into: the chosen one, else the app's. Null when there are no models
  /// for it and none was chosen.
  String? get target {
    for (final code in [prefs.translateTo, currentLanguage]) {
      if (code != null && _langs.containsKey(code)) return code;
    }
    return null;
  }

  /// The languages the user reads.
  List<String> get own => {?target, ...prefs.translateSkip}.toList();

  bool get _able => capable && target != null;

  // --- settings ---

  /// What was judged depends on the languages the user reads.
  void _set(Prefs Function(Prefs p) fn, {bool judgeAgain = false}) {
    prefsNotifier.update(fn);
    if (judgeAgain) {
      _judged.clear();
      _gaveUp.clear();
    }
    notifyListeners();
  }

  void setTarget(String code) {
    final before = target;
    if (code == before) return;
    // Who chooses another language than the app's still reads the app's; that can be taken back.
    _dropTranslations();
    _alone.clear();
    _set((p) => p.copyWith(translateTo: code, translateSkip: {...p.translateSkip, ?before}..remove(code)), judgeAgain: true);
  }

  void addOwn(String code) => _set((p) => p.copyWith(translateSkip: {...p.translateSkip, code}), judgeAgain: true);
  void removeOwn(String code) => _set((p) => p.copyWith(translateSkip: {...p.translateSkip}..remove(code)), judgeAgain: true);
  void setButton(bool on) => _set((p) => p.copyWith(translateButton: on));

  /// The switch "translate by itself": on when any language is.
  bool get auto => prefs.translateAuto || prefs.translateAlways.isNotEmpty;

  /// Languages translated by themselves while the others are not.
  List<String> get onlyFrom => prefs.translateAuto ? const [] : prefs.translateAlways.toList();

  void setAuto(bool on) {
    _gaveUp.clear();
    _set((p) => p.copyWith(translateAuto: on, translateAlways: const {}, translateOff: const {}));
    if (!on) _backToOriginal((_) => true);
  }

  /// The answer to the question under the messages.
  void answer(String chat, {required bool always}) {
    final lang = _questions.remove(chat);
    if (lang == null) return;
    // The same question, still open in another chat, has its answer too.
    _questions.removeWhere((_, l) => l == lang);
    if (always) {
      _gaveUp.clear();
      _set((p) => p.copyWith(translateAlways: {...p.translateAlways, lang}, translateOff: {...p.translateOff}..remove(lang)));
    } else {
      notifyListeners();
    }
  }

  /// "Stop" under the messages: no longer by itself from this language, nor in this chat.
  void stopAuto(String chat, String lang) {
    if (_chats[chat] == ChatTranslation.always) setChat(chat, null);
    _set((p) => p.copyWith(translateAlways: {...p.translateAlways}..remove(lang), translateOff: p.translateAuto ? {...p.translateOff, lang} : null));
    _backToOriginal((t) => t.from == lang);
  }

  /// What was translated without being asked for is shown as it was written.
  void _backToOriginal(bool Function(Translation t) which) {
    _translations.updateAll((_, t) => t.alone && t.shown && which(t) ? t.show(false) : t);
    _queue.clear();
    notifyListeners();
  }

  ChatTranslation? ofChat(String chat) => _chats[chat];

  static const _chatsKey = 'translate_chats';

  /// The choices for single chats, of the account that is open.
  Future<void> loadChats() async {
    try {
      final j = jsonDecode(await backend.call('local_ui_get', {'key': _chatsKey}) as String? ?? '{}') as Map;
      _chats = {for (final e in j.entries) '${e.key}': ?ChatTranslation.values.asNameMap()[e.value]};
      notifyListeners();
    } catch (_) {}
  }

  void setChat(String chat, ChatTranslation? choice) {
    _chats = {..._chats}..remove(chat);
    if (choice != null) _chats[chat] = choice;
    _gaveUp.clear();
    notifyListeners();
    final value = jsonEncode({for (final e in _chats.entries) e.key: e.value.name});
    unawaited(backend.call('local_ui_set', {'key': _chatsKey, 'value': value}).catchError((_) => null));
  }

  TranslateRule _ruleOf(String chat, String lang) => translateRule(prefs, lang, _chats[chat]);

  // --- the phone and its languages ---

  Future<void> start() => load();

  /// Asks what the phone can do and which languages it has. Never throws.
  Future<void> load() async {
    if (!identical(_bound, backend)) {
      unawaited(_events?.cancel());
      _bound = backend;
      _events = backend.events.listen(_onEvent);
    }
    try {
      final j = await backend.call('mt_status') as Map;
      _missing = j['missing'] as String?;
      _langs = {for (final l in j['langs'] as List) (l as Map)['code'] as String: (l['on_disk'] as num).toInt()};
      _loaded = true;
    } catch (e) {
      debugPrint('translation: $e');
    }
    unawaited(loadLanguageNames().then((_) => notifyListeners()));
    notifyListeners();
  }

  void _onEvent(CoreEvent e) {
    switch (e.name) {
      case 'mt':
        final j = e.json;
        if (j['type'] != 'download' || (from: j['from'], to: j['to']) != downloading) return;
        received = (j['received'] as num).toInt();
        total = (j['total'] as num).toInt();
        notifyListeners();
      // Translations of messages that are gone, or of an account that was left, do not stay.
      case Events.messageDeleted:
        final id = e.json['message_id'] ?? e.json['id'];
        if (id is String) _forget(id);
      case Events.conversationsReset || Events.loggedOut:
        leaveAccount();
    }
  }

  void _forget(String id) {
    if (_translations.remove(id)?.state == TranslationState.working) _cancel(id);
    _judged.remove(id);
    _queue.remove(id);
    _remembered.remove(id);
    notifyListeners();
  }

  void _dropTranslations() {
    for (final e in _translations.entries) {
      if (e.value.state == TranslationState.working) _cancel(e.key);
    }
    _translations.clear();
    _queue.clear();
    _remembered.clear();
  }

  /// Nothing of an account stays with the next one.
  void leaveAccount() {
    _dropTranslations();
    _judged.clear();
    _gaveUp.clear();
    _questions.clear();
    _alone.clear();
    _chats = const {};
    notifyListeners();
  }

  Future<void> delete(String lang) async {
    try {
      await backend.call('mt_delete', {'lang': lang});
    } catch (e) {
      debugPrint('translation: $e');
    }
    await load();
  }

  void stopDownload() => unawaited(backend.call('mt_download_stop').catchError((_) => null));

  /// The models leave the memory (they do so by themselves after a while without use).
  void unload() {
    if (capable && onPhone.isNotEmpty) unawaited(backend.call('mt_unload').catchError((_) => null));
  }

  /// The phone counts as not tested: the next translation tests it again.
  void retry() {
    if (tooSlow) _set((p) => p.copyWith(translateSpeed: ''));
  }

  /// Sees to it that the languages are here and the phone was tested. Null when all is well, else
  /// the key of what went wrong, or [_stopped].
  Future<String?> _prepare(bool Function() wanted, String from, String to, {required bool download}) async {
    final pair = await backend.call('mt_pair', {'from': from, 'to': to}) as Map;
    switch (pair['status']) {
      case 'unavailable':
        return 'mobile.mt.failed';
      case 'download':
        if (!download) return _stopped;
        // One at a time: whoever comes second may find its language already here.
        final mine = _downloads.then((_) => _download(wanted, from, to));
        _downloads = mine.then((_) {}, onError: (_) {});
        final wrong = await mine;
        if (wrong != null) return wrong;
    }
    if (prefs.translateSpeed == 'ok') return null;
    testing = true;
    notifyListeners();
    try {
      final r = await foreground.whole(() async => await backend.call('mt_probe', {'from': from, 'to': to}) as Map);
      debugPrint('translation: ${r['seconds']} s for a sentence');
      _set((p) => p.copyWith(translateSpeed: r['ok'] == true ? 'ok' : _slow));
      return r['ok'] == true ? null : 'mobile.mt.slowPhone';
    } finally {
      testing = false;
      notifyListeners();
    }
  }

  static const _stopped = '';

  Future<String?> _download(bool Function() wanted, String from, String to) async {
    // Given up while it waited for its turn.
    if (!wanted()) return _stopped;
    downloading = (from: from, to: to);
    received = 0;
    total = 0;
    notifyListeners();
    try {
      if (prefs.voiceTextWifiOnly && await NetworkType.isCellular()) return 'mobile.asr.needWifi';
      await backend.call('mt_download', {'from': from, 'to': to});
      // Messages that waited for this language to be translated by themselves.
      _gaveUp.clear();
      return null;
    } on CoreError catch (e) {
      return switch (e.code) { 'cancelled' => _stopped, 'no_space' => 'mobile.asr.noSpace', _ => 'mobile.asr.downloadFailed' };
    } finally {
      downloading = null;
      await load();
    }
  }

  // --- the language of a message ---

  /// The model that tells languages apart is among the app's files; the Rust side gets it once.
  Future<bool> _ready() => _detector ??= () async {
        try {
          final model = await rootBundle.load('assets/lang-id/lid.176.ftz');
          await backend.call('mt_detector', {'model': base64Encode(Uint8List.sublistView(model))});
          return true;
        } catch (e) {
          debugPrint('translation: $e');
          return false;
        }
      }();

  Future<_Judged?> _judge(Translatable t) {
    final known = _judged[t.id];
    if (known != null && known.source == t.text) return Future.value(known);
    // Asked again before the answer is there: the same answer.
    final key = (t.id, t.text, own.join(' '));
    return _judging[key] ??= _askLanguage(t).whenComplete(() {
      _judging.remove(key);
    });
  }

  final _judging = <(String, String, String), Future<_Judged?>>{};

  Future<_Judged?> _askLanguage(Translatable t) async {
    final to = target;
    if (to == null || !await _ready()) return null;
    try {
      final reads = own;
      final found = await _detect(t, reads, to);
      final judged = (source: t.text, offer: found.offer, guess: found.guess);
      // Not when the languages were changed meanwhile.
      if (listEquals(reads, own) && to == target) _judged[t.id] = judged;
      return judged;
    } catch (e) {
      debugPrint('translation: ${e is CoreError ? e.code : e.runtimeType}');
      return null;
    }
  }

  /// The language of a text to translate into [to], by someone who reads [reads]. [picked]: [to]
  /// was chosen for this text, which may be in any other language.
  Future<({String? offer, String? guess})> _detect(Translatable t, List<String> reads, String to, {bool picked = false}) async {
    final sample = await backend.call('mt_sample', {
      'text': t.text,
      'mentions': [for (final m in t.mentions) [m.start, m.length]],
      'before': _before(t),
    }) as String;
    final j = sample.isEmpty
        ? const <String, String?>{}
        : await backend.call('mt_detect', {'sample': sample, 'own': reads, 'to': to, if (picked) 'picked': true, 'apple': await systemLanguagesOf(sample)}) as Map;
    var offer = j['offer'] as String?;
    final lean = j['lean'] as String?;
    // A few words that lean to a foreign language: once more, with what the same person wrote before.
    if (offer == null && lean != null) {
      final wide = await backend.call('mt_sample', {
        'text': t.text,
        'mentions': [for (final m in t.mentions) [m.start, m.length]],
        'before': _before(t),
        'wide': true,
      }) as String?;
      if (wide != null) {
        final again = await backend.call('mt_detect', {'sample': wide, 'own': reads, 'to': to, 'apple': await systemLanguagesOf(wide), 'lean': lean}) as Map;
        offer = again['offer'] as String?;
      }
    }
    return (offer: offer, guess: j['guess'] as String?);
  }

  /// The two texts the same person sent before this one, newest first: a short message is judged
  /// together with them.
  List<String> _before(Translatable t) {
    final ids = appData.convMessages[t.chat]?.ids ?? const <String>[];
    final sender = appData.messages[t.id]?.senderAccountId;
    final out = <String>[];
    var at = ids.lastIndexOf(t.id);
    for (var n = 0; at > 0 && n < 20 && out.length < 2; n++) {
      final m = appData.messages[ids[--at]];
      if (m == null || m.senderAccountId != sender) continue;
      final text = Translatable.of(m)?.text;
      if (text != null) out.add(text);
    }
    return out;
  }

  /// Brings back the translation into a language that was picked for this text before the app was
  /// started: it has its button again, and is shown where messages are translated by themselves.
  Future<void> _remember(Translatable t, bool Function() auto) {
    final known = _remembered[t.id];
    if (known != null && known.source == t.text) return known.answer;
    late final ({String source, Future<void> answer}) mine;
    Future<void> ask() async {
      try {
        final kept = await backend.call('translation_get', {'message_id': t.id, 'source': t.text}) as Map?;
        // Not when the user asked for something else meanwhile, or the account was left.
        if (kept == null || kept['picked'] != true || !identical(_remembered[t.id]?.answer, mine.answer) || _gaveUp.contains(t.id) || of(t) != null) return;
        final alone = auto();
        _put(t.id, _finished(t, kept, shown: alone, alone: alone));
      } catch (e) {
        debugPrint('translation: ${e is CoreError ? e.code : e.runtimeType}');
      }
    }

    mine = (source: t.text, answer: ask());
    _remembered[t.id] = mine;
    return mine.answer;
  }

  /// A text came on screen, or the settings changed while it is there: finds out its language, and
  /// translates it if that is to happen by itself.
  Future<void> look(Translatable t) async {
    if (!capable) return;
    final before = _judged[t.id];
    final judged = await _judge(t);
    final lang = judged?.offer;
    if (lang != null && judged != before) notifyListeners();
    bool auto() => lang != null && _ruleOf(t.chat, lang) == TranslateRule.auto;
    await _remember(t, auto);
    if (lang == null || !auto() || _gaveUp.contains(t.id) || of(t) != null) return;
    _queue[t.id] = (t, lang);
    unawaited(_run());
  }

  /// A text left the screen: it is not translated by itself any more.
  void leave(String id) => _queue.remove(id);

  /// Whether a text gets the button.
  bool offers(Translatable t) {
    if (!capable) return false;
    if (of(t) != null) return true;
    if (!_able) return false;
    final judged = _judged[t.id];
    final lang = judged?.source == t.text ? judged?.offer : null;
    if (lang == null) return false;
    return switch (_ruleOf(t.chat, lang)) { TranslateRule.never => false, TranslateRule.auto => true, TranslateRule.offer => prefs.translateButton };
  }

  /// Whether the menu of a message has "Translate".
  bool canAsk(Message m) => _able && Translatable.of(m) != null;

  /// Whether it has "Translate into…", which needs no language to translate into by default.
  bool canPick(Message m) => capable && Translatable.of(m) != null;

  /// The languages to offer first for a single message: the default one and those picked last.
  List<String> get firstPicks => {?target, ...prefs.translateRecent}.where(_langs.containsKey).toList();

  // --- translations ---

  /// The translation of a text, finished or not; null when there is none.
  Translation? of(Translatable? t) {
    final now = _translations[t?.id];
    return now != null && now.source == t!.text ? now : null;
  }

  /// What a message shows now, for copying it.
  ({String text, List<Mention> mentions})? shownOf(Message m) {
    final now = of(Translatable.of(m));
    return now != null && now.shown ? (text: now.text, mentions: now.mentions) : null;
  }

  void _put(String id, Translation t) {
    _translations[id] = t;
    notifyListeners();
  }

  /// The button or the menu: translates, goes back to the original, or stops what is going on.
  Future<void> toggle(Translatable t) async {
    final now = of(t);
    switch (now?.state) {
      case TranslationState.done:
        _put(t.id, now!.show(!now.shown));
      case TranslationState.loading || TranslationState.working:
        _stop(t);
      case TranslationState.failed when now!.picked:
        await pick(t, now.to);
      case null || TranslationState.failed:
        await _ask(t);
    }
  }

  /// Ends what is going on with a text.
  void _stop(Translatable t) {
    final was = _translations.remove(t.id)?.state;
    if (was == TranslationState.working) _cancel(t.id);
    // Another message may wait for the same language.
    if (was == TranslationState.loading && !_translations.values.any((o) => o.state == TranslationState.loading)) stopDownload();
    notifyListeners();
  }

  /// The user wants this one text in the language [to], whatever language it is in. The default
  /// and what happens with other messages stay as they are.
  Future<void> pick(Translatable t, String to) async {
    if (!capable || !_langs.containsKey(to)) return;
    _set((p) => p.copyWith(translateRecent: [to, ...p.translateRecent.where((l) => l != to)].take(3).toList()));
    final now = of(t);
    if (now != null && now.state == TranslationState.done && now.picked && now.to == to) return _put(t.id, now.show(true));
    if (now?.state == TranslationState.loading || now?.state == TranslationState.working) _stop(t);
    // Not by itself at the same time.
    _queue.remove(t.id);
    _gaveUp.add(t.id);
    void fail(String note) => _put(t.id, Translation(TranslationState.failed, source: t.text, from: '', to: to, picked: true, note: note));
    if (!await _ready()) return fail('mobile.mt.failed');
    String? from;
    try {
      final found = await _detect(t, const [], to, picked: true);
      from = found.offer ?? found.guess;
    } catch (e) {
      debugPrint('translation: ${e is CoreError ? e.code : e.runtimeType}');
      return fail('mobile.mt.failed');
    }
    if (from == null) return fail('mobile.mt.unknown');
    await _translate(t, from, to, picked: true);
  }

  /// The user wants this text translated now, whatever the rules say.
  Future<void> ask(Translatable t) async {
    final now = of(t);
    if (now?.state != TranslationState.done) return now == null || now.state == TranslationState.failed ? _ask(t) : null;
    if (!now!.shown) _put(t.id, now.show(true));
  }

  Future<void> _ask(Translatable t) async {
    final to = target;
    if (!_able || to == null) return;
    // Not by itself at the same time.
    _queue.remove(t.id);
    _gaveUp.add(t.id);
    final judged = await _judge(t);
    final from = judged?.offer ?? judged?.guess;
    if (from == null) return _put(t.id, Translation(TranslationState.failed, source: t.text, from: '', to: to, note: judged == null ? 'mobile.mt.failed' : 'mobile.mt.unknown'));
    if (await _translate(t, from, to)) _maybeAsk(t.chat, from);
  }

  /// After the first translation from a language, once: whether to do that always.
  void _maybeAsk(String chat, String lang) {
    if (prefs.translateAsked.contains(lang) || _ruleOf(chat, lang) != TranslateRule.offer) return;
    _questions[chat] = lang;
    _set((p) => p.copyWith(translateAsked: {...p.translateAsked, lang}));
  }

  /// The language of the open question in a chat.
  String? questionIn(String chat) {
    final lang = _questions[chat];
    // Answered meanwhile in the settings.
    return _able && lang != null && _ruleOf(chat, lang) == TranslateRule.offer ? lang : null;
  }

  /// The language that is translated by itself in a chat, by its newest message.
  String? autoIn(String chat) {
    final lang = _alone[chat]?.$2;
    return _able && lang != null && _ruleOf(chat, lang) == TranslateRule.auto ? lang : null;
  }

  /// A translation as the core keeps it.
  Translation _finished(Translatable t, Map kept, {required bool shown, required bool alone}) {
    final places = kept['mentions'] as List;
    return Translation(
      TranslationState.done,
      source: t.text,
      from: kept['from'] as String,
      to: kept['to'] as String,
      picked: kept['picked'] == true,
      text: kept['text'] as String,
      numbersDiffer: kept['numbers_differ'] == true,
      shown: shown,
      alone: alone,
      mentions: [
        for (final (i, m) in t.mentions.indexed)
          if (i < places.length && (places[i] as List)[1] as int > 0)
            Mention(accountId: m.accountId, start: (places[i] as List)[0] as int, length: (places[i] as List)[1] as int),
      ],
    );
  }

  /// True when the translation is there.
  Future<bool> _translate(Translatable t, String from, String to, {bool alone = false, bool picked = false}) async {
    final mine = Translation(alone ? TranslationState.working : TranslationState.loading, source: t.text, from: from, to: to, picked: picked, alone: alone);
    // Of what was started here, not of a later try with the same message.
    bool wanted() => identical(_translations[t.id], mine) || _working[t.id] == mine;
    bool fail(String note) {
      if (!wanted()) return false;
      if (alone) _gaveUp.add(t.id);
      if (alone || note == _stopped) {
        _translations.remove(t.id);
        notifyListeners();
      } else {
        _put(t.id, Translation(TranslationState.failed, source: t.text, from: from, to: to, picked: picked, note: note));
      }
      return false;
    }

    _put(t.id, mine);
    try {
      var j = await backend.call('translation_get', {'message_id': t.id, 'source': t.text, 'to': to}).catchError((_) => null) as Map?;
      if (!wanted()) return false;
      if (j == null) {
        final wrong = await _prepare(wanted, from, to, download: !alone);
        if (wrong != null) return fail(wrong);
        if (!wanted()) return false;
        _working[t.id] = mine;
        _put(t.id, Translation(TranslationState.working, source: t.text, from: from, to: to, picked: picked, alone: alone));
        final name = _names[t.id] = '${t.id}#${++_tried}';
        final made = await backend.call('mt_translate', {
          'id': name,
          'from': from,
          'to': to,
          'text': t.text,
          'mentions': [for (final m in t.mentions) [m.start, m.length]],
        }) as Map;
        j = {...made, 'from': from, 'to': to, 'picked': picked};
        // The message was deleted meanwhile, or this was stopped.
        if (of(t)?.state != TranslationState.working || !wanted()) return false;
        unawaited(backend.call('translation_set', {'message_id': t.id, 'source': t.text, 'translation': j}).catchError((_) => null));
      } else if (picked && j['picked'] != true) {
        // Made before as the default one; from now on it is this message's own.
        j = {...j, 'picked': true};
        unawaited(backend.call('translation_set', {'message_id': t.id, 'source': t.text, 'translation': j}).catchError((_) => null));
      }
      // By itself: unless that was turned off in the meantime.
      _put(t.id, _finished(t, j, shown: !alone || _ruleOf(t.chat, from) == TranslateRule.auto, alone: alone));
      if (alone && t.at >= (_alone[t.chat]?.$1 ?? 0)) {
        _alone[t.chat] = (t.at, from);
        notifyListeners();
      }
      return true;
    } catch (e) {
      final code = e is CoreError ? e.code : '${e.runtimeType}';
      debugPrint('translation: $code');
      return fail(switch (code) { 'cancelled' => _stopped, 'too_long' => 'mobile.mt.tooLong', _ => 'mobile.mt.failed' });
    } finally {
      if (_working[t.id] == mine) {
        _working.remove(t.id);
        _names.remove(t.id);
      }
    }
  }

  /// The try each running translation belongs to.
  final _working = <String, Translation>{};

  /// What each try is called on the Rust side: a name of its own, as the one before may still be ending.
  final _names = <String, String>{};
  int _tried = 0;

  void _cancel(String id) {
    _working.remove(id);
    final name = _names.remove(id);
    if (name != null) unawaited(backend.call('mt_cancel', {'id': name}).catchError((_) => null));
  }

  /// One after the other, the newest message first.
  Future<void> _run() async {
    if (_running) return;
    _running = true;
    try {
      while (_queue.isNotEmpty && _able) {
        final id = _queue.keys.reduce((a, b) => _queue[b]!.$1.at > _queue[a]!.$1.at ? b : a);
        final (t, lang) = _queue.remove(id)!;
        if (of(t) == null && !_gaveUp.contains(id) && _ruleOf(t.chat, lang) == TranslateRule.auto) await _translate(t, lang, target!, alone: true);
      }
    } finally {
      _running = false;
    }
  }

  @visibleForTesting
  void debugReset() {
    unawaited(_events?.cancel());
    _bound = null;
    _loaded = false;
    _missing = null;
    _langs = const {};
    downloading = null;
    testing = false;
    _downloads = Future.value();
    _detector = null;
    _judging.clear();
    _running = false;
    _working.clear();
    _names.clear();
    _translations.clear();
    leaveAccount();
  }
}
