// Voice to text in a chat (state/voice_text.dart): the text under a voice message, the menu of the
// microphone button, dictation in place of the message field, and the choice of the language.

import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:record/record.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/microphone.dart';
import '../../state/calls.dart';
import '../../state/group_calls.dart';
import '../../state/inline_playback.dart';
import '../../state/voice_text.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../settings/voice_text_page.dart';
import 'attachments.dart' show downloadAttachment;
import 'message_bubble.dart' show BubbleColors;
import 'video_note.dart' show inCall;
import 'voice.dart' show levelFromDb;
import 'translate.dart';

/// What a download that did not go well says. Nothing when the user stopped it.
void sayVoiceTextResult(VoiceTextResult r) {
  final key = switch (r) {
    VoiceTextResult.ok || VoiceTextResult.stopped => null,
    VoiceTextResult.needsWifi => 'needWifi',
    VoiceTextResult.slow => 'slowPhone',
    VoiceTextResult.noSpace => 'noSpace',
    VoiceTextResult.failed => 'downloadFailed',
  };
  if (key != null) showToast(tr('mobile.asr.$key'), error: true);
}

// ---------------------------------------------------------------------------
// The text of a voice message
// ---------------------------------------------------------------------------

/// At the end of the player of a voice message while the feature is off: the button that offers to
/// turn it on. Once it is on, [TranscriptSection] has the button.
class TranscribeOffer extends StatelessWidget {
  const TranscribeOffer({super.key, required this.message, required this.a, required this.c, this.enabled = true});
  final Message message;
  final Attachment a;
  final BubbleColors c;

  /// False while messages are being selected.
  final bool enabled;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: voiceText,
        builder: (context, _) {
          if (!voiceText.offered || voiceText.isWaiting(message.id)) return const SizedBox.shrink();
          return Padding(
            padding: const EdgeInsetsDirectional.only(start: 6),
            child: IgnorePointer(
              ignoring: !enabled,
              child: Tap(
                key: ValueKey('transcribe-offer-${message.id}'),
                onTap: () => unawaited(offerVoiceText(context, message, a)),
                radius: BorderRadius.circular(21),
                semanticLabel: '${context.t('mobile.asr.transcribe')}: ${context.t('mobile.asr.enable')}',
                child: SizedBox.square(
                  dimension: 42,
                  child: Center(
                    child: Container(
                      width: 36,
                      height: 36,
                      alignment: Alignment.center,
                      decoration: BoxDecoration(color: message.outgoing ? c.replyBg : context.tk.accentSoft, shape: BoxShape.circle),
                      child: AppIcon('transcript', size: 17, color: c.link),
                    ),
                  ),
                ),
              ),
            ),
          );
        },
      );
}

/// Asks whether to turn the feature on, and in which language; then the message is transcribed.
/// Nothing is downloaded without a yes.
Future<void> offerVoiceText(BuildContext context, Message m, Attachment a) async {
  if (!voiceText.loaded) {
    await voiceText.load();
    if (!context.mounted) return;
    if (!voiceText.loaded) return showToast(tr('errors.internal'), error: true);
    if (!voiceText.capable) return sayVoiceTextResult(VoiceTextResult.slow);
    if (voiceText.ready) return voiceText.transcribe(m, a);
  }
  // Already said yes, at another message.
  if (voiceText.enabling == null) {
    final code = await showModalBottomSheet<String>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (_) => const _EnableSheet(),
    );
    if (code == null) return;
    // Turned on elsewhere while the sheet was open: the message can be transcribed at once.
    if (voiceText.ready) return voiceText.transcribe(m, a);
    voiceText.waitFor(m.id);
    if (voiceText.enabling == null) unawaited(voiceText.turnOn(code).then(sayVoiceTextResult));
  } else {
    voiceText.waitFor(m.id);
  }
  if (a.localPath == null) downloadAttachment(m, a);
}

/// What the feature is, the language and its size, and the button that turns it on. Closes with
/// the code of the language, or with nothing.
class _EnableSheet extends StatefulWidget {
  const _EnableSheet();

  @override
  State<_EnableSheet> createState() => _EnableSheetState();
}

class _EnableSheetState extends State<_EnableSheet> {
  late String _code = voiceText.installed.isEmpty ? voiceText.preferred : voiceText.lang;

  Future<void> _language() async {
    final code = await _pickLanguageToGet(context, selected: _code);
    if (code != null && mounted) setState(() => _code = code);
  }

