// Translation of received messages in a conversation (state/translate.dart): the button on the
// time row of a message in another language, what is under the newest messages (the question
// after the first translation, or the line that says it happens by itself), and the quick
// settings that a long press on the button opens.

import 'dart:async';
import 'dart:math';

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/languages.dart';
import '../../state/translate.dart';
import '../../state/voice_text.dart';
import '../../theme/app_theme.dart';
import '../../util/mentions.dart' show shownMentions;
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';
import '../settings/translate_page.dart';
import 'message_bubble.dart' show BubbleColors;
import 'voice_text.dart' show Shrinking;

/// A text as it is shown now: the message, or its translation in the same place. For the words
/// of a voice message [original] is what was written down. Without a [message] it is shown as is.
class ShownText extends StatelessWidget {
  const ShownText({super.key, required this.message, this.original, required this.builder});
  final Message? message;
  final String? original;
  final Widget Function(String text, List<Mention> mentions) builder;

  @override
  Widget build(BuildContext context) {
    final m = message;
    if (m == null) return builder(original ?? '', const []);
    return ListenableBuilder(
      listenable: translation,
      builder: (context, _) => switch (translation.shownOf(m)) {
        final now? => builder(now.text, now.mentions),
        null => builder(original ?? m.text ?? '', original == null ? shownMentions(m) : const []),
      },
    );
  }
}

/// The row under a text: the button and what it says at the start, the time at the end. While it
/// is on screen the language of the text is found out, and the text translated if that happens by
/// itself. Without a [message] there is only the time.
class TranslateLine extends StatefulWidget {
  const TranslateLine({super.key, required this.message, required this.c, required this.enabled, this.time, this.padding = EdgeInsets.zero});
  final Message? message;
  final BubbleColors c;
  final bool enabled;
  final Widget? time;
  final EdgeInsetsGeometry padding;

  @override
  State<TranslateLine> createState() => _TranslateLineState();
}

class _TranslateLineState extends State<TranslateLine> {
  Translatable? _text;

  @override
  void initState() {
    super.initState();
    translation.addListener(_changed);
    voiceText.addListener(_changed);
    _look();
  }

  @override
  void didUpdateWidget(TranslateLine old) {
    super.didUpdateWidget(old);
    _look();
  }

  void _look() {
    final m = widget.message;
    _text = m == null ? null : Translatable.of(m);
    if (_text != null) unawaited(translation.look(_text!));
  }

  void _changed() {
    if (widget.message == null) return;
    setState(_look);
  }

  @override
  void dispose() {
    translation.removeListener(_changed);
    voiceText.removeListener(_changed);
    if (_text != null) translation.leave(_text!.id);
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = _text;
    final time = widget.time;
    if (t == null || !translation.offers(t)) {
      return time == null ? const SizedBox.shrink() : Padding(padding: widget.padding, child: Align(alignment: Alignment.centerRight, child: time));
    }
    return _Reach(
      // The button keeps its place on the row; it answers to touches around it too.
      child: Padding(
        padding: widget.padding.add(const EdgeInsets.only(top: 2)),
        child: Row(children: [
          Expanded(
            child: Align(
              alignment: AlignmentDirectional.centerStart,
              child: IgnorePointer(ignoring: !widget.enabled, child: TranslateButton(text: t, c: widget.c)),
            ),
          ),
          if (time != null) ...[const SizedBox(width: 8), time],
        ]),
      ),
    );
  }
}

/// How high and wide a control is for a finger, also when it is drawn smaller.
const _touch = 44.0;

/// Touches a little above its child, near its start, go to the child: a small button there is as
/// big for a finger as it should be. (Only what is inside the bubble's text column gets here.)
class _Reach extends SingleChildRenderObjectWidget {
  const _Reach({required Widget super.child});

  @override
  RenderObject createRenderObject(BuildContext context) => _RenderReach(Directionality.of(context));

  @override
  void updateRenderObject(BuildContext context, _RenderReach renderObject) => renderObject.direction = Directionality.of(context);
}

class _RenderReach extends RenderProxyBox {
  _RenderReach(this.direction);
  TextDirection direction;

