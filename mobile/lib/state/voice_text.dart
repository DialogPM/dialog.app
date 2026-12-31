// Voice to text: the text of voice messages, and dictation. All of it happens on the phone, in
// the Rust side of the bridge (mobile/rust/src/asr.rs, crates/voice-text); only the language
// packs are downloaded.
//
// Nothing of it shows unless the phone can do it: not one with little memory
// (services/device_class.dart), a processor with what the recognizer needs, and a speed test,
// run once when the feature is turned on. Dictation asks more of the phone than the text of voice
// messages does, so the test answers for each. It only counts while the app is on screen: in the
// background the system slows the app down or stops it. It is off until the user turns it on, in
// Settings or from a voice message, which has a button for it meanwhile ([VoiceText.offered]).
//
// The text of a voice message is kept by the core next to the message, on this phone only
// (chat-core engine/transcripts.rs), and here while the app runs.

import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart';
import '../core/models.dart';
import '../l10n/i18n.dart';
import '../services/device_class.dart';
import '../services/network_type.dart';
import 'prefs.dart';

@immutable
class SpeechLang {
  const SpeechLang(this.code, this.name);
  final String code;

  /// Its own name for itself.
  final String name;
}

/// One download: a few languages that come together.
@immutable
class SpeechPack {
  const SpeechPack({required this.id, required this.size, required this.installed, required this.onDisk, required this.langs});
  final String id;

  /// What is downloaded, in bytes.
  final int size;
  final bool installed;
  final int onDisk;
  final List<SpeechLang> langs;

  static SpeechPack fromJson(Json j) => SpeechPack(
        id: j['id'] as String,
        size: j['size'] as int,
        installed: j['installed'] == true,
        onDisk: (j['on_disk'] as num?)?.toInt() ?? 0,
        langs: [for (final l in j['langs'] as List) SpeechLang((l as Map)['code'] as String, l['name'] as String)],
      );
}

enum TranscriptState { running, done, failed }

@immutable
class Transcript {
  const Transcript(this.state, {this.text = '', this.lang = '', this.part = 0});
  final TranscriptState state;
  final String text;
  final String lang;

  /// While running: how much of the recording was heard, 0 to 1.
  final double part;
}

/// What is written so far of a dictation: [done] stays as it is, [open] may still change.
@immutable
class DictatedText {
  const DictatedText(this.done, this.open);
  final String done;
  final String open;

  String get all => [done.trim(), open.trim()].where((s) => s.isNotEmpty).join(' ');
}

/// How turning the feature on, or getting a language, ended.
enum VoiceTextResult { ok, needsWifi, slow, noSpace, failed, stopped }

final voiceText = VoiceText();

class VoiceText extends ChangeNotifier {
  List<SpeechPack> _packs = const [];
  String? _missing;
  bool _loaded = false;
  Backend? _bound;
  StreamSubscription<CoreEvent>? _events;

  /// The pack being downloaded, and how far it is.
  String? downloading;
  int received = 0;
  int total = 0;

  /// The speed test runs, or waits for the app to be on screen again.
  bool testing = false;

  bool _visible = true;

  /// How many times the app was left.
  int _left = 0;
  Completer<void>? _back;

  /// The app came on screen or left it.
  void appVisible(bool visible) {
    if (visible == _visible) return;
    _visible = visible;
    if (visible) {
      _back?.complete();
      _back = null;
    } else {
      _left++;
    }
  }

  /// The language the feature is being turned on with: from the download to the end of the test.
  String? enabling;

  /// The voice messages to be transcribed once the feature is on.
  final _waiting = <String>{};

  final _transcripts = <String, Transcript>{};
  final _asked = <String>{};
  final _dictations = <String, void Function(DictatedText)>{};
  int _next = 0;

  List<SpeechPack> get packs => _packs;
  bool get loaded => _loaded;

  /// Whether this phone may have the feature at all, as far as is known without trying.
  bool get capable => _loaded && !lowMemoryDevice && _missing == null && !tooSlow;

  /// What the phone lacks, whatever its speed; null when nothing.
  String? get lacks => lowMemoryDevice ? 'memory' : _missing;

  /// The speed test found this phone too slow. Forgotten with the next version of the app, and by
  /// [forgetSlow].
  bool get tooSlow => prefs.voiceTextSpeed == _slow;

  /// Tested, and fast enough for the text of voice messages.
  bool get _transcribes => prefs.voiceTextSpeed == _both || prefs.voiceTextSpeed == _textOnly;

  /// Tested, and not fast enough for dictation, only for the text of voice messages.
  bool get noDictation => prefs.voiceTextSpeed == _textOnly;

  /// Whether a voice message offers to turn the feature on. A phone that was not asked yet counts
  /// as able, unless it is known not to be.
  bool get offered => !ready && !lowMemoryDevice && _missing == null && !tooSlow;

