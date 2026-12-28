// "Messages from new people" (privacy `messages_from`) and "Who can call you" (call settings
// `calls_from`): what the settings page reads from the core, and the strings it shows for each
// choice in every language.
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/l10n/strings.g.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('messages from new people: requests unless the core says everyone', () {
    final base = {'last_seen': 'everyone', 'read_receipts': true, 'typing_indicators': true};
    expect(PrivacySettings.fromJson(base).messagesFrom, MessagesFrom.requests, reason: 'an older core sends no field');
    expect(PrivacySettings.fromJson({...base, 'messages_from': 'everyone'}).messagesFrom, MessagesFrom.everyone);
    expect(PrivacySettings.fromJson({...base, 'messages_from': 'requests'}).messagesFrom, MessagesFrom.requests);
    expect(MessagesFrom.parse('contacts'), MessagesFrom.requests, reason: 'an unknown value reads as the default');
    expect(MessagesFrom.everyone.name, 'everyone', reason: 'the value sent to the core');
  });

  test('who can call: everyone unless the core says accepted', () {
    expect(CallSettings.defaults.callsFrom, CallsFrom.everyone);
    expect(CallSettings.fromJson({}).callsFrom, CallsFrom.everyone, reason: 'an older core sends no field');
    expect(CallSettings.fromJson({'calls_from': 'accepted'}).callsFrom, CallsFrom.accepted);
    expect(CallSettings.fromJson({'calls_from': 'friends'}).callsFrom, CallsFrom.everyone);
    expect(CallSettings.fromJson({'calls_from': 'accepted'}), isNot(CallSettings.defaults), reason: 'a change is seen by the page');
    expect(CallsFrom.accepted.name, 'accepted');
  });

  test('every choice has its label and hint in every language', () {
    final keys = [
      'settings.privacy.messagesFrom',
      for (final v in MessagesFrom.values) ...['settings.privacy.messagesFrom_${v.name}', 'settings.privacy.messagesFromHint_${v.name}'],
      'settings.calls.from',
      for (final v in CallsFrom.values) ...['settings.calls.from_${v.name}', 'settings.calls.fromHint_${v.name}'],
    ];
    for (final lang in kStrings.keys) {
      for (final k in keys) {
        expect(kStrings[lang]![k], isNotNull, reason: '$lang: $k');
        expect(kStrings[lang]![k], isNotEmpty, reason: '$lang: $k');
      }
    }
    // Translated, not copied from English (the short labels may coincide in a few languages).
    expect(kStrings['ro']!['settings.privacy.messagesFromHint_everyone'], isNot(kStrings['en']!['settings.privacy.messagesFromHint_everyone']));
  });
}
