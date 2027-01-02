// One message row: bubble with sender, forwarded tag, quote, attachments, text, meta, reactions.
// Long press opens the action sheet (quick reactions + reply/copy/forward/edit/...).

import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:url_launcher/url_launcher.dart';

import '../bots/bot_widgets.dart';
import '../prompts/prompt_card.dart';
import '../polls/poll_card.dart';
import 'transfer_card.dart';
import '../../app/globals.dart';
import '../../app/nav.dart' show canReplyPrivately, replyPrivately;
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../state/calls.dart' show startCall;
import '../calls/pre_join.dart' show openPreJoin;
import '../../state/actions.dart';
import '../../state/store.dart';
import '../../state/stories.dart' show stories;
import '../../state/translate.dart';
import '../../theme/app_theme.dart';
import '../../theme/oklch.dart';
import '../../theme/tokens.dart';
import '../../util/format.dart';
import '../../util/mentions.dart' show everyoneId, shownMentions;
import '../../util/rich_text.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/dialogs.dart';
import '../../widgets/emoji_data.dart';
import '../../widgets/emoji_picker.dart';
import '../../widgets/official_badge.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';
import '../chats/chat_list.dart';
import '../groups/invite_pages.dart';
import '../stories/story_view.dart' show openQuotedStory;
import 'assistant.dart';
import 'attachments.dart';
import 'spoiler.dart' show SpoilerMark;
import 'location.dart';
import 'live_location.dart' show LiveLocationMapNote, LiveLocationStatus;
import 'mention_profile.dart';
import 'message_dialogs.dart';
import 'message_list.dart';
import 'reply_swipe.dart';
import 'share_contacts.dart';
import 'video_note.dart';
import 'view_once_bubble.dart';
import 'voice.dart';
import 'translate.dart';
import 'voice_text.dart';

/// Colors of a bubble depending on its direction. A virtual assistant's reply ([assistant]) has
/// its own background in both directions and otherwise the colors of an incoming bubble.
class BubbleColors {
  BubbleColors(ChatTokens t, bool out, {bool assistant = false}) : this._(t, out && !assistant, assistant);

  BubbleColors._(ChatTokens t, bool out, bool assistant)
      : bg = assistant ? t.ai : out ? t.bubbleOut : t.bubbleIn,
        gradient = out ? t.bubbleOutGradient : null,
        fg = out ? t.bubbleOutFg : t.bubbleInFg,
        meta = out ? t.outMeta : t.inMeta,
        replyBg = out ? t.replyOut : t.replyIn,
        replyBar = out ? t.replyBarOut : t.accentText,
        link = out ? t.linkOut : t.accentText,
        playBg = out ? t.playBgOut : t.accent,
        playFg = out ? t.playFgOut : t.onAccent,
        waveOn = out ? t.waveOnOut : t.accent,
        waveOff = out ? t.waveOffOut : t.faint,
        tickRead = out ? t.tick : t.accentText;

  final Color bg, fg, meta, replyBg, replyBar, link, playBg, playFg, waveOn, waveOff, tickRead;
  final Gradient? gradient;
}

/// Quoted message inside a bubble (or above the composer).
class QuoteBlock extends StatelessWidget {
  const QuoteBlock({super.key, required this.q, this.onTap, required this.bg, required this.bar, this.margin = const EdgeInsets.only(bottom: 7)});

  final QuotedMessage q;
  final VoidCallback? onTap;
  final Color bg;
  final Color bar;
  final EdgeInsetsGeometry margin;

  @override
  Widget build(BuildContext context) {
    final lang = context.lang;
    final you = q.senderName == 'You';
    // Without formatting markers, and never the text of a spoiler.
    final plain = (q.text?.isNotEmpty ?? false) ? plainText(q.text!) : '';
    final gone = q.missing
        ? context.t('message.quoteMissing')
        : q.deleted
            ? context.t('message.deleted')
            : null;
    final text = gone ?? (plain.isNotEmpty ? plain : kindLabel(q.kind, lang, note: q.note));
    final thumb = thumbBytes(q.thumbnail);
    return GestureDetector(
      onTap: onTap,
      child: Container(
        margin: margin,
        padding: const EdgeInsets.fromLTRB(10, 7, 10, 7),
        decoration: BoxDecoration(
          color: bg,
          borderRadius: BorderRadius.circular(9),
          border: Border(left: BorderSide(color: bar, width: 3)),
        ),
        child: Row(children: [
          Expanded(
            child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              // Reply privately: where the quoted message was written (only while we are in that group).
              if (q.groupName != null)
                Opacity(
                  opacity: .75,
                  child: Text(
                    context.t(you ? 'message.privateReplyYours' : 'message.privateReplyTo', args: {'group': q.groupName!}),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: ts(11.5),
                  ),
                ),
              // No author: a private quote of a message that is not on this device.
              if (you || q.senderName.isNotEmpty)
                Text(you ? context.t('common.you') : q.senderName, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, weight: 700, color: bar)),
              Opacity(opacity: .82, child: Text(text, maxLines: 2, overflow: TextOverflow.ellipsis, style: ts(13, height: 1.35, fontStyle: gone == null ? null : FontStyle.italic))),
            ]),
          ),
          if (q.spoiler) ...[
            const SizedBox(width: 8),
            ClipRRect(borderRadius: BorderRadius.circular(6), child: const SpoilerMark(size: 40)),
          ] else if (thumb != null) ...[
            const SizedBox(width: 8),
            ClipRRect(borderRadius: BorderRadius.circular(6), child: SafeMemoryImage(thumb, width: 40, height: 40, fit: BoxFit.cover, cacheWidth: 120)),
          ],
        ]),
      ),
    );
  }
}

