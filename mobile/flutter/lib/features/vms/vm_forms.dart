// The dialogs of the VMs view: the file / folder picker of the VM's host (/api/vms/files), the New VM wizard (with its
// presets, and "for an existing disk"), and New VM from a template (cloud images with cloud-init).
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../docker/engine/net.dart';
import 'vm_controller.dart';

/// A path on the VM's host: browse its folders (files with [exts] unless "show every file"), or type it.
Future<String?> pickHostPath(BuildContext context, VmController c, {required String title, bool dirs = false, List<String> exts = const []}) {
  return showDialog<String>(context: context, builder: (ctx) => _PathPicker(c: c, title: title, dirs: dirs, exts: exts));
}

class _PathPicker extends StatefulWidget {
  const _PathPicker({required this.c, required this.title, required this.dirs, required this.exts});
  final VmController c;
  final String title;
  final bool dirs;
  final List<String> exts;
  @override
  State<_PathPicker> createState() => _PathPickerState();
}

class _PathPickerState extends State<_PathPicker> {
  String? _dir, _parent, _error;
  List<J> _entries = [];
  bool _loading = true, _all = false;
  final _path = TextEditingController();
  final _dirField = TextEditingController();

  @override
  void initState() {
    super.initState();
    _load(null);
  }

  @override
  void dispose() {
    _path.dispose();
    _dirField.dispose();
    super.dispose();
  }