  Widget _point(String icon, String text) {
    final t = context.tk;
    return Container(
      constraints: const BoxConstraints(minHeight: 44),
      margin: const EdgeInsets.only(bottom: 6),
      child: Row(children: [
        Container(
          width: 36,
          height: 36,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(12)),
          child: AppIcon(icon, size: 19, color: t.accentText),
        ),
        const SizedBox(width: 12),
        Expanded(child: Text(text, style: ts(14, color: t.ink, height: 1.35))),
      ]),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return SafeArea(
      top: false,
      child: ListenableBuilder(
        listenable: voiceText,
        builder: (context, _) {
          final pack = voiceText.packOf(_code);
          final name = voiceText.nameOf(_code);
          // Another language is being downloaded from Settings: one at a time.
          final can = !voiceText.busy && pack != null;
          return SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(20, 8, 20, 12),
            child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              Center(
                child: Container(width: 40, height: 4, decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2))),
              ),
              const SizedBox(height: 6),
              Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Container(
                  width: 56,
                  height: 56,
                  margin: const EdgeInsets.only(top: 14),
                  alignment: Alignment.center,
                  decoration: BoxDecoration(color: t.accentSoft, shape: BoxShape.circle),
                  child: AppIcon('transcript', size: 26, color: t.accentText),
                ),
                const Spacer(),
                IconBtn('x', size: 44, iconSize: 20, round: true, color: t.muted, tooltip: context.t('common.close'), onPressed: () => Navigator.of(context).pop()),
              ]),
              const SizedBox(height: 14),
              Text(context.t('mobile.asr.offerTitle'), style: ts(21, weight: 800, color: t.ink, height: 1.2)),
              const SizedBox(height: 6),
              Text(context.t('mobile.asr.offerBody'), style: ts(14.5, color: t.muted, height: 1.45)),
              const SizedBox(height: 14),
              _point('transcript', context.t('mobile.asr.offerRead')),
              if (!voiceText.noDictation) _point('mic', context.t('mobile.asr.offerDictate')),
              _point('smartphone', context.t('mobile.asr.offerLocal')),
              const SizedBox(height: 10),
              Container(
                decoration: BoxDecoration(border: Border.all(color: t.line), borderRadius: BorderRadius.circular(16)),
                child: Tap(
                  key: const ValueKey('voice-text-language'),
                  onTap: () => unawaited(_language()),
                  radius: BorderRadius.circular(16),
                  child: Container(
                    constraints: const BoxConstraints(minHeight: 56),
                    padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 8),
                    child: Row(children: [
                      AppIcon('globe', size: 20, color: t.muted),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
                          Text(context.t('mobile.asr.offerLang'), style: ts(12, color: t.muted)),
                          Text(name, style: ts(15, weight: 700, color: t.ink)),
                        ]),
                      ),
                      const SizedBox(width: 10),
                      Shrinking(child: Text(context.t('common.change'), style: ts(13, weight: 600, color: t.accentText))),
                    ]),
                  ),
                ),
              ),
              const SizedBox(height: 14),
              // Like a [Btn], with room for a second line where the text is long or large.
              Tap(
                key: const ValueKey('voice-text-enable'),
                onTap: can ? () => Navigator.of(context).pop(_code) : null,
                color: can ? t.accent : t.sunk,
                radius: t.inputRadius(54),
                child: Container(
                  constraints: const BoxConstraints(minHeight: 54),
                  padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 8),
                  alignment: Alignment.center,
                  child: Text(context.t('mobile.asr.enable'), textAlign: TextAlign.center, style: ts(16, weight: 700, color: can ? t.onAccent : t.faint)),
                ),
              ),
              if (pack != null && !pack.installed) ...[
                const SizedBox(height: 8),
                Text(
                  context.t('mobile.asr.once', args: {'name': name, 'size': formatBytes(pack.size, context.lang)}),
                  textAlign: TextAlign.center,
                  style: ts(12.5, color: t.muted),
                ),
                if (prefs.voiceTextWifiOnly) Text(context.t('mobile.asr.wifi'), textAlign: TextAlign.center, style: ts(12.5, color: t.muted)),
              ],
              const SizedBox(height: 4),
              SizedBox(
                height: 44,
                child: Tap(
                  onTap: () => Navigator.of(context).pop(),
                  radius: BorderRadius.circular(22),
                  child: Center(child: Text(context.t('backups.skip'), maxLines: 1, style: ts(14.5, weight: 700, color: t.accentText))),
                ),
              ),
            ]),
          );
        },
      ),
    );
  }
}

/// Which language to turn the feature on with: any of them, with the size of its download. Only a
/// choice, nothing is downloaded here.
Future<String?> _pickLanguageToGet(BuildContext context, {required String selected}) => showModalBottomSheet<String>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) {
        final t = ctx.tk;
        final langs = [...voiceText.spoken, ...suggestedLanguages(voiceText.others.length)];
        return SafeArea(
          top: false,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * .85),
            child: ListView(
              shrinkWrap: true,
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 16),
              children: [
                Center(
                  child: Container(width: 38, height: 4, margin: const EdgeInsets.only(bottom: 14), decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2))),
                ),
                Text(ctx.t('mobile.asr.offerLang'), style: ts(18, weight: 700, color: t.ink)),
                const SizedBox(height: 14),
                ListCard(children: [
                  for (final l in langs)
                    ListRow(
                      key: ValueKey('choose-${l.code}'),
                      iconWidget: RadioDot(on: l.code == selected),
                      title: l.name,
                      sub: voiceText.packOf(l.code)!.installed ? ctx.t('mobile.asr.onPhone') : formatBytes(voiceText.packOf(l.code)!.size, ctx.lang),
                      chevron: false,
                      onTap: () => Navigator.of(ctx).pop(l.code),
                    ),
                ]),
              ],
            ),
          ),
        );
      },
    );

/// Under the player of a voice message whose text was asked for while the feature is being turned
/// on: how far the download is, then that the phone is tried out.
class _Enabling extends StatelessWidget {
  const _Enabling({required this.id, required this.c});
  final String id;
  final BubbleColors c;

