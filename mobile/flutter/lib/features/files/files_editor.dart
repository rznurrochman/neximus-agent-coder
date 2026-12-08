// The text editor of the Files menu (web: editor/file-editor.js): one text file of the server machine or of a saved
// server, saved with PUT …/text. Pops `true` when it was saved at least once.
import 'package:flutter/material.dart';

import '../../core/theme.dart';
import '../../core/widgets.dart';

class FileEditorPage extends StatefulWidget {
  const FileEditorPage({super.key, required this.path, required this.where, required this.info, required this.content, required this.save});
  final String path, where, info, content;
  final Future<void> Function(BuildContext context, String text) save;

  @override
  State<FileEditorPage> createState() => _FileEditorPageState();
}

class _FileEditorPageState extends State<FileEditorPage> {
  late final TextEditingController _c = TextEditingController(text: widget.content);
  late String _saved = widget.content;
  bool _saving = false, _savedOnce = false, _wrap = true;
  double _font = 13;

  bool get _dirty => _c.text != _saved;

  @override
  void initState() {
    super.initState();
    _c.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  Future<void> _save() async {
    if (_saving) return;
    setState(() => _saving = true);
    final text = _c.text;
    try {
      await widget.save(context, text);
      _saved = text;
      _savedOnce = true;
      if (mounted) toast(context, 'Saved');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<void> _close() async {
    if (_dirty && !await confirm(context, 'Discard the changes?', message: 'The file was changed and not saved.', ok: 'Discard', danger: true)) return;
    if (mounted) Navigator.of(context).pop(_savedOnce);
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final name = widget.path.split('/').last;
    final field = TextField(
      controller: _c,
      maxLines: null,
      expands: _wrap,
      keyboardType: TextInputType.multiline,
      textAlignVertical: TextAlignVertical.top,
      autocorrect: false,
      enableSuggestions: false,
      style: TextStyle(fontFamily: mono, fontSize: _font, height: 1.35, color: nx.text),
      decoration: const InputDecoration(border: InputBorder.none, enabledBorder: InputBorder.none, focusedBorder: InputBorder.none, contentPadding: EdgeInsets.all(12)),
    );
    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _close();
      },
      child: NxPage(
        title: '${_dirty ? '• ' : ''}$name',
        subtitle: [widget.where, widget.path, if (widget.info.isNotEmpty) widget.info].join(' · '),
        actions: [
          PageAction(Icons.save_outlined, _saving ? 'Saving…' : 'Save', _dirty && !_saving ? _save : null, primary: true),
          PageAction(_wrap ? Icons.wrap_text : Icons.notes, _wrap ? 'No line wrap' : 'Wrap lines', () => setState(() => _wrap = !_wrap)),
          PageAction(Icons.text_increase, 'Bigger text', () => setState(() => _font = (_font + 1).clamp(9, 22))),
          PageAction(Icons.text_decrease, 'Smaller text', () => setState(() => _font = (_font - 1).clamp(9, 22))),
          PageAction(Icons.copy, 'Copy all', () => copyText(context, _c.text)),
        ],
        body: Container(
          color: nx.field,
          child: _wrap
              ? field
              : LayoutBuilder(
                  builder: (context, c) => SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: SizedBox(
                      width: c.maxWidth < 1600 ? 1600 : c.maxWidth,
                      height: c.maxHeight,
                      child: SingleChildScrollView(child: field),
                    ),
                  ),
                ),
        ),
      ),
    );
  }
}
