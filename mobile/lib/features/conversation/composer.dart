// Message composer: attachments (photos/videos, camera, document, location), emoji, text with
// drafts and typing indicator, reply / edit panel, voice notes.

import '../../services/transfer_files.dart';
import '../../state/transfers.dart';
import 'dart:async';

import 'package:flutter/gestures.dart' show kTouchSlop;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/files.dart';
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../util/mentions.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/emoji_picker.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import 'assistant.dart';
import 'attach_panel.dart';
import 'location.dart';
import 'message_bubble.dart';
import 'send_media.dart';
import 'scheduled.dart';
import 'share_contacts.dart';
import '../polls/create_poll.dart';
import 'view_once_text.dart';
import '../../services/note_recorder.dart';
import '../../state/calls.dart';
import '../../state/group_calls.dart';
import '../../state/video_note_drafts.dart';
import '../../state/voice_drafts.dart';
import '../../state/voice_text.dart';
import 'video_note.dart';
import 'voice.dart';
import 'voice_text.dart';

const _typingRefresh = Duration(seconds: 3);
const _typingIdle = Duration(seconds: 4);
const _draftDelay = Duration(milliseconds: 800);

/// Tests offer in the attachment panel what only a phone can do.
@visibleForTesting
bool debugAttachAll = false;

class Composer extends ConsumerStatefulWidget {
  const Composer({super.key, required this.conv, this.near = false});
  final Conversation conv;

  /// Text goes straight to the peer's phone over Bluetooth; anything else waits for the server.
  final bool near;

  @override
  ConsumerState<Composer> createState() => _ComposerState();
}

