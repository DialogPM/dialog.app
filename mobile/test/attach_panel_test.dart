// The attachment panel of the composer (features/conversation/attach_panel.dart).

import 'dart:async';
import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'package:chatapp/app/globals.dart';
import 'package:chatapp/core/backend.dart';
import 'package:chatapp/core/models.dart';
import 'package:chatapp/features/conversation/attach_panel.dart';
import 'package:chatapp/features/conversation/composer.dart';
import 'package:chatapp/features/conversation/location.dart';
import 'package:chatapp/features/conversation/send_media.dart';
import 'package:chatapp/features/conversation/share_contacts.dart';
import 'package:chatapp/features/conversation/view_once_text.dart';
import 'package:chatapp/features/polls/create_poll.dart';
import 'package:chatapp/l10n/i18n.dart';
import 'package:chatapp/services/note_recorder.dart';
import 'package:chatapp/state/calls.dart';
import 'package:chatapp/theme/app_theme.dart';
import 'package:chatapp/theme/tokens.dart';
import 'package:chatapp/widgets/app_icon.dart';

Conversation _conv({String kind = 'direct', bool bot = false}) => Conversation.fromJson({
      'id': 'c1', 'kind': kind, 'title': 'Ana', 'peer_account_id': 'ana', 'is_admin': false, 'left': false, 'unread_count': 0,
      'archived': false, 'pinned': false, 'disappearing_seconds': 0, 'blocked': false, 'updated_at': 1,
      if (bot) 'bot': {'bot_id': 'b', 'username': 'b_bot', 'name': 'B', 'state': 'active'},
    });

final class _File extends PlatformFile {
  _File(this._path);
  final String _path;

  @override
  Uri get uri => Uri.file(_path);
  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
  @override
  String get name => uri.pathSegments.last;
}

/// The system file picker: notes the type asked for and answers with one file.
class _Files extends FilePickerPlatform {
  _Files(this.path, this.asked);
  final String path;
  final List<String> asked;

  @override
  Future<PlatformFile?> pickFile({
    String? dialogTitle,
    String? initialDirectory,
    FileType type = FileType.any,
    List<String>? allowedExtensions,
    Function(FilePickerStatus)? onFileLoading,
    int compressionQuality = 0,
    AndroidOptions androidOptions = const AndroidOptions(),
    DarwinOptions darwinOptions = const DarwinOptions(),
    WindowsOptions windowsOptions = const WindowsOptions(),
    LinuxOptions linuxOptions = const LinuxOptions(),
    WebOptions webOptions = const WebOptions(),
  }) async {
    asked.add(type.name);
    return _File(path);
  }

  @override
  Future<List<PlatformFile>> pickFiles({
    String? dialogTitle,
    String? initialDirectory,
    FileType type = FileType.any,
    List<String>? allowedExtensions,
    Function(FilePickerStatus)? onFileLoading,
    int compressionQuality = 0,
    AndroidOptions androidOptions = const AndroidOptions(),
    DarwinOptions darwinOptions = const DarwinOptions(),
    WindowsOptions windowsOptions = const WindowsOptions(),
    LinuxOptions linuxOptions = const LinuxOptions(),
    WebOptions webOptions = const WebOptions(),
  }) async {
    asked.add(type.name);
    return [_File(path)];
  }
}

