// Wraps a sensitive screen (password entry, the 24 words, the safety number): while it is
// shown, screenshots are blocked and, on Android, touches through other apps' overlays are
// refused (services/security.dart, holdSensitiveScreen).

import 'dart:async';

import 'package:flutter/widgets.dart';

import '../services/security.dart';

class SensitiveScreen extends StatefulWidget {
  const SensitiveScreen({super.key, required this.child});

  final Widget child;

  @override
  State<SensitiveScreen> createState() => _SensitiveScreenState();
}

class _SensitiveScreenState extends State<SensitiveScreen> {
  late final Future<void> Function() _release;

  @override
  void initState() {
    super.initState();
    _release = holdSensitiveScreen();
  }

  @override
  void dispose() {
    unawaited(_release());
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}
