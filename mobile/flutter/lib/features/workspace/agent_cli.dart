// The CLI tab of an agent: its terminal (/ws/term?id=AGENT) with the phone key bar, a prompt box under it (sent as
// one pasted message, then Enter: POST /api/agents/:id/input) and quick answers (Enter, y, n, 1, 2, 3, Esc).
// Not running: a bar to start it (choosing the CLI for an agent without one); stopped with output: that output.
// Images (clipboard, gallery, camera, the keyboard's): sent to the server and their path pasted into the CLI
// (agent_image.dart). Paths of the agent's folder in the output are tinted; a long press on one downloads, shares,
// links or opens it (cli_paths.dart).
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'agent_image.dart';
import 'cli_paths.dart';
import 'ws_data.dart';

class AgentCliTab extends StatefulWidget {
  const AgentCliTab({super.key, required this.id});
  final String id;
  @override
  State<AgentCliTab> createState() => AgentCliTabState();
}

class AgentCliTabState extends State<AgentCliTab> with AutomaticKeepAliveClientMixin {
  final ws = Ws.instance;
  // a new key (a new terminal, a new socket) for each start of the agent's CLI
  GlobalKey<ServerTerminalState> _term = GlobalKey<ServerTerminalState>();
  String? _termFor;
  final _prompt = TextEditingController();
  final _promptFocus = FocusNode();
  bool _composer = true;
  bool _showLast = true;
  bool _sending = false;
  int _uploading = 0;
  late final _paths = CliPaths(widget.id);

  @override
  bool get wantKeepAlive => true;

  @override
  void dispose() {
    _paths.dispose();
    _prompt.dispose();
    _promptFocus.dispose();
    super.dispose();
  }

  /// The terminal's selection, else all of its text (for "Save output to a note").
  String outputText() {
    final s = _term.currentState;
    if (s == null) return '';
    final sel = s.controller.selection;
    if (sel != null) {
      final t = s.terminal.buffer.getText(sel);
      if (t.trim().isNotEmpty) return t;
    }
    return s.terminal.buffer.getText();
  }

  /// Types text into the CLI as if typed (no Enter).
  void typeText(String text) => _term.currentState?.type(text);

  Future<void> _send() async {
    final text = _prompt.text;
    if (text.trim().isEmpty) return;
    setState(() => _sending = true);
    final ok = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/input', {'text': text, 'submit': true}).then((_) => true));
    if (!mounted) return;
    setState(() => _sending = false);
    if (ok == true) _prompt.clear();
  }

  Future<void> _copy() async {
    final s = _term.currentState;
    final sel = s?.controller.selection;
    if (s == null || sel == null) {
      toast(context, 'Select some text in the CLI first (long-press and drag).');
      return;
    }
    copyText(context, s.terminal.buffer.getText(sel));
  }

  /// Pastes the clipboard: its text, else its image.
  Future<void> _paste() async {
    final d = await Clipboard.getData(Clipboard.kTextPlain);
    final t = d?.text ?? '';
    if (t.isNotEmpty) {
      // as a bracketed paste, like a desktop terminal's paste
      _term.currentState?.type('\x1b[200~$t\x1b[201~');
      return;
    }
    final img = await clipboardImage();
    if (!mounted) return;
    if (img == null) {
      toast(context, 'The clipboard is empty.');
      return;
    }
    await _attach([img]);
  }

  void _output() {
    final s = _term.currentState;
    if (s == null || !mounted) return;
    _paths.changed(s.terminal, s.controller, apiOf(context), Nx.of(context).accent.withValues(alpha: 0.28));
  }

  /// A long press: on a path of the folder, its actions (the word's selection then goes).
  Future<void> _longPress() async {
    final s = _term.currentState;
    if (s == null) return;
    final hit = await _paths.at(s.terminal, s.controller, apiOf(context));
    if (hit == null || !mounted) return;
    s.controller.clearSelection();
    await pathActions(context, widget.id, hit.$2);
  }