  @override
  Widget build(BuildContext context) {
    final loading = voiceText.downloading != null;
    final part = loading && voiceText.total > 0 ? (voiceText.received / voiceText.total).clamp(0.0, 1.0) : null;
    final label = loading ? context.t('mobile.asr.downloading', args: {'name': voiceText.nameOf(voiceText.enabling ?? voiceText.preferred)}) : context.t('mobile.asr.checking');
    return Container(
      key: ValueKey('enabling-$id'),
      padding: const EdgeInsetsDirectional.fromSTEB(10, 4, 4, 9),
      decoration: BoxDecoration(color: c.replyBg, borderRadius: BorderRadius.circular(10)),
      child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
        Row(children: [
          AppIcon(loading ? 'download' : 'transcript', size: 15, color: c.link),
          const SizedBox(width: 7),
          Expanded(child: Text(label, style: ts(12.5, weight: 700, color: c.link))),
          if (part != null) ...[
            const SizedBox(width: 6),
            Text('${(part * 100).floor()}%', style: ts(12.5, color: c.meta, mono: true)),
          ],
          if (loading)
            IconBtn('x', size: 32, iconSize: 15, round: true, color: c.link, tooltip: context.t('mobile.asr.stopDownload'), onPressed: () => unawaited(voiceText.stopDownload()))
          else
            const SizedBox(width: 6, height: 32),
        ]),
        Padding(
          padding: const EdgeInsetsDirectional.only(end: 6, top: 3),
          child: LinearProgressIndicator(
            value: part,
            minHeight: 4,
            borderRadius: BorderRadius.circular(2),
            color: c.link,
            backgroundColor: c.meta.withValues(alpha: .25),
            semanticsLabel: label,
          ),
        ),
        Padding(
          padding: const EdgeInsetsDirectional.only(end: 6, top: 6),
          child: Text(context.t('mobile.asr.soon'), style: ts(11.5, color: c.meta)),
        ),
      ]),
    );
  }
}

/// Under the player of a voice message: a button, and once it is transcribed the text, which can be
/// folded away.
class TranscriptSection extends StatefulWidget {
  const TranscriptSection({super.key, required this.message, required this.a, required this.c, this.enabled = true});
  final Message message;
  final Attachment a;
  final BubbleColors c;

  /// False while messages are being selected.
  final bool enabled;

  @override
  State<TranscriptSection> createState() => _TranscriptSectionState();
}

class _TranscriptSectionState extends State<TranscriptSection> {
  bool _open = true;
  bool _startedAlone = false;
  bool _wasReady = false;

  /// Its text was asked for before the recording was on this phone.
  bool _wanted = false;

  String get _id => widget.message.id;

  @override
  void initState() {
    super.initState();
    _wasReady = voiceText.ready;
    voiceText.addListener(_onVoiceText);
    _check();
  }

  @override
  void didUpdateWidget(TranscriptSection old) {
    super.didUpdateWidget(old);
    if (old.a.localPath == null && widget.a.localPath != null) {
      if (_wanted) {
        unawaited(_write());
      } else {
        _check();
      }
    }
  }

  /// The feature was turned on while the message is on screen.
  void _onVoiceText() {
    final ready = voiceText.ready;
    if (ready == _wasReady) return;
    _wasReady = ready;
    if (!ready) return;
    if (voiceText.takeWaiting(_id)) {
      _wanted = true;
      if (widget.a.localPath != null) unawaited(_write());
    } else {
      _check();
    }
  }

  /// The text the user asked for before it could be written: the one from before, or a new one.
  Future<void> _write() async {
    _wanted = false;
    _open = true;
    await voiceText.recall(_id);
    if (mounted && voiceText.transcriptOf(_id) == null) await voiceText.transcribe(widget.message, widget.a);
  }

  /// The text from before; without one, received messages are transcribed by themselves if the
  /// user wants that.
  Future<void> _check() async {
    if (!voiceText.ready) return;
    await voiceText.recall(_id);
    if (!mounted || widget.message.outgoing || !prefs.voiceTextAuto || widget.a.localPath == null || voiceText.transcriptOf(_id) != null) return;
    _startedAlone = true;
    await voiceText.transcribe(widget.message, widget.a);
  }

  @override
  void dispose() {
    voiceText.removeListener(_onVoiceText);
    // Scrolled past before its turn came: it starts again when it is back on screen.
    if (_startedAlone) voiceText.cancel(_id);
    super.dispose();
  }

  void _tap(Transcript? now) {
    switch (now?.state) {
      case null || TranscriptState.failed:
        _startedAlone = false;
        setState(() => _open = true);
        unawaited(voiceText.transcribe(widget.message, widget.a));
      case TranscriptState.running:
        voiceText.cancel(_id);
      case TranscriptState.done:
        setState(() => _open = !_open);
    }
  }

