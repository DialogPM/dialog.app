// Picking files / photos, saving and sharing decrypted attachments.

import 'dart:async';
import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/foundation.dart';
import 'package:image_picker/image_picker.dart';
import 'package:mime/mime.dart';
import 'package:share_plus/share_plus.dart';

import '../app/globals.dart';
import '../state/actions.dart';
import 'media.dart';

class PickedFile {
  final String path;
  final String name;
  final String mime;
  final int? size;

  const PickedFile({required this.path, required this.name, required this.mime, this.size});

  bool get isImage => mime.startsWith('image/');
  bool get isVideo => mime.startsWith('video/');

  static PickedFile fromPath(String path, {String? name}) {
    final n = name ?? path.split(Platform.pathSeparator).last;
    int? size;
    try {
      size = File(path).lengthSync();
    } catch (_) {}
    return PickedFile(path: path, name: n, mime: lookupMimeType(n) ?? lookupMimeType(path) ?? 'application/octet-stream', size: size);
  }
}

Future<String> _tempCopy(String name, Uint8List bytes) async {
  final f = File(await appTempPath('pick-$name'));
  await f.writeAsBytes(bytes, flush: true);
  return f.path;
}

/// Removes the temporary copies of picked files once they were sent or dropped (the files the
/// user picked in place are left alone).
void discardPicked(Iterable<PickedFile> files) {
  for (final f in files) {
    unawaited(deleteTempCopy(f.path));
  }
}

/// Picks files. [kind]: "any" | "media" | "image" | "video" (one) | "contacts" (.vcf / .csv) | "backup"
/// (a backup file: any type, the system knows no type for .dlgbackup).
Future<List<PickedFile>> pickFiles({String kind = 'any', bool multiple = false}) => whilePicking(() => _pickFiles(kind, multiple));

Future<List<PickedFile>> _pickFiles(String kind, bool multiple) async {
  try {
    if (isMobilePlatform && kind == 'video') {
      final f = await ImagePicker().pickVideo(source: ImageSource.gallery);
      return f == null ? const [] : [PickedFile.fromPath(f.path, name: f.name)];
    }
    if (isMobilePlatform && (kind == 'media' || kind == 'image')) {
      final picker = ImagePicker();
      if (kind == 'image' && !multiple) {
        final f = await picker.pickImage(source: ImageSource.gallery);
        return f == null ? const [] : [PickedFile.fromPath(f.path, name: f.name)];
      }
      if (kind == 'media' && !multiple) {
        final f = await picker.pickMedia();
        return f == null ? const [] : [PickedFile.fromPath(f.path, name: f.name)];
      }
      final list = kind == 'image' ? await picker.pickMultiImage() : await picker.pickMultipleMedia();
      return list.map((f) => PickedFile.fromPath(f.path, name: f.name)).toList();
    }
    final type = switch (kind) { 'media' => FileType.media, 'image' => FileType.image, 'video' => FileType.video, 'contacts' => FileType.custom, _ => FileType.any };
    final ext = kind == 'contacts' ? const ['vcf', 'csv'] : null;
    final files = multiple
        ? await FilePicker.pickFiles(type: type, allowedExtensions: ext)
        : [?(await FilePicker.pickFile(type: type, allowedExtensions: ext))];
    final out = <PickedFile>[];
    for (final f in files) {
      final path = f.path ?? await _tempCopy(f.name, await f.readAsBytes());
      out.add(PickedFile.fromPath(path, name: f.name));
    }
    return out;
  } catch (e) {
    debugPrint('pick failed: $e');
    notifyError(e);
    return const [];
  }
}

/// Runs [pick] (one photo or video) and removes what the picker leaves besides the file it
/// returns: on Android the original of a photo made smaller, or what the camera wrote when the
/// user went back without keeping it.
Future<XFile?> _pickOne(Future<XFile?> Function() pick) => whilePicking(() async {
      if (!Platform.isAndroid) return pick();
      final before = await pickerLeftovers();
      XFile? f;
      try {
        f = await pick();
        // Picked now, whenever the camera wrote it: the lock leaves a file this new alone.
        if (f != null) await File(f.path).setLastModified(DateTime.now()).catchError((Object _) {});
        return f;
      } finally {
        await dropPickerLeftovers(before, f?.path);
      }
    });