  Future<void> _image() async {
    final source = await askImageSource(context);
    if (source == null || !mounted) return;
    final imgs = await imagesFrom(context, source);
    if (imgs.isNotEmpty) await _attach(imgs);
  }

  /// Sends the images to the server and pastes their paths into the CLI (each its own paste: Codex attaches a
  /// pasted image path).
  Future<void> _attach(List<PastedImage> imgs) async {
    final a = ws.agent(widget.id);
    if (a == null || !a.live) {
      toast(context, 'Start the agent first: the image is pasted into its CLI.', error: true);
      return;
    }
    final api = apiOf(context);
    final cli = ws.cliOf(a);
    setState(() => _uploading += imgs.length);
    var sent = 0;
    try {
      for (final img in imgs) {
        final path = await uploadPastedImage(api, a.id, img);
        _term.currentState?.type('\x1b[200~${mentionOf(cli, path)}\x1b[201~');
        sent++;
        if (mounted) setState(() => _uploading--);
      }
    } catch (e) {
      if (mounted) toast(context, 'The image was not sent: $e', error: true);
    } finally {
      if (mounted) setState(() => _uploading = 0);
    }
    if (sent > 0 && mounted) toast(context, sent == 1 ? 'Image pasted into the CLI: add your message and send.' : '$sent images pasted into the CLI: add your message and send.');
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    return ListenableBuilder(
      listenable: ws,
      builder: (context, _) {
        final a = ws.agent(widget.id);
        if (a == null) return const SizedBox.shrink();
        final nx = Nx.of(context);
        final busy = ws.pending.contains(a.id);
        final showTerm = a.live || (a.hasOutput && _showLast);
        final termFor = '${a.id}/${a.startedAt}';
        if (termFor != _termFor) {
          _termFor = termFor;
          _term = GlobalKey<ServerTerminalState>();
        }
        return Column(children: [
          if (!a.live) _startBar(context, a, busy),
          if (showTerm) ...[
            Material(
              color: nx.panel2,
              child: SizedBox(
                height: 40,
                child: Row(children: [
                  const SizedBox(width: 10),
                  Expanded(
                    child: Text(ws.commandLine(a), style: TextStyle(fontFamily: mono, fontSize: 11.5, color: nx.muted), overflow: TextOverflow.ellipsis),
                  ),
                  IconButton(visualDensity: VisualDensity.compact, tooltip: 'Copy selection', icon: const Icon(Icons.copy, size: 18), onPressed: _copy),
                  if (a.live) IconButton(visualDensity: VisualDensity.compact, tooltip: 'Paste (text or image)', icon: const Icon(Icons.content_paste, size: 18), onPressed: _paste),
                  if (a.live && !_composer)
                    IconButton(visualDensity: VisualDensity.compact, tooltip: 'Image', icon: const Icon(Icons.add_photo_alternate_outlined, size: 20), onPressed: _uploading > 0 ? null : _image),
                  if (a.live)
                    IconButton(
                      visualDensity: VisualDensity.compact,
                      tooltip: _composer ? 'Hide the prompt box' : 'Show the prompt box',
                      icon: Icon(_composer ? Icons.keyboard_hide_outlined : Icons.edit_note, size: 20),
                      onPressed: () => setState(() => _composer = !_composer),
                    ),
                ]),
              ),
            ),
            if (_uploading > 0) const LinearProgressIndicator(minHeight: 2),
            Expanded(
              child: ServerTerminal(
                key: _term,
                path: '/ws/term',
                query: {'id': a.id},
                autofocus: false,
                keyBar: a.live,
                onOutput: _output,
                onLongPress: _longPress,
              ),
            ),
            if (a.live && _composer) _composerBar(context),
          ] else
            Expanded(
              child: EmptyState(
                icon: Icons.terminal,
                title: a.hasOutput ? 'Its last output is hidden' : 'No CLI running',
                message: a.type == 'none'
                    ? 'The files, Git, Todo and Notes work without one.'
                    : 'Start ${ws.typeName(a.type)} to work with ${a.name} here.',
                action: a.hasOutput ? TextButton(onPressed: () => setState(() => _showLast = true), child: const Text('Show the last output')) : null,
              ),
            ),
        ]);
      },
    );
  }

