// A photo or video sent behind a spoiler (Attachment.spoiler, crates/chat-core/src/engine/spoiler.rs),
// covered until it is tapped. What was revealed is remembered on this phone only.

import 'dart:async';
import 'dart:ui' show ImageFilter;

import 'package:flutter/material.dart';

import '../../app/globals.dart';
import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../services/media.dart';
import '../../state/actions.dart';
import '../../theme/app_theme.dart';
import '../../widgets/app_icon.dart';
import 'attachments.dart' show thumbBytes;

/// Uncovers the photos and videos of a message on this phone.
Future<void> revealSpoiler(String messageId) async {
  final m = await attempt(() => backend.revealSpoiler(messageId));
  if (m != null) store.upsertMessage(m);
}

/// The sign of a spoiler on a small square, with nothing of the picture behind it.
class SpoilerMark extends StatelessWidget {
  const SpoilerMark({super.key, this.size});
  final double? size;

  @override
  Widget build(BuildContext context) => Container(
        key: const ValueKey('spoiler-mark'),
        width: size,
        height: size,
        color: const Color(0xFF4A4D52),
        alignment: Alignment.center,
        child: const AppIcon('eyeoff', size: 18, color: Colors.white),
      );
}

/// The covered media: only the colours of its thumbnail pass. [small]: a square of a gallery,
/// the sign alone.
class CoveredMedia extends StatelessWidget {
  const CoveredMedia({super.key, required this.message, required this.a, this.small = false});
  final Message message;
  final Attachment a;
  final bool small;

  @override
  Widget build(BuildContext context) {
    final thumb = small ? null : thumbBytes(a.thumbnail);
    return Semantics(
      button: true,
      label: context.t('spoiler.show'),
      excludeSemantics: true,
      onTap: () => unawaited(revealSpoiler(message.id)),
      child: GestureDetector(
        key: ValueKey('spoiler-${a.id}'),
        onTap: () => unawaited(revealSpoiler(message.id)),
        child: small
            ? const SizedBox.expand(child: SpoilerMark())
            : ClipRect(
                child: Stack(fit: StackFit.expand, children: [
                  if (thumb != null)
                    ImageFiltered(
                      imageFilter: ImageFilter.blur(sigmaX: 28, sigmaY: 28, tileMode: TileMode.mirror),
                      child: SafeMemoryImage(thumb, fit: BoxFit.cover, cacheWidth: 100),
                    )
                  else
                    Container(color: const Color(0xFF4A4D52)),
                  Container(
                    color: Colors.black45,
                    padding: const EdgeInsets.all(6),
                    child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
                      const AppIcon('eyeoff', size: 26, color: Colors.white),
                      const SizedBox(height: 6),
                      Text(
                        context.t('spoiler.show'),
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        textAlign: TextAlign.center,
                        style: ts(14, weight: 600, color: Colors.white),
                      ),
                    ]),
                  ),
                ]),
              ),
      ),
    );
  }
}