  Future<void> _otherLanguage(String current) async {
    final code = await pickSpokenLanguage(context, selected: current);
    if (code == null || !mounted) return;
    _startedAlone = false;
    // The language chosen for one message is the one of the next ones too.
    voiceText.setLang(code);
    await voiceText.transcribe(widget.message, widget.a, inLang: code);
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: voiceText,
        builder: (context, _) {
          if (!voiceText.ready && voiceText.enabling != null && voiceText.isWaiting(_id)) {
            return Padding(
              padding: const EdgeInsets.only(top: 8),
              child: SizedBox(width: 250, child: IgnorePointer(ignoring: !widget.enabled, child: _Enabling(id: _id, c: widget.c))),
            );
          }
          if (!voiceText.ready || widget.a.localPath == null) return const SizedBox.shrink();
          final now = voiceText.transcriptOf(_id);
          final c = widget.c;
          final running = now?.state == TranscriptState.running;
          final done = now?.state == TranscriptState.done;
          final body = switch (now?.state) {
            TranscriptState.failed => context.t('mobile.asr.failed'),
            TranscriptState.done when now!.text.isEmpty => context.t('mobile.asr.nothing'),
            _ => now?.text ?? '',
          };
          final plain = now?.text.isNotEmpty ?? false;
          final words = done && plain ? widget.message : null;
          return Padding(
            padding: const EdgeInsets.only(top: 8),
            child: SizedBox(
              width: 250,
              child: IgnorePointer(
                ignoring: !widget.enabled,
                child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
                  Semantics(
                    expanded: done ? _open : null,
                    child: Tap(
                      key: ValueKey('transcribe-$_id'),
                      onTap: () => _tap(now),
                      color: c.replyBg,
                      radius: BorderRadius.circular(10),
                      semanticLabel: running ? context.t('common.cancel') : null,
                      child: Container(
                        constraints: const BoxConstraints(minHeight: 34),
                        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
                        child: Row(children: [
                          if (running)
                            SizedBox.square(
                              dimension: 15,
                              child: CircularProgressIndicator(strokeWidth: 2, color: c.link, value: now!.part > 0 ? now.part : null),
                            )
                          else
                            AppIcon('transcript', size: 16, color: c.link),
                          const SizedBox(width: 8),
                          Expanded(
                            child: Text(context.t(running ? 'mobile.asr.working' : 'mobile.asr.transcribe'), style: ts(13, weight: 700, color: c.link)),
                          ),
                          if (running)
                            AppIcon('x', size: 15, color: c.link)
                          else
                            AnimatedRotation(
                              turns: done && _open ? -.25 : .25,
                              duration: const Duration(milliseconds: 150),
                              child: AppIcon('chevron', size: 15, color: c.link),
                            ),
                        ]),
                      ),
                    ),
                  ),
                  if (body.isNotEmpty && _open) ...[
                    Padding(
                      padding: const EdgeInsets.fromLTRB(4, 8, 4, 0),
                      child: ShownText(
                        message: words,
                        original: body,
                        builder: (text, _) => Text(text, key: ValueKey('transcript-$_id'), style: ts(14.5, color: plain ? c.fg : c.meta, height: 1.45)),
                      ),
                    ),
                    if (words != null) TranslateLine(message: words, c: c, enabled: widget.enabled, padding: const EdgeInsets.symmetric(horizontal: 4)),
                    if (!running) ...[
                      Container(height: 1, margin: const EdgeInsets.fromLTRB(4, 8, 4, 5), color: c.meta.withValues(alpha: .25)),
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 4),
                        child: Wrap(spacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
                          Row(mainAxisSize: MainAxisSize.min, children: [
                            AppIcon('smartphone', size: 13, color: c.meta),
                            const SizedBox(width: 5),
                            Flexible(
                              child: Text('${context.t('mobile.asr.onDevice')} · ${voiceText.nameOf(now!.lang)}', style: ts(11.5, color: c.meta)),
                            ),
                          ]),
                          LinkBtn(label: context.t('mobile.asr.otherLang'), color: c.link, fontSize: 11.5, onPressed: () => unawaited(_otherLanguage(now.lang))),
                        ]),
                      ),
                    ],
                  ],
                ]),
              ),
            ),
          );
        },
      );
}

// ---------------------------------------------------------------------------
// The menu of the microphone button
// ---------------------------------------------------------------------------

enum MicChoice { voice, dictate, language }

/// The menu that opens while the microphone button is held. The finger slides to an option and is
/// lifted there; lifted elsewhere, the menu stays and its options can be tapped.
class MicMenu {
  MicMenu._(this._entry, this._state);
  final OverlayEntry _entry;
  final GlobalKey<_MicMenuViewState> _state;

  /// [anchor]: the button, on screen.
  static MicMenu open(BuildContext context, {required Rect anchor, required void Function(MicChoice) onPick}) {
    final state = GlobalKey<_MicMenuViewState>();
    late final OverlayEntry entry;
    entry = OverlayEntry(
      builder: (_) => _MicMenuView(
        key: state,
        anchor: anchor,
        onDone: (choice) {
          entry.remove();
          entry.dispose();
          if (choice != null) onPick(choice);
        },
      ),
    );
    Overlay.of(context, rootOverlay: true).insert(entry);
    unawaited(HapticFeedback.mediumImpact());
    return MicMenu._(entry, state);
  }

  void slideTo(Offset at) => _state.currentState?._slideTo(at);
  void lift() => _state.currentState?._lift();

  /// The chat is left.
  void close() {
    if (_entry.mounted) _state.currentState?.widget.onDone(null);
  }
}

class _MicMenuView extends StatefulWidget {
  const _MicMenuView({super.key, required this.anchor, required this.onDone});
  final Rect anchor;
  final void Function(MicChoice?) onDone;

  @override
  State<_MicMenuView> createState() => _MicMenuViewState();
}

class _MicMenuViewState extends State<_MicMenuView> {
  final _keys = {for (final c in MicChoice.values) c: GlobalKey()};
  MicChoice? _under;

  void _slideTo(Offset at) {
    MicChoice? under;
    for (final e in _keys.entries) {
      final box = e.value.currentContext?.findRenderObject() as RenderBox?;
      if (box != null && (box.localToGlobal(Offset.zero) & box.size).contains(at)) under = e.key;
    }
    if (under == _under) return;
    if (under != null) unawaited(HapticFeedback.selectionClick());
    setState(() => _under = under);
  }