  /// Something is being downloaded or tried out.
  bool get busy => downloading != null || testing || enabling != null;

  // The values of [Prefs.voiceTextSpeed].
  static const _both = 'ok';
  static const _textOnly = 'text';
  static const _slow = 'below $kAppVersion';

  Iterable<SpeechPack> get installed => _packs.where((p) => p.installed);

  /// On, and everything it needs is here.
  bool get ready => capable && prefs.voiceText && _transcribes && installed.isNotEmpty;
  bool get canDictate => ready && !noDictation && prefs.voiceTextDictation;

  /// The languages on this phone, each once.
  List<SpeechLang> get spoken => _once(installed);

  /// Every other language.
  List<SpeechLang> get others {
    final have = {for (final l in spoken) l.code};
    return _once(_packs).where((l) => !have.contains(l.code)).toList();
  }

  static List<SpeechLang> _once(Iterable<SpeechPack> packs) {
    final seen = <String>{};
    return [for (final p in packs) ...p.langs.where((l) => seen.add(l.code))];
  }

  /// The pack a language is in: the one on this phone, else the first one offered.
  SpeechPack? packOf(String code) {
    bool has(SpeechPack p) => p.langs.any((l) => l.code == code);
    return installed.where(has).firstOrNull ?? _packs.where(has).firstOrNull;
  }

  String nameOf(String code) => _once(_packs).where((l) => l.code == code).firstOrNull?.name ?? code;

  /// The language the user means to speak: the chosen one, else the app's, else English.
  String get preferred {
    for (final code in [prefs.voiceTextLang, currentLanguage]) {
      if (code != null && packOf(code) != null) return code;
    }
    return 'en';
  }

  /// The language used when none is asked for: [preferred] if it is on this phone.
  String get lang {
    final here = spoken;
    final want = preferred;
    return here.isEmpty || here.any((l) => l.code == want) ? want : here.first.code;
  }

  void setLang(String code) {
    prefsNotifier.update((p) => p.copyWith(voiceTextLang: code));
    notifyListeners();
  }

  void setPrefs(Prefs Function(Prefs p) fn) {
    prefsNotifier.update(fn);
    notifyListeners();
  }

  /// At app start: what the phone can do is asked where voice messages may show it.
  Future<void> start() async {
    if (prefs.voiceText || offered) await load();
  }

  /// Asks what the phone can do and which packs it has. Never throws.
  Future<void> load() async {
    if (!identical(_bound, backend)) {
      unawaited(_events?.cancel());
      _bound = backend;
      _events = backend.events.listen(_onEvent);
    }
    try {
      final j = await backend.call('asr_status') as Map;
      _missing = j['missing'] as String?;
      _packs = [for (final p in j['packs'] as List) SpeechPack.fromJson(Map<String, dynamic>.from(p as Map))];
      _loaded = true;
    } catch (e) {
      debugPrint('voice to text: $e');
    }
    notifyListeners();
  }

  void _onEvent(CoreEvent e) {
    switch (e.name) {
      case 'asr':
        final j = e.json;
        final id = j['id'] as String;
        switch (j['type']) {
          case 'download':
            if (id != downloading) return;
            received = (j['received'] as num).toInt();
            total = (j['total'] as num).toInt();
            notifyListeners();
          case 'progress':
            final now = _transcripts[id];
            if (now?.state != TranscriptState.running) return;
            _set(id, Transcript(TranscriptState.running, text: j['text'] as String, lang: now!.lang, part: (j['part'] as num).toDouble()));
          case 'dictation':
            _dictations[id]?.call(DictatedText(j['done'] as String, j['open'] as String));
        }
      // Texts of messages that are gone, or of an account that was left, do not stay around.
      case Events.messageDeleted:
        final id = e.json['message_id'] ?? e.json['id'];
        if (id is String) _forget(id);
      case Events.conversationsReset || Events.loggedOut:
        _transcripts.clear();
        _asked.clear();
        _waiting.clear();
        notifyListeners();
    }
  }

  void _forget(String id) {
    if (_transcripts.remove(id)?.state == TranscriptState.running) _cancel(id);
    _asked.remove(id);
    _waiting.remove(id);
    notifyListeners();
  }

  // --- language packs ---

  /// Downloads the pack of a language. The first one is followed by the speed test, which decides
  /// whether the feature is available on this phone.
  Future<VoiceTextResult> download(String code) async {
    final pack = packOf(code);
    if (pack == null || downloading != null) return VoiceTextResult.failed;
    if (!pack.installed) {
      downloading = pack.id;
      received = 0;
      total = pack.size;
      notifyListeners();
      try {
        // Asked once the button already shows that something happens.
        if (prefs.voiceTextWifiOnly && await NetworkType.isCellular()) return VoiceTextResult.needsWifi;
        await backend.call('asr_download', {'id': pack.id});
      } on CoreError catch (e) {
        return switch (e.code) { 'cancelled' => VoiceTextResult.stopped, 'no_space' => VoiceTextResult.noSpace, _ => VoiceTextResult.failed };
      } catch (_) {
        return VoiceTextResult.failed;
      } finally {
        downloading = null;
        await load();
      }
    }
    return _transcribes ? VoiceTextResult.ok : _test(code);
  }

