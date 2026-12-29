// Who saw one of our own stories: a sheet over the viewer.

import 'package:flutter/material.dart';

import '../../core/models.dart';
import '../../l10n/i18n.dart';
import '../../state/actions.dart' show errorText;
import '../../state/stories.dart';
import '../../theme/app_theme.dart';
import '../../util/format.dart' show formatDateTime;
import '../../widgets/app_icon.dart';
import '../../widgets/ui.dart';

/// How many people saw a post and, when somebody does, how many like it.
class StoryCounts extends StatelessWidget {
  const StoryCounts({super.key, required this.views, required this.likes, required this.color});
  final int views;
  final int likes;
  final Color color;

  @override
  Widget build(BuildContext context) => Row(mainAxisSize: MainAxisSize.min, children: [
        AppIcon('eye', size: 20, color: color),
        const SizedBox(width: 8),
        Text('$views', style: ts(15, weight: 700, color: color)),
        if (likes > 0) ...[
          const SizedBox(width: 16),
          AppIcon('heartfill', size: 18, color: color),
          const SizedBox(width: 8),
          Text('$likes', style: ts(15, weight: 700, color: color)),
        ],
      ]);
}

Future<void> showStoryViewers(BuildContext context, String postId) => showModalBottomSheet<void>(
      context: context,
      useSafeArea: true,
      isScrollControlled: true,
      builder: (_) => _ViewersSheet(postId),
    );

class _ViewersSheet extends StatefulWidget {
  const _ViewersSheet(this.postId);
  final String postId;

  @override
  State<_ViewersSheet> createState() => _ViewersSheetState();
}

class _ViewersSheetState extends State<_ViewersSheet> {
  late final Future<StoryViewers> _viewers = stories.viewers(widget.postId);

  @override
  Widget build(BuildContext context) {
    final t = context.tk;
    return ConstrainedBox(
      constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * .7),
      child: FutureBuilder<StoryViewers>(
        future: _viewers,
        builder: (context, snap) {
          final v = snap.data;
          return ListView(shrinkWrap: true, padding: EdgeInsets.fromLTRB(20, 10, 20, MediaQuery.paddingOf(context).bottom + 16), children: [
            Center(child: Container(width: 40, height: 4, decoration: BoxDecoration(color: t.line, borderRadius: BorderRadius.circular(2)))),
            const SizedBox(height: 16),
            if (snap.hasError)
              Text(errorText(snap.error!), style: ts(14, color: t.danger))
            else if (v == null)
              const Padding(padding: EdgeInsets.all(20), child: Spinner())
            else ...[
              StoryCounts(views: v.views, likes: v.likes, color: t.ink),
              const SizedBox(height: 10),
              if (!v.receipts) ...[
                NoticeBox(icon: 'eye', title: context.t('settings.privacy.readReceipts'), text: context.t('settings.privacy.readReceiptsHint')),
                const SizedBox(height: 6),
              ],
              for (final p in v.viewers)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 6),
                  child: Row(children: [
                    Avatar(name: p.name, path: p.avatarPath, seed: p.accountId, size: 36),
                    const SizedBox(width: 12),
                    Expanded(
                      child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                        Text(p.name, maxLines: 1, overflow: TextOverflow.ellipsis, style: ts(14, weight: 500, color: t.ink)),
                        if (p.viewedAt != null) Text(formatDateTime(p.viewedAt!, context.lang), style: ts(12, color: t.muted)),
                      ]),
                    ),
                    if (p.liked) AppIcon('heartfill', size: 18, color: t.accentText, semanticLabel: context.t('mobile.story.like')),
                  ]),
                ),
            ],
          ]);
        },
      ),
    );
  }
}
