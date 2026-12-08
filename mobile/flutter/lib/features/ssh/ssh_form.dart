// Add / edit a saved server (SSH or FTP/FTPS), as the web's server dialog: import from ~/.ssh/config, the key files
// of the SSH folder, a saved password (or a login from the Vault), extra ssh options, a remote command, the Files
// start folder, the colour, and a preview of the command it runs.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ssh_common.dart';

/// The result of the dialog: the saved server, and whether to connect (or open its files) now.
typedef ServerSaved = ({J server, bool connect});

const defaultServerColor = '#22d3ee';
const _palette = ['#22d3ee', '#2dd4bf', '#4ade80', '#a3e635', '#facc15', '#fb923c', '#f87171', '#f472b6', '#c084fc', '#818cf8', '#60a5fa', '#94a3b8'];

Future<ServerSaved?> openServerForm(BuildContext context, {J? server, bool sshClient = true}) {
  return showForm<ServerSaved>(context,
      title: server == null ? 'Add server' : 'Edit server', builder: (ctx) => ServerForm(server: server, sshClient: sshClient));
}

class ServerForm extends StatefulWidget {
  const ServerForm({super.key, this.server, this.sshClient = true});
  final J? server;
  final bool sshClient;
  @override
  State<ServerForm> createState() => _ServerFormState();
}

class _ServerFormState extends State<ServerForm> {
  late String _protocol;
  late final Map<String, TextEditingController> _c;
  bool _ftpInsecure = false, _clearPassword = false, _showPassword = false, _saving = false;
  String _color = defaultServerColor;
  String _error = '';
  List<J> _keys = [];
  List<J> _configHosts = [];
  // the Vault link
  String _vaultRef = '', _vaultOriginal = '', _vaultName = '', _userBeforeLink = '';

  J? get s => widget.server;
  bool get _ssh => _protocol == 'ssh';

  @override
  void initState() {
    super.initState();
    _protocol = str(s?['protocol']).isEmpty ? 'ssh' : str(s!['protocol']);
    _ftpInsecure = s?['ftpInsecure'] == true;
    _color = str(s?['color']).isEmpty ? defaultServerColor : str(s!['color']);
    _c = {
      for (final k in ['host', 'port', 'username', 'password', 'name', 'identityFile', 'args', 'remoteCommand', 'remotePath'])
        k: TextEditingController(text: k == 'password' ? '' : (s?[k] == null ? '' : '${s![k]}')),
    };
    for (final c in _c.values) {
      c.addListener(_changed);
    }
    if (!widget.sshClient && s == null) _error = 'No SSH client was found on the server. You can save servers, but not connect yet.';
    _vaultRef = _vaultOriginal = str(s?['vaultRef']);
    _load();
  }

  void _changed() => setState(() {});

  @override
  void dispose() {
    for (final c in _c.values) {
      c.dispose();
    }
    super.dispose();
  }

  Future<void> _load() async {
    final api = apiOf(context);
    try {
      final k = asMap(await api.get('/api/ssh-keys'));
      _keys = asList(k['keys']).where((x) => x['hasPrivate'] == true).toList();
    } catch (_) {}
    if (s == null) {
      try {
        _configHosts = asList(await api.get('/api/ssh-config'));
      } catch (_) {}
    }
    if (_vaultRef.isNotEmpty) {
      try {
        final list = asList(await api.get('/api/vault/login-choices'));
        _vaultName = str(list.where((i) => i['id'] == _vaultRef).firstOrNull?['name']);
        if (_vaultName.isEmpty) _vaultName = '(the item is gone: choose another one or unlink)';
      } catch (_) {}
    }
    if (mounted) setState(() {});
  }

  String _v(String k) => _c[k]!.text.trim();

  static String _quote(String a) => RegExp(r'[\s"]').hasMatch(a) ? '"${a.replaceAll('"', r'\"')}"' : a;

