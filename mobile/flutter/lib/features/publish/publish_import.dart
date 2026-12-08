// Import a flow file (web/js/publish.js openImport): paste it, choose a file on the phone, or load the
// neximus-flows.json an agent wrote; check it (dry run of the import) and import. The agent part copies a prompt
// (with the guide, or after writing NEXIMUS-PUBLISH.md into its folder) to paste into the agent's CLI, or opens the
// questions of "Publish with the agent".
import 'dart:convert';

import 'package:flutter/material.dart';

import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../proxy/common.dart';
import 'publish_agent.dart';
import 'publish_model.dart';

const _task =
    'write a Neximus Publish flow file `neximus-flows.json` in this project folder that publishes (deploys) this project. Look at the project first (build scripts, Dockerfile or compose file, existing deploy notes) to pick the nodes';
const _after = 'When you are done, check the file with the dry run the guide describes, fix every problem it reports, and tell me which settings I still have to fill in (server, folders, URLs).';

Future<void> openImport(BuildContext context, PublishHub hub, {required void Function(String id) onOpenFlow}) async {
  final agents = (await hub.loadAgentNames()).where((a) => a['type'] != 'terminal').toList();
  if (!context.mounted) return;
  await openForm<void>(context, _ImportPage(hub: hub, agents: agents, onOpenFlow: onOpenFlow));
}

class _ImportPage extends StatefulWidget {
  const _ImportPage({required this.hub, required this.agents, required this.onOpenFlow});
  final PublishHub hub;
  final List<Map<String, dynamic>> agents;
  final void Function(String id) onOpenFlow;
  @override
  State<_ImportPage> createState() => _ImportPageState();
}

class _ImportPageState extends State<_ImportPage> {
  static String? _lastAgent;
  late String _agent = widget.agents.any((a) => a['id'] == _lastAgent) ? _lastAgent! : (widget.agents.isEmpty ? '' : str(widget.agents.first['id']));
  final _text = TextEditingController();
  Map<String, dynamic>? _result;
  String? _error;

  PublishHub get hub => widget.hub;

  @override
  void dispose() {
    _text.dispose();
    super.dispose();
  }

  void _err(String? e) => setState(() {
    _error = e;
    _result = null;
  });