  @override
  bool hitTest(BoxHitTestResult result, {required Offset position}) {
    if (super.hitTest(result, position: position)) return true;
    final up = max(0.0, _touch - size.height);
    final start = direction == TextDirection.ltr ? position.dx : size.width - position.dx;
    if (position.dy < -up || position.dy > size.height || start < 0 || start > _touch) return false;
    final inside = Offset(direction == TextDirection.ltr ? 14 : size.width - 14, size.height / 2);
    return super.hitTest(result, position: inside);
  }
}

/// The button itself: the icon, with a soft background and "Translated" while the translation is
/// shown. While something is going on it says what, and a tap stops it.
class TranslateButton extends StatelessWidget {
  const TranslateButton({super.key, required this.text, required this.c});
  final Translatable text;
  final BubbleColors c;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final now = translation.of(text);
    final on = now != null && now.state == TranslationState.done && now.shown;
    final busy = now?.state == TranslationState.loading || now?.state == TranslationState.working;
    final getting = now?.state == TranslationState.loading && translation.downloading != null;
    final says = switch (now?.state) {
      TranslationState.loading => context.t(translation.testing && !getting ? 'mobile.asr.checking' : getting ? 'mobile.mt.getting' : 'mobile.mt.working'),
      // By itself it happens quietly.
      TranslationState.working => now!.alone ? null : context.t('mobile.mt.working'),
      TranslationState.failed => context.t(now!.note!),
      TranslationState.done when on => now.numbersDiffer ? '${context.t('mobile.mt.done')} · ${context.t('mobile.mt.numbers')}' : context.t('mobile.mt.done'),
      _ => null,
    };
    final label = switch (now?.state) {
      TranslationState.loading || TranslationState.working => '$says. ${context.t('common.cancel')}',
      TranslationState.done when on => context.t('mobile.mt.labelDone', args: {'lang': languageName(now.from)}),
      _ => context.t('mobile.mt.label', args: {'lang': languageName(now?.to ?? translation.target ?? '')}),
    };
    return Semantics(
      container: true,
      button: true,
      toggled: busy ? null : on,
      label: now?.state == TranslationState.failed || (on && now.numbersDiffer) ? '$says. $label' : label,
      liveRegion: now?.state == TranslationState.failed,
      onTap: () => unawaited(translation.toggle(text)),
      onLongPress: () => unawaited(showTranslateSheet(context, text)),
      excludeSemantics: true,
      child: GestureDetector(
        key: ValueKey('translate-${text.id}'),
        behavior: HitTestBehavior.opaque,
        onTap: () => unawaited(translation.toggle(text)),
        onLongPress: () => unawaited(showTranslateSheet(context, text)),
        child: Row(mainAxisSize: MainAxisSize.min, children: [
          AnimatedContainer(
            duration: const Duration(milliseconds: 150),
            width: 28,
            height: 28,
            alignment: Alignment.center,
            decoration: BoxDecoration(shape: BoxShape.circle, color: on ? t.accentSoft : t.accentSoft.withValues(alpha: 0)),
            child: busy && says != null
                ? Stack(alignment: Alignment.center, children: [
                    SizedBox.square(
                      dimension: 20,
                      child: CircularProgressIndicator(strokeWidth: 2, color: c.link, value: getting && translation.total > 0 ? translation.received / translation.total : null),
                    ),
                    AppIcon('x', size: 10, color: c.link),
                  ])
                : AppIcon('translate', size: 16, color: c.link),
          ),
          if (says != null) ...[
            const SizedBox(width: 6),
            Flexible(child: Text(says, style: ts(11.5, color: c.meta))),
          ],
        ]),
      ),
    );
  }
}

