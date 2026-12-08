// The phone's file picker and "save as" dialog (file_picker 13+). A picked PlatformFile reads lazily (its length and
// bytes are futures): a pick here takes the size and, when asked, the bytes right away, as the screens use them.
import 'dart:typed_data';

import 'package:file_picker/file_picker.dart';

/// A file picked on the phone: its name, its path (Android copies it into the app's cache), its size and, when the
/// pick asked for them, its bytes (null when they could not be read).
class PhoneFile {
  PhoneFile(this.file, {required this.size, this.bytes});
  final PlatformFile file;
  final int size;
  final Uint8List? bytes;

  String get name => file.name;
  String? get path => file.path;

  /// Its bytes, chunk by chunk (for an upload that must not hold the whole file).
  Stream<List<int>> openRead() => file.readAsByteStream();
}

/// Picks files of the phone (one when [multiple] is false); empty when cancelled. [withData]: their bytes too.
Future<List<PhoneFile>> pickPhoneFiles({bool multiple = true, bool withData = false, List<String>? extensions, String? dialogTitle}) async {
  final type = extensions == null ? FileType.any : FileType.custom;
  final picked = multiple
      ? await FilePicker.pickFiles(dialogTitle: dialogTitle, type: type, allowedExtensions: extensions)
      : [?await FilePicker.pickFile(dialogTitle: dialogTitle, type: type, allowedExtensions: extensions)];
  return [for (final f in picked) await _read(f, withData)];
}

/// Picks one file of the phone; null when cancelled. [withData]: its bytes too.
Future<PhoneFile?> pickPhoneFile({bool withData = false, List<String>? extensions, String? dialogTitle}) async =>
    (await pickPhoneFiles(multiple: false, withData: withData, extensions: extensions, dialogTitle: dialogTitle)).firstOrNull;

Future<PhoneFile> _read(PlatformFile f, bool withData) async {
  var size = f.lengthSync();
  if (size == null) {
    try {
      size = await f.length();
    } catch (_) {}
  }
  Uint8List? bytes;
  if (withData) {
    try {
      bytes = await f.readAsBytes();
    } catch (_) {}
  }
  return PhoneFile(f, size: size ?? bytes?.length ?? 0, bytes: bytes);
}

/// Saves [bytes] as a file of the phone (the system's "save as" dialog): true when saved, false when cancelled.
Future<bool> savePhoneFile(String name, Uint8List bytes, {String? dialogTitle}) async =>
    await FilePicker.saveFile(fileName: name, bytes: bytes, dialogTitle: dialogTitle) != null;
