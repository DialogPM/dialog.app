// What is drawn behind the messages of a chat (state/chat_background.dart), and the page where it
// is chosen: Settings > Appearance for all chats, the chat's menu for one.

import 'dart:async';
import 'dart:io';
import 'dart:ui' show ImageFilter, PointMode;

import 'package:flutter/material.dart';

import '../../l10n/i18n.dart';
import '../../services/files.dart';
import '../../services/media.dart';
import '../../state/actions.dart';
import '../../state/chat_background.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart';
import '../../widgets/app_icon.dart';
import '../../widgets/toast.dart';
import '../../widgets/ui.dart';

/// Dotted wallpaper of direction A (radial dots on a 20px grid).
class _WallPainter extends CustomPainter {
  const _WallPainter(this.color);
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final p = Paint()
      ..color = color
      ..strokeWidth = 2.1
      ..strokeCap = StrokeCap.round;
    final pts = <Offset>[];
    for (double y = 10; y < size.height; y += 20) {
      for (double x = 10; x < size.width; x += 20) {
        pts.add(Offset(x, y));
      }
    }
    canvas.drawPoints(PointMode.points, pts, p);
  }

  @override
  bool shouldRepaint(_WallPainter old) => old.color != color;
}

/// The background of [conversationId] (null: the one for all chats).
class ChatBackdrop extends StatelessWidget {
  const ChatBackdrop({super.key, this.conversationId});
  final String? conversationId;

  @override
  Widget build(BuildContext context) => RepaintBoundary(
        child: ListenableBuilder(
          listenable: Listenable.merge([chatBackgrounds, photoVersion]),
          builder: (context, _) {
            final all = chatBackgrounds.value;
            final b = all.of(conversationId);
            // The photo of the chat itself, or the one for all chats it follows.
            if (b.own) return _Photo(owner: all.chats.containsKey(conversationId) ? conversationId : null, background: b, version: photoVersion.value);
            return PresetFill(b.id);
          },
        ),
      );
}

/// Wallpaper of the style "Monocrom": hairlines on a 28px grid.
class _GridPainter extends CustomPainter {
  const _GridPainter(this.color);
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final p = Paint()
      ..color = color
      ..strokeWidth = 1;
    for (double y = .5; y < size.height; y += 28) {
      canvas.drawLine(Offset(0, y), Offset(size.width, y), p);
    }
    for (double x = .5; x < size.width; x += 28) {
      canvas.drawLine(Offset(x, 0), Offset(x, size.height), p);
    }
  }

  @override
  bool shouldRepaint(_GridPainter old) => old.color != color;
}

/// A preset background ("none": the theme's own dots or grid, where it has them).
class PresetFill extends StatelessWidget {
  const PresetFill(this.id, {super.key});
  final String id;

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    final colors = backgroundColors(id, dark: t.dark);
    if (colors.isEmpty) {
      final painter = t.wallGrid != null ? _GridPainter(t.wallGrid!) : (t.wallDot != null ? _WallPainter(t.wallDot!) : null);
      return CustomPaint(painter: painter, child: const SizedBox.expand());
    }
    return DecoratedBox(
      decoration: BoxDecoration(
        color: colors.length == 1 ? colors.first : null,
        gradient: colors.length == 1 ? null : LinearGradient(begin: Alignment.topCenter, end: Alignment.bottomCenter, colors: colors),
      ),
      child: const SizedBox.expand(),
    );
  }
}

class _Photo extends StatefulWidget {
  const _Photo({required this.owner, required this.background, required this.version});
  final String? owner;
  final ChatBackground background;
  final int version;

  @override
  State<_Photo> createState() => _PhotoState();
}

class _PhotoState extends State<_Photo> {
  late Future<MemoryImage?> _image = backgroundPhoto(widget.owner);

  @override
  void didUpdateWidget(_Photo old) {
    super.didUpdateWidget(old);
    if (old.owner != widget.owner || old.version != widget.version) _image = backgroundPhoto(widget.owner);
  }

  @override
  Widget build(BuildContext context) => FutureBuilder<MemoryImage?>(
        future: _image,
        builder: (context, snap) {
          final image = snap.data;
          if (image == null) return const PresetFill('none');
          final b = widget.background;
          Widget photo = Image(image: image, fit: BoxFit.cover, width: double.infinity, height: double.infinity, gaplessPlayback: true, excludeFromSemantics: true);
          if (b.blur > 0) {
            final sigma = b.blur * 24;
            photo = ImageFiltered(imageFilter: ImageFilter.blur(sigmaX: sigma, sigmaY: sigma, tileMode: TileMode.clamp), child: photo);
          }
          return ClipRect(
            child: Stack(fit: StackFit.expand, children: [
              photo,
              if (b.dim > 0) ColoredBox(color: Colors.black.withValues(alpha: b.dim * .8)),
            ]),
          );
        },
      );
}

Future<void> openChatBackground(BuildContext context, {String? conversationId}) =>
    Navigator.of(context).push(MaterialPageRoute<void>(builder: (_) => ChatBackgroundPage(conversationId: conversationId)));

class ChatBackgroundPage extends StatelessWidget {
  const ChatBackgroundPage({super.key, this.conversationId});

  /// The chat whose own background is chosen; null: the one for all chats.
  final String? conversationId;

