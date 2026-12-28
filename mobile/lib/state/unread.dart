// When a chat counts as unread: it has unread messages, or it was marked unread by hand (a dot
// without a number, on all our devices, until it is opened or marked read).

import '../core/models.dart';

extension UnreadChat on Conversation {
  bool get isUnread => unreadCount > 0 || markedUnread;

  /// "Mark as read" does something. While reading without receipts the core marks no message read
  /// (that is the mode): it only takes back the mark made by hand.
  bool get canMarkRead => markedUnread || (unreadCount > 0 && !readIncognito);

  bool get canMarkUnread => !isUnread;
}