/// Under the newest message of a chat: the question, once for each language, or which language is
/// translated by itself.
class TranslateFooter extends StatelessWidget {
  const TranslateFooter({super.key, required this.conversationId});
  final String conversationId;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
        listenable: translation,
        builder: (context, _) {
          final asked = translation.questionIn(conversationId);
          final auto = asked == null ? translation.autoIn(conversationId) : null;
          if (asked == null && auto == null) return const SizedBox.shrink();
          return Padding(
            padding: const EdgeInsets.only(top: 12),
            child: Center(child: asked != null ? _question(context, asked) : _auto(context, auto!)),
          );
        },
      );

  Widget _question(BuildContext context, String lang) {
    final t = context.tk;
    Widget answer(String key, String label, Color bg, Color fg, bool always) => ConstrainedBox(
          constraints: const BoxConstraints(minHeight: _touch),
          child: Center(
            widthFactor: 1,
            heightFactor: 1,
            child: Tap(
              key: ValueKey(key),
              onTap: () => translation.answer(conversationId, always: always),
              color: bg,
              radius: BorderRadius.circular(16),
              semanticLabel: label,
              child: Container(
                constraints: const BoxConstraints(minHeight: 32, minWidth: _touch),
                padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 6),
                child: Center(widthFactor: 1, heightFactor: 1, child: Text(label, style: ts(13, weight: 650, color: fg))),
              ),
            ),
          ),
        );
    return Container(
      key: const ValueKey('translate-question'),
      padding: const EdgeInsetsDirectional.only(start: 14, end: 8),
      decoration: BoxDecoration(color: t.bubbleIn, borderRadius: BorderRadius.circular(20), boxShadow: t.bubbleShadow),
      child: Wrap(spacing: 8, crossAxisAlignment: WrapCrossAlignment.center, alignment: WrapAlignment.center, children: [
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 8),
          child: Text(context.t('mobile.mt.ask', args: {'lang': languageName(lang)}), style: ts(13, weight: 600, color: t.ink)),
        ),
        Row(mainAxisSize: MainAxisSize.min, children: [
          Flexible(child: answer('translate-always', context.t('settings.calls.lowData_always'), t.accent, t.onAccent, true)),
          const SizedBox(width: 6),
          Flexible(child: answer('translate-no', context.t('call.stats.no'), t.canvas, t.ink, false)),
        ]),
      ]),
    );
  }

  Widget _auto(BuildContext context, String lang) {
    final t = context.tk;
    return Container(
      key: const ValueKey('translate-auto'),
      padding: const EdgeInsets.symmetric(horizontal: 12),
      decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(12)),
      child: Wrap(spacing: 5, crossAxisAlignment: WrapCrossAlignment.center, alignment: WrapAlignment.center, children: [
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 5),
          child: Row(mainAxisSize: MainAxisSize.min, children: [
            AppIcon('translate', size: 13, color: t.muted),
            const SizedBox(width: 6),
            Flexible(child: Text('${capitalized(context.t('mobile.mt.autoLine', args: {'lang': languageName(lang)}))} ·', style: ts(12, color: t.muted))),
          ]),
        ),
        Semantics(
          button: true,
          child: GestureDetector(
            key: const ValueKey('translate-stop'),
            behavior: HitTestBehavior.opaque,
            onTap: () => translation.stopAuto(conversationId, lang),
            child: Container(
              constraints: const BoxConstraints(minWidth: _touch, minHeight: 32),
              child: Center(widthFactor: 1, heightFactor: 1, child: Text(context.t('agent.stop'), style: ts(12, weight: 700, color: t.ink))),
            ),
          ),
        ),
      ]),
    );
  }
}

/// The quick settings, for the message whose button was held. What turns translation on there
/// also translates that message.
Future<void> showTranslateSheet(BuildContext context, Translatable text) => showModalBottomSheet<void>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (ctx) => SafeArea(
        top: false,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(ctx).height * .85),
          child: ListenableBuilder(listenable: translation, builder: (ctx, _) => _TranslateSheet(text: text)),
        ),
      ),
    );

