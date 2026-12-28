// The call log of the Calls tab (port of app/src/store/callLog.ts and app/src/lib/callLog.ts):
// rows from the core (crates/chat-core/src/engine/call_log.rs), read from the chats' own call
// entries, and the missed calls not seen yet (the tab's badge). Opening the tab marks them seen,
// on our other devices too. An older core does not know the commands: then
// [CallLogState.supported] stays false and the tab is not shown.

import 'dart:async';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/models.dart';
import '../util/format.dart';
import 'group_calls.dart' show groupCallsOngoing;

@immutable
class CallLogState {
  final bool supported;
  final List<CallLogEntry> entries;

  /// "all" | "missed".
  final String filter;
  final int unseen;
  final bool loading;

  const CallLogState({this.supported = false, this.entries = const [], this.filter = 'all', this.unseen = 0, this.loading = false});

  static const none = CallLogState();

  CallLogState copyWith({bool? supported, List<CallLogEntry>? entries, String? filter, int? unseen, bool? loading}) => CallLogState(
        supported: supported ?? this.supported,
        entries: entries ?? this.entries,
        filter: filter ?? this.filter,
        unseen: unseen ?? this.unseen,
        loading: loading ?? this.loading,
      );
}

final callLogState = ValueNotifier<CallLogState>(CallLogState.none);

/// True while the Calls tab is on screen: missed calls arriving then are seen at once.
bool callsTabOpen = false;

int _loads = 0;

/// Loaded with the session (the badge), and the rows whenever the tab is open.
Future<void> loadCallLog() async {
  final n = ++_loads;
  try {
    final unseen = await backend.callLogUnseen();
    if (n != _loads) return;
    callLogState.value = callLogState.value.copyWith(supported: true, unseen: unseen);
    if (!callsTabOpen) return;
    callLogState.value = callLogState.value.copyWith(loading: true);
    final entries = await backend.callLog(filter: callLogState.value.filter);
    if (n == _loads) callLogState.value = callLogState.value.copyWith(entries: entries, loading: false);
  } catch (_) {
    // Older core (unknown command) or no session: no tab, no error.
    if (n == _loads) callLogState.value = callLogState.value.copyWith(loading: false);
  }
}

void resetCallLog() {
  _loads++;
  callLogState.value = CallLogState.none;
}

/// `call_log` event: the log changed here or on another device.
void applyCallLogChanged(int unseen) {
  callLogState.value = callLogState.value.copyWith(supported: true, unseen: unseen);
  if (callsTabOpen) {
    unawaited(markCallsSeen());
    unawaited(loadCallLog());
  }
}

/// Calls deleted in their chat (or expired with its timer) leave the list at once.
void applyCallEntriesDeleted(Iterable<String> ids) {
  final gone = ids.toSet();
  final s = callLogState.value;
  final left = withoutCallMessages(s.entries, gone);
  if (left.length != s.entries.length) callLogState.value = s.copyWith(entries: left);
}

Future<void> markCallsSeen() async {
  if (callLogState.value.unseen == 0) return;
  callLogState.value = callLogState.value.copyWith(unseen: 0);
  try {
    final left = await backend.callLogMarkSeen();
    callLogState.value = callLogState.value.copyWith(unseen: left);
  } catch (_) {}
}

void setCallLogFilter(String filter) {
  callLogState.value = callLogState.value.copyWith(filter: filter);
  unawaited(loadCallLog());
}

/// The tab came on screen (or left it).
void setCallsTabOpen(bool open) {
  callsTabOpen = open;
  if (!open) return;
  unawaited(markCallsSeen());
  unawaited(loadCallLog());
  unawaited(_loadActiveGroupCalls());
}

/// Group calls in progress that started before this session heard of them (to join).
Future<void> _loadActiveGroupCalls() async {
  try {
    final calls = await backend.groupCallsActive();
    final next = Map.of(groupCallsOngoing.value);
    for (final c in calls) {
      if (!c.ended) next[c.conversationId] = c;
    }
    groupCallsOngoing.value = next;
  } catch (_) {}
}

Future<void> deleteCallEntry(CallLogEntry e) async {
  await backend.callLogDelete(e.messageIds);
  applyCallEntriesDeleted(e.messageIds);
}

Future<void> clearCallLog() async {
  await backend.callLogClear();
  callLogState.value = callLogState.value.copyWith(entries: const []);
}

// --- pure helpers (tested) ----------------------------------------------------------------

/// A message id of a call entry (`sys-call-…` / `sys-group-call-…`, engine/calls.rs).
bool isCallEntryId(String id) => id.startsWith('sys-call-') || id.startsWith('sys-group-call-');

/// The rows left once all calls of a row are deleted.
List<CallLogEntry> withoutCallMessages(List<CallLogEntry> entries, Set<String> deleted) =>
    entries.where((e) => !e.messageIds.every(deleted.contains)).toList();

/// Name of the row with the number of calls it holds: "Ana (3)".
String callLogTitle(String name, CallLogEntry e) => e.count > 1 ? '$name (${e.count})' : name;

/// "Missed" / "Incoming · 2:05": the direction, and the length of a call that connected.
String callLogSubtitle(CallLogEntry e, String Function(String key) t) {
  final dir = t('calls.${e.direction}');
  final connected = (e.direction == 'incoming' || e.direction == 'outgoing') && e.durationMs > 0;
  return connected ? '$dir · ${formatDuration(e.durationMs)}' : dir;
}

/// Title and text of a missed call's notification, or null when there should be none: do not
/// disturb and a muted chat silence it like a message, and without preview it does not say who
/// called.
(String, String)? missedCallNotification(
  MissedCallEvent ev, {
  required String? name,
  required bool muted,
  required bool dnd,
  required bool notify,
  required bool preview,
  required String brand,
  required String Function(String key, {Map<String, Object?>? args}) t,
}) {
  if (dnd || muted || !notify) return null;
  if (!preview || name == null || name.isEmpty) return (brand, t('calls.missedCall'));
  return (name, t(ev.video ? 'calls.missedVideoFrom' : 'calls.missedFrom', args: {'name': name}));
}