/// The story a message answers, above its text; a tap opens it while it lasts.
class StoryQuoteBlock extends StatelessWidget {
  const StoryQuoteBlock({super.key, required this.story, required this.bg, required this.bar, this.enabled = true});

  final QuotedStory story;
  final Color bg;
  final Color bar;
  final bool enabled;

  @override
  Widget build(BuildContext context) => Opacity(
        opacity: story.available ? 1 : .6,
        child: QuoteBlock(
          q: QuotedMessage(
            id: story.storyId,
            senderName: context.t('mobile.story.one'),
            kind: switch (story.kind) { 'photo' => 'image', 'video' => 'video', _ => 'text' },
            // While the story is here; the message itself carries no picture of it.
            thumbnail: story.available ? stories.feed.value.post(story.storyId)?.thumbnail : null,
            text: story.available ? story.text : context.t('mobile.story.gone'),
          ),
          bg: bg,
          bar: bar,
          onTap: enabled && story.available ? () => unawaited(openQuotedStory(context, story.storyId)) : null,
        ),
      );
}

/// A tap on a quote: goes to the original, or says that it is gone.
void _openQuoted(QuotedMessage q) {
  if (q.missing) return showToast(tr('message.quoteMissing'));
  store.set((d) => d.copyWith(highlightId: q.id));
}

class _Meta extends StatelessWidget {
  const _Meta({required this.m, required this.c, this.overlay = false});
  final Message m;
  final BubbleColors c;
  final bool overlay;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final failed = m.outgoing && m.status == 'failed';
    final color = overlay ? Colors.white : c.meta;
    final row = Row(mainAxisSize: MainAxisSize.min, children: [
      if (m.nearby) ...[AppIcon('bluetooth', size: 12, color: color, semanticLabel: context.t('mobile.call.bluetooth')), const SizedBox(width: 4)],
      if (m.starred) ...[AppIcon('star', size: 12, color: color, semanticLabel: context.t('star.starred')), const SizedBox(width: 4)],
      if (m.pinnedUntil != null) ...[AppIcon('pin', size: 12, color: color, semanticLabel: context.t('pin.pinned')), const SizedBox(width: 4)],
      if (m.silent && !m.deleted) ...[AppIcon('mute', size: 12, color: color, semanticLabel: context.t('mobile.silent.sent')), const SizedBox(width: 4)],
      if (m.expiresAt != null) ...[AppIcon('clock', size: 12, color: color), const SizedBox(width: 4)],
      if (m.editedAt != null && !m.deleted) ...[Text(context.t('message.edited'), style: ts(11.5, color: color)), const SizedBox(width: 4)],
      Text(formatTime(m.sentAt, context.lang), style: ts(11.5, color: color)),
      if (m.outgoing && !m.deleted && !failed) ...[
        const SizedBox(width: 4),
        StatusTicks(status: m.status, size: 15, color: color, readColor: overlay ? Colors.white : c.tickRead),
      ],
      if (failed) ...[const SizedBox(width: 4), Text('· ${context.t('status.failed')}', style: ts(11.5, weight: 600, color: t.danger))],
    ]);
    if (!overlay) return row;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(color: const Color.fromRGBO(0, 0, 0, .45), borderRadius: BorderRadius.circular(999)),
      child: row,
    );
  }
}

/// Message text with formatting, @mentions, links and ||spoilers|| (hidden until tapped): in a
/// bubble, and wherever else a message's text is shown in full (a photo's caption in the
/// viewer, the edit history).
class RichMessageText extends StatefulWidget {
  const RichMessageText({super.key, required this.text, required this.style, required this.link, this.mentions = const [], this.mentionChat, required this.codeBg, this.textAlign, this.selectable = false});
  final String text;
  final TextStyle style;
  final Color link;
  final List<Mention> mentions;

  /// The chat the text is from: a tap on a mention opens that person's profile. Null: it does not.
  final String? mentionChat;
  final Color codeBg;
  final TextAlign? textAlign;

  /// With the system's selection handles and menu ("Select text"). A hidden spoiler is not part
  /// of the text drawn, so it cannot be selected or copied before it is revealed.
  final bool selectable;

  @override
  State<RichMessageText> createState() => _RichMessageTextState();
}

/// A web address in a text was tapped: the browser opens it, except our own invite links.
/// One that is no valid address, or that nothing on the phone opens, does nothing.
void openTextLink(BuildContext context, String href) {
  if (isInviteLink(href)) return openJoinLink(context, href);
  final uri = Uri.tryParse(href);
  if (uri == null) return;
  unawaited(launchUrl(uri, mode: LaunchMode.externalApplication).catchError((Object e) {
    debugPrint('cannot open a link: $e');
    return false;
  }));
}

/// Message text with formatting, @mentions and links (see util/rich_text.dart).
class _RichMessageTextState extends State<RichMessageText> {
  final _recognizers = <TapGestureRecognizer>[];

  /// Spoilers revealed by a tap (by their order in the message), for as long as the bubble is
  /// shown; never remembered.
  final _revealed = <int>{};
  int _spoilers = 0;

  @override
  void didUpdateWidget(RichMessageText old) {
    super.didUpdateWidget(old);
    if (old.text != widget.text) _revealed.clear();
  }