  String get _preview {
    if (!_ssh) {
      final scheme = _protocol == 'ftp' ? 'ftp' : 'ftps';
      return '$scheme://${_v('username').isEmpty ? '' : '${_v('username')}@'}${_v('host').isEmpty ? '<host>' : _v('host')}${_v('port').isEmpty ? '' : ':${_v('port')}'}${_v('remotePath').isEmpty ? '/' : _v('remotePath')}';
    }
    final args = _v('args');
    final remote = _v('remoteCommand');
    final tty = remote.isNotEmpty && !RegExp(r'(^|\s)-(t+|T)(?=\s|$)').hasMatch(args);
    return [
      'ssh',
      if (_v('port').isNotEmpty) '-p ${_v('port')}',
      if (_v('identityFile').isNotEmpty) '-i ${_quote(_v('identityFile'))}',
      if (_v('username').isNotEmpty) '-l ${_quote(_v('username'))}',
      if (tty) '-t',
      if (args.isNotEmpty) args,
      _v('host').isEmpty ? '<host>' : _v('host'),
      if (remote.isNotEmpty) _quote(remote),
    ].join(' ');
  }

  void _import(J h) {
    _c['host']!.text = str(h['alias']);
    _c['name']!.text = str(h['alias']);
    _c['username']!.text = str(h['user']);
    _c['port']!.text = h['port'] == null ? '' : '${h['port']}';
  }

  Future<void> _pickVault() async {
    final item = await pickVaultLogin(context, current: _vaultRef);
    if (item == null) return;
    setState(() {
      if (_vaultRef.isEmpty) _userBeforeLink = _c['username']!.text;
      _vaultRef = str(item['id']);
      _vaultName = str(item['name']);
      if (str(item['username']).isNotEmpty) _c['username']!.text = str(item['username']);
      _c['password']!.clear();
    });
  }

  void _unlink() => setState(() {
        _vaultRef = '';
        if (_userBeforeLink.isNotEmpty) _c['username']!.text = _userBeforeLink;
      });

