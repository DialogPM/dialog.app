// What a phone short of memory does differently (services/device_class.dart, services/media.dart).

import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/services/device_class.dart';
import 'package:chatapp/services/media.dart';
import 'package:flutter/painting.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('dialog/device');
  final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  final reads = <String>[];
  final sizes = <String, int>{};

  setUp(() {
    reads.clear();
    sizes.clear();
    backend = Backend((cmd, req) async {
      final path = (jsonDecode(req) as Map)['path'] as String;
      reads.add(path);
      return jsonEncode(base64Encode(Uint8List(sizes[path]!)));
    }, const Stream.empty());
  });

  tearDown(() async {
    deviceClassOverride = null;
    messenger.setMockMethodCallHandler(channel, null);
    await readDeviceClass();
    dropMemoryCaches();
    await applyDeviceClass((_, _) async => 'null');
  });

  test('the phone says what it is; no answer is a normal phone; a setting would win', () async {
    expect(deviceClass, DeviceClass.normal);
    messenger.setMockMethodCallHandler(channel, (c) async => c.method == 'lowMemory');
    await readDeviceClass();
    expect(lowMemoryDevice, isTrue);
    deviceClassOverride = DeviceClass.normal;
    expect(lowMemoryDevice, isFalse);
    deviceClassOverride = null;
    messenger.setMockMethodCallHandler(channel, (c) async => throw PlatformException(code: 'x'));
    await readDeviceClass();
    expect(lowMemoryDevice, isFalse);
  });

  test('image cache limits, and the core is told', () async {
    final told = <(String, String)>[];
    Future<String> invoke(String cmd, String req) async {
      told.add((cmd, req));
      return 'null';
    }

    final cache = PaintingBinding.instance.imageCache;
    await applyDeviceClass(invoke);
    expect((cache.maximumSizeBytes, cache.maximumSize), (100 << 20, 1000), reason: "Flutter's own limits");
    deviceClassOverride = DeviceClass.lowMemory;
    await applyDeviceClass(invoke);
    expect((cache.maximumSizeBytes, cache.maximumSize), (kLowMemoryImageCacheBytes, kLowMemoryImageCacheCount));
    expect(told, [('set_low_memory', '{"on":false}'), ('set_low_memory', '{"on":true}')]);
    // A core that refuses costs nothing.
    await applyDeviceClass((_, _) async => throw StateError('x'));
  });

  test('decrypted media: 64 MB, or 12 MB on a low-memory phone', () async {
    for (final n in ['a', 'b', 'c', 'd']) {
      sizes[n] = 5 << 20;
    }
    for (final n in sizes.keys.toList()) {
      await loadMedia(n);
    }
    await pumpEventQueue();
    expect(mediaCacheBytes, 20 << 20);
    dropMemoryCaches();
    expect(mediaCacheBytes, 0);

    deviceClassOverride = DeviceClass.lowMemory;
    for (final n in sizes.keys.toList()) {
      await loadMedia(n);
    }
    await pumpEventQueue();
    expect(mediaCacheBytes, 10 << 20, reason: 'the two last ones');
    reads.clear();
    await loadMedia('d');
    expect(reads, isEmpty);
    await loadMedia('a');
    expect(reads, ['a']);
    // A file larger than all that may be kept is given, not kept.
    sizes['big'] = 13 << 20;
    expect((await loadMedia('big'))!.length, 13 << 20);
    expect(mediaCacheBytes, 10 << 20);
  });

  test('images are decoded at the size they are shown', () {
    int width({double w = 300, double h = 200, double? ratio = 1.5}) =>
        coverDecodeWidth(normal: 900, width: w, height: h, devicePixelRatio: 2, ratio: ratio);
    expect((width(), maxDisplaySide), (900, kMaxDisplaySide));
    deviceClassOverride = DeviceClass.lowMemory;
    expect(width(), 600);
    expect(width(w: 148.5, h: 148.5), 446, reason: 'covers the height of the tile');
    expect(width(w: 148.5, h: 148.5, ratio: .5), 297);
    expect(width(ratio: 10), 900, reason: 'never more than elsewhere');
    expect(width(ratio: null), 600);
    // The test screen is 2400 x 1800 pixels.
    expect(maxDisplaySide, 2400);
  });
}