/// A photo from the gallery, made smaller when a size is given. Delete it with [deleteTempCopy].
Future<XFile?> pickGalleryImage({double? maxWidth, double? maxHeight, int? imageQuality, bool requestFullMetadata = true}) => _pickOne(() => ImagePicker().pickImage(
      source: ImageSource.gallery,
      maxWidth: maxWidth,
      maxHeight: maxHeight,
      imageQuality: imageQuality,
      requestFullMetadata: requestFullMetadata,
    ));

/// Takes a photo with the camera (Android / iOS).
Future<PickedFile?> takePhoto() async {
  try {
    final f = await _pickOne(() => ImagePicker().pickImage(source: ImageSource.camera, maxWidth: 2560, maxHeight: 2560, imageQuality: 88));
    return f == null ? null : PickedFile.fromPath(f.path, name: f.name);
  } catch (e) {
    notifyError(e);
    return null;
  }
}

/// A photo of the user's for a chat background: a JPEG about the size of the screen. Null when
/// none was chosen.
Future<PickedFile?> pickBackgroundPhoto() async {
  try {
    final f = await pickGalleryImage(maxWidth: 1600, maxHeight: 2400, imageQuality: 82, requestFullMetadata: false);
    return f == null ? null : PickedFile.fromPath(f.path, name: f.name);
  } catch (e) {
    notifyError(e);
    return null;
  }
}

/// Records a video with the camera (Android / iOS); it is sent like one from the gallery.
/// [limit]: the camera stops by itself there, where its app knows how.
Future<PickedFile?> recordVideo({Duration? limit}) async {
  try {
    final f = await _pickOne(() => ImagePicker().pickVideo(source: ImageSource.camera, maxDuration: limit));
    return f == null ? null : PickedFile.fromPath(f.path, name: f.name);
  } catch (e) {
    notifyError(e);
    return null;
  }
}

/// Lets the user choose where to save a decrypted file (system "save as" / document picker).
Future<bool> saveFileAs(String localPath, String fileName, String mime) async {
  final bytes = await loadMedia(localPath);
  if (bytes == null) return false;
  return saveBytesAs(bytes, fileName, mime);
}

/// The same for bytes made by the app (a QR code).
Future<bool> saveBytesAs(Uint8List bytes, String fileName, String mime) async {
  final name = plainFileName(fileName);
  try {
    return await FilePicker.saveFile(fileName: name, bytes: bytes, mimeType: mime) != null;
  } finally {
    // On iOS the plugin writes the file to `tmp/<name>` for the system to copy, and leaves it
    // there, whether it was saved or not.
    if (Platform.isIOS) {
      try {
        await File('${Directory.systemTemp.path}/$name').delete();
      } catch (_) {}
    }
  }
}

/// [name] (from a message) as the name of a file, never a path.
String plainFileName(String name) {
  final safe = name.replaceAll(RegExp(r'[/\\:*?"<>|\x00-\x1f]'), '_').trim();
  return safe.isEmpty || safe == '.' || safe == '..' ? 'file' : safe;
}

/// Hands bytes made by the app to the share sheet, through a temporary file.
Future<void> shareBytes(Uint8List bytes, String fileName, String mime) async {
  final f = await newExportFile(fileName);
  await f.writeAsBytes(bytes, flush: true);
  await shareExport(f, mime);
}

/// Shares a media file: the share sheet needs a real file, so a temporary decrypted copy is
/// made and removed once the sheet is closed.
Future<void> shareFile(String localPath, String fileName, String mime) async {
  await _share(await exportMedia(localPath, fileName), fileName, mime);
}

Future<void> _share(File file, String name, String mime) async {
  holdShareCache();
  try {
    await SharePlus.instance.share(ShareParams(files: [XFile(file.path, mimeType: mime, name: name)]));
  } finally {
    // The receiving app may still be reading it for a moment.
    unawaited(Future.delayed(const Duration(minutes: 2), () async {
      await discardExport(file);
      await releaseShareCache();
    }));
  }
}

/// Hands a file the app wrote with [newExportFile] to the share sheet ("save to files", send
/// to another app) and removes it afterwards.
Future<void> shareExport(File file, String mime) => _share(file, file.uri.pathSegments.last, mime);

Future<void> shareText(String text, {String? subject}) async {
  await SharePlus.instance.share(ShareParams(text: text, subject: subject));
}
