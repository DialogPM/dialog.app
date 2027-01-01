// Calls without captures (port of app/src/lib/callPrivacy.ts; the core's engine/call_privacy.rs
// keeps where each call stands): what this phone can do and what the call screen says. The call
// state (calls.dart) sends the signals and holds the screen security.

import 'dart:io';

import 'package:flutter/foundation.dart';

import '../app/globals.dart';
import '../core/backend.dart' show CallPrivacy, GroupCallInfo;
import 'call_camera.dart' show callCaps;
import 'call_settings.dart' show callRules;

/// In `caps`: this device can keep the call out of captures.
const captureCap = 'no_capture';

/// Android refuses captures of the window (FLAG_SECURE); on iOS the app's windows are left out of
/// screenshots and covered while the screen is recorded or mirrored (AppDelegate.swift,
/// PrivacyScreen).
bool captureBlockable() => !kIsWeb && (Platform.isAndroid || Platform.isIOS);

/// What we say in a call: that we can, when the server's operator has these calls offered, and in a
/// call that is kept out of captures already ([inProtected]) whatever they say.
bool saysNoCapture({required bool inProtected, bool? canBlock}) => (canBlock ?? captureBlockable()) && (inProtected || callRules().noCapture);

/// The "always ask" setting, while such calls are offered.
bool alwaysAskNoCapture() => callRules().noCapture && prefs.callNoCapture;

/// What our offer / answer of a one-to-one call says this phone can do.
List<String> oneToOneCaps({required bool inProtected, bool? canBlock}) =>
    [...callCaps, if (saysNoCapture(inProtected: inProtected, canBlock: canBlock)) captureCap];

/// The line of the call screen. off: the button that asks; on: asked, nothing more to say (not
/// answered yet, or a device here that cannot); blocked: on both sides; peerCannot: only for the
/// side that asked; asking: a conference's organiser was asked.
enum PrivacyLine { off, asking, on, blocked, peerCannot }

PrivacyLine privacyLine(CallPrivacy p, {required bool meCan}) {
  if (!p.protected) return PrivacyLine.off;
  if (p.askedByMe && p.peerCan == false) return PrivacyLine.peerCannot;
  return meCan && p.peerCan == true ? PrivacyLine.blocked : PrivacyLine.on;
}

/// A group call and captures.
@immutable
class GroupPrivacy {
  const GroupPrivacy({this.protected = false, this.askedByMe = false, this.asking = false, this.decides = true, this.cannot = const [], this.allCan = true});
  final bool protected;
  final bool askedByMe;
  /// A conference: the organiser was asked and has not answered.
  final bool asking;
  /// Asking turns it on here; else (a conference) the organiser is asked.
  final bool decides;
  /// The other devices in the call that cannot block captures, by the name of their person.
  final List<String> cannot;
  /// Every other device said that it can.
  final bool allCan;

  /// Asked here, or brought along from a one-to-one call: never taken back.
  GroupPrivacy asked({bool byMe = false, bool carry = false}) =>
      GroupPrivacy(protected: protected || byMe || carry, askedByMe: askedByMe || byMe, decides: decides, cannot: cannot, allCan: allCan);

  /// The request to a conference's organiser is on its way, or could not be made.
  GroupPrivacy withAsking(bool on) => GroupPrivacy(protected: protected, askedByMe: askedByMe, asking: on, decides: decides, cannot: cannot, allCan: allCan);

  /// What the core's participant list says, on top of what was asked here; in a conference it is
  /// the organiser's to say, so there only the core's word counts. A device that cannot take part
  /// in a large call gets nothing of it: it does not count.
  GroupPrivacy withInfo(GroupCallInfo info, String Function(String accountId) nameOf) {
    final others = [for (final p in info.participants) if (!p.me && !p.outdated) p];
    final before = info.recordingRule != null && info.joined ? const GroupPrivacy() : this;
    return GroupPrivacy(
      protected: before.protected || info.protected,
      askedByMe: before.askedByMe || info.protectAskedByMe,
      asking: info.protectAsking,
      decides: info.protectDecides,
      cannot: [for (final p in others) if (p.noCapture == false) nameOf(p.accountId)],
      allCan: others.every((p) => p.noCapture == true),
    );
  }

  /// What the core is told as we enter the call (consent: this app asks before we are recorded).
  Map<String, bool> request({bool? canBlock}) =>
      {'can': saysNoCapture(inProtected: protected, canBlock: canBlock), 'ask': askedByMe, 'carry': protected, 'consent': true};
}

/// The line of the group call screen, as [privacyLine]; peerCannot: [GroupPrivacy.cannot], only
/// for those who asked.
PrivacyLine groupPrivacyLine(GroupPrivacy p, {required bool meCan}) {
  if (!p.protected) return p.asking ? PrivacyLine.asking : PrivacyLine.off;
  if (p.askedByMe && p.cannot.isNotEmpty) return PrivacyLine.peerCannot;
  return meCan && p.allCan ? PrivacyLine.blocked : PrivacyLine.on;
}
