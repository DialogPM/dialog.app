import 'package:flutter/material.dart';

import '../app/globals.dart';
import '../theme/app_theme.dart';
import '../theme/tokens.dart';
import 'app_icon.dart';

/// Short floating message at the bottom of the screen (like Mantine notifications on desktop).
/// [action] / [onAction]: a button at the end (the toast then stays longer, see [duration]).
void showToast(String message, {bool error = false, String? title, String? action, VoidCallback? onAction, Duration? duration}) {
  final m = messengerKey.currentState;
  final ctx = messengerKey.currentContext;
  if (m == null || ctx == null) return;
  final t = ChatTokens.of(ctx);
  m.hideCurrentSnackBar();
  m.showSnackBar(SnackBar(
    duration: duration ?? Duration(milliseconds: error ? 4500 : 2500),
    backgroundColor: t.ink,
    margin: const EdgeInsets.fromLTRB(16, 0, 16, 16),
    content: Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        AppIcon(error ? 'alert' : 'okcircle', size: 18, color: error ? t.danger : t.accent),
        const SizedBox(width: 10),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              if (title != null) Text(title, style: ts(14, weight: 700, color: t.pane)),
              Text(message, style: ts(13.5, weight: 500, color: t.pane, height: 1.35)),
            ],
          ),
        ),
        if (action != null)
          GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTap: () {
              m.hideCurrentSnackBar();
              onAction?.call();
            },
            child: Padding(
              padding: const EdgeInsets.only(left: 12, top: 2, bottom: 2),
              child: Text(action, style: ts(14, weight: 700, color: t.accent)),
            ),
          ),
      ],
    ),
  ));
}