  Widget _startBar(BuildContext context, Agent a, bool busy) {
    final nx = Nx.of(context);
    final none = a.type == 'none';
    return Material(
      color: nx.panel2,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 8, 8),
        child: Row(children: [
          Icon(moodIcon(a.mood), color: moodColor(context, a.mood), size: 20),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              none ? 'No CLI running' : (a.state == 'exited' ? '${a.statusLabel}: not running' : 'Not running'),
              style: TextStyle(color: nx.text2),
              overflow: TextOverflow.ellipsis,
            ),
          ),
          if (a.hasOutput)
            IconButton(
              tooltip: _showLast ? 'Hide the last output' : 'Show the last output',
              icon: Icon(_showLast ? Icons.visibility_off_outlined : Icons.visibility_outlined),
              onPressed: () => setState(() => _showLast = !_showLast),
            ),
          FilledButton.icon(
            onPressed: busy ? null : () => setRunning(context, a, true),
            icon: const Icon(Icons.play_arrow, size: 18),
            label: Text(none ? 'Start with…' : 'Start'),
          ),
        ]),
      ),
    );
  }

  Widget _composerBar(BuildContext context) {
    final nx = Nx.of(context);
    Widget key(String label, String seq, {String? tip}) => Padding(
          padding: const EdgeInsets.only(right: 6),
          child: ActionChip(
            tooltip: tip,
            visualDensity: VisualDensity.compact,
            label: Text(label, style: const TextStyle(fontFamily: mono, fontSize: 12.5)),
            onPressed: () => _term.currentState?.type(seq),
          ),
        );
    return Material(
      color: nx.surface,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 6),
        child: Column(mainAxisSize: MainAxisSize.min, children: [
          SizedBox(
            height: 40,
            child: ListView(scrollDirection: Axis.horizontal, children: [
              key('⏎ Enter', '\r', tip: 'Enter'),
              key('y', 'y'),
              key('n', 'n'),
              key('1', '1'),
              key('2', '2'),
              key('3', '3'),
              key('Esc', '\x1b'),
              key('⇧Tab', '\x1b[Z', tip: 'Shift+Tab (mode)'),
              key('^C', '\x03', tip: 'Ctrl+C'),
            ]),
          ),
          Row(crossAxisAlignment: CrossAxisAlignment.end, children: [
            IconButton(
              tooltip: 'Image (clipboard, gallery, camera)',
              onPressed: _uploading > 0 ? null : _image,
              icon: _uploading > 0 ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.add_photo_alternate_outlined),
            ),
            Expanded(
              child: TextField(
                controller: _prompt,
                focusNode: _promptFocus,
                minLines: 1,
                maxLines: 5,
                textInputAction: TextInputAction.newline,
                keyboardType: TextInputType.multiline,
                decoration: const InputDecoration(hintText: 'Message the agent…'),
                // an image from the keyboard (Gboard's clipboard, a sticker): pasted into the CLI
                contentInsertionConfiguration: ContentInsertionConfiguration(
                  allowedMimeTypes: const ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp'],
                  onContentInserted: (c) {
                    final data = c.data;
                    if (data != null && data.isNotEmpty) _attach([(bytes: data, ext: extOfMime(c.mimeType))]);
                  },
                ),
              ),
            ),
            const SizedBox(width: 6),
            IconButton.filled(
              tooltip: 'Send (then Enter)',
              onPressed: _sending ? null : _send,
              icon: _sending ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.send),
            ),
          ]),
        ]),
      ),
    );
  }
}