  Future<void> _copyPrompt() async {
    if (_agent.isEmpty) return;
    try {
      final guide = await hub.api.get('/api/publish/agent-guide', query: {'agentId': _agent});
      if (!mounted) return;
      copyText(context, 'Please $_task, following the guide below exactly. $_after\n\n---\n\n${guide is String ? guide : jsonEncode(guide)}');
      toast(context, 'Prompt with the guide copied: paste it into the agent\'s CLI.');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _writeGuide() async {
    if (_agent.isEmpty) return;
    try {
      final r = asMap(await hub.api.post('/api/publish/agent-guide/${Uri.encodeComponent(_agent)}'));
      if (!mounted) return;
      copyText(context, 'Read NEXIMUS-PUBLISH.md in this folder, then $_task. $_after');
      toast(context, 'Wrote ${str(r['path'])}. A short prompt copied: paste it into the agent\'s CLI.');
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  Future<void> _loadFile() async {
    if (_agent.isEmpty) return;
    try {
      final r = asMap(await hub.api.get('/api/publish/agent-file/${Uri.encodeComponent(_agent)}'));
      _text.text = str(r['text']);
      if (mounted) toast(context, 'Loaded ${str(r['path'])}');
      await _check(quiet: true);
    } catch (e) {
      _err('$e');
    }
  }

  Future<void> _pick() async {
    final f = await pickPhoneFile(withData: true);
    if (f == null) return;
    if (f.size > 8 * 1024 * 1024) return _err('${f.name} is larger than 8 MB.');
    final bytes = f.bytes;
    if (bytes == null) return _err('Could not read ${f.name}.');
    _text.text = utf8.decode(bytes, allowMalformed: true);
    await _check(quiet: true);
  }

  /// dryRun: only check the file; otherwise import it.
  Future<Map<String, dynamic>> _send(bool dryRun) async {
    final r = await rawRequest(hub.api, 'POST', '/api/publish/import', query: dryRun ? {'dryRun': '1'} : null, body: _text.text, contentType: 'text/plain; charset=utf-8');
    if (!r.ok) throw Exception(r.error);
    return r.map;
  }

  Future<void> _check({bool quiet = false}) async {
    setState(() {
      _error = null;
      _result = null;
    });
    if (_text.text.trim().isEmpty) {
      if (!quiet) _err('Paste a flow file, choose one, or load the one an agent wrote.');
      return;
    }
    try {
      final r = await _send(true);
      if (mounted) setState(() => _result = r);
    } catch (e) {
      _err('$e'.replaceFirst('Exception: ', ''));
    }
  }

  Future<void> _import(FormPageState form) async {
    if (_text.text.trim().isEmpty) {
      form.setError('Paste a flow file, choose one, or load the one an agent wrote.');
      return;
    }
    try {
      final data = await _send(false);
      final flows = asMaps(data['flows']);
      final warnings = strs(data['warnings']);
      await hub.refreshState();
      if (!mounted) return;
      toast(context, 'Imported ${flows.map((f) => str(f['name'])).join(', ')}');
      Navigator.pop(context);
      if (flows.isNotEmpty) widget.onOpenFlow(str(flows.first['id']));
      if (warnings.isNotEmpty && mounted) {
        await showTextDialog(context, 'Imported: still to check', text: warnings.map((w) => '• $w').join('\n'));
      }
    } catch (e) {
      form.setError('$e'.replaceFirst('Exception: ', ''));
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final has = widget.agents.isNotEmpty;
    return FormPage(
      title: 'Import a flow',
      saveLabel: 'Import',
      onSave: _import,
      sections: [
        (
          'import',
          'Import',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Section(
                title: 'Let an agent write it',
                children: [
                  Pick<String>(
                    'Agent',
                    _agent,
                    has ? [for (final a in widget.agents) (str(a['id']), '${str(a['name'])} - ${str(a['folder'])}')] : [('', 'No agents yet (Agents menu)')],
                    has
                        ? (v) => setState(() {
                            _agent = v;
                            _lastAgent = v;
                          })
                        : null,
                  ),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      FilledButton.tonal(
                        onPressed: !has
                            ? null
                            : () {
                                Navigator.pop(context);
                                openPublishAgent(context, hub, agentId: _agent, onOpenFlow: widget.onOpenFlow);
                              },
                        child: const Text('Ask it…'),
                      ),
                      OutlinedButton(onPressed: has ? _copyPrompt : null, child: const Text('Copy a prompt with the guide')),
                      OutlinedButton(onPressed: has ? _writeGuide : null, child: const Text('Write the guide, copy a short prompt')),
                      OutlinedButton(onPressed: has ? _loadFile : null, child: const Text("Load the file it wrote")),
                    ],
                  ),
                  const Gap(6),
                  const Hint('"Ask it…" answers a few questions, then the agent writes the flow and you see a preview with a dry run.'),
                ],
              ),
              Section(
                title: 'The flow file',
                children: [
                  Field('neximus-flows.json', _text, lines: 10, mono: true, hint: '{ "format": "neximus-flows", "flows": [ ... ] }'),
                  Wrap(
                    spacing: 8,
                    children: [
                      OutlinedButton.icon(onPressed: _pick, icon: const Icon(Icons.attach_file), label: const Text('Choose a file')),
                      OutlinedButton(onPressed: _check, child: const Text('Check')),
                    ],
                  ),
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Text(_error!, style: TextStyle(color: nx.bad)),
                    ),
                  if (_result != null)
                    Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            'Ready to import: ${asMaps(_result!['flows']).map((f) => '${str(f['name'])} (${str(f['nodes'])} node${f['nodes'] == 1 ? '' : 's'}, ${str(f['edges'])} wire${f['edges'] == 1 ? '' : 's'})').join(', ')}',
                            style: TextStyle(color: nx.good),
                          ),
                          for (final w in strs(_result!['warnings'])) Text('• $w', style: TextStyle(color: nx.warn, fontSize: 13)),
                        ],
                      ),
                    ),
                ],
              ),
            ],
          ),
        ),
      ],
    );
  }
}