  /// A hidden spoiler: a patch of blocks instead of its text (the text itself is not drawn, so
  /// colored emoji and links cannot show through); a tap reveals it.
  InlineSpan _hiddenSpoiler(List<Seg> children, int index) {
    String flat(List<Seg> segs) => segs.map((g) => g.isContainer ? flat(g.children) : g.text).join();
    final patch = flat(children).replaceAll(RegExp(r'\S', unicode: true), '█');
    // Spoilers inside it keep their numbers, whether this one is open or not.
    int nested(List<Seg> segs) => segs.fold(0, (n, g) => n + (g.kind == SegKind.spoiler ? 1 : 0) + (g.isContainer ? nested(g.children) : 0));
    _spoilers += nested(children);
    final ink = widget.style.color ?? const Color(0xFF808080);
    return TextSpan(
      text: patch,
      semanticsLabel: context.t('message.showSpoiler'),
      style: TextStyle(color: ink.withValues(alpha: .28), letterSpacing: -1),
      recognizer: (TapGestureRecognizer()..onTap = () => setState(() => _revealed.add(index))).also(_recognizers.add),
    );
  }

  @override
  void dispose() {
    for (final r in _recognizers) {
      r.dispose();
    }
    super.dispose();
  }

  List<InlineSpan> _spans(List<Seg> segs, String? me) => [
        for (final g in segs)
          switch (g.kind) {
            SegKind.text => TextSpan(text: g.text),
            SegKind.link => TextSpan(
                text: g.text,
                style: TextStyle(color: widget.link, decoration: TextDecoration.underline, decorationColor: widget.link),
                recognizer: (TapGestureRecognizer()
                      ..onTap = () => openTextLink(context, g.href!))
                    .also(_recognizers.add),
              ),
            SegKind.mention => TextSpan(
                text: g.text,
                style: TextStyle(
                  color: widget.link,
                  fontWeight: FontWeight.w600,
                  fontVariations: const [FontVariation.weight(600)],
                  backgroundColor: g.accountId == me || g.accountId == everyoneId ? widget.link.withValues(alpha: .14) : null,
                ),
                recognizer: widget.mentionChat == null || g.accountId == everyoneId
                    ? null
                    : (TapGestureRecognizer()..onTap = () => openMentionProfile(context, widget.mentionChat!, g.accountId!)).also(_recognizers.add),
              ),
            SegKind.code || SegKind.pre => TextSpan(
                text: g.text,
                style: TextStyle(fontFamily: kMonoFont, fontSize: (widget.style.fontSize ?? 15) - 1.5, backgroundColor: widget.codeBg),
              ),
            SegKind.bold => TextSpan(
                style: const TextStyle(fontWeight: FontWeight.w700, fontVariations: [FontVariation.weight(700)]),
                children: _spans(g.children, me),
              ),
            SegKind.italic => TextSpan(style: const TextStyle(fontStyle: FontStyle.italic), children: _spans(g.children, me)),
            SegKind.strike => TextSpan(
                style: TextStyle(decoration: TextDecoration.lineThrough, decorationColor: widget.style.color),
                children: _spans(g.children, me),
              ),
            SegKind.spoiler => switch (_spoilers++) {
                final i when _revealed.contains(i) => TextSpan(children: _spans(g.children, me)),
                final i => _hiddenSpoiler(g.children, i),
              },
          },
      ];

  @override
  Widget build(BuildContext context) {
    for (final r in _recognizers) {
      r.dispose();
    }
    _recognizers.clear();
    _spoilers = 0;
    final segs = parseRich(widget.text, widget.mentions);
    if (widget.selectable) {
      final me = appData.appState?.account?.accountId;
      return SelectableText.rich(TextSpan(children: _spans(segs, me)), style: widget.style, textAlign: widget.textAlign);
    }
    if (segs.length == 1 && segs.first.kind == SegKind.text) return Text(widget.text, style: widget.style, textAlign: widget.textAlign);
    final me = appData.appState?.account?.accountId;
    return Text.rich(TextSpan(children: _spans(segs, me)), style: widget.style, textAlign: widget.textAlign);
  }
}

extension _Also<T> on T {
  T also(void Function(T) f) {
    f(this);
    return this;
  }
}

class MessageRow extends ConsumerWidget {
  const MessageRow({
    super.key,
    required this.id,
    required this.first,
    required this.group,
    required this.selecting,
    required this.selected,
    required this.highlighted,
  });

  final String id;