class _ComposerState extends ConsumerState<Composer> with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  late final _text = TextEditingController(text: widget.conv.draft ?? '');
  late final _focus = FocusNode(onKeyEvent: _onKey);
  DateTime? _lastTyping;
  Timer? _typingTimer;
  Timer? _draftTimer;
  bool _recording = false;

  /// A voice draft is being sent (a second tap on "send" does not send it twice).
  bool _voiceSending = false;

  /// Recording while the mic button is held (see voice.dart): where the finger went down.
  Offset? _holdFrom;
  final _recorder = GlobalKey<VoiceRecorderState>();

  /// What is being recorded is a video message (video_note.dart).
  bool _recordingNote = false;
  final _noteRecorder = GlobalKey<VideoNoteRecorderState>();

  HeldRecorder? get _held => _recorder.currentState ?? _noteRecorder.currentState;

  void _startRecording({required bool note, Offset? from}) {
    _closeAttach();
    setState(() {
      _holdFrom = from;
      _recordingNote = note;
      _recording = true;
    });
  }

  void _recordingDone() => setState(() {
        _recording = false;
        _holdFrom = null;
      });

  // --- voice to text (voice_text.dart) ---

  final _mic = GlobalKey();

  /// The menu of the mic button, open while it is held.
  MicMenu? _micMenu;
  bool _dictating = false;

  /// Dictated until the chat was left: goes into the draft.
  String? _leftDictated;

  /// Holding the mic asks what to do with the voice, when it can become text.
  bool get _micAsks => voiceText.canDictate && !inCall;

  /// A tap on the mic dictates: the last choice in its menu was dictation, and it can be done now.
  bool get _micDictates => _micAsks && prefs.voiceTextMicDictates;

  void _startDictation() {
    _closeAttach();
    _focus.unfocus();
    setState(() => _dictating = true);
  }

  void _openMicMenu() {
    final box = _mic.currentContext?.findRenderObject() as RenderBox?;
    if (box == null) return;
    _closeAttach();
    _focus.unfocus();
    _micMenu = MicMenu.open(
      context,
      anchor: box.localToGlobal(Offset.zero) & box.size,
      onPick: (choice) {
        _micMenu = null;
        if (!mounted) return;
        switch (choice) {
          // The choice stays: the mic does the same at the next tap, until another is picked here.
          case MicChoice.voice:
            voiceText.setPrefs((p) => p.copyWith(voiceTextMicDictates: false));
            _startRecording(note: false);
          case MicChoice.dictate:
            voiceText.setPrefs((p) => p.copyWith(voiceTextMicDictates: true));
            setState(() => _dictating = true);
          case MicChoice.language:
            unawaited(pickSpokenLanguage(context, selected: voiceText.lang).then((code) {
              if (code != null) voiceText.setLang(code);
            }));
        }
      },
    );
  }

  /// Dictation is over: its text is in the message field, to be corrected and sent like any other.
  void _dictated(String text, {bool send = false}) {
    setState(() => _dictating = false);
    if (text.isEmpty) return;
    _text.value = TextEditingValue(text: text, selection: TextSelection.collapsed(offset: text.length));
    _onChanged(text);
    send ? _send() : _focus.requestFocus();
  }

  void _dictationLeft(String text) {
    if (!mounted) return unawaited(backend.setDraft(id, text).catchError((_) {}));
    _leftDictated = text;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      _leftDictated = null;
      _dictated(text);
    });
  }

  String? _editingId;
  String _beforeEdit = '';
  String? _replyId;

  /// Members picked from the @ suggestions (turned into mention ranges when sending).
  List<MentionPick> _picks = [];
  List<MentionPick> _beforeEditPicks = [];

  /// Start of an "@query" the user dismissed (or just completed).
  int? _dismissed;
  int _active = 0;

  String get id => widget.conv.id;

  @override
  void initState() {
    super.initState();
    _text.addListener(() => setState(() {}));
    _focus.addListener(_onFocus);
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _micMenu?.close();
    _keyboardReturns?.cancel();
    _panelCurve.dispose();
    _panel.dispose();
    _draftTimer?.cancel();
    _typingTimer?.cancel();
    final editing = appData.composing[id]?.editing != null;
    if (!editing) {
      final v = _leftDictated ?? _text.text;
      unawaited(backend.setDraft(id, v.trim().isEmpty ? null : v).catchError((_) {}));
    }
    if (_lastTyping != null) unawaited(backend.sendTyping(id, false).catchError((_) {}));
    _text.dispose();
    _focus.dispose();
    super.dispose();
  }

  /// Desktop builds (used for development): Enter sends, Shift+Enter adds a line.
  KeyEventResult _onKey(FocusNode node, KeyEvent e) {
    if (isMobilePlatform || e is! KeyDownEvent) return KeyEventResult.ignored;
    final (query, suggestions) = _suggestions();
    if (query != null && suggestions.isNotEmpty) {
      final k = e.logicalKey;
      if (k == LogicalKeyboardKey.arrowDown || k == LogicalKeyboardKey.arrowUp) {
        setState(() => _active = (_active + (k == LogicalKeyboardKey.arrowDown ? 1 : -1) + suggestions.length) % suggestions.length);
        return KeyEventResult.handled;
      }
      if (k == LogicalKeyboardKey.enter || k == LogicalKeyboardKey.tab) {
        _pickMention(query, suggestions[_active.clamp(0, suggestions.length - 1)].$1);
        return KeyEventResult.handled;
      }
      if (k == LogicalKeyboardKey.escape) {
        setState(() => _dismissed = query.$1);
        return KeyEventResult.handled;
      }
    }
    if ((e.logicalKey == LogicalKeyboardKey.enter || e.logicalKey == LogicalKeyboardKey.numpadEnter) && !HardwareKeyboard.instance.isShiftPressed) {
      _send();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  bool get _typingEnabled => appData.details?.privacy.typingIndicators ?? true;

  void _stopTyping() {
    _typingTimer?.cancel();
    if (_lastTyping != null) {
      _lastTyping = null;
      unawaited(backend.sendTyping(id, false).catchError((_) {}));
    }
  }

  void _onChanged(String value) {
    if (value.isEmpty) _dismissed = null;
    if (_editingId == null) {
      _draftTimer?.cancel();
      _draftTimer = Timer(_draftDelay, () => unawaited(backend.setDraft(id, value.trim().isEmpty ? null : value).catchError((_) {})));
    }
    if (!_typingEnabled) return;
    final now = DateTime.now();
    if (value.isNotEmpty && (_lastTyping == null || now.difference(_lastTyping!) > _typingRefresh)) {
      _lastTyping = now;
      unawaited(backend.sendTyping(id, true).catchError((_) {}));
    }
    _typingTimer?.cancel();
    _typingTimer = Timer(_typingIdle, _stopTyping);
    if (value.isEmpty) _stopTyping();
  }

  void _send({bool silent = false}) {
    final raw = _text.text;
    final value = raw.trim();
    if (value.isEmpty) return;
    final editing = _editingId != null;
    // Mentions are computed on the untrimmed text, then shifted by the trimmed prefix.
    final lead = raw.length - raw.trimLeft().length;
    final (:mentions, :everyone) = splitMentions([
      for (final m in collectMentions(raw, _picks))
        if (m.start - lead >= 0 && m.start - lead + m.length <= value.length) Mention(accountId: m.accountId, start: m.start - lead, length: m.length),
    ]);
    // Too soon after the last mention of everyone: the text stays, to be sent later or changed.
    if (everyone != null && !editing && _everyoneTooSoon()) return;
    _stopTyping();
    _draftTimer?.cancel();
    _text.clear();
    _picks = [];
    _dismissed = null;
    if (editing) _beforeEdit = '';
    unawaited(sendText(id, value, mentions: mentions, everyone: everyone, silent: silent));
    if (!editing) unawaited(backend.setDraft(id, null).catchError((_) {}));
  }

  /// Long press on Send: without sound, or later. In the chat with ourselves nobody is notified,
  /// so only "Send later" is left there; a private reply cannot be scheduled.
  Future<void> _sendOptions() async {
    if (widget.conv.noteToSelf) return _sendLater();
    final how = await askSendHow(context, later: !isPrivateReply(appData.composing[id]?.replyTo, id));
    if (how == null || !mounted || _editingId != null) return;
    how.later ? await _sendLater(silent: how.silent) : _send(silent: how.silent);
  }

  /// "Send later": the text goes at a chosen time from this phone.
  Future<void> _sendLater({bool silent = false}) async {
    if (_editingId != null || _text.text.trim().isEmpty) return;
    if (isPrivateReply(appData.composing[widget.conv.id]?.replyTo, widget.conv.id)) return;
    final at = await pickSendLater(context);
    if (at == null || !mounted) return;
    final raw = _text.text;
    final value = raw.trim();
    if (value.isEmpty) return;
    final lead = raw.length - raw.trimLeft().length;
    final (:mentions, :everyone) = splitMentions([
      for (final m in collectMentions(raw, _picks))
        if (m.start - lead >= 0 && m.start - lead + m.length <= value.length) Mention(accountId: m.accountId, start: m.start - lead, length: m.length),
    ]);
    _stopTyping();
    _draftTimer?.cancel();
    final s = await scheduleMessage(conversationId: id, sendAt: at, text: value, mentions: mentions, everyone: everyone, silent: silent);
    if (s == null || !mounted) return;
    _text.clear();
    _picks = [];
    _dismissed = null;
    unawaited(backend.setDraft(id, null).catchError((_) {}));
    showToast(tr('scheduled.scheduledFor', args: {'when': formatDateTime(at, currentLanguage)}));
  }

  /// The agent's "/" commands matching what is typed: "/" at the very start, up to the first
  /// space (direct chats whose peer announced commands; a Bot API bot has its own footer).
  List<BotCommand> _commandMatches() {
    final conv = widget.conv;
    if (conv.isGroup || conv.bot != null || conv.commands.isEmpty || _editingId != null) return const [];
    final m = RegExp(r'^/([a-z0-9_]*)$', caseSensitive: false).firstMatch(_text.text);
    if (m == null) return const [];
    final q = m.group(1)!.toLowerCase();
    return conv.commands.where((c) => c.command.startsWith(q)).toList();
  }

  /// Choosing a command sends it as text ("/stop").
  void _sendCommand(BotCommand c) {
    _text.text = '/${c.command}';
    _send();
  }

  /// Members that can be mentioned (groups only).
  List<(MentionPick, String?)> _candidates() {
    final group = appData.groups[id];
    if (!widget.conv.isGroup || group == null) return const [];
    final out = <String, (MentionPick, String?)>{};
    for (final m in group.members) {
      if (m.isMe) continue;
      final contact = appData.contacts[m.accountId];
      final name = group.settings.firstNames
          ? (m.displayName == 'Member' ? context.t('groupRules.unnamed') : m.displayName)
          : (contact?.displayName ?? m.displayName);
      out[m.accountId] = (MentionPick(m.accountId, name), contact?.avatarPath ?? m.avatarPath);
    }
    // Hidden member list: suggest the people who wrote in the loaded history.
    if (group.membersHidden) {
      for (final mid in appData.convMessages[id]?.ids ?? const <String>[]) {
        final msg = appData.messages[mid];
        if (msg == null || msg.outgoing || msg.system != null || out.containsKey(msg.senderAccountId)) continue;
        out[msg.senderAccountId] = (MentionPick(msg.senderAccountId, msg.senderName), null);
      }
    }
    final list = out.values.where((c) => c.$1.name.trim().isNotEmpty).toList()..sort((a, b) => a.$1.name.compareTo(b.$1.name));
    return list;
  }

  /// The current "@query" and its suggestions.
  ((int, String)?, List<(MentionPick, String?)>) _suggestions() {
    final sel = _text.selection;
    if (!widget.conv.isGroup || !sel.isValid || !sel.isCollapsed) return (null, const []);
    final q = mentionQuery(_text.text, sel.baseOffset);
    if (q == null || q.$1 == _dismissed) return (q, const []);
    final list = filterMentionCandidates(_candidates(), (c) => c.$1.name, q.$2);
    // Group admins may mention everyone. Last in the list, so that Enter never picks it by accident.
    final word = context.t('mention.everyone');
    if (widget.conv.canMentionEveryone && matchesEveryone(word, q.$2)) {
      if (list.length >= maxMentionSuggestions) list.removeLast();
      list.add((MentionPick(everyoneId, word), null));
    }
    return (q, list);
  }

  /// "Try again in 7 min", while everyone in the group was mentioned a short time ago.
  String? get _everyoneWait {
    final left = (widget.conv.everyoneWaitUntil ?? 0) - DateTime.now().millisecondsSinceEpoch;
    return left > 0 ? context.t('mention.everyoneWait', args: {'minutes': (left / 60000).ceil()}) : null;
  }

  /// Tells the user when everyone was mentioned too short a time ago to do it again.
  bool _everyoneTooSoon() {
    final wait = _everyoneWait;
    if (wait != null) showToast(wait);
    return wait != null;
  }

  void _pickMention((int, String) q, MentionPick p) {
    if (p.accountId == everyoneId && _everyoneTooSoon()) return;
    final caret = _text.selection.baseOffset;
    final insert = '@${p.name} ';
    final next = _text.text.replaceRange(q.$1, caret, insert);
    _picks = [..._picks.where((x) => x.accountId != p.accountId || x.name != p.name), p];
    _dismissed = q.$1;
    _active = 0;
    _text.value = TextEditingValue(text: next, selection: TextSelection.collapsed(offset: q.$1 + insert.length));
    _onChanged(next);
    _focus.requestFocus();
  }

  /// The finger holding the mic button was lifted: the recording is sent (unless it was locked).
  void _letGo() {
    if (_holdFrom == null) return;
    _holdFrom = null;
    _held?.release();
  }

  void _format(String mark) {
    final sel = _text.selection;
    if (!sel.isValid) return;
    final (next, start, end) = wrapSelection(_text.text, sel.start, sel.end, mark);
    _text.value = TextEditingValue(text: next, selection: TextSelection(baseOffset: start, extentOffset: end));
    _onChanged(next);
  }

  Future<void> _insertEmoji() async {
    final e = await pickEmoji(context);
    if (e == null) return;
    final sel = _text.selection;
    final text = _text.text;
    final start = sel.isValid ? sel.start : text.length;
    final end = sel.isValid ? sel.end : text.length;
    _text.value = TextEditingValue(text: text.replaceRange(start, end, e), selection: TextSelection.collapsed(offset: start + e.length));
    _onChanged(_text.text);
    _focus.requestFocus();
  }

  /// What is about to be sent stays here until the internet returns.
  bool get _filesWait => widget.near && appData.connection != 'online';

  /// The same said after a voice or a video message, which have no sheet to say it in.
  void _sayFilesWait() {
    if (_filesWait) showToast(context.t('mobile.nearby.attachLater'));
  }

  // --- attachment panel (attach_panel.dart) ---

  /// The panel is open: the paperclip is a close button.
  bool _attachOpen = false;

  /// How much of the panel's height is reserved under the composer.
  late final _panel = AnimationController(vsync: this, duration: const Duration(milliseconds: 220));
  late final _panelCurve = CurvedAnimation(parent: _panel, curve: Curves.easeOutCubic, reverseCurve: Curves.easeInCubic);

  /// Height of the keyboard the panel replaced; null: the panel has its own height.
  double? _panelHeight;

  /// Runs while the keyboard is coming back over the panel, whose space is kept until then.
  Timer? _keyboardReturns;
  double _lastKeyboard = 0;
  double _lastWidth = 0;
  Offset? _outsideDown;

  /// Height the keyboard covers. Not from MediaQuery: the Scaffold takes it out for its body.
  double get _keyboard {
    final v = View.of(context);
    return v.viewInsets.bottom / v.devicePixelRatio;
  }

  void _openAttach() {
    final keyboard = _keyboard;
    _keyboardReturns?.cancel();
    // Less than this is the bar shown with a hardware keyboard.
    final replaces = keyboard >= 160;
    setState(() {
      _attachOpen = true;
      _panelHeight = replaces ? keyboard : null;
    });
    _lastKeyboard = keyboard;
    replaces ? _panel.value = 1 : _panel.forward();
    _focus.unfocus();
  }

  void _closeAttach({bool forKeyboard = false}) {
    if (!_attachOpen) return;
    setState(() => _attachOpen = false);
    if (forKeyboard) {
      _keyboardReturns = Timer(const Duration(milliseconds: 500), _panel.reverse);
    } else {
      _panel.reverse();
    }
  }

  void _onFocus() {
    if (_focus.hasFocus) _closeAttach(forKeyboard: true);
  }

  @override
  void didChangeMetrics() {
    if (!mounted) return;
    final keyboard = _keyboard;
    final width = View.of(context).physicalSize.width;
    // Turned: the keyboard has another height now.
    if (width != _lastWidth) _panelHeight = null;
    _lastWidth = width;
    // The keyboard opened for another field (the search in the chat).
    if (_attachOpen && keyboard > _lastKeyboard + 1) _closeAttach(forKeyboard: true);
    _lastKeyboard = keyboard;
    if (_keyboardReturns?.isActive ?? false) {
      // Once it stops moving, what is left of the panel's space goes away.
      _keyboardReturns!.cancel();
      _keyboardReturns = Timer(const Duration(milliseconds: 120), _panel.reverse);
    }
    setState(() {});
  }

  Widget _attachPanel(double bottom) {
    final view = View.of(context);
    final px = view.devicePixelRatio;
    // Leaves room for the header, the composer and some of the conversation.
    final maxHeight = (view.physicalSize.height / px - view.viewPadding.top / px - 290).clamp(160.0, double.infinity);
    return AnimatedBuilder(
      // A call takes the camera: what is offered changes with it.
      animation: Listenable.merge([_panelCurve, callState, groupCallState]),
      builder: (context, _) {
        final shown = _panelCurve.value;
        if (shown == 0) return SizedBox(height: bottom);
        return Column(mainAxisSize: MainAxisSize.min, children: [
          AttachPanelSpace(
            height: _panelHeight,
            maxHeight: maxHeight,
            shown: shown,
            keyboard: _keyboard,
            child: IgnorePointer(
              ignoring: !_attachOpen,
              child: ExcludeSemantics(
                excluding: !_attachOpen,
                child: AttachPanel(
                  key: const ValueKey('attach-panel'),
                  kinds: attachKinds(
                    widget.conv,
                    mobile: isMobilePlatform || debugAttachAll,
                    transfers: TransferFiles.supported || debugAttachAll,
                    // Its recorder takes the place of the message field, which must be empty.
                    notes: canRecordNotes && !inCall && _editingId == null && _text.text.trim().isEmpty,
                  ),
                  onPick: _pickAttachment,
                  header: _filesWait ? NoticeBox(text: context.t('mobile.nearby.attachLater'), icon: 'bluetooth') : null,
                  bottomInset: view.viewPadding.bottom / px,
                ),
              ),
            ),
          ),
          SizedBox(height: bottom * (1 - shown)),
        ]);
      },
    );
  }

  Future<void> _pickAttachment(AttachKind kind) async {
    _closeAttach();
    void open(Widget page) => unawaited(Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => page)));
    void send(List<PickedFile> files, {bool media = true, bool viewOnce = false}) {
      if (files.isNotEmpty && mounted) openSendMedia(context, id, files, media: media, viewOnce: viewOnce);
    }

    switch (kind) {
      case AttachKind.photos:
        send(await pickFiles(kind: 'media', multiple: true));
      case AttachKind.camera:
        send([?await takePhoto()]);
      case AttachKind.video:
        send([?await recordVideo()]);
      // A round video message, recorded in the composer (video_note.dart).
      case AttachKind.videoNote:
        _startRecording(note: true);
      case AttachKind.document:
        send(await pickFiles(multiple: true), media: false);
      case AttachKind.location:
        open(LocationPickerPage(conversationId: id));
      case AttachKind.contact:
        open(ShareContactsPage(conversationId: id));
      case AttachKind.poll:
        open(CreatePollPage(conversationId: id));
      // Files of any size, straight to the peer's device (state/transfers.dart).
      case AttachKind.transfer:
        unawaited(offerFiles(id));
      case AttachKind.viewOnce:
        send(await pickFiles(kind: 'media'), viewOnce: true);
      case AttachKind.viewOnceText:
        open(ViewOnceTextPage(conversationId: id));
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final comp = ref.watch(storeProvider.select((s) => s.composing[id]));
    final sessionEmpty = ref.watch(storeProvider.select((s) {
      final cm = s.convMessages[id];
      return widget.conv.sessionsEnabled && cm != null && cm.loaded && cm.sessionId != null && cm.ids.isEmpty && !cm.hasMore;
    }));
    final editing = comp?.editing;
    final replyTo = comp?.replyTo;
    // Entering / leaving edit mode swaps the input text.
    if ((editing?.id) != _editingId) {
      final wasEditing = _editingId != null;
      _editingId = editing?.id;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (editing != null) {
          if (!wasEditing) {
            _beforeEdit = _text.text;
            _beforeEditPicks = _picks;
          }
          _text.text = editing.text ?? '';
          _picks = picksFromMentions(editing.text ?? '', shownMentions(editing));
          _focus.requestFocus();
        } else {
          _text.text = _beforeEdit;
          _picks = _beforeEditPicks;
        }
      });
    }
    if (replyTo?.id != _replyId) {
      _replyId = replyTo?.id;
      if (replyTo != null) WidgetsBinding.instance.addPostFrameCallback((_) => mounted ? _focus.requestFocus() : null);
    }
    final bottom = MediaQuery.of(context).padding.bottom;
    final hasText = _text.text.trim().isNotEmpty;
    final lang = context.lang;
    final (query, suggestions) = _suggestions();
    final active = suggestions.isEmpty ? 0 : _active.clamp(0, suggestions.length - 1);
    final commands = _commandMatches();

    final body = Container(
      decoration: BoxDecoration(color: t.pane, border: Border(top: BorderSide(color: t.line))),
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        if (query != null && suggestions.isNotEmpty)
          ConstrainedBox(
            constraints: const BoxConstraints(maxHeight: 240),
            child: Semantics(
              label: context.t('mention.suggestions'),
              child: ListView(
                key: const ValueKey('mention-suggestions'),
                shrinkWrap: true,
                padding: const EdgeInsets.symmetric(vertical: 4),
                children: [
                  for (var i = 0; i < suggestions.length; i++)
                    Tap(
                      onTap: () => _pickMention(query, suggestions[i].$1),
                      color: i == active ? t.sunk : null,
                      child: Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 7),
                        child: suggestions[i].$1.accountId == everyoneId
                            ? _EveryoneOption(word: suggestions[i].$1.name, wait: _everyoneWait)
                            : Row(children: [
                                Avatar(name: suggestions[i].$1.name, path: suggestions[i].$2, seed: suggestions[i].$1.accountId, size: 32),
                                const SizedBox(width: 12),
                                Expanded(child: Text(suggestions[i].$1.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(15, color: t.ink))),
                              ]),
                      ),
                    ),
                ],
              ),
            ),
          ),
        if (commands.isNotEmpty)
          ConstrainedBox(
            constraints: const BoxConstraints(maxHeight: 240),
            child: ListView(
              key: const ValueKey('agent-commands'),
              shrinkWrap: true,
              padding: const EdgeInsets.symmetric(vertical: 6),
              children: [
                for (final c in commands)
                  Tap(
                    key: ValueKey('agent-command-${c.command}'),
                    onTap: () => _sendCommand(c),
                    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
                    child: Row(crossAxisAlignment: CrossAxisAlignment.baseline, textBaseline: TextBaseline.alphabetic, children: [
                      Text('/${c.command}', style: ts(13.5, weight: 600, color: t.accentText, mono: true)),
                      const SizedBox(width: 10),
                      Expanded(child: Text(c.description, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(13, color: t.muted))),
                    ]),
                  ),
              ],
            ),
          ),
        if (editing != null || replyTo != null)
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 10, 10, 0),
            child: Row(children: [
              if (editing != null) ...[
                AppIcon('edit', size: 19, color: t.accentText),
                const SizedBox(width: 10),
                Expanded(
                  child: QuoteBlock(
                    margin: EdgeInsets.zero,
                    bg: t.sunk,
                    bar: t.accentText,
                    q: QuotedMessage(
                      id: editing.id,
                      senderName: context.t('message.editing'),
                      kind: editing.kind,
                      text: (editing.text?.isNotEmpty ?? false) ? editing.text : kindLabel(editing.kind, lang),
                    ),
                  ),
                ),
              ] else if (replyTo != null)
                Expanded(
                  child: QuoteBlock(
                    margin: EdgeInsets.zero,
                    bg: t.sunk,
                    bar: t.accentText,
                    q: QuotedMessage(
                      id: replyTo.id,
                      senderName: replyTo.outgoing ? 'You' : replyTo.senderName,
                      kind: replyTo.kind,
                      note: replyTo.isVideoNote,
                      text: replyTo.text ?? replyTo.location?.name,
                      spoiler: replyTo.attachments.firstOrNull?.isCovered ?? false,
                      thumbnail: (replyTo.attachments.firstOrNull?.isCovered ?? true) ? null : replyTo.attachments.first.thumbnail,
                      // Reply privately: the group the quoted message comes from.
                      groupName: replyTo.conversationId != id ? appData.conversations[replyTo.conversationId]?.title : null,
                    ),
                  ),
                ),
              IconBtn('x', color: t.muted, tooltip: context.t('common.cancel'), onPressed: () => store.setComposing(id, replyTo: null, editing: null)),
            ]),
          ),
        // The peer's virtual assistant answers: one tap asks for a person.
        if (widget.conv.peerAssistant && !widget.conv.isGroup && editing == null && !_recording && !_dictating) AssistantHumanChip(conv: widget.conv),
        // The finger that holds the mic button is followed here: the button itself is replaced
        // by the recorder as soon as the recording starts.
        Listener(
          onPointerMove: (e) {
            final from = _holdFrom;
            if (from == null) return;
            final d = e.position - from;
            if (d.dy < -60) {
              _holdFrom = null;
              _held?.lock();
            } else if (d.dx.abs() > 110) {
              _holdFrom = null;
              _held?.cancel();
            }
          },
          onPointerUp: (_) => _letGo(),
          onPointerCancel: (_) => _letGo(),
          child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 10, 10, 12),
          // A voice message recorded and kept to listen to before sending (kept when the chat is left).
          child: ListenableBuilder(
            listenable: Listenable.merge([voiceDrafts, videoNoteDrafts]),
            builder: (context, _) {
              final draft = voiceDrafts.value[id];
              final noteDraft = videoNoteDrafts.value[id];
              if (noteDraft != null && !_recording) {
                return VideoNoteDraftBar(
                  conversationId: id,
                  draft: noteDraft,
                  onSend: (d) {
                    // Kept until it is sent, like a voice draft (below).
                    if (_voiceSending) return;
                    _voiceSending = true;
                    _sayFilesWait();
                    unawaited(sendMessage(conversationId: id, attachments: [d.toAttachment()]).then((m) {
                      if (m != null && identical(videoNoteDrafts.value[id], d)) setVideoNoteDraft(id, null);
                    }).whenComplete(() => _voiceSending = false));
                  },
                );
              }
              if (draft != null && !_recording) {
                return VoiceDraftBar(
                  conversationId: id,
                  draft: draft,
                  onSend: (d) {
                    // Kept until it is sent: a refused send (attempt() says why) does not lose
                    // the recording.
                    if (_voiceSending) return;
                    _voiceSending = true;
                    _sayFilesWait();
                    unawaited(sendMessage(conversationId: id, attachments: [d.toAttachment()], viewOnce: d.viewOnce).then((m) {
                      if (m != null && identical(voiceDrafts.value[id], draft)) setVoiceDraft(id, null);
                    }).whenComplete(() => _voiceSending = false));
                  },
                );
              }
              return _dictating
              ? DictationPanel(
                  onText: _dictated,
                  onSend: (text) => _dictated(text, send: true),
                  onCancel: () => setState(() => _dictating = false),
                  onLeft: _dictationLeft,
                )
              : _recording && _recordingNote
              ? VideoNoteRecorder(
                  key: _noteRecorder,
                  conversationId: id,
                  holding: _holdFrom != null,
                  onCancel: _recordingDone,
                  onSend: (att) {
                    _recordingDone();
                    _sayFilesWait();
                    unawaited(sendMessage(conversationId: id, attachments: [att]));
                  },
                )
              : _recording
              ? VoiceRecorder(
                  key: _recorder,
                  conversationId: id,
                  holding: _holdFrom != null,
                  onCancel: () => setState(() {
                    _recording = false;
                    _holdFrom = null;
                  }),
                  onSend: (att, viewOnce) {
                    setState(() {
                      _recording = false;
                      _holdFrom = null;
                    });
                    _sayFilesWait();
                    unawaited(sendMessage(conversationId: id, attachments: [att], viewOnce: viewOnce));
                  },
                )
              : Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
                  Expanded(
                    child: Container(
                      constraints: const BoxConstraints(minHeight: 44),
                      padding: const EdgeInsetsDirectional.only(end: 6),
                      decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(t.rInput.clamp(0, 22))),
                      child: Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
                        MergeSemantics(
                          child: Semantics(
                            expanded: _attachOpen,
                            child: IconBtn(
                              _attachOpen ? 'x' : 'clip',
                              key: const ValueKey('attach-button'),
                              size: 44,
                              iconSize: 20,
                              round: true,
                              color: _attachOpen ? t.ink : t.muted,
                              tooltip: context.t('composer.attach'),
                              onPressed: _attachOpen ? _closeAttach : _openAttach,
                            ),
                          ),
                        ),
                        Expanded(
                          child: TextField(
                            enableIMEPersonalizedLearning: imePersonalizedLearning,
                            controller: _text,
                            focusNode: _focus,
                            minLines: 1,
                            maxLines: 6,
                            keyboardType: TextInputType.multiline,
                            textCapitalization: TextCapitalization.sentences,
                            onChanged: _onChanged,
                            contextMenuBuilder: (context, editable) {
                              final items = [...editable.contextMenuButtonItems];
                              if (!_text.selection.isCollapsed) {
                                for (final (mark, key) in const [('*', 'format.bold'), ('_', 'format.italic'), ('~', 'format.strike'), ('```', 'format.mono'), ('||', 'format.spoiler')]) {
                                  items.add(ContextMenuButtonItem(
                                    label: context.t(key),
                                    onPressed: () {
                                      ContextMenuController.removeAny();
                                      _format(mark);
                                    },
                                  ));
                                }
                              }
                              return AdaptiveTextSelectionToolbar.buttonItems(anchors: editable.contextMenuAnchors, buttonItems: items);
                            },
                            style: ts(15, color: t.ink, height: 22 / 15),
                            decoration: InputDecoration(
                              isDense: true,
                              border: InputBorder.none,
                              // Disappearing messages on: say so where the user types.
                              // An empty session: its first message becomes its title.
                              hintText: sessionEmpty
                                  ? context.t('sessions.firstPlaceholder')
                                  : widget.conv.disappearingSeconds > 0
                                  ? context.t('composer.placeholderTimed', args: {'duration': disappearingLabel(widget.conv.disappearingSeconds, context.lang)})
                                  : context.t(widget.near ? 'mobile.nearby.placeholder' : 'composer.placeholder'),
                              hintStyle: ts(15, color: t.ink.withValues(alpha: .5), height: 22 / 15),
                              contentPadding: const EdgeInsets.symmetric(vertical: 11),
                            ),
                          ),
                        ),
                        Padding(
                          padding: const EdgeInsets.only(bottom: 5),
                          child: IconBtn('smile', size: 34, iconSize: 20, round: true, color: t.muted, tooltip: context.t('composer.emoji'), onPressed: _insertEmoji),
                        ),
                      ]),
                    ),
                  ),
                  const SizedBox(width: 8),
                  GestureDetector(
                    key: _mic,
                    // Hold the mic to record (let go to send, slide up to lock); a tap records locked.
                    // With voice to text on, holding it opens the menu instead, and a tap does what was
                    // last picked there: records, or dictates (the button then shows the text icon).
                    onLongPressStart: hasText || editing != null
                        ? null
                        : (d) => _micAsks ? _openMicMenu() : _startRecording(note: false, from: d.globalPosition),
                    onLongPressMoveUpdate: (d) => _micMenu?.slideTo(d.globalPosition),
                    onLongPressEnd: (_) => _micMenu?.lift(),
                    child: SizedBox(
                    width: 44,
                    height: 44,
                    child: Tap(
                      onTap: hasText || editing != null ? (hasText ? _send : null) : () => _micDictates ? _startDictation() : _startRecording(note: false),
                      onLongPress: hasText && editing == null && !(widget.conv.noteToSelf && isPrivateReply(replyTo, id)) ? () => unawaited(_sendOptions()) : null,
                      color: t.accent.withValues(alpha: (editing != null && !hasText) ? .5 : 1),
                      radius: BorderRadius.circular(22),
                      semanticLabel: context.t(editing != null ? 'common.save' : hasText ? 'composer.send' : _micDictates ? 'mobile.asr.dictation' : 'voice.record'),
                      child: Center(child: AppIcon(editing != null ? 'check' : hasText ? 'send' : _micDictates ? 'transcript' : 'mic', size: 19, color: t.onAccent)),
                    ),
                  ),
                  ),
                ]);
            },
          ),
          ),
        ),
        _attachPanel(bottom),
      ]),
    );
    return PopScope(
      canPop: !_attachOpen,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _closeAttach();
      },
      // A tap on the messages closes the panel; scrolling them does not.
      child: TapRegion(
        onTapOutside: (e) => _outsideDown = e.position,
        onTapUpOutside: (e) {
          final down = _outsideDown;
          _outsideDown = null;
          if (down != null && (e.position - down).distance < kTouchSlop) _closeAttach();
        },
        child: body,
      ),
    );
  }
}

/// "@everyone" among the suggestions, for group admins; dimmed while it is too soon to use it again.
class _EveryoneOption extends StatelessWidget {
  const _EveryoneOption({required this.word, this.wait});
  final String word;
  final String? wait;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return Opacity(
      opacity: wait == null ? 1 : .6,
      child: Row(children: [
        Container(
          width: 32,
          height: 32,
          alignment: Alignment.center,
          decoration: BoxDecoration(color: t.accentText.withValues(alpha: .14), shape: BoxShape.circle),
          child: AppIcon('users', size: 17, color: t.accentText),
        ),
        const SizedBox(width: 12),
        Expanded(
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            Text('@$word', style: ts(15, color: t.ink)),
            Text(wait ?? context.t('mention.everyoneHint'), style: ts(12.5, color: t.muted)),
          ]),
        ),
      ]),
    );
  }
}