  Future<void> _load(String? dir) async {
    setState(() => _loading = true);
    try {
      final r = asMap(await widget.c.api!.get('/api/vms/files', query: {'host': widget.c.hostId, if (dir != null && dir.isNotEmpty) 'dir': dir}));
      if (!mounted) return;
      setState(() {
        _dir = str(r['dir']);
        _parent = r['parent']?.toString();
        _entries = asList(r['entries']);
        _error = null;
        _dirField.text = _dir!;
        if (widget.dirs) _path.text = _dir!;
      });
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  String _join(String n) => '${_dir == '/' ? '' : _dir}/$n';

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final shown = _entries.where((e) {
      final name = str(e['name']);
      if (name.startsWith('.')) return false;
      if (e['dir'] == true) return true;
      if (widget.dirs) return false;
      return _all || widget.exts.isEmpty || widget.exts.any((x) => name.toLowerCase().endsWith(x));
    }).toList();
    final h = widget.c.host;
    return AlertDialog(
      insetPadding: EdgeInsets.symmetric(horizontal: Breakpoint.of(context).isCompact ? 12 : 40, vertical: 24),
      title: Text(widget.title),
      content: SizedBox(
        width: 560,
        height: MediaQuery.sizeOf(context).height * 0.6,
        child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(
            controller: _dirField,
            style: const TextStyle(fontFamily: mono, fontSize: 13),
            decoration: InputDecoration(
              prefixIcon: IconButton(tooltip: 'Up one folder', icon: const Icon(Icons.arrow_upward), onPressed: _parent == null ? null : () => _load(_parent)),
              labelText: 'Folder',
            ),
            onSubmitted: (v) => _load(v.trim()),
          ),
          if (_loading) const LinearProgressIndicator(minHeight: 2) else const Gap(2),
          Expanded(
            child: _error != null
                ? Center(child: Text(_error!, style: TextStyle(color: nx.bad)))
                : shown.isEmpty
                    ? Center(child: Text('Nothing here.', style: TextStyle(color: nx.muted)))
                    : ListView.builder(
                        itemCount: shown.length,
                        itemBuilder: (context, i) {
                          final e = shown[i];
                          final dir = e['dir'] == true;
                          return ListTile(
                            dense: true,
                            leading: Icon(dir ? Icons.folder : Icons.insert_drive_file_outlined, color: dir ? nx.warn : nx.text2),
                            title: Text(str(e['name']), overflow: TextOverflow.ellipsis),
                            trailing: dir || numOf(e['size']) == 0 ? null : Text(humanBytes(numOf(e['size'])), style: TextStyle(color: nx.muted, fontSize: 12)),
                            onTap: () => dir ? _load(_join(str(e['name']))) : setState(() => _path.text = _join(str(e['name']))),
                          );
                        },
                      ),
          ),
          TextField(
            controller: _path,
            style: const TextStyle(fontFamily: mono, fontSize: 13),
            decoration: InputDecoration(labelText: widget.dirs ? 'Folder' : 'File', hintText: 'A path on ${h['local'] == true ? 'the Neximus server' : str(h['name'])}'),
          ),
          if (widget.exts.isNotEmpty && !widget.dirs)
            CheckboxListTile(
              dense: true,
              contentPadding: EdgeInsets.zero,
              value: _all,
              onChanged: (v) => setState(() => _all = v == true),
              title: Text('Show every file (not only ${widget.exts.join(' ')})'),
            ),
        ]),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(
          onPressed: () {
            final p = _path.text.trim();
            if (p.isEmpty) return toast(context, widget.dirs ? 'Pick a folder.' : 'Pick a file.', error: true);
            Navigator.pop(context, p);
          },
          child: Text(widget.dirs ? 'Use this folder' : 'Use this file'),
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- new VM

Future<void> openWizard(BuildContext context, VmController c, {bool existing = false}) async {
  if (!c.connected) {
    toast(context, 'Connect to ${c.host['name']} first.', error: true);
    return;
  }
  J info;
  try {
    info = asMap(await c.api!.get('/api/vms/wizard', query: {'host': c.hostId}));
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return;
  }
  if (!context.mounted) return;
  await showForm(context, title: existing ? 'New VM for an existing disk' : 'New VM', builder: (ctx) => _Wizard(c: c, info: info, existing: existing));
}

class _Wizard extends StatefulWidget {
  const _Wizard({required this.c, required this.info, required this.existing});
  final VmController c;
  final J info;
  final bool existing;
  @override
  State<_Wizard> createState() => _WizardState();
}

class _WizardState extends State<_Wizard> {
  late final _name = TextEditingController(text: str(widget.info['name']));
  final _iso = TextEditingController();
  final _existing = TextEditingController();
  final _cpus = TextEditingController(text: '2');
  final _memory = TextEditingController(text: '2048');
  late final _disk = TextEditingController(text: widget.existing ? '0' : '32');
  final _bridge = TextEditingController(text: 'br0');
  late final _sshPort = TextEditingController(text: str(widget.info['sshPort']));
  String _os = 'linux', _format = 'qcow2', _bus = 'virtio', _firmware = 'bios', _network = 'nat', _display = 'std';
  bool _secure = false, _tpm = false, _ssh = true, _autostart = false, _start = true, _busy = false;
  String? _error;

  void _preset(String p) {
    setState(() {
      if (p == 'win11' || p == 'win10') {
        final eleven = p == 'win11';
        _os = 'windows';
        _cpus.text = '4';
        _memory.text = eleven ? '8192' : '4096';
        _disk.text = eleven ? '80' : '64';
        _bus = 'sata';
        _firmware = eleven ? 'uefi' : 'bios';
        _secure = eleven;
        _tpm = eleven;
        _ssh = false;
      } else if (p == 'linux') {
        _os = 'linux';
        _cpus.text = '2';
        _memory.text = '2048';
        _disk.text = '32';
        _bus = 'virtio';
        _firmware = 'bios';
        _secure = false;
        _tpm = false;
        _ssh = true;
      } else {
        _os = 'other';
        _bus = 'sata';
        _ssh = false;
      }
    });
  }

  Future<void> _browse(bool iso) async {
    final p = await pickHostPath(context, widget.c, title: iso ? 'Install ISO' : 'Disk image', exts: iso ? const ['.iso'] : const ['.qcow2', '.img', '.raw']);
    if (p == null) return;
    setState(() => (iso ? _iso : _existing).text = p);
    if (iso) {
      // an ISO names the VM and, for Windows, picks its preset (as the desktop wizard does)
      final lower = p.toLowerCase();
      if (_name.text.startsWith('vm')) {
        final base = p.split('/').last.replaceFirst(RegExp(r'\.iso$', caseSensitive: false), '');
        _name.text = base.length > 24 ? base.substring(0, 24) : base;
      }
      if (lower.contains('win')) _preset(RegExp(r'win(dows)?_?10').hasMatch(lower) ? 'win10' : 'win11');
    }
  }

  Future<void> _submit() async {
    if (_name.text.trim().isEmpty) return setState(() => _error = 'Give the VM a name.');
    setState(() {
      _busy = true;
      _error = null;
    });
    final c = widget.c;
    try {
      final r = asMap(await c.api!.post('/api/vms/create', {
        'host': c.hostId,
        'name': _name.text.trim(),
        'iso': _iso.text.trim(),
        'existing': _existing.text.trim(),
        'os': _os,
        'cpus': _cpus.text.trim(),
        'memory': _memory.text.trim(),
        'diskGib': _disk.text.trim(),
        'format': _format,
        'bus': _bus,
        'firmware': _firmware,
        'network': _network,
        'bridge': _bridge.text.trim(),
        'display': _display,
        'sshPort': _sshPort.text.trim(),
        'secureBoot': _secure,
        'tpm': _tpm,
        'ssh': _ssh,
        'autostart': _autostart,
        'start': _start,
      }));
      if (!mounted) return;
      Navigator.pop(context);
      final key = str(r['key']);
      c.localBusy['${c.hostId}|$key'] = str(r['busy']);
      await c.poll();
      c.openVm?.call(key);
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _check(String label, bool v, ValueChanged<bool> on) =>
      FilterChip(label: Text(label), selected: v, onSelected: on, visualDensity: VisualDensity.compact);

  @override
  Widget build(BuildContext context) {
    final info = widget.info;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Note('On ${widget.c.host['name']}. ${info['where']} ${info['hostInfo']}'),
      Wrap(spacing: 6, runSpacing: 4, crossAxisAlignment: WrapCrossAlignment.center, children: [
        const Text('Presets:'),
        for (final (k, l) in const [('linux', 'Linux'), ('win11', 'Windows 11'), ('win10', 'Windows 10'), ('other', 'Other')]) ActionChip(label: Text(l), onPressed: () => _preset(k)),
      ]),
      const Gap(10),
      Field('Name', _name),
      Row(children: [
        Expanded(child: Field('Install ISO (optional)', _iso, hint: '/path/to/installer.iso', mono: true)),
        IconButton(tooltip: 'Browse', icon: const Icon(Icons.folder_open), onPressed: () => _browse(true)),
      ]),
      Row(children: [
        Expanded(child: Field(widget.existing ? 'Existing disk image' : 'Existing disk image (optional, instead of a new disk)', _existing, hint: '/path/to/disk.qcow2', mono: true)),
        IconButton(tooltip: 'Browse', icon: const Icon(Icons.folder_open), onPressed: () => _browse(false)),
      ]),
      FieldRow([
        Pick<String>('OS', _os, const [('linux', 'Linux'), ('windows', 'Windows'), ('other', 'Other')], (v) => setState(() => _os = v)),
        Field('vCPUs', _cpus, number: true),
        Field('Memory (MiB)', _memory, number: true),
      ]),
      FieldRow([
        Field('New disk (GiB, 0: none)', _disk, number: true),
        Pick<String>('Disk format', _format, const [('qcow2', 'qcow2 (grows)'), ('raw', 'raw')], (v) => setState(() => _format = v)),
        Pick<String>('Disk bus', _bus, const [('virtio', 'virtio'), ('sata', 'SATA'), ('nvme', 'NVMe')], (v) => setState(() => _bus = v)),
      ]),
      FieldRow([
        Pick<String>('Firmware', _firmware, const [('bios', 'BIOS'), ('uefi', 'UEFI')], (v) => setState(() => _firmware = v)),
        Pick<String>('Network', _network, const [('nat', 'NAT'), ('bridge', 'Bridge'), ('none', 'None')], (v) => setState(() => _network = v)),
        Field('Bridge', _bridge, enabled: _network == 'bridge'),
      ]),
      FieldRow([
        Pick<String>('Display', _display, const [('std', 'Standard VGA'), ('virtio', 'virtio-gpu'), ('qxl', 'QXL'), ('none', 'None')], (v) => setState(() => _display = v)),
        Field('SSH host port', _sshPort, number: true, enabled: _ssh && _network == 'nat'),
      ]),
      Note(str(info['fwInfo'])),
      Wrap(spacing: 6, runSpacing: 6, children: [
        _check('Secure Boot', _secure, (v) => setState(() => _secure = v)),
        _check('TPM 2.0', _tpm, (v) => setState(() => _tpm = v)),
        _check('Forward SSH (port 22)', _ssh, (v) => setState(() => _ssh = v)),
        _check('Start with Neximus', _autostart, (v) => setState(() => _autostart = v)),
        _check('Start it now', _start, (v) => setState(() => _start = v)),
      ]),
      const Gap(8),
      FormError(_error),
      FormButtons(ok: 'Create', busy: _busy, onOk: _submit),
    ]);
  }
}

// ---------------------------------------------------------------- templates

Future<void> openTemplates(BuildContext context, VmController c) async {
  if (!c.connected) {
    toast(context, 'Connect to ${c.host['name']} first.', error: true);
    return;
  }
  J info;
  try {
    info = asMap(await c.api!.get('/api/vms/templates', query: {'host': c.hostId}));
  } catch (e) {
    if (context.mounted) toast(context, '$e', error: true);
    return;
  }
  if (!context.mounted) return;
  if (asList(info['templates']).isEmpty) {
    toast(context, 'No template images.', error: true);
    return;
  }
  await showForm(context, title: 'New VM from a template', builder: (ctx) => _Templates(c: c, info: info));
}

class _Templates extends StatefulWidget {
  const _Templates({required this.c, required this.info});
  final VmController c;
  final J info;
  @override
  State<_Templates> createState() => _TemplatesState();
}

class _TemplatesState extends State<_Templates> {
  late List<J> tpls = asList(widget.info['templates']);
  late String _key = str(tpls.first['key']);
  final _name = TextEditingController();
  final _hostname = TextEditingController();
  final _user = TextEditingController();
  final _password = TextEditingController();
  final _cpus = TextEditingController(text: '2');
  final _memory = TextEditingController(text: '2048');
  final _disk = TextEditingController();
  late final _port = TextEditingController(text: str(widget.info['sshPort']));
  final _packages = TextEditingController();
  late bool _keys = numOf(widget.info['keys']) > 0;
  bool _start = true, _busy = false;
  String? _error;

  J get _t => tpls.firstWhere((t) => t['key'] == _key, orElse: () => tpls.first);

  @override
  void initState() {
    super.initState();
    _fill();
  }

  void _fill() {
    final t = _t;
    _name.text = str(t['defaultName']);
    _hostname.text = str(t['defaultName']);
    _user.text = str(t['user']);
    _disk.text = '${numOf(t['minDiskGib']) > 20 ? numOf(t['minDiskGib']) : 20}';
  }

  Future<void> _submit() async {
    if (_name.text.trim().isEmpty) return setState(() => _error = 'Give the VM a name.');
    if (_password.text.isEmpty && !_keys) return setState(() => _error = 'Set a password or log in with an SSH key: else nobody can log in.');
    setState(() {
      _busy = true;
      _error = null;
    });
    final c = widget.c;
    try {
      await c.api!.post('/api/vms/templates', {
        'host': c.hostId,
        'template': _key,
        'name': _name.text.trim(),
        'hostname': _hostname.text.trim(),
        'user': _user.text.trim(),
        'password': _password.text,
        'useKeys': _keys,
        'cpus': _cpus.text.trim(),
        'memory': _memory.text.trim(),
        'diskGib': _disk.text.trim(),
        'sshPort': _port.text.trim(),
        'packages': _packages.text.trim(),
        'start': _start,
      });
      if (!mounted) return;
      Navigator.pop(context);
      toast(context, 'Making the VM: its progress is in the list.');
      c.poll();
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final info = widget.info;
    final t = _t;
    final hasKeys = numOf(info['keys']) > 0;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      Note('On ${widget.c.host['name']}. ${info['where']}'),
      Pick<String>('Image', _key, [for (final x in tpls) (str(x['key']), '${x['name']}${x['cached'] == true ? '  (downloaded)' : ''}')], (v) {
        setState(() => _key = v);
        _fill();
      }),
      Note('${t['note']}${t['cached'] == true ? ' Already downloaded.' : ' Downloaded when you create the VM.'}'),
      FieldRow([Field('Name', _name), Field('Hostname', _hostname)]),
      FieldRow([Field('User', _user), Field('Password (optional with a key)', _password, obscure: true)]),
      CheckboxListTile(
        dense: true,
        contentPadding: EdgeInsets.zero,
        value: _keys,
        onChanged: hasKeys ? (v) => setState(() => _keys = v == true) : null,
        title: const Text('Log in with the SSH keys of the Neximus server'),
        subtitle: Text(str(info['keyInfo'])),
      ),
      FieldRow([Field('vCPUs', _cpus, number: true), Field('Memory (MiB)', _memory, number: true), Field('Disk (GiB)', _disk, number: true)]),
      FieldRow([Field('SSH host port', _port, number: true), Field('Packages (optional)', _packages, hint: 'git build-essential', mono: true)]),
      Note(str(info['seedInfo'])),
      CheckboxListTile(dense: true, contentPadding: EdgeInsets.zero, value: _start, onChanged: (v) => setState(() => _start = v == true), title: const Text('Start it when it is ready')),
      FormError(_error),
      FormButtons(ok: 'Create', busy: _busy, onOk: _submit),
    ]);
  }
}
