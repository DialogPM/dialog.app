// Protection under pressure on the phone: the parsing of the guard's answers, when a hidden
// account closes by itself, the disguised icon's preferences and neutral notifications.

import 'package:chatapp/core/models.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/app_icon.dart';
import 'package:chatapp/state/hidden_close.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('guard answers parse, and never carry whether an emergency password is set', () {
    final g = GuardSettings.fromJson({'max_attempts': 5, 'wipe': 'all', 'options': [0, 3, 5, 10, 20]});
    expect((g.maxAttempts, g.wipe), (5, 'all'));
    expect(g.options, [0, 3, 5, 10, 20]);
    // Anything unexpected falls back to the safe reading: off, hidden accounts only.
    final odd = GuardSettings.fromJson({'wipe': 'everything'});
    expect((odd.maxAttempts, odd.wipe), (0, 'hidden'));
    final r = AppUnlock.fromJson({'unlocked': true, 'closed': false});
    expect((r.unlocked, r.closed), (true, false));
    expect(AppUnlock.fromJson({}).unlocked, false);
    final hc = HiddenClose.fromJson({'policy': 'lock', 'options': ['bg0', 'bg60', 'bg300', 'lock', 'manual']});
    expect((hc.policy, hc.options.length), ('lock', 5));
  });

  test('a hidden account closes after its time in the background, a listed one never', () {
    expect(backgroundSeconds('bg0'), 0);
    expect(backgroundSeconds('bg60'), 60);
    expect(backgroundSeconds('bg300'), 300);
    expect(backgroundSeconds('lock'), isNull);
    expect(backgroundSeconds('manual'), isNull);
    expect(closesAfter(true, 'bg0', Duration.zero), true);
    expect(closesAfter(true, 'bg60', const Duration(seconds: 59)), false);
    expect(closesAfter(true, 'bg60', const Duration(seconds: 60)), true);
    expect(closesAfter(true, 'bg300', const Duration(minutes: 4)), false);
    expect(closesAfter(true, 'manual', const Duration(days: 1)), false);
    expect(closesAfter(true, 'lock', const Duration(days: 1)), false);
    expect(closesAfter(false, 'bg0', const Duration(days: 1)), false, reason: 'listed accounts stay open');
    expect(closesOnLock(true, 'lock'), true);
    expect(closesOnLock(true, 'bg60'), false);
    expect(closesOnLock(false, 'lock'), false);
  });

  test('the disguised icon and neutral notifications are kept in the preferences', () {
    const p = Prefs();
    expect((p.appIcon, p.neutralNotifications), ('default', false));
    final j = p.copyWith(appIcon: 'notes', neutralNotifications: true).toJson();
    final back = Prefs.fromJson(j);
    expect((back.appIcon, back.neutralNotifications), ('notes', true));
    // An unknown icon (an older or newer build) reads as the standard one.
    expect(Prefs.fromJson({'appIcon': 'rocket'}).appIcon, 'default');
    expect(kAppIcons, ['default', 'weather', 'notes', 'calc']);
  });

  test('neutral notifications: the icon name and a sentence that says nothing', () {
    expect(neutralNotificationText('en', 'weather', false), isNull);
    expect(neutralNotificationText('en', 'default', true), isNull, reason: 'not with the standard icon');
    final (title, body) = neutralNotificationText('en', 'weather', true)!;
    expect(title, 'Weather');
    expect(body, 'You have a new notification');
    expect(neutralNotificationText('ro', 'calc', true)!.$1, 'Calculator');
    expect(neutralNotificationText('de', 'notes', true)!.$1, 'Notizen');
  });

  test('every language has the new strings', () {
    for (final lang in ['en', 'ro', 'it', 'de', 'es', 'fr', 'pt', 'nl', 'pl', 'tr', 'ru', 'uk', 'ar', 'fa', 'hi', 'id', 'vi', 'zh', 'ja', 'ko', 'bn', 'bg', 'fi']) {
      for (final key in [
        'guard.title',
        'guard.duressLead',
        'guard.attemptsLead',
        'guard.scopeAllHint',
        'guard.hc.bg60',
        'guard.hc.lockHint',
        'mobile.disguise.weather',
        'mobile.disguise.iosNote',
        'mobile.disguise.androidNote',
      ]) {
        expect(translate(lang, key), isNot(key), reason: '$lang $key');
      }
      expect(translate(lang, 'guard.attemptsN', count: 5), contains('5'), reason: lang);
    }
  });
}
