import 'package:chatapp/state/accessibility_access.dart';
import 'package:chatapp/state/prefs.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  const reader = AccessibilityApp(package: 'org.example.reader', label: 'Reader', tool: true);
  const helper = AccessibilityApp(package: 'org.example.helper', label: 'Helper', tool: false);

  group('who can read the screen', () {
    test('below Android 14 every app with accessibility access can', () {
      for (final on in [true, false]) {
        expect(accessibilityAppsThatCanRead([reader, helper], sdk: 33, protectionOn: on).map((a) => a.package), [reader.package, helper.package]);
      }
    });

    test('Android 14+ with screen security on: only accessibility tools still can', () {
      expect(accessibilityAppsThatCanRead([reader, helper], sdk: 34, protectionOn: true), [reader]);
      expect(accessibilityAppCanRead(helper, sdk: 35, protectionOn: true), isFalse);
    });

    test('Android 14+ with screen security off: every app can', () {
      expect(accessibilityAppsThatCanRead([reader, helper], sdk: 34, protectionOn: false), [reader, helper]);
    });

    test('duplicates and empty package names are dropped', () {
      const dup = AccessibilityApp(package: 'org.example.helper', label: 'Helper 2', tool: false);
      const empty = AccessibilityApp(package: '', label: '', tool: false);
      expect(accessibilityAppsThatCanRead([helper, dup, empty], sdk: 30, protectionOn: true), [helper]);
    });
  });

  test('from the native map: the label falls back to the package', () {
    final a = AccessibilityApp.fromMap({'package': 'org.example.x', 'label': '  ', 'tool': true});
    expect(a.label, 'org.example.x');
    expect(a.tool, isTrue);
    expect(AccessibilityApp.fromMap({'package': 'p'}).tool, isFalse);
  });

  test('each app is announced once', () {
    expect(accessibilityAppsToAnnounce([reader, helper], const {}), [reader, helper]);
    expect(accessibilityAppsToAnnounce([reader, helper], {reader.package}), [helper]);
    expect(accessibilityAppsToAnnounce([reader, helper], {reader.package, helper.package}), isEmpty);
  });

  test('the announced apps survive a restart (prefs JSON)', () {
    final p = const Prefs().copyWith(accessibilityAnnounced: {'org.example.helper'});
    expect(Prefs.fromJson(p.toJson()).accessibilityAnnounced, {'org.example.helper'});
    expect(Prefs.fromJson(const {}).accessibilityAnnounced, isEmpty);
  });
}