  void _lift() {
    if (_under != null) widget.onDone(_under);
  }

  Widget _option(MicChoice c, {required Widget child}) => Tap(
        key: _keys[c],
        onTap: () => widget.onDone(c),
        color: _under == c ? context.tk.sunk : null,
        radius: BorderRadius.circular(16),
        child: child,
      );

  Widget _row(MicChoice c, String icon, String title, String hint, {bool strong = false}) {
    final t = context.tk;
    return _option(
      c,
      child: Container(
        constraints: const BoxConstraints(minHeight: 64),
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        child: Row(children: [
          Container(
            width: 44,
            height: 44,
            alignment: Alignment.center,
            decoration: BoxDecoration(color: strong ? t.accent : t.accentSoft, shape: BoxShape.circle),
            child: AppIcon(icon, size: 20, color: strong ? t.onAccent : t.accentText),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: [
              Text(title, style: ts(15.5, weight: 650, color: t.ink)),
              Text(hint, style: ts(12.5, color: t.muted, height: 1.35)),
            ]),
          ),
        ]),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final screen = MediaQuery.sizeOf(context);
    final width = math.min(300.0, screen.width - 24);
    final a = widget.anchor;
    // Over the button, along its outer edge (the button is on the left in right-to-left languages).
    final left = (a.center.dx > screen.width / 2 ? a.right - width : a.left).clamp(12.0, screen.width - width - 12);
    return Stack(children: [
        Positioned.fill(
          child: Semantics(
            button: true,
            label: context.t('common.cancel'),
            child: GestureDetector(
              key: const ValueKey('mic-menu-barrier'),
              behavior: HitTestBehavior.opaque,
              onTap: () => widget.onDone(null),
              child: ColoredBox(color: Colors.black.withValues(alpha: .3)),
            ),
          ),
        ),
        Positioned.fromRect(
          rect: a.inflate(7),
          child: IgnorePointer(
            child: Container(
              padding: const EdgeInsets.all(7),
              decoration: BoxDecoration(color: t.accent.withValues(alpha: .28), shape: BoxShape.circle),
              child: Container(
                alignment: Alignment.center,
                decoration: BoxDecoration(color: t.accent, shape: BoxShape.circle),
                child: AppIcon('mic', size: 19, color: t.onAccent),
              ),
            ),
          ),
        ),
        Positioned(
          left: left,
          bottom: screen.height - a.top + 16,
          width: width,
          child: Material(
            color: t.pane,
            elevation: 12,
            borderRadius: BorderRadius.circular(22),
            child: Padding(
              padding: const EdgeInsets.all(8),
              child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(10, 6, 10, 6),
                  child: Text(context.t('mobile.asr.menuHint'), style: ts(12.5, color: t.muted)),
                ),
                _row(MicChoice.voice, 'mic', context.t('kinds.voice'), context.t('mobile.asr.voiceHint')),
                _row(MicChoice.dictate, 'transcript', context.t('mobile.asr.dictation'), context.t('mobile.asr.dictateHint'), strong: true),
                Divider(height: 9, thickness: 1, color: t.line),
                _option(
                  MicChoice.language,
                  child: Container(
                    constraints: const BoxConstraints(minHeight: 44),
                    padding: const EdgeInsets.symmetric(horizontal: 10),
                    child: Row(children: [
                      AppIcon('globe', size: 17, color: t.muted),
                      const SizedBox(width: 10),
                      Expanded(child: Text(context.t('mobile.asr.speaking'), style: ts(13, color: t.muted))),
                      const SizedBox(width: 8),
                      Text(voiceText.nameOf(voiceText.lang), style: ts(13, weight: 650, color: t.accentText)),
                      AppIcon('chevron', size: 15, color: t.faint),
                    ]),
                  ),
                ),
              ]),
            ),
          ),
        ),
      ]);
  }
}

// ---------------------------------------------------------------------------
// Dictation
// ---------------------------------------------------------------------------

/// In place of the message field while the user dictates. It never sends anything by itself: the
/// text goes to the message field ([onText]), or is sent when the user taps "Send" ([onSend]).
class DictationPanel extends StatefulWidget {
  const DictationPanel({super.key, required this.onText, required this.onSend, required this.onCancel, required this.onLeft});

  /// Stopped: the text, to be corrected in the message field.
  final ValueChanged<String> onText;
  final ValueChanged<String> onSend;
  final VoidCallback onCancel;

  /// The chat was left meanwhile: what was written so far.
  final ValueChanged<String> onLeft;

  @override
  State<DictationPanel> createState() => _DictationPanelState();
}

class _DictationPanelState extends State<DictationPanel> with WidgetsBindingObserver {
  var _rec = newRecorder();
  StreamSubscription<Uint8List>? _mic;
  late Dictation _live;

  /// What was said before the language was changed.
  String _before = '';
  DictatedText _now = const DictatedText('', '');
  DateTime? _startedAt;
  Duration _elapsed = Duration.zero;
  Timer? _timer;
  bool _closing = false;

