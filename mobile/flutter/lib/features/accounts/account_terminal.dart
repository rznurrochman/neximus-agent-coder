// The login terminal of an account (/ws/account?id=): the CLI's own login runs there. The sign-in links it prints
// are offered as buttons (a long link wraps in the terminal and is hard to copy), and a code from the browser can be
// pasted and sent.
import 'dart:async';

import 'package:flutter/material.dart';
import 'package:url_launcher/url_launcher.dart';

import '../../core/app_state.dart';
import '../../core/responsive.dart';
import '../../core/terminal.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'accounts_model.dart';

class AccountTerminalPage extends StatefulWidget {
  const AccountTerminalPage({super.key, required this.store, required this.id});
  final AccountsStore store;
  final String id;

  @override
  State<AccountTerminalPage> createState() => _AccountTerminalPageState();
}

class _AccountTerminalPageState extends State<AccountTerminalPage> {
  final _term = GlobalKey<ServerTerminalState>();
  final _code = TextEditingController();
  Timer? _timer;
  List<String> _links = const [];
  static final _url = RegExp(r'''https?://[^\s'"<>]+''');
  static final _loginish = RegExp(r'auth|login|oauth|device|code|accounts|signin', caseSensitive: false);

  @override
  void initState() {
    super.initState();
    _timer = Timer.periodic(const Duration(seconds: 1), (_) => _scan());
  }

  @override
  void dispose() {
    _timer?.cancel();
    _code.dispose();
    super.dispose();
  }

  /// The login links among the last lines of the terminal.
  void _scan() {
    if (!mounted || !AppState.instance.foreground || !TickerMode.valuesOf(context).enabled) return;
    final t = _term.currentState?.terminal;
    if (t == null) return;
    final lines = t.buffer.lines;
    final from = lines.length > 400 ? lines.length - 400 : 0;
    final b = StringBuffer();
    for (var i = from; i < lines.length; i++) {
      final line = lines[i];
      if (i > from && !line.isWrapped) b.write('\n');
      b.write(line.getText());
    }
    final found = <String>[];
    for (final m in _url.allMatches(b.toString())) {
      final u = m.group(0)!;
      if (_loginish.hasMatch(u)) {
        found.remove(u);
        found.add(u);
      }
    }
    final last = found.length > 3 ? found.sublist(found.length - 3) : found;
    if (last.join(' ') != _links.join(' ')) setState(() => _links = last);
  }

  void _sendCode() {
    final code = _code.text.trim();
    final term = _term.currentState;
    if (code.isEmpty || term == null) return;
    term.type(code);
    Future.delayed(const Duration(milliseconds: 150), () => _term.currentState?.type('\r'));
    _code.clear();
  }

  Future<void> _stop() async {
    await run(context, () => widget.store.api.post('/api/accounts/${Uri.encodeComponent(widget.id)}/stop'), done: 'Stopped');
    widget.store.reload().catchError((_) {});
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return ListenableBuilder(
      listenable: widget.store,
      builder: (context, _) {
        final a = widget.store.account(widget.id) ?? const {};
        final cli = widget.store.cli(str(a['cli']));
        final state = str(asMap(a['terminal'])['state']);
        final live = state == 'running' || state == 'stopping';
        return Scaffold(
          appBar: AppBar(
            title: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
              Text(str(a['name']).isEmpty ? 'Login' : str(a['name']), overflow: TextOverflow.ellipsis),
              Text('${str(cli['label'])} · login${state.isEmpty ? '' : ' · $state'}',
                  style: TextStyle(fontSize: 12, color: nx.muted, fontFamily: 'Inter'), overflow: TextOverflow.ellipsis),
            ]),
            actions: [
              if (live) IconButton(icon: Icon(Icons.stop_circle_outlined, color: nx.bad), tooltip: 'Stop', onPressed: _stop),
              const SizedBox(width: 4),
            ],
          ),
          body: SafeArea(
            top: false,
            child: Column(children: [
              for (final u in _links) _LinkRow(url: u),
              Expanded(child: ServerTerminal(key: _term, path: '/ws/account', query: {'id': widget.id})),
              Material(
                color: nx.surface,
                child: Padding(
                  padding: const EdgeInsets.fromLTRB(8, 6, 8, 6),
                  child: Row(children: [
                    Expanded(
                      child: TextField(
                        controller: _code,
                        autocorrect: false,
                        enableSuggestions: false,
                        textInputAction: TextInputAction.send,
                        onSubmitted: (_) => _sendCode(),
                        decoration: const InputDecoration(hintText: 'Paste the code from the browser here', prefixIcon: Icon(Icons.vpn_key_outlined, size: 18)),
                      ),
                    ),
                    const Gap.h(8),
                    FilledButton(onPressed: _sendCode, style: FilledButton.styleFrom(minimumSize: const Size(64, 44)), child: const Text('Send')),
                  ]),
                ),
              ),
            ]),
          ),
        );
      },
    );
  }
}

class _LinkRow extends StatelessWidget {
  const _LinkRow({required this.url});
  final String url;
  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    return Material(
      color: nx.accentSoft,
      child: Padding(
        padding: const EdgeInsets.fromLTRB(8, 4, 4, 4),
        child: Row(children: [
          FilledButton.icon(
            icon: const Icon(Icons.open_in_new, size: 18),
            label: const Text('Open login link'),
            style: FilledButton.styleFrom(minimumSize: const Size(0, 44), padding: const EdgeInsets.symmetric(horizontal: 12)),
            onPressed: () async {
              final ok = await launchUrl(Uri.parse(url), mode: LaunchMode.externalApplication).catchError((_) => false);
              if (!ok && context.mounted) toast(context, 'Could not open the link', error: true);
            },
          ),
          const Gap.h(8),
          Expanded(child: Text(url, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontFamily: mono, fontSize: 12, color: nx.text2))),
          IconButton(icon: const Icon(Icons.copy, size: 18), tooltip: 'Copy', onPressed: () => copyText(context, url)),
        ]),
      ),
    );
  }
}