  /// First message of a run from the same sender (larger gap, shows the sender name).
  final bool first;
  final bool group;
  final bool selecting;
  final bool selected;
  final bool highlighted;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final m = ref.watch(storeProvider.select((s) => s.messages[id]));
    // Votes on polls go out like messages: not where we cannot write.
    final canVote = ref.watch(storeProvider.select((s) {
      final conv = m == null ? null : s.conversations[m.conversationId];
      if (conv == null || conv.kind != 'group') return true;
      return !conv.left && (!(s.groups[conv.id]?.settings.onlyAdminsSend ?? false) || conv.isAdmin);
    }));
    if (m == null) return const SizedBox.shrink();
    final t = context.tk;
    if (m.kind == 'system' && m.system?.type == 'group_call') {
      // Group call history: tap to call the group.
      return Padding(
        padding: const EdgeInsets.only(top: 10, bottom: 6),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () => openPreJoin(m.conversationId),
          child: SysNote(icon: 'users', text: systemText(m.system!, context.lang)),
        ),
      );
    }
    if (m.kind == 'system' && m.system?.type == 'file_transfer') return TransferCard(message: m);
    if (m.kind == 'system' && m.system?.type == 'call') {
      // Call history: tap to call back.
      return Padding(
        padding: const EdgeInsets.only(top: 10, bottom: 6),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: () => unawaited(startCall(m.conversationId)),
          child: SysNote(icon: 'phone', text: systemText(m.system!, context.lang)),
        ),
      );
    }
    if (m.kind == 'system' && m.system != null) {
      final note = assistantEventNote(context, m.system!);
      if (note != null) return note;
      final text = systemText(m.system!, context.lang);
      // An event this version does not know: nothing rather than an empty note.
      if (text.isEmpty) return const SizedBox.shrink();
      // "Ana pinned a message": tap to go to it.
      final pinned = m.system!.type == 'message_pinned' ? m.system!.value : null;
      if (pinned != null && pinned.isNotEmpty) {
        return Padding(
          padding: const EdgeInsets.only(top: 10, bottom: 6),
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () => store.set((d) => d.copyWith(highlightId: pinned)),
            child: SysNote(icon: 'pin', text: text),
          ),
        );
      }
      return Padding(
        padding: const EdgeInsets.only(top: 10, bottom: 6),
        child: SysNote(
          icon: m.system!.type == 'disappearing_changed'
              ? 'clock'
              : m.system!.type == 'screen_captured' || m.system!.type == 'screenshot_notices_changed'
                  ? 'camera'
                  : 'lock',
          text: text,
        ),
      );
    }
    // A virtual assistant's introduction: a note in our language instead of its body.
    if (m.isAssistantNotice && !m.deleted) return AssistantNoticeNote(m: m);
    final out = m.outgoing;
    final ai = m.isAssistantReply && !m.deleted;
    final c = BubbleColors(t, out, assistant: ai);
    // View-once media is never shown inline (view_once_bubble.dart).
    final viewOnce = m.isViewOnce && !m.deleted;
    // Media erased by the retention period: one placeholder, no media and no actions.
    final expired = viewOnce ? const <Attachment>[] : m.attachments.where((a) => a.isExpired).toList();
    final live = viewOnce ? const <Attachment>[] : m.attachments.where((a) => !a.isExpired).toList();
    // A video message: a circle on the chat itself, without a bubble (video_note.dart).
    final note = !m.deleted && m.isVideoNote && live.isNotEmpty && live.first.isVideo ? live.first : null;
    final bare = note != null && live.length == 1 && (m.text?.isEmpty ?? true) && m.buttons.isEmpty;
    final images = live.where((a) => a.isImage).toList();
    final videos = live.where((a) => a.isVideo && a != note).toList();
    final voice = m.kind == 'voice' && live.isNotEmpty ? live.first : null;
    final files = live.where((a) => !a.isImage && !a.isVideo && a != voice).toList();
    final emojiOnly = m.kind == 'text' && !m.deleted && m.replyTo == null && m.story == null && (m.text?.isNotEmpty ?? false) && isEmojiOnly(m.text!);
    final media = !m.deleted && (images.isNotEmpty || videos.isNotEmpty || note != null || m.kind == 'location');
    final showName = group && !out && first;
    final overlayMeta = media && (m.text?.isEmpty ?? true) && m.kind != 'location';
    final hasReactions = !m.deleted && m.reactions.isNotEmpty;
    final innerPad = media ? const EdgeInsets.symmetric(horizontal: 8) : EdgeInsets.zero;

    final children = <Widget>[];
    if (showName) {
      // Group senders who are our contacts carry their official badge here too: a member who
      // only names themselves "Support" gets none.
      final senderOfficial = ref.watch(storeProvider.select((s) => s.contacts[m.senderAccountId]?.official));
      // The member label: the group's current list when loaded (labels change), else the one
      // that came with the message.
      final liveLabel = ref.watch(storeProvider.select((s) {
        final g = s.groups[m.conversationId];
        if (g == null) return (false, null);
        for (final x in g.members) {
          if (x.accountId == m.senderAccountId) return (true, x.label);
        }
        return (false, null);
      }));
      final senderLabel = liveLabel.$1 ? liveLabel.$2 : m.senderLabel;
      children.add(Padding(
        padding: innerPad.add(const EdgeInsets.only(bottom: 3)),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          Flexible(child: Text(m.senderName, style: ts(13, weight: 700, color: nameColor(hueFor(m.senderAccountId), dark: t.dark)))),
          OfficialBadge(senderOfficial, size: 13, gap: 4),
          if (senderLabel != null && senderLabel.isNotEmpty) ...[const SizedBox(width: 6), Flexible(child: MemberLabelChip(senderLabel))],
        ]),
      ));
    }
    if (m.forwarded && !m.deleted) {
      children.add(Padding(
        padding: innerPad.add(const EdgeInsets.only(bottom: 5)),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          AppIcon('forward', size: 13, color: c.meta),
          const SizedBox(width: 5),
          Text(context.t('message.forwarded'), style: ts(12.5, color: c.meta, fontStyle: FontStyle.italic)),
        ]),
      ));
    }
    if (m.deleted) {
      children.add(Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon('ban', size: 15, color: c.meta),
        const SizedBox(width: 6),
        Flexible(
          child: Text(
            m.deletedBy == null
                ? context.t(out ? 'message.deletedByYou' : 'message.deleted')
                : m.deletedBy == 'You'
                    ? context.t('message.deletedByYouAsAdmin')
                    : context.t('message.deletedByAdmin', args: {'name': m.deletedBy}),
            style: ts(14.5, color: c.meta, fontStyle: FontStyle.italic),
          ),
        ),
      ]));
      children.add(Align(alignment: Alignment.centerRight, child: _Meta(m: m, c: c)));
    } else {
      if (m.replyTo != null) {
        children.add(QuoteBlock(
          q: m.replyTo!,
          bg: c.replyBg,
          bar: c.replyBar,
          onTap: selecting || m.replyTo!.groupId != null ? null : () => _openQuoted(m.replyTo!),
        ));
      }
      if (m.story != null) children.add(StoryQuoteBlock(story: m.story!, bg: c.replyBg, bar: c.replyBar, enabled: !selecting));
      if (viewOnce) children.add(ViewOnceBody(m: m, fg: c.fg, meta: c.meta, accent: t.accent, enabled: !selecting));
      if (note != null) {
        // Who wrote it and what it answers keep a bubble of their own above the circle.
        if (bare && children.isNotEmpty) {
          final head = [...children];
          children
            ..clear()
            ..add(Container(
              width: noteCircleSize(context),
              margin: const EdgeInsets.only(bottom: 6),
              padding: const EdgeInsets.fromLTRB(4, 6, 4, 1),
              decoration: BoxDecoration(color: c.gradient == null ? c.bg : null, gradient: c.gradient, borderRadius: BorderRadius.circular(t.rBubble), boxShadow: t.bubbleShadow),
              child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: head),
            ));
        }
        children.add(VideoNoteBubble(key: ValueKey(note.id), message: m, a: note));
      }
      if (images.isNotEmpty) children.add(ImageGrid(message: m, attachments: images));
      for (final a in videos) {
        children.add(Padding(padding: const EdgeInsets.only(bottom: 2), child: VideoAttachment(message: m, a: a)));
      }
      if (voice != null) {
        children.add(VoicePlayer(message: m, a: voice, playBg: c.playBg, playFg: c.playFg, waveOn: c.waveOn, waveOff: c.waveOff, meta: c.meta, trailing: TranscribeOffer(message: m, a: voice, c: c, enabled: !selecting)));
        children.add(TranscriptSection(key: ValueKey('transcript-of-${m.id}'), message: m, a: voice, c: c, enabled: !selecting));
      }
      for (final a in files) {
        children.add(FileCard(message: m, a: a, metaColor: c.meta, iconBg: c.replyBg));
      }
      if (expired.isNotEmpty) children.add(ExpiredMediaCard(attachments: expired, voice: m.kind == 'voice', metaColor: c.meta));
      for (final a in m.attachments.where((a) => a.backfill != null && a.localPath == null)) {
        children.add(BackfillNote(message: m, a: a, metaColor: c.meta));
      }
      if (m.kind == 'location' && (m.location != null || m.liveLocation != null)) children.add(_LocationBody(m: m, c: c));
      if (m.contacts.isNotEmpty) {
        children.add(Padding(
          padding: const EdgeInsets.symmetric(horizontal: 4),
          child: ContactCards(messageId: m.id, contacts: m.contacts, fg: c.fg, meta: c.meta, link: c.link),
        ));
      }
      if (m.prompt != null) {
        children.add(ConstrainedBox(
          constraints: const BoxConstraints(minWidth: 230),
          child: PromptCard(message: m, fg: c.fg, meta: c.meta, enabled: !selecting),
        ));
      } else if (m.poll != null) {
        children.add(ConstrainedBox(
          constraints: const BoxConstraints(minWidth: 240),
          child: PollCard(message: m, fg: c.fg, meta: c.meta, enabled: !selecting, canVote: canVote),
        ));
      } else if (m.text?.isNotEmpty ?? false) {
        children.add(Padding(
          padding: innerPad.add(EdgeInsets.only(top: media ? 7 : 0)),
          child: ShownText(
            message: m,
            builder: (text, mentions) => RichMessageText(
              text: text,
              mentions: mentions,
              mentionChat: selecting ? null : m.conversationId,
              codeBg: c.replyBg,
              link: c.link,
              style: emojiOnly ? const TextStyle(fontSize: 42, height: 1.15) : ts(15, color: c.fg, height: 1.42),
            ),
          ),
        ));
      }
      if (!overlayMeta) {
        children.add(TranslateLine(
          message: m.kind == 'voice' ? null : m,
          c: c,
          enabled: !selecting,
          padding: innerPad.add(const EdgeInsets.only(top: 1)),
          time: emojiOnly
              ? Container(
                  padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
                  decoration: BoxDecoration(color: t.pane, borderRadius: BorderRadius.circular(999), border: Border.all(color: t.line)),
                  child: _Meta(m: m, c: BubbleColors(t, false)),
                )
              : _Meta(m: m, c: c),
        ));
      }
      if (m.buttons.isNotEmpty) children.add(BotButtons(message: m, enabled: !selecting));
    }

    Widget bubble = Container(
      padding: bare ? EdgeInsets.zero : emojiOnly ? const EdgeInsets.symmetric(horizontal: 2) : media ? const EdgeInsets.fromLTRB(4, 4, 4, 6) : const EdgeInsets.fromLTRB(12, 8, 12, 6),
      decoration: bare
          ? (highlighted ? BoxDecoration(borderRadius: BorderRadius.circular(noteCircleSize(context) / 2), color: t.accent.withValues(alpha: .35)) : null)
          : emojiOnly
          ? null
          : BoxDecoration(
              color: c.gradient == null ? c.bg : null,
              gradient: c.gradient,
              borderRadius: BorderRadius.circular(t.rBubble),
              boxShadow: highlighted
                  ? [BoxShadow(color: t.accent.withValues(alpha: .35), spreadRadius: 4)]
                  : ai
                      ? [BoxShadow(color: t.aiSoft, spreadRadius: 1)]
                      : t.bubbleShadow,
            ),
      child: DefaultTextStyle.merge(
        style: TextStyle(color: c.fg),
        child: IconTheme.merge(
          data: IconThemeData(color: c.fg),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min, children: children),
        ),
      ),
    );
    if (overlayMeta) {
      bubble = Stack(children: [bubble, Positioned(right: bare ? 0 : 10, bottom: bare ? 4 : 12, child: _Meta(m: m, c: c, overlay: true))]);
    }
    if (hasReactions) {
      bubble = Stack(clipBehavior: Clip.none, children: [
        bubble,
        Positioned(right: 12, bottom: -14, child: _ReactionsPill(m: m)),
      ]);
    }

    final reason = out ? _statusReason(context, ref, m) : null;
    final retry = m.status == 'failed' && out && m.statusReason != 'account_gone'
        ? GestureDetector(
            onTap: () => retryMessage(m),
            child: Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Row(mainAxisSize: MainAxisSize.min, children: [
                AppIcon('alert', size: 13, color: t.danger),
                const SizedBox(width: 4),
                Text(context.t('message.notSent'), style: ts(12, color: t.danger)),
              ]),
            ),
          )
        : null;

    return LayoutBuilder(builder: (context, cons) {
      final maxW = cons.maxWidth * .84 - (selecting ? 36 : 0);
      final content = ConstrainedBox(
        constraints: BoxConstraints(maxWidth: maxW),
        child: Column(
          crossAxisAlignment: out ? CrossAxisAlignment.end : CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [if (ai && first) const AssistantLabel(), bubble, ?reason, ?retry],
        ),
      );
      return ReplySwipe(
        // The same messages as "Reply" in the menu: a view-once one is never quoted.
        enabled: !selecting && !m.deleted && !m.isViewOnce,
        onReply: () => store.setComposing(m.conversationId, replyTo: m, editing: null),
        child: GestureDetector(
          behavior: HitTestBehavior.opaque,
          onTap: selecting ? () => toggleSelect(m.conversationId, m.id) : null,
          onLongPress: selecting
              ? null
              : () {
                  HapticFeedback.selectionClick();
                  showMessageActions(context, m);
                },
          child: Container(
            margin: EdgeInsets.only(top: first ? 10 : 3, bottom: hasReactions ? 16 : 0),
            decoration: selected
                ? BoxDecoration(color: t.accent.withValues(alpha: .12), borderRadius: BorderRadius.circular(10))
                : null,
            child: Row(children: [
              if (selecting) ...[CheckBox(on: selected, round: true), const SizedBox(width: 14)],
              Expanded(child: Align(alignment: out ? Alignment.centerRight : Alignment.centerLeft, child: content)),
            ]),
          ),
        ),
      );
    });
  }
}

