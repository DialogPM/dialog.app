// Plaintext copies left by the plugins in the temporary directory (services/media.dart): the
// share sheet's, the pickers' and the camera's go, everything else there stays.

import 'dart:io';

import 'package:chatapp/services/files.dart';
import 'package:chatapp/services/media.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _uuid = '3f2b8c1e-12ab-4000-8000-00000000000a';
const _uuid2 = '3F2B8C1E-12AB-4000-8000-00000000000B';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  // One for the whole file: media.dart remembers where it is.
  final dir = Directory.systemTemp.createTempSync('sweep');

  setUp(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(const MethodChannel('plugins.flutter.io/path_provider'), (_) async => dir.path);
    for (final e in dir.listSync()) {
      e.deleteSync(recursive: true);
    }
  });
  tearDownAll(() => dir.deleteSync(recursive: true));

  File put(String name, {Duration age = Duration.zero}) => File('${dir.path}/$name')
    ..createSync(recursive: true)
    ..writeAsBytesSync([1])
    ..setLastModifiedSync(DateTime.now().subtract(age));
  bool there(String name) => FileSystemEntity.typeSync('${dir.path}/$name') != FileSystemEntityType.notFound;

  // Other things a cache directory holds, some with names close to the plugins'.
  const others = ['incoming.wav', 'WebView/data', 'backup-staging/x', '$_uuid-x/a', 'x$_uuid.jpg', '$_uuid.db', '3f2b8c1e.jpg', 'my_scaled_a.jpg', 'share_plus2/a'];

  test('names left by the pickers', () {
    for (final n in ['scaled_a.jpg', 'scaled_$_uuid.jpg', '$_uuid.jpg', '${_uuid}8123456789.jpg', '${_uuid}8123456789.mp4']) {
      expect(isPickerLeftover(n, folder: false), isTrue, reason: n);
      expect(isPickerLeftover(n, folder: true), isFalse, reason: n);
    }
    for (final n in [_uuid, _uuid2]) {
      expect(isPickerLeftover(n, folder: true), isTrue, reason: n);
      expect(isPickerLeftover(n, folder: false), isFalse, reason: n);
    }
    for (final n in ['', 'scaled_', 'image.jpg', '$_uuid.txt', '$_uuid.jpg.db', ' $_uuid', '${_uuid}0', '3f2b8c1e12ab400080000000000000aa', 'g${_uuid.substring(1)}']) {
      expect(isPickerLeftover(n, folder: false) || isPickerLeftover(n, folder: true), isFalse, reason: n);
    }
  });

  test('at the start everything of the plugins goes, the rest stays', () async {
    final ours = ['share_plus/a.pdf', '$_uuid/photo.jpg', '$_uuid2/doc.pdf', '${_uuid}123.jpg', 'scaled_a.jpg'];
    [...ours, ...others].forEach(put);
    await wipeAppTemp();
    for (final n in ours) {
      expect(there(n), isFalse, reason: n);
    }
    for (final n in others) {
      expect(there(n), isTrue, reason: n);
    }
  });

  test('a lock spares what was just picked, what a picker is writing and what is being shared', () async {
    const minute = Duration(minutes: 1), old = Duration(minutes: 5);
    put('scaled_new.jpg');
    put('${_uuid}1.jpg', age: old);
    put('share_plus/a.pdf', age: old);
    holdShareCache();
    await whilePicking(() => wipeAppTemp(olderThan: minute));
    expect([there('scaled_new.jpg'), there('${_uuid}1.jpg'), there('share_plus/a.pdf')], [true, true, true]);
    await releaseShareCache();
    expect(there('share_plus'), isFalse);
    put('share_plus/b.pdf', age: old);
    await wipeAppTemp(olderThan: minute);
    expect([there('scaled_new.jpg'), there('${_uuid}1.jpg'), there('share_plus/b.pdf')], [true, false, false]);
  });

  test('two shares: the copies go after the last one', () async {
    holdShareCache();
    holdShareCache();
    put('share_plus/a.pdf');
    await releaseShareCache();
    expect(there('share_plus/a.pdf'), isTrue);
    await releaseShareCache();
    expect(there('share_plus'), isFalse);
  });

  test('the periodic sweep', () async {
    const day = Duration(days: 1);
    for (final n in others) {
      put(n, age: day * 40);
    }
    put('share_plus/old.pdf', age: const Duration(minutes: 5));
    put('share_plus/new.pdf');
    put('${_uuid}1.jpg', age: day * 31);
    put('${_uuid}2.jpg', age: day);
    put('$_uuid/recent.jpg', age: day);
    await sweepTempMedia(day * 30);
    expect([there('share_plus/old.pdf'), there('share_plus/new.pdf')], [false, true]);
    expect([there('${_uuid}1.jpg'), there('${_uuid}2.jpg'), there('$_uuid/recent.jpg')], [false, true, true]);
    for (final n in others) {
      expect(there(n), isTrue, reason: n);
    }
  });

  test('after one pick only the file returned stays, with what was there before', () async {
    put('$_uuid/earlier.jpg');
    final before = await pickerLeftovers();
    put('$_uuid2/photo.jpg');
    final kept = put('scaled_photo.jpg');
    put('other.txt');
    await dropPickerLeftovers(before, kept.path);
    expect([there('$_uuid/earlier.jpg'), there(_uuid2), there('scaled_photo.jpg'), there('other.txt')], [true, false, true, true]);
    // Nothing chosen.
    await dropPickerLeftovers(before, null);
    expect([there('$_uuid/earlier.jpg'), there('scaled_photo.jpg')], [true, false]);
  });

  test("a picked copy goes with its folder, unless something else is in it", () async {
    final a = put('$_uuid/a.jpg');
    await deleteTempCopy(a.path);
    expect(there(_uuid), isFalse);
    final b = put('$_uuid2/b.jpg');
    put('$_uuid2/c.jpg');
    await deleteTempCopy(b.path);
    expect([there('$_uuid2/b.jpg'), there('$_uuid2/c.jpg')], [false, true]);
  });

  test('a name from a message is never a path', () {
    expect(plainFileName('a.pdf'), 'a.pdf');
    expect(plainFileName('../../Library/x.db'), '.._.._Library_x.db');
    for (final n in ['', ' ', '.', '..']) {
      expect(plainFileName(n), 'file');
    }
  });
}