  /// The language is being changed: what was said in the old one is on its way.
  Future<void>? _switching;
  final _levels = <double>[];
  final _scroll = ScrollController();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    callState.addListener(_onCall);
    groupCallState.addListener(_onCall);
    // What plays in the chat would be heard too.
    pausePlayback();
    // The model is loaded while the microphone opens.
    _listen(voiceText.lang);
    unawaited(_start());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    callState.removeListener(_onCall);
    groupCallState.removeListener(_onCall);
    _timer?.cancel();
    if (!_closing) {
      final said = _said;
      _live.drop();
      if (said.isNotEmpty) widget.onLeft(said);
    }
    unawaited(_closeMic());
    _scroll.dispose();
    super.dispose();
  }

  String get _said => _join(_before, _now.all);

  static String _join(String a, String b) => [a.trim(), b.trim()].where((s) => s.isNotEmpty).join(' ');

  void _listen(String lang, {Future<void>? after}) {
    _live = voiceText.dictate(
      lang: lang,
      after: after,
      onText: (t) {
        if (!mounted || _closing) return;
        setState(() => _now = t);
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted && _scroll.hasClients) _scroll.jumpTo(_scroll.position.maxScrollExtent);
        });
      },
      onFailed: () {
        if (!mounted || _closing) return;
        showToast(tr('mobile.asr.dictationStopped'), error: true);
        _end(widget.onText);
      },
    );
  }

  Future<void> _start() async {
    try {
      if (!await _rec.hasPermission()) {
        showToast(tr('mobile.micDenied'), error: true);
        _cancel();
        return;
      }
      if (_closing || !mounted) return;
      // The inputs and the audio session are those of voice messages (voice.dart); the sound is
      // handed over as it comes, and no file is written.
      const config = RecordConfig(
        encoder: AudioEncoder.pcm16bits,
        numChannels: 1,
        sampleRate: 16000,
        androidConfig: AndroidRecordConfig(manageBluetooth: true),
        iosConfig: IosRecordConfig(categoryOptions: [
          IosAudioCategoryOption.defaultToSpeaker,
          IosAudioCategoryOption.allowBluetooth,
          IosAudioCategoryOption.allowBluetoothA2DP,
        ]),
      );
      Stream<Uint8List>? sound;
      await startMicrophone(
        start: () async => sound = await _rec.startStream(config),
        renew: () {
          unawaited(_rec.dispose().catchError((_) {}));
          _rec = newRecorder();
        },
        wanted: () => !_closing && mounted,
      );
      if (_closing || !mounted) return unawaited(_closeMic());
      _startedAt = DateTime.now();
      _mic = sound!.listen(_onSound, onError: (Object _) => _micGone(), onDone: _micGone);
      _timer = Timer.periodic(const Duration(milliseconds: 200), (_) {
        if (mounted) setState(() => _elapsed = DateTime.now().difference(_startedAt!));
      });
      setState(() {});
    } catch (e) {
      if (!mounted || _closing) return;
      showToast(tr('voice.micError'), error: true);
      _cancel();
    }
  }

  void _onSound(Uint8List pcm) {
    // Its own copy: the piece may be a window into a buffer that is used again.
    final piece = Uint8List.fromList(pcm);
    // Also the last piece, which comes while the microphone closes.
    _live.hear(piece);
    if (_closing || !mounted) return;
    final samples = piece.buffer.asInt16List(0, piece.length ~/ 2);
    if (samples.isEmpty) return;
    var sum = 0.0;
    for (final s in samples) {
      sum += s * s;
    }
    final rms = math.sqrt(sum / samples.length) / 32768;
    setState(() {
      _levels.add(rms <= 0 ? 0 : levelFromDb(20 * math.log(rms) / math.ln10));
      if (_levels.length > 40) _levels.removeAt(0);
    });
  }

  /// The system took the microphone away.
  void _micGone() {
    if (mounted && !_closing) _end(widget.onText);
  }

  Future<void> _closeMic() async {
    final rec = _rec;
    _timer?.cancel();
    try {
      await _mic?.cancel();
      await rec.stop();
    } catch (_) {
    } finally {
      await rec.dispose().catchError((_) {});
    }
  }

  void _onCall() {
    if (inCall && mounted && !_closing) _end(widget.onText);
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // Nobody is listened to once the app is not on screen.
    if (state == AppLifecycleState.paused && !_closing) _end(widget.onText);
  }

  /// Stops and hands the whole text over.
  Future<void> _end(ValueChanged<String> to) async {
    if (_closing) return;
    setState(() => _closing = true);
    await _closeMicForEnd();
    await _switching;
    final text = _join(_before, await _live.finish());
    if (mounted) {
      to(text);
    } else if (text.isNotEmpty) {
      widget.onLeft(text);
    }
  }

  bool _micClosed = false;
  Future<void> _closeMicForEnd() async {
    if (_micClosed) return;
    _micClosed = true;
    _timer?.cancel();
    try {
      // A recorder that does not answer does not hold the text back.
      await _rec.stop().timeout(const Duration(seconds: 2));
      await _mic?.cancel().timeout(const Duration(seconds: 1));
    } catch (_) {}
  }

  void _cancel() {
    if (_closing) return;
    _closing = true;
    _live.drop();
    widget.onCancel();
  }

  /// What was said stays in the old language; the rest is heard in the new one.
  Future<void> _language() async {
    final code = await pickSpokenLanguage(context, selected: _live.lang);
    if (code == null || code == _live.lang || !mounted || _closing) return;
    voiceText.setLang(code);
    await _switching;
    if (!mounted || _closing) return;
    // What shows now stays until its final form is there.
    final (old, before) = (_live, _before);
    _before = _said;
    _now = const DictatedText('', '');
    final said = old.finish();
    _listen(code, after: said);
    await (_switching = () async {
      final text = await said;
      _before = _join(before, text);
      if (mounted && !_closing) setState(() {});
    }());
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final done = _join(_before, _now.done);
    final open = _now.open.trim();
    final listening = _startedAt != null && !_closing;
    return Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Container(
        key: const ValueKey('dictation'),
        padding: const EdgeInsets.fromLTRB(14, 12, 10, 10),
        decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(24)),
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, mainAxisSize: MainAxisSize.min, children: [
          Row(children: [
            Container(
              width: 16,
              height: 16,
              alignment: Alignment.center,
              decoration: BoxDecoration(color: (listening ? t.accent : t.faint).withValues(alpha: .25), shape: BoxShape.circle),
              child: Container(width: 8, height: 8, decoration: BoxDecoration(color: listening ? t.accent : t.faint, shape: BoxShape.circle)),
            ),
            const SizedBox(width: 8),
            Flexible(
              child: Text(context.t(listening ? 'mobile.asr.listening' : 'mobile.asr.starting'), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, weight: 650, color: t.accentText)),
            ),
            const SizedBox(width: 8),
            Text(formatDuration(_elapsed.inMilliseconds), style: ts(12.5, color: t.muted, mono: true)),
            const SizedBox(width: 10),
            Expanded(child: _Levels(levels: _levels, color: t.accent)),
            const SizedBox(width: 8),
            Tap(
              key: const ValueKey('dictation-language'),
              onTap: _closing ? null : () => unawaited(_language()),
              color: t.pane,
              radius: BorderRadius.circular(999),
              padding: const EdgeInsets.fromLTRB(11, 6, 7, 6),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 110),
                  child: Text(voiceText.nameOf(_live.lang), maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, weight: 650, color: t.ink)),
                ),
                const SizedBox(width: 3),
                RotatedBox(quarterTurns: 1, child: AppIcon('chevron', size: 13, color: t.muted)),
              ]),
            ),
          ]),
          const SizedBox(height: 10),
          ConstrainedBox(
            constraints: const BoxConstraints(minHeight: 46, maxHeight: 180),
            child: SingleChildScrollView(
              controller: _scroll,
              child: Text.rich(
                key: const ValueKey('dictation-text'),
                TextSpan(children: [
                  TextSpan(text: done),
                  if (open.isNotEmpty) TextSpan(text: done.isEmpty ? open : ' $open', style: TextStyle(color: t.muted)),
                  if (!_closing)
                    WidgetSpan(
                      alignment: PlaceholderAlignment.middle,
                      child: Container(width: 2, height: 19, margin: const EdgeInsetsDirectional.only(start: 2), color: t.accent),
                    ),
                ]),
                style: ts(16, color: t.ink, height: 1.45),
              ),
            ),
          ),
          const SizedBox(height: 8),
          Row(children: [
            IconBtn('x', size: 40, iconSize: 19, round: true, color: t.muted, tooltip: context.t('mobile.asr.discard'), onPressed: _closing ? null : _cancel),
            const SizedBox(width: 6),
            Expanded(child: Text(context.t('mobile.asr.edit'), maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(12, color: t.muted, height: 1.3))),
            const SizedBox(width: 8),
            Tap(
              key: const ValueKey('dictation-stop'),
              onTap: _closing ? null : () => unawaited(_end(widget.onText)),
              color: t.pane,
              radius: BorderRadius.circular(999),
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                Container(width: 10, height: 10, decoration: BoxDecoration(color: t.ink, borderRadius: BorderRadius.circular(2))),
                const SizedBox(width: 8),
                Text(context.t('agent.stop'), style: ts(13.5, weight: 650, color: t.ink)),
              ]),
            ),
            const SizedBox(width: 8),
            SizedBox.square(
              dimension: 44,
              child: Tap(
                key: const ValueKey('dictation-send'),
                onTap: _closing || _said.isEmpty ? null : () => unawaited(_end(widget.onSend)),
                color: t.accent.withValues(alpha: _said.isEmpty ? .5 : 1),
                radius: BorderRadius.circular(22),
                semanticLabel: context.t('composer.send'),
                child: Center(
                  child: _closing
                      ? SizedBox.square(dimension: 18, child: CircularProgressIndicator(strokeWidth: 2, color: t.onAccent))
                      : AppIcon('send', size: 19, color: t.onAccent),
                ),
              ),
            ),
          ]),
        ]),
      ),
      const SizedBox(height: 8),
      Row(mainAxisAlignment: MainAxisAlignment.center, children: [
        AppIcon('smartphone', size: 13, color: t.muted),
        const SizedBox(width: 6),
        Flexible(child: Text(context.t('mobile.asr.local'), textAlign: TextAlign.center, style: ts(11.5, color: t.muted))),
      ]),
    ]);
  }
}