  Future<void> stopDownload() async {
    final id = downloading;
    if (id != null) await backend.call('asr_download_stop', {'id': id}).catchError((_) => null);
  }

  /// Measures how fast the phone is and remembers what it can do. The languages stay on the phone
  /// whatever the result.
  Future<VoiceTextResult> _test(String code) async {
    testing = true;
    notifyListeners();
    try {
      final r = await _measure(code);
      final (full, live) = ((r['full'] as num).toDouble(), (r['live'] as num).toDouble());
      debugPrint('voice to text: ${full}x, live ${live}x');
      final verdict = r['dictates'] == true
          ? _both
          // Voice messages worked before: another try, for dictation, does not take them away.
          : r['transcribes'] == true || _transcribes
              ? _textOnly
              : _slow;
      final slow = verdict == _slow;
      prefsNotifier.update((p) => p.copyWith(voiceTextSpeed: verdict, voiceTextFull: full, voiceTextLive: live, voiceText: slow ? false : null));
      return slow ? VoiceTextResult.slow : VoiceTextResult.ok;
    } catch (e) {
      debugPrint('voice to text: $e');
      return VoiceTextResult.failed;
    } finally {
      testing = false;
      notifyListeners();
    }
  }

  /// One test with the app on screen from its start to its end; any other is thrown away, also if
  /// it failed, and made again once the app is back.
  Future<Map> _measure(String code) async {
    while (true) {
      if (!_visible) await (_back ??= Completer<void>()).future;
      final left = _left;
      try {
        final r = await backend.call('asr_probe', {'lang': code}) as Map;
        if (left == _left) return r;
      } catch (_) {
        if (left == _left) rethrow;
      }
      debugPrint('voice to text: the app was left during the test');
    }
  }

  /// The phone counts as not tested: turning the feature on tests it again.
  void forgetSlow() {
    if (tooSlow) setPrefs((p) => p.copyWith(voiceTextSpeed: ''));
  }

  /// Tests again whether the phone is fast enough for dictation.
  Future<void> retryDictation() async {
    if (!busy && ready && noDictation) await _test(lang);
  }

  /// Turns the feature on, getting the preferred language first when none is here. [code]: the
  /// language the user chose for it, which becomes the preferred one. The messages that wait
  /// ([waitFor]) are told when it is on; after a failure they wait no longer.
  Future<VoiceTextResult> turnOn([String? code]) async {
    if (busy) return VoiceTextResult.failed;
    if (code != null && code != preferred) prefsNotifier.update((p) => p.copyWith(voiceTextLang: code));
    final chosen = enabling = code ?? (installed.isEmpty ? preferred : lang);
    notifyListeners();
    try {
      final r = await download(chosen);
      if (r == VoiceTextResult.ok) setPrefs((p) => p.copyWith(voiceText: true));
      return r;
    } finally {
      enabling = null;
      // Those still on screen have taken their turn.
      _waiting.clear();
      notifyListeners();
    }
  }

  /// This voice message is transcribed once the feature is on, if it is on screen then.
  void waitFor(String messageId) {
    _waiting.add(messageId);
    notifyListeners();
  }

  bool isWaiting(String messageId) => _waiting.contains(messageId);

  /// The feature is on: true once for a message that waited for it.
  bool takeWaiting(String messageId) => ready && _waiting.remove(messageId);

  void turnOff() {
    setPrefs((p) => p.copyWith(voiceText: false));
    unload();
  }

  Future<void> delete(SpeechPack pack) async {
    try {
      await backend.call('asr_delete', {'id': pack.id});
    } catch (e) {
      debugPrint('voice to text: $e');
    }
    await load();
    if (installed.isEmpty && prefs.voiceText) setPrefs((p) => p.copyWith(voiceText: false));
  }

  /// The model leaves the memory (it does so by itself after a while without use).
  void unload() {
    if (_loaded && installed.isNotEmpty) unawaited(backend.call('asr_unload').catchError((_) => null));
  }

  // --- voice messages ---

  Transcript? transcriptOf(String messageId) => _transcripts[messageId];

  void _set(String id, Transcript t) {
    _transcripts[id] = t;
    notifyListeners();
  }