class _LocationBody extends StatefulWidget {
  const _LocationBody({required this.m, required this.c});
  final Message m;
  final BubbleColors c;

  @override
  State<_LocationBody> createState() => _LocationBodyState();
}

class _LocationBodyState extends State<_LocationBody> {
  // Map tiles come through our server, which would learn the area (not the account): only
  // load them when asked. A live location's map follows the position once shown.
  bool _showMap = false;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final m = widget.m;
    final c = widget.c;
    final loc = m.location;
    final live = m.liveLocation;
    return SizedBox(
      width: 290,
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
        if (loc != null || (live?.running ?? false))
          ClipRRect(
            borderRadius: BorderRadius.circular((t.rBubble - 5).clamp(4, 40)),
            child: SizedBox(
              height: 132,
              child: loc == null
                  ? LiveLocationMapNote(context.t('location.liveWaiting'))
                  : _showMap
                      ? IgnorePointer(child: LocationMap(lat: loc.lat, lng: loc.lng))
                      : Material(
                          color: t.mapBg,
                          child: InkWell(
                            onTap: () => setState(() => _showMap = true),
                            child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                              AppIcon('mappin', size: 22, color: t.muted),
                              const SizedBox(height: 6),
                              Text(context.t('location.showMap'), style: ts(13, weight: 600, color: t.muted)),
                            ]),
                          ),
                        ),
            ),
          ),
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 10, 8, 2),
          child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
            if (live != null)
              LiveLocationStatus(m: m, fg: c.fg, meta: c.meta, link: c.link)
            else if (loc != null) ...[
              Text((loc.name?.isNotEmpty ?? false) ? loc.name! : context.t('kinds.location'), style: ts(14.5, weight: 700, color: c.fg)),
              const SizedBox(height: 2),
              Text(
                (loc.address?.isNotEmpty ?? false) ? loc.address! : '${loc.lat.toStringAsFixed(5)}, ${loc.lng.toStringAsFixed(5)}',
                style: ts(12.5, color: c.meta),
              ),
            ],
            if (loc != null) ...[
              const SizedBox(height: 10),
              // Opens OpenStreetMap.org (or the phone's maps app): that one learns the place.
              GestureDetector(
                onTap: () => launchUrl(Uri.parse(mapsUrl(loc.lat, loc.lng)), mode: LaunchMode.externalApplication),
                child: Row(mainAxisSize: MainAxisSize.min, children: [
                  AppIcon('external', size: 15, color: c.link),
                  const SizedBox(width: 6),
                  Text(context.t('location.openInMaps'), style: ts(13.5, weight: 700, color: c.link)),
                ]),
              ),
            ],
          ]),
        ),
      ]),
    );
  }
}