class _TranslateSheet extends StatelessWidget {
  const _TranslateSheet({required this.text});
  final Translatable text;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final chat = appData.conversations[text.chat];
    final here = translation.ofChat(text.chat);
    final card = BoxDecoration(color: t.canvas, borderRadius: BorderRadius.circular(16));
    return ListView(
      shrinkWrap: true,
      padding: const EdgeInsets.fromLTRB(16, 10, 16, 16),
      children: [
        Center(
          child: Container(width: 38, height: 4, margin: const EdgeInsets.only(bottom: 10), decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2))),
        ),
        Row(children: [
          Container(
            width: 36,
            height: 36,
            alignment: Alignment.center,
            decoration: BoxDecoration(shape: BoxShape.circle, color: t.accentSoft),
            child: AppIcon('translate', size: 19, color: t.accentText),
          ),
          const SizedBox(width: 12),
          Expanded(child: Semantics(header: true, child: Text(context.t('mobile.mt.title'), style: ts(18, weight: 700, color: t.ink)))),
          IconBtn('x', size: _touch, color: t.muted, tooltip: context.t('common.close'), onPressed: () => Navigator.of(context).pop()),
        ]),
        const SizedBox(height: 12),
        Container(
          decoration: card,
          clipBehavior: Clip.antiAlias,
          child: AutoTranslateRow(onChanged: (on) {
            if (on) unawaited(translation.ask(text));
          }),
        ),
        const SizedBox(height: 10),
        Container(
          decoration: card,
          clipBehavior: Clip.antiAlias,
          child: Column(children: [
            const TargetRow(),
            Divider(height: 1, thickness: 1, color: t.line),
            const OwnLanguagesRow(),
            if (chat != null) ...[
              Divider(height: 1, thickness: 1, color: t.line),
              ValueRow(
                key: const ValueKey('translate-chat'),
                title: context.t(chat.isGroup ? 'mobile.mt.group' : 'mobile.mt.chat', args: {'name': chat.title}),
                value: context.t(_choiceKey(here)),
                onTap: () async {
                  final choice = await pickChatTranslation(context, here);
                  if (choice == null) return;
                  translation.setChat(text.chat, choice.$1);
                  if (choice.$1 == ChatTranslation.always) unawaited(translation.ask(text));
                },
              ),
            ],
          ]),
        ),
        const SizedBox(height: 10),
        Container(
          decoration: card,
          clipBehavior: Clip.antiAlias,
          child: ListRow(
            key: const ValueKey('translate-this-into'),
            title: context.t('mobile.mt.intoThis'),
            onTap: () {
              final nav = Navigator.of(context);
              nav.pop();
              unawaited(pickForMessage(nav.context, text));
            },
          ),
        ),
        const SizedBox(height: 6),
        Center(
          child: Tap(
            key: const ValueKey('translate-all-settings'),
            onTap: () {
              final nav = Navigator.of(context);
              nav.pop();
              unawaited(nav.push(MaterialPageRoute<void>(builder: (_) => const TranslatePage())));
            },
            radius: BorderRadius.circular(12),
            child: ConstrainedBox(
              constraints: const BoxConstraints(minHeight: _touch),
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                child: Row(mainAxisSize: MainAxisSize.min, children: [
                  Flexible(child: Text(context.t('mobile.mt.all'), textAlign: TextAlign.center, style: ts(14, weight: 600, color: t.accentText))),
                  const SizedBox(width: 4),
                  AppIcon('chevron', size: 15, color: t.accentText),
                ]),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Translates one message into a language picked for it alone.
Future<void> pickForMessage(BuildContext context, Translatable text) async {
  final to = await pickLanguage(context, on: switch (translation.of(text)) { final now? when now.shown => now.to, _ => null });
  if (to != null) await translation.pick(text, to);
}

String _choiceKey(ChatTranslation? c) => switch (c) { null => 'mobile.mt.same', ChatTranslation.always => 'mobile.mt.always', ChatTranslation.never => 'mobile.mt.never' };

/// What to do in one chat; null when nothing was chosen.
Future<(ChatTranslation?,)?> pickChatTranslation(BuildContext context, ChatTranslation? now) => showPicker(
      context,
      title: context.t('mobile.mt.title'),
      rows: (ctx) => [
        for (final c in [null, ...ChatTranslation.values])
          PickRow(key: ValueKey('translate-chat-${c?.name ?? 'same'}'), on: c == now, title: ctx.t(_choiceKey(c)), onTap: () => Navigator.of(ctx).pop((c,))),
      ],
    );

/// A row with what is chosen at its end.
class ValueRow extends StatelessWidget {
  const ValueRow({super.key, required this.title, this.sub, required this.value, required this.onTap});
  final String title;
  final String? sub;
  final String value;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ConstrainedBox(
      constraints: const BoxConstraints(minHeight: 54),
      child: ListRow(
        title: title,
        sub: sub,
        onTap: onTap,
        trailing: Padding(
          padding: const EdgeInsetsDirectional.only(start: 10),
          child: Shrinking(
            child: Row(mainAxisSize: MainAxisSize.min, children: [
              Text(value, style: ts(13.5, weight: 600, color: t.accentText)),
              AppIcon('chevron', size: 17, color: t.faint),
            ]),
          ),
        ),
      ),
    );
  }
}
