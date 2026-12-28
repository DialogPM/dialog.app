import 'dart:async';
import 'dart:convert';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/services/video_frame.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

(Message, Attachment) _video(String id, {int size = 1000, String? path = '/media/v', String? thumbnail, String? viewOnce}) {
  final m = Message.fromJson({
    'id': 'm-$id',
    'kind': 'video',
    'view_once': viewOnce,
    'attachments': [
      {'id': id, 'mime': 'video/mp4', 'file_name': 'v.mp4', 'size': size, 'download_state': 'done', 'local_path': path, 'thumbnail': thumbnail},
    ],
  });
  return (m, m.attachments.single);
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('dialog/video');
  final messenger = TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  final core = <(String, Map<String, dynamic>)>[];
  final native = <Map<Object?, Object?>>[];
  Object? answer;

  setUp(() {
    debugVideoFrames = true;
    core.clear();
    native.clear();
    answer = {'jpeg': Uint8List.fromList([1, 2, 3]), 'width': 720, 'height': 1280, 'durationMs': 4000};
    messenger.setMockMethodCallHandler(channel, (call) async {
      native.add(call.arguments as Map<Object?, Object?>);
      return answer;
    });
    backend = Backend((cmd, req) async {
      core.add((cmd, jsonDecode(req) as Map<String, dynamic>));
      return cmd == 'read_media' ? jsonEncode(base64Encode([9, 9])) : 'null';
    }, const Stream.empty());
  });
  tearDown(() {
    debugVideoFrames = false;
    messenger.setMockMethodCallHandler(channel, null);
  });

  test('a frame comes back with the size and length of the video; failures are null', () async {
    final f = await videoFrameOfFile('/v.mp4');
    expect((f!.width, f.height, f.durationMs), (720, 1280, 4000));
    expect(f.dataUrl, 'data:image/jpeg;base64,AQID');
    answer = null;
    expect(await videoFrameOfFile('/v.mp4'), isNull);
    messenger.setMockMethodCallHandler(channel, (_) async => throw PlatformException(code: 'x'));
    expect(await videoFrameOfFile('/v.mp4'), isNull);
  });

  test('the frame goes with the outgoing video only when there is one', () {
    const with_ = OutgoingAttachment(path: 'p', fileName: 'a.mp4', mime: 'video/mp4', kind: 'video', thumbnail: 'data:x');
    const without = OutgoingAttachment(path: 'p', fileName: 'a.mp4', mime: 'video/mp4', kind: 'video');
    expect(with_.toJson()['thumbnail'], 'data:x');
    expect(without.toJson().containsKey('thumbnail'), isFalse);
  });

  test('the size of a shrunk video', () {
    expect(shrunkVideoSize(3840, 2160), (width: 1280, height: 720));
    expect(shrunkVideoSize(1080, 1920), (width: 720, height: 1280));
    expect(shrunkVideoSize(1440, 1440), (width: 720, height: 720));
    expect(shrunkVideoSize(640, 480), (width: 640, height: 480));
  });

  test('a local video without a frame gets one from memory, once', () async {
    final (m, a) = _video('a1');
    requestVideoFrame(m, a, wanted: () => true);
    requestVideoFrame(m, a, wanted: () => true);
    await pumpEventQueue();
    requestVideoFrame(m, a, wanted: () => true);
    await pumpEventQueue();
    expect(core.map((c) => c.$1), ['read_media', 'set_attachment_thumbnail']);
    expect(core.last.$2, {'message_id': 'm-a1', 'attachment_id': 'a1', 'thumbnail': 'data:image/jpeg;base64,AQID'});
    expect(native.single.keys, unorderedEquals(['bytes', 'mime']), reason: 'no file is involved');
  });

  test('a tile gone before its turn is not tried, and may ask again', () async {
    final (m, a) = _video('b1');
    requestVideoFrame(m, a, wanted: () => false);
    await pumpEventQueue();
    expect(core, isEmpty);
    requestVideoFrame(m, a, wanted: () => true);
    await pumpEventQueue();
    expect(core, hasLength(2));
  });

  test('never for view once, large, not downloaded or already illustrated videos', () async {
    for (final (m, a) in [
      _video('c1', viewOnce: 'unopened'),
      _video('c2', size: kMaxFrameSource + 1),
      _video('c3', path: null),
      _video('c4', thumbnail: 'data:image/jpeg;base64,AQID'),
    ]) {
      requestVideoFrame(m, a, wanted: () => true);
    }
    await pumpEventQueue();
    final (once, a) = _video('c5', viewOnce: 'unopened');
    await storeFrameOfOpenVideo(once, a, '/tmp/copy.mp4');
    expect(core, isEmpty);
    expect(native, isEmpty);
  });

  test('a large video gets its frame from the copy the viewer has open', () async {
    final (m, a) = _video('d1', size: kMaxFrameSource + 1);
    await storeFrameOfOpenVideo(m, a, '/tmp/copy.mp4');
    expect(native.single, {'path': '/tmp/copy.mp4'});
    expect(core.single.$1, 'set_attachment_thumbnail');
  });
}