  /// Fetches the text kept from before, once.
  Future<void> recall(String messageId) async {
    if (!_asked.add(messageId) || _transcripts.containsKey(messageId)) return;
    try {
      final j = await backend.call('transcript_get', {'message_id': messageId});
      if (j is Map && !_transcripts.containsKey(messageId)) {
        _set(messageId, Transcript(TranscriptState.done, text: j['text'] as String, lang: j['lang'] as String));
      }
    } catch (_) {}
  }

  /// Writes down what a voice message says, in [inLang] or the usual language.
  Future<void> transcribe(Message m, Attachment a, {String? inLang}) async {
    final path = a.localPath;
    if (!ready || path == null || _transcripts[m.id]?.state == TranscriptState.running) return;
    final code = inLang ?? lang;
    _set(m.id, Transcript(TranscriptState.running, lang: code));
    try {
      final text = await backend.call('asr_transcribe', {'id': m.id, 'path': path, 'lang': code}) as String;
      // The message was deleted meanwhile.
      if (!_transcripts.containsKey(m.id)) return;
      _set(m.id, Transcript(TranscriptState.done, text: text, lang: code));
      await backend.call('transcript_set', {'message_id': m.id, 'text': text, 'lang': code});
    } catch (e) {
      debugPrint('voice to text: ${e is CoreError ? e.code : e.runtimeType}');
      final running = _transcripts[m.id]?.state == TranscriptState.running;
      if (!running) return;
      if (e is CoreError && e.code == 'cancelled') {
        _transcripts.remove(m.id);
        notifyListeners();
      } else {
        _set(m.id, Transcript(TranscriptState.failed, lang: code));
      }
    }
  }

  void cancel(String messageId) {
    if (_transcripts[messageId]?.state == TranscriptState.running) _cancel(messageId);
  }

  void _cancel(String id) => unawaited(backend.call('asr_cancel', {'id': id}).catchError((_) => null));

  // --- dictation ---

  /// Starts one, [after] another one has ended: there is one at a time.
  Dictation dictate({required String lang, required void Function(DictatedText) onText, required VoidCallback onFailed, Future<void>? after}) =>
      Dictation._(this, 'd${_next++}', lang, onText, onFailed, after);

  @visibleForTesting
  void debugReset() {
    unawaited(_events?.cancel());
    _bound = null;
    _packs = const [];
    _missing = null;
    _loaded = false;
    downloading = null;
    testing = false;
    _visible = true;
    _back = null;
    enabling = null;
    _waiting.clear();
    _transcripts.clear();
    _asked.clear();
    _dictations.clear();
  }
}

/// One stretch of speech in one language, on its way to text. Sound given before the recognizer is
/// ready waits here.
class Dictation {
  Dictation._(this._owner, this._id, this.lang, void Function(DictatedText) onText, this._onFailed, Future<void>? after) {
    _owner._dictations[_id] = (t) {
      if (!_over) onText(text = t);
    };
    _ready = _open(after);
  }

  final VoiceText _owner;
  final String _id;
  final String lang;
  final VoidCallback _onFailed;
  late final Future<void> _ready;
  final _waiting = BytesBuilder();
  Future<void>? _sending;
  bool _over = false;

  /// The latest text.
  DictatedText text = const DictatedText('', '');

  Future<void> _open(Future<void>? after) async {
    try {
      await after;
      if (_over) return;
      await backend.call('asr_dictate', {'id': _id, 'lang': lang});
    } catch (e) {
      _fail(e);
    }
  }

  void _fail(Object e) {
    if (_over) return;
    debugPrint('dictation: ${e is CoreError ? e.code : e.runtimeType}');
    drop();
    _onFailed();
  }

  /// The next piece of the microphone: 16 kHz, 16 bits, mono.
  void hear(Uint8List pcm) {
    if (_over) return;
    _waiting.add(pcm);
    _sending ??= _send().whenComplete(() => _sending = null);
  }

  /// One piece after the other: the bridge does not keep the order of calls made at once.
  Future<void> _send() async {
    await _ready;
    while (_waiting.isNotEmpty && !_over) {
      try {
        await backend.call('asr_hear', {'id': _id, 'pcm': base64Encode(_waiting.takeBytes())});
      } catch (e) {
        _fail(e);
      }
    }
  }

  /// Ends it and gives the whole text; what was already there if the recognizer failed.
  Future<String> finish() async {
    if (_over) return text.all;
    await _ready;
    await _sending;
    if (_over) return text.all;
    _over = true;
    _owner._dictations.remove(_id);
    try {
      return await backend.call('asr_finish', {'id': _id}) as String;
    } catch (_) {
      return text.all;
    }
  }

  /// Ends it for nothing.
  void drop() {
    if (_over) return;
    _over = true;
    _waiting.clear();
    _owner._dictations.remove(_id);
    unawaited(backend.call('asr_drop', {'id': _id}).catchError((_) => null));
  }
}