/// Reaction pill hanging off the bottom right corner of the bubble ("👍 2").
/// Why an outgoing message is waiting (neutral: the recipient has no connected device) or failed
/// for good (the account was deleted; no retry).
Widget? _statusReason(BuildContext context, WidgetRef ref, Message m) {
  final t = context.tk;
  final (String icon, String text, Color color) row;
  if (m.status == 'pending' && m.statusReason == 'no_devices') {
    final name = ref.watch(storeProvider.select((s) => s.conversations[m.conversationId]?.title)) ?? '';
    row = ('clock', context.t('message.noDevices', args: {'name': name.isEmpty ? context.t('message.recipient') : name}), t.muted);
  } else if (m.status == 'failed' && m.statusReason == 'account_gone') {
    row = ('alert', context.t('message.accountGone'), t.danger);
  } else {
    return null;
  }
  return Padding(
    padding: const EdgeInsets.only(top: 4),
    child: Row(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
      Padding(padding: const EdgeInsets.only(top: 1), child: AppIcon(row.$1, size: 13, color: row.$3)),
      const SizedBox(width: 4),
      Flexible(child: Text(row.$2, style: ts(12, color: row.$3, height: 1.35))),
    ]),
  );
}

class _ReactionsPill extends StatelessWidget {
  const _ReactionsPill({required this.m});
  final Message m;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final emojis = <String>{for (final r in m.reactions) r.emoji};
    final mine = m.reactions.any((r) => r.isMe);
    return GestureDetector(
      onTap: () => _showReactions(context, m),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
        decoration: BoxDecoration(
          color: t.pane,
          borderRadius: BorderRadius.circular(999),
          border: Border.all(color: mine ? t.accent : t.line),
          boxShadow: const [BoxShadow(color: Color.fromRGBO(0, 0, 0, .06), blurRadius: 6, offset: Offset(0, 2))],
        ),
        child: Text('${emojis.join()}${m.reactions.length > 1 ? ' ${m.reactions.length}' : ''}', style: ts(12.5, color: t.ink)),
      ),
    );
  }
}

