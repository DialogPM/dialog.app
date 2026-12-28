// What may be entered as a proxy, checked before it goes to the core. The core has the last word
// (chat-core proxy.rs), with the same rules.

import 'dart:io' show InternetAddress, InternetAddressType;

import '../core/models.dart';

/// Host name, IPv4 or IPv6 (with or without brackets). "socks5://" in front of it is accepted;
/// another scheme, a port, a user name or a path is not.
bool validProxyHost(String input) {
  var h = input.trim();
  final scheme = RegExp(r'^([^:/]*)://').firstMatch(h);
  if (scheme != null) {
    if (!RegExp(r'^socks5h?$', caseSensitive: false).hasMatch(scheme[1]!)) return false;
    h = h.substring(scheme.end).replaceAll(RegExp(r'/+$'), '');
  }
  final v6 = RegExp(r'^\[(.*)\]$').firstMatch(h)?[1] ?? h;
  if (v6.contains(':')) return !v6.contains('%') && InternetAddress.tryParse(v6)?.type == InternetAddressType.IPv6;
  if (h.isEmpty || h.length > 253 || RegExp(r'[\s%\[\]/\\?#@<>^|]').hasMatch(h)) return false;
  // Only digits and dots: an IPv4 address or nothing.
  if (RegExp(r'^[0-9.]+$').hasMatch(h)) return InternetAddress.tryParse(h) != null;
  return true;
}

/// 1 to 65535, else null.
int? parseProxyPort(String input) {
  final s = input.trim();
  final n = RegExp(r'^\d{1,5}$').hasMatch(s) ? int.parse(s) : 0;
  return n >= 1 && n <= 65535 ? n : null;
}

/// What is wrong, field by field (translation keys; null: nothing).
({String? host, String? port, String? username}) proxyProblems({required String host, required String port, required String username, required String password}) => (
      host: validProxyHost(host) ? null : 'proxy.badHost',
      port: parseProxyPort(port) != null ? null : 'proxy.badPort',
      username: password.isNotEmpty && username.trim().isEmpty ? 'proxy.badUsername' : null,
    );

/// What goes to the core: an empty password field next to a saved password keeps that one.
Json proxyRequest({required bool enabled, required String host, required String port, required String username, required String password, required bool hasPassword}) => {
      'enabled': enabled,
      'host': host.trim(),
      'port': parseProxyPort(port) ?? 0,
      'username': username.trim(),
      if (password.isNotEmpty || !hasPassword) 'password': password,
    };