/// How loud the last seconds were, the newest at the end.
class _Levels extends StatelessWidget {
  const _Levels({required this.levels, required this.color});
  final List<double> levels;
  final Color color;

  @override
  Widget build(BuildContext context) => ExcludeSemantics(
        child: SizedBox(
          height: 22,
          child: LayoutBuilder(builder: (context, c) {
            final n = (c.maxWidth / 5).floor();
            return Row(mainAxisAlignment: MainAxisAlignment.end, children: [
              for (final v in levels.skip(math.max(0, levels.length - n)))
                Container(
                  width: 3,
                  height: 3 + v * 19,
                  margin: const EdgeInsetsDirectional.only(start: 2),
                  decoration: BoxDecoration(color: color, borderRadius: BorderRadius.circular(2)),
                ),
            ]);
          }),
        ),
      );
}

// ---------------------------------------------------------------------------
// The language
// ---------------------------------------------------------------------------

/// Which language is spoken: one of those on the phone, or one to download first. Null when
/// nothing was chosen.
Future<String?> pickSpokenLanguage(BuildContext context, {required String selected}) => showModalBottomSheet<String>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) {
        final t = ctx.tk;
        return SafeArea(
          top: false,
          child: ConstrainedBox(
            constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * .85),
            child: ListenableBuilder(
              listenable: voiceText,
              builder: (ctx, _) => ListView(
                shrinkWrap: true,
                padding: const EdgeInsets.fromLTRB(16, 10, 16, 16),
                children: [
                  Center(
                    child: Container(width: 38, height: 4, margin: const EdgeInsets.only(bottom: 14), decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2))),
                  ),
                  Text(ctx.t('mobile.asr.spoken'), style: ts(18, weight: 700, color: t.ink)),
                  const SizedBox(height: 4),
                  Text(ctx.t('mobile.asr.spokenHint'), style: ts(13, color: t.muted, height: 1.4)),
                  const SizedBox(height: 14),
                  Eyebrow(ctx.t('mobile.asr.onPhone')),
                  const SizedBox(height: 8),
                  ListCard(children: [
                    for (final l in voiceText.spoken)
                      ListRow(
                        key: ValueKey('speak-${l.code}'),
                        iconWidget: RadioDot(on: l.code == selected),
                        title: l.name,
                        sub: l.code == voiceText.preferred ? ctx.t('mobile.asr.lang') : null,
                        chevron: false,
                        onTap: () => Navigator.of(ctx).pop(l.code),
                      ),
                  ]),
                  const SizedBox(height: 16),
                  Eyebrow(ctx.t('mobile.asr.others')),
                  const SizedBox(height: 8),
                  ListCard(children: [for (final l in suggestedLanguages()) DownloadRow(lang: l)]),
                  const SizedBox(height: 14),
                  Btn(
                    label: ctx.t('mobile.asr.all'),
                    kind: BtnKind.secondary,
                    height: 44,
                    onPressed: () {
                      final nav = Navigator.of(ctx);
                      nav.pop();
                      unawaited(nav.push(MaterialPageRoute<void>(builder: (_) => const VoiceTextPage())));
                    },
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );

/// Languages worth offering first: the user's own, then widely spoken ones. Never one that is on
/// the phone.
List<SpeechLang> suggestedLanguages([int count = 4]) {
  final others = voiceText.others;
  final phone = [for (final l in WidgetsBinding.instance.platformDispatcher.locales) l.languageCode];
  final first = [voiceText.preferred, currentLanguage, ...phone, 'en', 'es', 'fr', 'de', 'ru', 'ar'];
  int rank(SpeechLang l) {
    final i = first.indexOf(l.code);
    // The pack being downloaded stays in sight.
    if (voiceText.downloading != null && voiceText.packOf(l.code)?.id == voiceText.downloading) return -1;
    return i < 0 ? first.length : i;
  }

  final ranked = [for (final (i, l) in others.indexed) (rank(l), i, l)]..sort((a, b) => a.$1 != b.$1 ? a.$1 - b.$1 : a.$2 - b.$2);
  return [for (final r in ranked.take(count)) r.$3];
}

/// A language that is not on the phone: its size and a button, or how far its download is.
class DownloadRow extends StatelessWidget {
  const DownloadRow({super.key, required this.lang});
  final SpeechLang lang;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final pack = voiceText.packOf(lang.code)!;
    final running = voiceText.downloading == pack.id;
    final size = formatBytes(pack.size, context.lang);
    final along = [for (final l in pack.langs) if (l.code != lang.code) l.name].join(', ');
    return ListRow(
      key: ValueKey('pack-${lang.code}'),
      title: lang.name,
      sub: running
          ? context.t('mobile.asr.progress', args: {'done': formatBytes(voiceText.received, context.lang), 'total': formatBytes(voiceText.total, context.lang)})
          : along.isEmpty
              ? size
              : '$size · ${context.t('mobile.asr.with', args: {'names': along})}',
      trailing: Padding(
        padding: const EdgeInsetsDirectional.only(start: 10),
        child: running
            ? SizedBox.square(
                dimension: 36,
                child: Stack(alignment: Alignment.center, children: [
                  CircularProgressIndicator(strokeWidth: 2.5, color: t.accent, backgroundColor: t.line, value: voiceText.total > 0 ? voiceText.received / voiceText.total : null),
                  IconBtn('stop', size: 36, iconSize: 14, round: true, color: t.ink, tooltip: context.t('mobile.asr.stopDownload'), onPressed: () => unawaited(voiceText.stopDownload())),
                ]),
              )
            : Shrinking(
                child: ChipBtn(
                  label: context.t('message.download'),
                  onPressed: voiceText.downloading != null || voiceText.testing ? null : () => unawaited(voiceText.download(lang.code).then(sayVoiceTextResult)),
                ),
              ),
      ),
    );
  }
}

/// Something at the end of a row that gets smaller rather than leave no room for the text.
class Shrinking extends StatelessWidget {
  const Shrinking({super.key, required this.child});
  final Widget child;

  @override
  Widget build(BuildContext context) => ConstrainedBox(
        constraints: BoxConstraints(maxWidth: MediaQuery.sizeOf(context).width * .36),
        child: FittedBox(fit: BoxFit.scaleDown, child: child),
      );
}