void _showReactions(BuildContext context, Message m) {
  showModalBottomSheet<void>(
    context: context,
    builder: (ctx) {
      final t = ctx.tk;
      return SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 14, 12, 12),
          child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.stretch, children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
              child: Text(ctx.t('message.reactions'), style: ts(13, weight: 600, color: t.muted)),
            ),
            for (final r in m.reactions)
              Tap(
                onTap: r.isMe
                    ? () {
                        Navigator.of(ctx).pop();
                        react(m, null);
                      }
                    : null,
                radius: BorderRadius.circular(12),
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 8),
                child: Row(children: [
                  Avatar(name: r.senderName, seed: r.accountId, size: 36),
                  const SizedBox(width: 12),
                  Expanded(
                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                      Text(r.isMe ? ctx.t('common.you') : r.senderName, style: ts(14.5, weight: 600, color: t.ink)),
                      if (r.isMe) Text(ctx.t('message.tapToRemove'), style: ts(12, color: t.muted)),
                    ]),
                  ),
                  Text(r.emoji, style: const TextStyle(fontSize: 22)),
                ]),
              ),
          ]),
        ),
      );
    },
  );
}

bool _canEdit(Message m) =>
    m.outgoing && !m.deleted && !m.isViewOnce && m.poll == null && m.prompt == null && m.kind != 'system' && m.kind != 'voice' && !m.isVideoNote && m.kind != 'location' && m.status != 'failed';