void main() {
  final panel = find.byKey(const ValueKey('attach-panel'));
  final button = find.byKey(const ValueKey('attach-button'));
  Finder item(AttachKind k) => find.byKey(ValueKey('attach-${k.name}'));

  setUp(() {
    debugAttachAll = debugRecordNotes = true;
    container = ProviderContainer();
    backend = Backend((cmd, req) async => 'null', const Stream.empty());
    store.upsertConversation(_conv());
  });
  tearDown(() {
    debugAttachAll = debugRecordNotes = false;
    callState.value = null;
  });

  Future<void> pump(WidgetTester tester, {Conversation? conv, bool near = false, bool dark = false, String lang = 'en', double text = 1, Size size = const Size(390, 844)}) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = size;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        navigatorKey: navigatorKey,
        theme: buildTheme(ChatTokens.build(Direction.a, dark: dark)),
        builder: (c, child) => L10n(
          lang: lang,
          child: MediaQuery(
            data: MediaQuery.of(c).copyWith(textScaler: TextScaler.linear(text)),
            child: Directionality(textDirection: lang == 'ar' ? TextDirection.rtl : TextDirection.ltr, child: child!),
          ),
        ),
        home: Scaffold(
          body: Column(children: [
            const SizedBox(height: 66),
            Expanded(child: ListView(key: const ValueKey('messages'), children: const [SizedBox(height: 3000)])),
            Composer(conv: conv ?? _conv(), near: near),
          ]),
        ),
      ),
    ));
    await tester.pump();
  }

  Future<void> open(WidgetTester tester) async {
    await tester.tap(button);
    await tester.pumpAndSettle();
  }

  String icon(WidgetTester tester) => tester.widget<AppIcon>(find.descendant(of: button, matching: find.byType(AppIcon))).name;

  void keyboard(WidgetTester tester, double height) => tester.view.viewInsets = FakeViewPadding(bottom: height);

  testWidgets('opens under the message field and the paperclip becomes a close button', (tester) async {
    final semantics = tester.ensureSemantics();
    await pump(tester);
    expect(panel, findsNothing);
    expect(icon(tester), 'clip');
    expect(tester.getSemantics(button), isSemantics(label: 'Attach', isButton: true, hasExpandedState: true, isExpanded: false));
    await open(tester);
    expect(icon(tester), 'x');
    expect(tester.getSemantics(button), isSemantics(label: 'Attach', isButton: true, hasExpandedState: true, isExpanded: true));
    expect(tester.getTopLeft(panel).dy, greaterThanOrEqualTo(tester.getBottomLeft(find.byType(TextField)).dy));
    expect(tester.getBottomLeft(panel).dy, 844);
    // Four columns, in the order of the design.
    final at = [for (final k in AttachKind.values) tester.getTopLeft(item(k))];
    expect({for (final p in at.take(4)) p.dy}, hasLength(1));
    expect(at[4].dy, greaterThan(at[0].dy));
    expect(at[4].dx, at[0].dx);
    for (final k in AttachKind.values) {
      expect(tester.getSize(item(k)).shortestSide, greaterThanOrEqualTo(44));
    }
    await tester.tap(button);
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
    expect(icon(tester), 'clip');
    semantics.dispose();
  });

  testWidgets('closes on back, which then leaves the page', (tester) async {
    await pump(tester);
    unawaited(navigatorKey.currentState!.push(MaterialPageRoute<void>(builder: (_) => Scaffold(body: Column(children: [const Spacer(), Composer(conv: _conv())])))));
    await tester.pumpAndSettle();
    await open(tester);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
    expect(navigatorKey.currentState!.canPop(), isTrue);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(navigatorKey.currentState!.canPop(), isFalse);
  });

  testWidgets('a tap on the messages closes it, scrolling them does not', (tester) async {
    await pump(tester);
    await open(tester);
    await tester.drag(find.byKey(const ValueKey('messages')), const Offset(0, -100));
    await tester.pumpAndSettle();
    expect(panel, findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('messages')));
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
  });

  testWidgets('takes the place of the keyboard and gives it back without moving the field', (tester) async {
    await pump(tester);
    await tester.showKeyboard(find.byType(TextField));
    keyboard(tester, 300);
    await tester.pumpAndSettle();
    final y = tester.getTopLeft(find.byType(TextField)).dy;
    await tester.tap(button);
    await tester.pump();
    expect(tester.testTextInput.isVisible, isFalse);
    for (final h in [300.0, 200.0, 80.0, 0.0]) {
      keyboard(tester, h);
      await tester.pump();
      expect(tester.getTopLeft(find.byType(TextField)).dy, y, reason: 'keyboard at $h');
    }
    expect(tester.getSize(panel).height, 300);
    // The field is focused: the keyboard comes back over the panel.
    await tester.tap(find.byType(TextField));
    await tester.pump();
    expect(icon(tester), 'clip');
    expect(tester.testTextInput.isVisible, isTrue);
    for (final h in [0.0, 120.0, 300.0]) {
      keyboard(tester, h);
      await tester.pump(const Duration(milliseconds: 16));
      expect(tester.getTopLeft(find.byType(TextField)).dy, y, reason: 'keyboard at $h');
    }
    await tester.pump(const Duration(milliseconds: 600));
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
    expect(tester.getTopLeft(find.byType(TextField)).dy, y);
  });

  testWidgets('focusing the field closes it also when no keyboard comes', (tester) async {
    await pump(tester);
    await open(tester);
    await tester.tap(find.byType(TextField));
    await tester.pump(const Duration(milliseconds: 600));
    await tester.pumpAndSettle();
    expect(panel, findsNothing);
  });

  test('only what the chat allows is offered', () {
    List<AttachKind> kinds(Conversation c, {bool mobile = true, bool transfers = true, bool notes = true}) =>
        attachKinds(c, mobile: mobile, transfers: transfers, notes: notes);
    expect(kinds(_conv()), AttachKind.values);
    expect(kinds(_conv(kind: 'group')), [...AttachKind.values]..remove(AttachKind.transfer));
    expect(kinds(_conv(bot: true)), [AttachKind.photos, AttachKind.camera, AttachKind.video, AttachKind.videoNote, AttachKind.document, AttachKind.location, AttachKind.contact]);
    expect(kinds(_conv(), notes: false), [...AttachKind.values]..remove(AttachKind.videoNote));
    expect(kinds(_conv(), mobile: false, transfers: false), isNot(anyOf(contains(AttachKind.camera), contains(AttachKind.video), contains(AttachKind.transfer))));
  });

  testWidgets('a video message has its own icon and color, right after filming a video', (tester) async {
    await pump(tester);
    expect(find.descendant(of: find.byType(Composer), matching: find.byWidgetPredicate((w) => w is AppIcon && w.name == 'videonote')), findsNothing);
    await open(tester);
    expect(AttachKind.videoNote.index, AttachKind.video.index + 1);
    expect({for (final k in AttachKind.values) k.icon}, hasLength(AttachKind.values.length));
    expect({for (final k in AttachKind.values) k.hue}, hasLength(AttachKind.values.length));
    expect(find.descendant(of: item(AttachKind.videoNote), matching: find.text('Video message')), findsOneWidget);
  });

  testWidgets('a video message is not offered during a call, over a text, or where it cannot be recorded', (tester) async {
    await pump(tester);
    await open(tester);
    expect(item(AttachKind.videoNote), findsOneWidget);
    callState.value = const CallState(
      callId: 'k', conversationId: 'c1', peerAccountId: 'ana', peerName: 'Ana', outgoing: true, phase: CallPhase.active,
      video: false, cameraOn: false, remoteCameraOn: false, startedAt: 0,
    );
    await tester.pump();
    expect(item(AttachKind.videoNote), findsNothing);
    expect(item(AttachKind.video), findsOneWidget);
    callState.value = null;
    await tester.pump();
    expect(item(AttachKind.videoNote), findsOneWidget);
    await tester.tap(button);
    await tester.pumpAndSettle();

    await tester.enterText(find.byType(TextField), 'hi');
    await tester.pump(const Duration(seconds: 1));
    await open(tester);
    expect(item(AttachKind.videoNote), findsNothing);
    await tester.tap(button);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '');
    await tester.pump(const Duration(seconds: 1));

    debugRecordNotes = false;
    await open(tester);
    expect(item(AttachKind.videoNote), findsNothing);
    await tester.pumpWidget(const SizedBox());
    await tester.pump(const Duration(seconds: 5));
  });

  testWidgets('a group is not offered a direct transfer, and the grid closes up', (tester) async {
    await pump(tester, conv: _conv(kind: 'group'));
    await open(tester);
    expect(item(AttachKind.transfer), findsNothing);
    // The next one takes its place, at the start of the third row.
    expect(tester.getTopLeft(item(AttachKind.viewOnce)).dx, tester.getTopLeft(item(AttachKind.photos)).dx);
    expect(tester.getTopLeft(item(AttachKind.viewOnce)).dy, greaterThan(tester.getTopLeft(item(AttachKind.poll)).dy));
  });

  testWidgets('without internet it says that files wait', (tester) async {
    await pump(tester, near: true);
    store.set((d) => d.copyWith(connection: 'offline'));
    await open(tester);
    expect(find.textContaining('are sent when the internet returns'), findsOneWidget);
  });

  testWidgets('every button reports its own kind', (tester) async {
    final picked = <AttachKind>[];
    tester.view.devicePixelRatio = 1;
    await tester.pumpWidget(MaterialApp(
      theme: buildTheme(ChatTokens.build(Direction.a, dark: false)),
      home: L10n(lang: 'en', child: Scaffold(body: AttachPanel(kinds: AttachKind.values, onPick: picked.add))),
    ));
    for (final k in AttachKind.values) {
      await tester.tap(item(k));
    }
    expect(picked, AttachKind.values);
    tester.view.reset();
  });

  final pages = <AttachKind, Type>{
    AttachKind.location: LocationPickerPage,
    AttachKind.contact: ShareContactsPage,
    AttachKind.poll: CreatePollPage,
    AttachKind.viewOnceText: ViewOnceTextPage,
  };
  for (final MapEntry(key: kind, value: page) in pages.entries) {
    testWidgets('${kind.name} opens its page', (tester) async {
      await pump(tester);
      await open(tester);
      await tester.tap(item(kind));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.byType(page), findsOneWidget);
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });
  }

  // What each button asks the system for, and how the chosen file is sent.
  final picks = <AttachKind, (String method, String file, bool media, bool viewOnce)>{
    AttachKind.camera: ('pickImage', 'a.jpg', true, false),
    AttachKind.video: ('pickVideo', 'a.mp4', true, false),
    AttachKind.photos: ('media', 'a.jpg', true, false),
    AttachKind.document: ('any', 'a.pdf', false, false),
    AttachKind.viewOnce: ('media', 'a.jpg', true, true),
  };
  for (final MapEntry(key: kind, value: (method, file, media, viewOnce)) in picks.entries) {
    testWidgets('${kind.name} picks and opens the send screen', (tester) async {
      final asked = <String>[];
      final dir = Directory.systemTemp.createTempSync('attach-test');
      addTearDown(() => dir.deleteSync(recursive: true));
      final path = '${dir.path}/$file';
      File(path).writeAsBytesSync([1, 2, 3]);
      final messenger = tester.binding.defaultBinaryMessenger;
      const image = MethodChannel('plugins.flutter.io/image_picker');
      messenger.setMockMethodCallHandler(image, (c) async {
        asked.add(c.method);
        return path;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(image, null));
      final files = FilePickerPlatform.instance;
      FilePickerPlatform.instance = _Files(path, asked);
      addTearDown(() => FilePickerPlatform.instance = files);
      await pump(tester);
      await open(tester);
      await tester.tap(item(kind));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 500));
      expect(asked, [method]);
      final page = tester.widget<SendMediaPage>(find.byType(SendMediaPage));
      expect((page.files.single.path, page.media, page.viewOnce), (path, media, viewOnce));
      await tester.pumpWidget(const SizedBox());
      await tester.pump(const Duration(seconds: 1));
    });
  }

  for (final (name, lang, text, size, dark) in [
    ('large text on a small phone', 'de', 2.0, const Size(320, 568), false),
    ('landscape', 'en', 1.0, const Size(667, 375), true),
    ('right to left', 'ar', 1.5, const Size(390, 844), true),
  ]) {
    testWidgets('fits: $name', (tester) async {
      await pump(tester, lang: lang, text: text, size: size, dark: dark);
      await open(tester);
      expect(tester.takeException(), isNull);
      final first = tester.getCenter(item(AttachKind.photos)).dx, second = tester.getCenter(item(AttachKind.camera)).dx;
      expect(lang == 'ar' ? first > second : first < second, isTrue);
      await tester.ensureVisible(item(AttachKind.viewOnceText));
      await tester.pumpAndSettle();
      expect(tester.getBottomLeft(item(AttachKind.viewOnceText)).dy, lessThanOrEqualTo(size.height));
    });
  }
}