  Future<void> _pick() async {
    final f = await pickBackgroundPhoto();
    if (f == null) return;
    try {
      final bytes = await File(f.path).readAsBytes();
      // The core keeps values up to 4 MB, in base64.
      const max = 3 * 1000 * 1000 - 1000;
      if (bytes.length > max) {
        showToast(tr('composer.tooBig', args: {'name': f.name, 'max': formatBytes(max, currentLanguage)}), error: true);
        return;
      }
      await attempt(() => setOwnBackground(conversationId, bytes));
    } finally {
      unawaited(deleteTempCopy(f.path));
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return PaneScaffold(
      header: PaneHeader(title: context.t('mobile.chatBg.title')),
      body: ValueListenableBuilder<ChatBackgrounds>(
        valueListenable: chatBackgrounds,
        builder: (context, all, _) {
          final own = conversationId == null ? all.all : all.chats[conversationId];
          final shown = all.of(conversationId);
          Widget bubble(bool out, double width) => Align(
                alignment: out ? Alignment.centerRight : Alignment.centerLeft,
                child: Container(
                  width: width,
                  height: 34,
                  margin: const EdgeInsets.only(bottom: 8),
                  decoration: BoxDecoration(
                    color: out ? (t.bubbleOutGradient == null ? t.bubbleOut : null) : t.bubbleIn,
                    gradient: out ? t.bubbleOutGradient : null,
                    borderRadius: BorderRadius.circular(t.rBubble),
                    boxShadow: t.bubbleShadow,
                  ),
                ),
              );
          Widget choice(String id, String label, Widget fill, bool on, VoidCallback onTap) => Semantics(
                button: true,
                selected: on,
                child: GestureDetector(
                  key: ValueKey('bg-$id'),
                  onTap: onTap,
                  child: Column(children: [
                    Expanded(
                      child: Container(
                        foregroundDecoration: BoxDecoration(
                          borderRadius: BorderRadius.circular(12),
                          border: Border.all(color: on ? t.accent : t.line, width: on ? 2.5 : 1),
                        ),
                        child: ClipRRect(borderRadius: BorderRadius.circular(12), child: ColoredBox(color: t.chatBg, child: SizedBox.expand(child: fill))),
                      ),
                    ),
                    const SizedBox(height: 6),
                    Text(label, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(12.5, weight: on ? 700 : 500, color: t.ink)),
                  ]),
                ),
              );
          Widget slider(String label, double value, ChatBackground Function(double v) change) => Row(children: [
                SizedBox(width: 96, child: Text(label, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, color: t.ink))),
                Expanded(
                  child: Slider(
                    value: value,
                    activeColor: t.accent,
                    inactiveColor: t.line,
                    label: label,
                    onChanged: (v) => unawaited(setChatBackground(conversationId, change(v), save: false)),
                    onChangeEnd: (v) => unawaited(attempt(() => setChatBackground(conversationId, change(v)))),
                  ),
                ),
              ]);
          return ListView(padding: EdgeInsets.fromLTRB(16, 16, 16, 24 + MediaQuery.paddingOf(context).bottom), children: [
            ClipRRect(
              borderRadius: BorderRadius.circular(16),
              child: SizedBox(
                height: 210,
                child: ColoredBox(
                  color: t.chatBg,
                  child: Stack(fit: StackFit.expand, children: [
                    ChatBackdrop(conversationId: conversationId),
                    Padding(
                      padding: const EdgeInsets.fromLTRB(14, 0, 14, 6),
                      child: Column(mainAxisAlignment: MainAxisAlignment.end, children: [bubble(false, 170), bubble(true, 130), bubble(false, 110), bubble(true, 190)]),
                    ),
                  ]),
                ),
              ),
            ),
            if (own?.own ?? false) ...[
              const SizedBox(height: 14),
              slider(context.t('mobile.chatBg.blur'), own!.blur, (v) => own.copyWith(blur: v)),
              slider(context.t('mobile.chatBg.dim'), own.dim, (v) => own.copyWith(dim: v)),
            ],
            const SizedBox(height: 18),
            GridView.count(
              crossAxisCount: 3,
              shrinkWrap: true,
              physics: const NeverScrollableScrollPhysics(),
              mainAxisSpacing: 14,
              crossAxisSpacing: 12,
              childAspectRatio: .86,
              children: [
                for (final id in kChatBackgrounds)
                  choice(id, context.t('mobile.chatBg.$id'), PresetFill(id), own?.id == id,
                      () => unawaited(attempt(() => setChatBackground(conversationId, ChatBackground(id))))),
                choice(kOwnBackground, context.t('mobile.chatBg.own'), Center(child: AppIcon('image', size: 28, color: t.muted)), own?.own ?? false, () => unawaited(_pick())),
              ],
            ),
            const SizedBox(height: 18),
            if (conversationId == null ? shown != ChatBackground.none : own != null)
              Btn(
                label: context.t(conversationId == null ? 'mobile.fontReset' : 'mobile.chatBg.useDefault'),
                kind: BtnKind.secondary,
                height: 46,
                onPressed: () => unawaited(attempt(() => setChatBackground(conversationId, null))),
              ),
            const SizedBox(height: 12),
            Text(context.t('mobile.chatBg.hint'), textAlign: TextAlign.center, style: ts(12.5, color: t.muted, height: 1.4)),
          ]);
        },
      ),
    );
  }
}