/// Long-press sheet: quick reactions + message actions.
void showMessageActions(BuildContext context, Message m) {
  final t = context.tk;
  // View-once media is never copied, forwarded, saved or shared.
  // Media erased by the retention period: nothing to forward or save (the core refuses too).
  final mediaExpired = m.attachments.any((a) => a.isExpired);
  final saveable = m.isViewOnce || mediaExpired ? null : m.attachments.where((a) => a.localPath != null).firstOrNull;
  final mine = m.reactions.where((r) => r.isMe).firstOrNull?.emoji;
  final header = m.deleted
      ? null
      : Builder(
          builder: (ctx) => Container(
            padding: const EdgeInsets.all(4),
            decoration: BoxDecoration(color: t.sunk, borderRadius: BorderRadius.circular(999)),
            child: Row(mainAxisAlignment: MainAxisAlignment.spaceAround, children: [
              for (final e in kQuickReactions)
                GestureDetector(
                  onTap: () {
                    Navigator.of(ctx).pop();
                    react(m, mine == e ? null : e);
                  },
                  child: Container(
                    width: 42,
                    height: 42,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(shape: BoxShape.circle, color: mine == e ? t.accentSoft : Colors.transparent),
                    child: Text(e, style: const TextStyle(fontSize: 24)),
                  ),
                ),
              GestureDetector(
                onTap: () async {
                  Navigator.of(ctx).pop();
                  final e = await pickEmoji(context);
                  if (e != null) await react(m, e);
                },
                child: Container(
                  width: 42,
                  height: 42,
                  alignment: Alignment.center,
                  decoration: BoxDecoration(shape: BoxShape.circle, color: t.pane),
                  child: AppIcon('plus', size: 18, color: t.muted, semanticLabel: ctx.t('message.moreReactions')),
                ),
              ),
            ]),
          ),
        );
  showActionSheet(context, header: header, actions: [
    SheetAction(label: context.t('message.retry'), icon: 'refresh', hidden: m.status != 'failed', onTap: () => retryMessage(m)),
    SheetAction(
      label: context.t('message.reply'),
      icon: 'reply',
      // A view-once message is never quoted (the core refuses it).
      hidden: m.deleted || m.isViewOnce,
      onTap: () => store.setComposing(m.conversationId, replyTo: m, editing: null),
    ),
    SheetAction(
      label: context.t('message.replyPrivately'),
      icon: 'lock',
      // Someone else's group message, answered in the direct chat with them.
      hidden: !canReplyPrivately(m, appData.conversations[m.conversationId]),
      onTap: () => unawaited(replyPrivately(m)),
    ),
    SheetAction(
      label: context.t('message.copy'),
      icon: 'copy',
      hidden: m.deleted || m.isViewOnce || (m.text?.isEmpty ?? true),
      onTap: () async {
        await Clipboard.setData(ClipboardData(text: translation.shownOf(m)?.text ?? m.text ?? ''));
        notifyOk(tr('common.copied'));
      },
    ),
    SheetAction(
      label: context.t('mobile.selectText'),
      icon: 'edit',
      hidden: m.deleted || m.isViewOnce || (m.text?.isEmpty ?? true),
      onTap: () => unawaited(showSelectText(context, m)),
    ),
    SheetAction(
      label: context.t(translation.shownOf(m) != null ? 'mobile.mt.original' : 'mobile.mt.do'),
      icon: 'translate',
      hidden: translation.shownOf(m) == null && !translation.canAsk(m),
      onTap: () {
        final text = Translatable.of(m);
        // What failed for a picked language is asked for in the default one here.
        if (text != null) unawaited(translation.of(text)?.state == TranslationState.failed ? translation.ask(text) : translation.toggle(text));
      },
    ),
    SheetAction(
      label: context.t('mobile.mt.into'),
      icon: 'translate',
      // Also where there is no button: the message may be in a language the user reads.
      hidden: !translation.canPick(m),
      onTap: () {
        final text = Translatable.of(m);
        if (text != null) unawaited(pickForMessage(context, text));
      },
    ),
    SheetAction(label: context.t('message.forward'), icon: 'forward', hidden: m.deleted || m.isViewOnce || mediaExpired, onTap: () => showForwardSheet(context, [m.id])),
    SheetAction(
      label: context.t('message.edit'),
      icon: 'edit',
      hidden: !_canEdit(m),
      onTap: () => store.setComposing(m.conversationId, editing: m, replyTo: null),
    ),
    SheetAction(
      label: context.t('message.editHistory'),
      icon: 'clock',
      hidden: m.deleted || m.editedAt == null,
      onTap: () => showEditHistory(context, m.id),
    ),
    SheetAction(
      label: context.t('mobile.saveTo'),
      icon: 'download',
      hidden: m.deleted || saveable == null,
      onTap: () => saveAttachment(m, saveable!),
    ),
    SheetAction(
      label: context.t('mobile.share'),
      icon: 'share',
      hidden: m.deleted || saveable == null,
      onTap: () => shareAttachment(m, saveable!),
    ),
    SheetAction(
      label: context.t(m.pinnedUntil != null ? 'pin.unpin' : 'pin.action'),
      icon: m.pinnedUntil != null ? 'pinoff' : 'pin',
      // Pins are for everyone in the chat: hidden where we may not pin.
      hidden: m.deleted || m.kind == 'system' || appData.conversations[m.conversationId]?.canPin == false,
      onTap: () => m.pinnedUntil != null ? pinMessage(m, null) : openPinDialog(context, m),
    ),
    SheetAction(
      label: context.t(m.starred ? 'star.unstar' : 'star.action'),
      icon: m.starred ? 'staroff' : 'star',
      hidden: m.deleted || m.kind == 'system',
      onTap: () => starMessage(m, !m.starred),
    ),
    SheetAction(label: context.t('message.info'), icon: 'info', hidden: !m.outgoing || m.deleted, onTap: () => showMessageInfo(context, m.id)),
    SheetAction(label: context.t('message.select'), icon: 'check', onTap: () => toggleSelect(m.conversationId, m.id)),
    SheetAction(
      label: context.t('message.delete'),
      icon: 'trash',
      danger: true,
      onTap: () => showDeleteDialog(context, m.conversationId, [m.id]),
    ),
  ]);
}

/// "Select text": the message's text by itself, with the system's selection handles (copy a part,
/// select all, share). In its own sheet, so the long press on a bubble keeps opening the menu.
Future<void> showSelectText(BuildContext context, Message m) => showAppDialog<void>(
      context,
      title: context.t('mobile.selectText'),
      builder: (ctx) {
        final t = ctx.tk;
        // What the bubble shows: the message or its translation.
        final shown = translation.shownOf(m);
        return RichMessageText(
          key: const ValueKey('select-text'),
          text: shown?.text ?? m.text ?? '',
          mentions: shown?.mentions ?? shownMentions(m),
          link: t.accentText,
          codeBg: t.sunk,
          style: ts(16, color: t.ink, height: 1.45),
          selectable: true,
        );
      },
    );

/// Pin durations offered (seconds): 24 hours, 7 days, 30 days, until unpinned (0).
const pinDurations = [86400, 604800, 2592000, 0];

Future<void> openPinDialog(BuildContext context, Message m) async {
  final v = await showOptions(
    context,
    title: context.t('pin.title'),
    description: context.t('pin.hint'),
    initial: '${pinDurations[1]}',
    options: [
      ('${pinDurations[0]}', context.t('pin.h24')),
      ('${pinDurations[1]}', context.t('pin.d7')),
      ('${pinDurations[2]}', context.t('pin.d30')),
      ('${pinDurations[3]}', context.t('pin.forever')),
    ],
  );
  if (v != null) await pinMessage(m, int.parse(v));
}
