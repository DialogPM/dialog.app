// Apps with accessibility access that can still read what Dialog shows (Android): the rules.
// Kept free of Flutter and of the app's state so they can be tested alone
// (test/accessibility_access_test.dart). The list comes from DialogActivity.kt
// (services/accessibility_access.dart); the notice is features/settings/accessibility_notice.dart.
//
// An enabled accessibility service can read all the text on screen, screen security or not.
// Android 14+ lets an app withhold its content from every service that does not declare itself
// an accessibility tool (a screen reader and the like); Dialog does so while screen security is
// on. Services of apps that come with the phone are not mentioned: the user did not install
// them and cannot do much about them.

/// Android version from which an app can withhold its content from services that are not
/// accessibility tools (View.setAccessibilityDataSensitive).
const int kAccessibilityDataSensitiveSdk = 34;

/// An enabled accessibility service of an app that is not part of the system image.
class AccessibilityApp {
  const AccessibilityApp({required this.package, required this.label, required this.tool});

  /// The app's package name: what is remembered once the user was told about it.
  final String package;

  /// The app's name as the phone shows it.
  final String label;

  /// The service declares itself an accessibility tool (Android 12+), so Android 14+ still
  /// shows it Dialog's content.
  final bool tool;

  factory AccessibilityApp.fromMap(Map<dynamic, dynamic> m) {
    final package = '${m['package'] ?? ''}';
    final label = '${m['label'] ?? ''}'.trim();
    return AccessibilityApp(package: package, label: label.isEmpty ? package : label, tool: m['tool'] == true);
  }
}

/// Whether [app] can read Dialog's screen: always below Android 14 or with screen security
/// off ([protectionOn]); with it on, only if the service is an accessibility tool.
bool accessibilityAppCanRead(AccessibilityApp app, {required int sdk, required bool protectionOn}) => sdk < kAccessibilityDataSensitiveSdk || !protectionOn || app.tool;

/// The apps the user is told about: those of [apps] that can read Dialog's screen, without
/// duplicates or empty package names, in the order given.
List<AccessibilityApp> accessibilityAppsThatCanRead(List<AccessibilityApp> apps, {required int sdk, required bool protectionOn}) {
  final seen = <String>{};
  return [
    for (final a in apps)
      if (a.package.isNotEmpty && accessibilityAppCanRead(a, sdk: sdk, protectionOn: protectionOn) && seen.add(a.package)) a,
  ];
}

/// The apps still to announce once: those of [reading] whose package is not in [announced].
List<AccessibilityApp> accessibilityAppsToAnnounce(List<AccessibilityApp> reading, Set<String> announced) => [
  for (final a in reading)
    if (!announced.contains(a.package)) a,
];
