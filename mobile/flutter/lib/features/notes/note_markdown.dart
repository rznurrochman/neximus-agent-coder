// A note's Markdown preview: GitHub-flavoured, checkboxes that tick the line in the note, `att:ID` images and links
// that show the note's attachments (loaded with the device token), web links opened outside.
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/app_state.dart';
import '../../core/theme.dart';
import 'notes_api.dart';

class NoteMarkdown extends StatelessWidget {
  const NoteMarkdown({super.key, required this.noteId, required this.text, this.onToggle, this.onAttachment});
  final String noteId;
  final String text;
  /// a checkbox was tapped: tick (done) or untick the line
  final void Function(int line, bool done)? onToggle;
  /// an `att:ID` link was tapped
  final void Function(String attId)? onAttachment;

  static final _sheets = Expando<MarkdownStyleSheet>();

  static MarkdownStyleSheet sheetOf(BuildContext context) {
    final theme = Theme.of(context);
    return _sheets[theme] ??= () {
      final nx = Nx.of(context);
      return MarkdownStyleSheet.fromTheme(theme).copyWith(
        p: theme.textTheme.bodyMedium?.copyWith(height: 1.45, color: nx.text),
        code: TextStyle(fontFamily: mono, fontSize: 12.5, color: nx.text, backgroundColor: nx.panel2),
        codeblockDecoration: BoxDecoration(color: nx.field, borderRadius: BorderRadius.circular(8), border: Border.all(color: nx.line)),
        codeblockPadding: const EdgeInsets.all(10),
        blockquoteDecoration: BoxDecoration(color: nx.accentSoft, border: Border(left: BorderSide(color: nx.accent, width: 3))),
        blockquotePadding: const EdgeInsets.fromLTRB(12, 6, 8, 6),
        a: TextStyle(color: nx.accent2, decoration: TextDecoration.underline, decorationColor: nx.accent2),
        h1: theme.textTheme.headlineSmall?.copyWith(fontWeight: FontWeight.w600, color: nx.text),
        h2: theme.textTheme.titleLarge?.copyWith(fontWeight: FontWeight.w600, color: nx.text),
        h3: theme.textTheme.titleMedium?.copyWith(fontWeight: FontWeight.w600, color: nx.text),
        horizontalRuleDecoration: BoxDecoration(border: Border(top: BorderSide(color: nx.line))),
        tableBorder: TableBorder.all(color: nx.line),
        tableHead: const TextStyle(fontWeight: FontWeight.w600),
      );
    }();
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final lines = taskLines(text);
    var n = 0;
    return MarkdownBody(
      data: text,
      styleSheet: sheetOf(context),
      softLineBreak: true,
      checkboxBuilder: (value) {
        // the boxes come in the order of the text: the n-th box is the n-th checklist line
        final line = lines.isEmpty ? -1 : lines[n++ % lines.length];
        return Padding(
          padding: const EdgeInsets.only(right: 6),
          child: InkWell(
            customBorder: const CircleBorder(),
            onTap: onToggle == null || line < 0 ? null : () => onToggle!(line, !value),
            child: Padding(
              padding: const EdgeInsets.all(2),
              child: Icon(value ? Icons.check_box : Icons.check_box_outline_blank, size: 20, color: value ? nx.good : nx.text2),
            ),
          ),
        );
      },
      imageBuilder: (uri, title, alt) => _image(context, uri, alt),
      onTapLink: (text, href, title) {
        if (href == null) return;
        if (href.startsWith('att:')) {
          onAttachment?.call(href.substring(4));
          return;
        }
        final u = Uri.tryParse(href);
        if (u != null && (u.scheme == 'http' || u.scheme == 'https' || u.scheme == 'mailto')) {
          launchUrl(u, mode: LaunchMode.externalApplication);
        }
      },
    );
  }

  Widget _image(BuildContext context, Uri uri, String? alt) {
    final nx = Nx.of(context);
    Widget broken() => Container(
          padding: const EdgeInsets.all(8),
          decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(6)),
          child: Row(mainAxisSize: MainAxisSize.min, children: [
            Icon(Icons.broken_image_outlined, size: 18, color: nx.muted),
            const SizedBox(width: 6),
            Flexible(child: Text(alt?.isNotEmpty == true ? alt! : 'Image', style: TextStyle(color: nx.muted), overflow: TextOverflow.ellipsis)),
          ]),
        );
    if (uri.scheme == 'att') {
      final id = uri.path;
      return GestureDetector(
        onTap: onAttachment == null ? null : () => onAttachment!(id),
        child: AttImage(noteId: noteId, attId: id, fallback: broken()),
      );
    }
    if (uri.scheme == 'http' || uri.scheme == 'https') {
      return Image.network(uri.toString(), errorBuilder: (_, _, _) => broken());
    }
    return broken();
  }
}

/// An attachment's bytes, kept for the latest few (images in the preview, the thumbnails).
class AttCache {
  static final _cache = <String, Future<Uint8List>>{};

  static Future<Uint8List> get(String noteId, String attId) {
    final key = '$noteId/$attId';
    final hit = _cache.remove(key);
    if (hit != null) {
      _cache[key] = hit;
      return hit;
    }
    final f = AppState.instance.api!.bytes(attUrl(noteId, attId));
    _cache[key] = f;
    // a failed load is tried again next time
    f.catchError((Object _) {
      _cache.remove(key);
      return Uint8List(0);
    });
    while (_cache.length > 40) {
      _cache.remove(_cache.keys.first);
    }
    return f;
  }

  static void forget(String noteId, String attId) => _cache.remove('$noteId/$attId');
}

/// An image attachment, loaded once.
class AttImage extends StatelessWidget {
  const AttImage({super.key, required this.noteId, required this.attId, this.fallback, this.fit, this.size});
  final String noteId, attId;
  final Widget? fallback;
  final BoxFit? fit;
  final double? size;

  @override
  Widget build(BuildContext context) {
    return FutureBuilder<Uint8List>(
      future: AttCache.get(noteId, attId),
      builder: (context, snap) {
        if (snap.hasError) return fallback ?? const Icon(Icons.broken_image_outlined);
        if (!snap.hasData) {
          return SizedBox(width: size ?? 48, height: size ?? 48, child: const Center(child: SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))));
        }
        return Image.memory(
          snap.data!,
          fit: fit,
          width: size,
          height: size,
          // (decoded no bigger than shown: lighter on memory)
          cacheWidth: size == null ? null : (size! * MediaQuery.devicePixelRatioOf(context)).round(),
          gaplessPlayback: true,
          errorBuilder: (_, _, _) => fallback ?? const Icon(Icons.broken_image_outlined),
        );
      },
    );
  }
}