  Future<void> _save(bool connect) async {
    if (_v('host').isEmpty) {
      setState(() => _error = 'Host is required.');
      return;
    }
    setState(() {
      _saving = true;
      _error = '';
    });
    final api = apiOf(context);
    final body = <String, dynamic>{
      for (final k in ['name', 'host', 'port', 'username', 'identityFile', 'args', 'remoteCommand', 'remotePath']) k: _c[k]!.text,
      'protocol': _protocol,
      'password': _c['password']!.text,
      'color': _color,
      'clearPassword': _clearPassword,
      'ftpInsecure': _ftpInsecure,
    };
    try {
      final saved = asMap(s == null ? await api.post('/api/servers', body) : await api.put('/api/servers/${Uri.encodeComponent(str(s!['id']))}', body));
      if (!(_vaultRef == _vaultOriginal && _vaultRef.isEmpty)) {
        await api.post('/api/vault/link', {'collection': 'servers', 'recordId': saved['id'], 'itemId': _vaultRef.isEmpty ? null : _vaultRef});
      }
      if (!mounted) return;
      _c['password']!.clear();
      Navigator.pop<ServerSaved>(context, (server: saved, connect: connect));
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Widget _field(String key, String label, {String? hint, String? help, bool mono = false, TextInputType? type, bool readOnly = false}) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 10),
      child: TextField(
        controller: _c[key],
        readOnly: readOnly,
        keyboardType: type,
        autocorrect: false,
        enableSuggestions: false,
        style: mono ? const TextStyle(fontFamily: mono_) : null,
        decoration: InputDecoration(labelText: label, hintText: hint, helperText: help, helperMaxLines: 3),
      ),
    );
  }

  static const mono_ = 'JetBrainsMono';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final linked = _vaultRef.isNotEmpty;
    final hasPassword = s?['hasPassword'] == true;
    final ftps = _protocol.startsWith('ftps');
    final portHint = const {'ssh': '22', 'ftp': '21', 'ftps': '21', 'ftps-implicit': '990'}[_protocol];
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      DropdownButtonFormField<String>(
        initialValue: _protocol,
        isExpanded: true,
        decoration: const InputDecoration(labelText: 'Protocol'),
        items: const [
          DropdownMenuItem(value: 'ssh', child: Text('SSH (terminal + SFTP files)', overflow: TextOverflow.ellipsis)),
          DropdownMenuItem(value: 'ftp', child: Text('FTP')),
          DropdownMenuItem(value: 'ftps', child: Text('FTPS (explicit TLS)', overflow: TextOverflow.ellipsis)),
          DropdownMenuItem(value: 'ftps-implicit', child: Text('FTPS (implicit TLS, port 990)', overflow: TextOverflow.ellipsis)),
        ],
        onChanged: (v) => setState(() => _protocol = v ?? 'ssh'),
      ),
      const Gap(10),
      if (_ssh && s == null && _configHosts.isNotEmpty) ...[
        DropdownButtonFormField<int>(
          isExpanded: true,
          decoration: const InputDecoration(labelText: 'Import from ~/.ssh/config'),
          hint: const Text('Choose a host…'),
          items: [
            for (var i = 0; i < _configHosts.length; i++)
              DropdownMenuItem(
                value: i,
                child: Text(() {
                  final h = _configHosts[i];
                  final d = '${str(h['user']).isEmpty ? '' : '${h['user']}@'}${str(h['hostName']).isEmpty ? h['alias'] : h['hostName']}${h['port'] == null ? '' : ':${h['port']}'}';
                  return d == h['alias'] ? str(h['alias']) : '${h['alias']} - $d';
                }(), overflow: TextOverflow.ellipsis),
              ),
          ],
          onChanged: (i) => i == null ? null : _import(_configHosts[i]),
        ),
        const Gap(10),
      ],
      _field('host', 'Host', hint: 'example.com, 10.0.0.5 or a ~/.ssh/config alias', type: TextInputType.url),
      _field('port', 'Port', hint: portHint, type: TextInputType.number),
      _field('username', 'Username', hint: 'e.g. root', readOnly: linked),
      Padding(
        padding: const EdgeInsets.only(bottom: 4),
        child: TextField(
          controller: _c['password'],
          obscureText: !_showPassword,
          enabled: !_clearPassword && !linked,
          autocorrect: false,
          enableSuggestions: false,
          decoration: InputDecoration(
            labelText: 'Password (optional)',
            hintText: linked ? '(from the Vault)' : (hasPassword ? 'Saved (empty = keep)' : 'Not saved'),
            suffixIcon: IconButton(
              tooltip: _showPassword ? 'Hide' : 'Show',
              icon: Icon(_showPassword ? Icons.visibility_off : Icons.visibility),
              onPressed: () => setState(() => _showPassword = !_showPassword),
            ),
          ),
        ),
      ),
      if (hasPassword && !linked)
        CheckboxListTile(
          value: _clearPassword,
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          title: const Text('Remove the saved password'),
          onChanged: (v) => setState(() {
            _clearPassword = v ?? false;
            if (_clearPassword) _c['password']!.clear();
          }),
        ),
      // Login from the Vault
      Container(
        margin: const EdgeInsets.symmetric(vertical: 8),
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(color: nx.panel2, borderRadius: BorderRadius.circular(10), border: Border.all(color: nx.line)),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
          Text('Login from the Vault (optional)', style: TextStyle(color: nx.text2, fontSize: 13)),
          const Gap(4),
          Text(linked ? '🔒 ${_vaultName.isEmpty ? 'a Vault item' : _vaultName}' : 'Not linked: the username and password above are used.',
              style: TextStyle(color: linked ? nx.text : nx.muted)),
          if (linked)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text('The login comes from the Vault item "${_vaultName.isEmpty ? _vaultRef : _vaultName}": it is copied in when you save and follows the item when it changes. Unlink to type one here.',
                  style: TextStyle(color: nx.muted, fontSize: 12)),
            ),
          Wrap(spacing: 8, children: [
            TextButton.icon(onPressed: _pickVault, icon: const Icon(Icons.lock_outline, size: 18), label: Text(linked ? 'Change…' : 'From the Vault…')),
            if (linked) TextButton(onPressed: _unlink, child: const Text('Unlink')),
          ]),
        ]),
      ),
      _field('name', 'Name', hint: 'Defaults to user@host'),
      Text('Colour', style: TextStyle(color: nx.text2, fontSize: 13)),
      const Gap(6),
      Wrap(spacing: 8, runSpacing: 8, children: [
        for (final c in {..._palette, _color.toLowerCase()})
          InkWell(
            customBorder: const CircleBorder(),
            onTap: () => setState(() => _color = c),
            child: Container(
              width: 36,
              height: 36,
              decoration: BoxDecoration(
                color: parseHex(c, nx.accent),
                shape: BoxShape.circle,
                border: Border.all(color: c == _color.toLowerCase() ? nx.text : Colors.transparent, width: 3),
              ),
            ),
          ),
      ]),
      const Gap(12),
      if (_ssh) ...[
        Row(children: [
          Expanded(child: _field('identityFile', 'Private key file (optional)', hint: '~/.ssh/id_ed25519', mono: true, help: 'Or ssh uses ~/.ssh/id_* and ssh-agent. Manage keys in SSH Keys.')),
          if (_keys.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(bottom: 24),
              child: PopupMenuButton<J>(
                tooltip: 'Pick one of your keys',
                icon: const Icon(Icons.key),
                onSelected: (k) => _c['identityFile']!.text = str(k['path']),
                itemBuilder: (_) => [
                  for (final k in _keys)
                    PopupMenuItem(
                      value: k,
                      child: Text('${k['label'] ?? ''}${k['bits'] != null ? ' ${k['bits']}' : ''} · ${str(k['comment']).isEmpty ? k['name'] : k['comment']}', overflow: TextOverflow.ellipsis),
                    ),
                ],
              ),
            ),
        ]),
        _field('args', 'Extra ssh options', hint: 'e.g. -J bastion -L 8080:localhost:80 -o ServerAliveInterval=30', mono: true),
        _field('remoteCommand', 'Remote command (optional)', hint: 'e.g. tmux new -A -s main', help: 'Runs instead of the login shell.', mono: true),
      ],
      _field('remotePath', 'Start folder for Files (optional)', hint: '/', help: 'e.g. /var/www; otherwise the login folder.', mono: true),
      if (ftps)
        CheckboxListTile(
          value: _ftpInsecure,
          contentPadding: EdgeInsets.zero,
          controlAffinity: ListTileControlAffinity.leading,
          title: const Text('Accept a self-signed TLS certificate'),
          onChanged: (v) => setState(() => _ftpInsecure = v ?? false),
        ),
      Text(
        'A saved password is encrypted so that only your account on the server can read it, and is typed in at ssh\'s login prompt. '
        'Leave it empty to type it in the terminal yourself. A key or ssh-agent is safer than a password.',
        style: TextStyle(color: nx.muted, fontSize: 12),
      ),
      const Gap(8),
      Text('Runs:', style: TextStyle(color: nx.text2, fontSize: 12)),
      MonoBlock(_preview),
      if (_error.isNotEmpty) Padding(padding: const EdgeInsets.only(top: 8), child: Text(_error, style: TextStyle(color: nx.bad))),
      const Gap(12),
      OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, overflowSpacing: 6, children: [
        TextButton(onPressed: _saving ? null : () => Navigator.pop(context), child: const Text('Cancel')),
        OutlinedButton(onPressed: _saving ? null : () => _save(false), child: const Text('Save')),
        FilledButton(onPressed: _saving ? null : () => _save(true), child: Text(_ssh ? 'Save & connect' : 'Save & open files')),
      ]),
    ]);
  }
}
