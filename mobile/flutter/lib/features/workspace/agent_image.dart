// Images for an agent's CLI (Claude Code, Codex, Gemini, agy, OpenCode): from the clipboard, the gallery, the camera
// or the keyboard (Gboard's clipboard, stickers). A CLI on the server reads images only from files, so the image is
// sent to the server (PUT /api/agents/{id}/paste-image?ext=: kept in the server's cache for 7 days, outside the
// project) and its path is pasted into the CLI, as the desktop's "Mention in the CLI": `@path` for Claude Code,
// OpenCode and Gemini, the bare path for the others (Codex turns a pasted image path into an attached image).
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:image_picker/image_picker.dart';

import '../../core/api.dart';
import '../../core/native.dart';
import '../../core/widgets.dart';

/// An image ready to send: its bytes and file extension (png, jpg...).
typedef PastedImage = ({Uint8List bytes, String ext});

String extOfMime(String mime) {
  final m = mime.toLowerCase();
  if (m.contains('png')) return 'png';
  if (m.contains('gif')) return 'gif';
  if (m.contains('webp')) return 'webp';
  if (m.contains('bmp')) return 'bmp';
  return 'jpg';
}

String _extOfPath(String path) {
  final e = path.contains('.') ? path.split('.').last.toLowerCase() : '';
  return const ['png', 'gif', 'webp', 'bmp', 'jpg', 'jpeg'].contains(e) ? e : 'jpg';
}

/// The image on the phone's clipboard, or null (no image there).
Future<PastedImage?> clipboardImage() async {
  final r = await Native.call<Map>('clipboardImage');
  final path = '${r?['path'] ?? ''}';
  if (path.isEmpty) return null;
  final f = File(path);
  try {
    return (bytes: await f.readAsBytes(), ext: extOfMime('${r?['mime'] ?? ''}'));
  } finally {
    f.delete().catchError((_) => f);
  }
}

final _picker = ImagePicker();

/// Photos from the gallery (several) or one from the camera, made smaller for the link (2048 px, JPEG 85 %).
Future<List<PastedImage>> pickImages({required bool camera}) async {
  final files = camera
      ? [?await _picker.pickImage(source: ImageSource.camera, maxWidth: 2048, maxHeight: 2048, imageQuality: 85)]
      : await _picker.pickMultiImage(maxWidth: 2048, maxHeight: 2048, imageQuality: 85, limit: 10);
  return [for (final f in files) (bytes: await f.readAsBytes(), ext: _extOfPath(f.path))];
}

/// Sends the image to the server; its absolute path there.
Future<String> uploadPastedImage(Api api, String agentId, PastedImage img) async {
  final r = await api.upload('/api/agents/${Uri.encodeComponent(agentId)}/paste-image', img.bytes, query: {'ext': img.ext}, method: 'PUT');
  final path = r is Map ? '${r['path'] ?? ''}' : '';
  if (path.isEmpty) throw ApiError('The server did not keep the image');
  return path;
}

/// How [cli] is told about a file: `@path` for Claude Code, OpenCode and Gemini, else the path (quoted when needed).
String mentionOf(String cli, String path) {
  final quoted = RegExp('[\\s\'"\$`]').hasMatch(path) ? '"${path.replaceAll('"', r'\"')}"' : path;
  final at = const ['claude', 'opencode', 'gemini'].contains(cli);
  return at ? '@$quoted ' : quoted;
}

/// Where an image comes from (the sheet's choice).
enum ImageSource2 { clipboard, gallery, camera }

/// Asks where the image comes from.
Future<ImageSource2?> askImageSource(BuildContext context) => showModalBottomSheet<ImageSource2>(
      context: context,
      useSafeArea: true,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start, children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 8),
            child: Text('Image for the CLI', style: Theme.of(ctx).textTheme.titleMedium),
          ),
          ListTile(leading: const Icon(Icons.content_paste), title: const Text('Paste from the clipboard'), subtitle: const Text('A copied screenshot or picture'), onTap: () => Navigator.pop(ctx, ImageSource2.clipboard)),
          ListTile(leading: const Icon(Icons.photo_library_outlined), title: const Text('Choose from the gallery'), subtitle: const Text('Up to 10 at once'), onTap: () => Navigator.pop(ctx, ImageSource2.gallery)),
          ListTile(leading: const Icon(Icons.photo_camera_outlined), title: const Text('Take a photo'), onTap: () => Navigator.pop(ctx, ImageSource2.camera)),
        ]),
      ),
    );

/// The images of [source] (empty: nothing chosen; the clipboard without an image says so).
Future<List<PastedImage>> imagesFrom(BuildContext context, ImageSource2 source) async {
  try {
    switch (source) {
      case ImageSource2.clipboard:
        final img = await clipboardImage();
        if (img == null && context.mounted) toast(context, 'There is no image on the clipboard. Copy one first (e.g. a screenshot\'s "Copy").');
        return [?img];
      case ImageSource2.gallery:
        return await pickImages(camera: false);
      case ImageSource2.camera:
        return await pickImages(camera: true);
    }
  } catch (e) {
    if (context.mounted) toast(context, 'Could not read the image: $e', error: true);
    return [];
  }
}
