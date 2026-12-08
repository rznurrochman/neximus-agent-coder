// Add / Edit a firewall rule (web/js/firewall.js openDialog): the fields depend on the tool (ufw, firewalld zone
// entry, iptables rule); ufw and iptables keep the rule text in step with the fields until it is typed by hand.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../services/linux_api.dart';
import '../services/ui_bits.dart';
import 'fw_rules.dart';

/// What the form answers: (tool, op, body, label) of the change to run.
typedef FwCall = (String tool, String op, Map<String, dynamic> body, String label);

class FwEditPage extends StatefulWidget {
  const FwEditPage({super.key, required this.tab, required this.data, required this.run, this.zone, this.family = '4', this.table = 'filter', this.rule, this.kind, this.value, this.chain});
  final String tab;
  final Map<String, dynamic> data;
  /// runs the change; answers an error to show (null: done, the page closes)
  final Future<String?> Function(FwCall call) run;
  final String? zone;
  final String family, table;
  /// ufw: {index, text}; iptables: {num, line, spec, target}
  final Map<String, dynamic>? rule;
  /// firewalld: the entry edited
  final String? kind, value;
  /// iptables: the chain
  final String? chain;

  @override
  State<FwEditPage> createState() => _FwEditPageState();
}

class _FwEditPageState extends State<FwEditPage> {
  final ctl = <String, TextEditingController>{};
  TextEditingController c(String k, [String init = '']) => ctl.putIfAbsent(k, () => TextEditingController(text: init));
  final text = TextEditingController();
  bool textEdited = false, textOnly = false, saving = false;
  String? error, hint;
  // ufw
  String action = 'allow', direction = 'in', proto = 'tcp', app = '';
  // firewalld
  String kind = 'service', fproto = 'tcp';
  // iptables
  String chain = '', iproto = 'tcp', target = 'ACCEPT';
  final states = <String>{};

  bool get edit => widget.rule != null || widget.value != null;

  @override
  void initState() {
    super.initState();
    final d = widget.data;
    if (widget.tab == 'ufw') {
      final f = (widget.rule != null ? parseUfw('${widget.rule!['text']}') : null) ?? UfwForm();
      action = f.action;
      direction = f.direction;
      proto = f.proto;
      app = f.app;
      c('iface', f.iface);
      c('port', f.port);
      c('from', f.from);
      c('fromPort', f.fromPort);
      c('to', f.to);
      c('comment', f.comment);
      c('position');
      if (widget.rule != null) {
        text.text = '${widget.rule!['text']}';
        if (parseUfw(text.text) == null) {
          textOnly = textEdited = true;
          hint = 'This rule uses options the form does not have: edit it as text.';
        }
      }
      hint ??= 'limit allows a connection but blocks an address that opens 6 or more in 30 seconds (good for SSH).';
    } else if (widget.tab == 'firewalld') {
      kind = widget.kind ?? 'service';
      final v = widget.value ?? '';
      if (kind == 'port') {
        final p = v.split('/');
        c('port', p.first);
        fproto = p.length > 1 ? p[1] : 'tcp';
      } else if (kind == 'forward-port') {
        final m = {for (final part in v.split(':')) if (part.contains('=')) part.split('=')[0]: part.split('=').sublist(1).join('=')};
        c('port', m['port'] ?? '');
        fproto = m['proto'] ?? 'tcp';
        c('toport', m['toport'] ?? '');
        c('toaddr', m['toaddr'] ?? '');
      } else {
        c('value', v);
      }
    } else {
      final chains = mapList(d['chains']).map((x) => '${x['name']}').toList();
      chain = widget.chain ?? (chains.contains('INPUT') ? 'INPUT' : (chains.firstOrNull ?? 'INPUT'));
      final f = (widget.rule != null ? parseSpec('${widget.rule!['spec']}') : null) ?? SpecForm();
      iproto = f.proto;
      target = f.target.isEmpty ? 'ACCEPT' : f.target;
      states.addAll(f.states);
      c('src', f.src);
      c('dst', f.dst);
      c('in', f.inIf);
      c('out', f.outIf);
      c('dport', f.dport);
      c('sport', f.sport);
      c('comment', f.comment);
      c('targetOpts', f.targetOpts);
      c('position', widget.rule != null ? '${widget.rule!['num']}' : '');
      if (widget.rule != null) {
        text.text = '${widget.rule!['spec']}';
        if (parseSpec(text.text) == null) {
          textOnly = textEdited = true;
          hint = 'This rule uses options the form does not have: edit it as text.';
        }
      }
    }
    if (text.text.isEmpty) _sync();
  }

  @override
  void dispose() {
    for (final x in ctl.values) {
      x.dispose();
    }
    text.dispose();
    super.dispose();
  }

  String v(String k) => ctl[k]?.text.trim() ?? '';

  void _sync() {
    if (textEdited || widget.tab == 'firewalld') return;
    if (widget.tab == 'ufw') {
      text.text = ufwText(UfwForm()
        ..action = action
        ..direction = direction
        ..iface = v('iface')
        ..port = v('port')
        ..proto = proto
        ..from = v('from')
        ..fromPort = v('fromPort')
        ..to = v('to')
        ..app = app
        ..comment = v('comment'));
    } else {
      text.text = specText(SpecForm()
        ..proto = iproto
        ..src = v('src')
        ..dst = v('dst')
        ..inIf = v('in')
        ..outIf = v('out')
        ..dport = v('dport')
        ..sport = v('sport')
        ..states = fwStates.where(states.contains).toList()
        ..comment = v('comment')
        ..target = target
        ..targetOpts = v('targetOpts'));
    }
  }

  void set(VoidCallback f) => setState(() {
        f();
        _sync();
      });

  Future<void> _save() async {
    FwCall call;
    final d = widget.data;
    if (widget.tab == 'ufw') {
      final t = text.text.trim();
      if (t.isEmpty) return setState(() => error = 'Fill in a port, an app profile or an address.');
      final r = widget.rule;
      if (r != null) {
        final before = mapList(d['rules']).where((x) => (x['index'] as num) < (r['index'] as num) && !v6Only('${x['text']}')).length;
        call = ('ufw', 'update', {'old': r['text'], 'text': t, 'position': v6Only('${r['text']}') ? null : before + 1}, 'Rule ${r['index']} saved');
      } else {
        call = ('ufw', 'add', {'text': t, 'position': v('position').isEmpty ? null : v('position')}, 'Rule added');
      }
    } else if (widget.tab == 'firewalld') {
      var value = v('value');
      if (kind == 'port') value = '${v('port')}/$fproto';
      if (kind == 'forward-port') value = 'port=${v('port')}:proto=$fproto${v('toport').isNotEmpty ? ':toport=${v('toport')}' : ''}${v('toaddr').isNotEmpty ? ':toaddr=${v('toaddr')}' : ''}';
      call = widget.value != null
          ? ('firewalld', 'update', {'zone': widget.zone, 'kind': kind, 'old': widget.value, 'value': value}, '${kindLabel(kind)} saved')
          : ('firewalld', 'add', {'zone': widget.zone, 'kind': kind, 'value': value}, '${kindLabel(kind)} $value added');
    } else {
      final spec = text.text.trim();
      final at = {'family': widget.family, 'table': widget.table, 'chain': widget.rule != null ? widget.chain : chain};
      final r = widget.rule;
      call = r != null
          ? ('iptables', 'update', {...at, 'num': r['num'], 'old': r['line'], 'spec': spec}, '${at['chain']} rule ${r['num']} saved')
          : ('iptables', 'add', {...at, 'spec': spec, 'position': v('position').isEmpty ? null : v('position')}, 'Rule added to ${at['chain']}');
    }
    setState(() {
      saving = true;
      error = null;
    });
    final e = await widget.run(call);
    if (!mounted) return;
    if (e == null) {
      Navigator.pop(context, true);
    } else {
      setState(() {
        error = e;
        saving = false;
      });
    }
  }

  Widget field(String k, String label, {String? hintText, bool enabled = true, TextInputType? keyboard}) => TextField(
        controller: c(k),
        enabled: enabled && !textOnly,
        autocorrect: false,
        enableSuggestions: false,
        keyboardType: keyboard,
        decoration: InputDecoration(labelText: label, hintText: hintText),
        onChanged: (_) => set(() {}),
      );

  /// fields two (or three) to a row when there is room, one per row on a phone
  Widget grid(List<Widget> children) => LayoutBuilder(builder: (context, cons) {
        final cols = cons.maxWidth >= 600 ? 3 : (cons.maxWidth >= 380 ? 2 : 1);
        final w = (cons.maxWidth - (cols - 1) * 10) / cols;
        return Padding(
          padding: const EdgeInsets.only(bottom: 10),
          child: Wrap(spacing: 10, runSpacing: 10, children: [for (final ch in children) SizedBox(width: w, child: ch)]),
        );
      });

  List<Widget> _ufw() {
    final apps = strList(widget.data['apps']);
    return [
      grid([
        Pick<String>(label: 'Action', value: action, items: [for (final a in ufwActions) (a, a)], onChanged: textOnly ? null : (x) => set(() => action = x)),
        Pick<String>(label: 'Direction', value: direction, items: const [('in', 'in (to this server)'), ('out', 'out (from this server)')], onChanged: textOnly ? null : (x) => set(() => direction = x)),
        field('iface', 'Interface (optional)', hintText: 'e.g. eth0'),
      ]),
      grid([
        field('port', 'Port(s)', hintText: '22, 80,443 or 6000:6007'),
        Pick<String>(label: 'Protocol', value: proto, items: const [('tcp', 'tcp'), ('udp', 'udp'), ('any', 'any')], onChanged: textOnly ? null : (x) => set(() => proto = x)),
        Pick<String>(label: 'Or an app profile', value: app, items: [('', '-'), for (final a in {...apps, if (app.isNotEmpty) app}) (a, a)], onChanged: textOnly ? null : (x) => set(() => app = x)),
      ]),
      grid([
        field('from', 'From (empty: anywhere)', hintText: 'e.g. 203.0.113.5 or 10.0.0.0/8'),
        field('fromPort', 'From port (optional)'),
        field('to', 'To (empty: any)', hintText: 'an address of this server'),
      ]),
      grid([
        field('comment', 'Comment'),
        field('position', edit ? 'Position (stays where it is)' : 'Position (empty: at the end)', hintText: 'e.g. 1 = first', enabled: !edit, keyboard: TextInputType.number),
      ]),
    ];
  }

  List<Widget> _firewalld() {
    final services = strList(widget.data['services']);
    Widget protoPick() => Pick<String>(label: 'Protocol', value: fproto, items: const [('tcp', 'tcp'), ('udp', 'udp'), ('sctp', 'sctp'), ('dccp', 'dccp')], onChanged: (x) => setState(() => fproto = x));
    return [
      Pick<String>(label: 'Kind', value: kind, items: [for (final k in fwdKinds.values) (k.$1, k.$2)], onChanged: edit ? null : (x) => setState(() => kind = x)),
      const Gap(10),
      ...switch (kind) {
        'service' => [
            TextField(
              controller: c('value'),
              autocorrect: false,
              decoration: const InputDecoration(labelText: 'Service', helperText: 'Predefined by firewalld, e.g. http, https, ssh'),
              onChanged: (_) => setState(() {}),
            ),
            const Gap(6),
            Wrap(spacing: 6, runSpacing: 4, children: [
              for (final s in services.where((s) => v('value').isEmpty || s.contains(v('value').toLowerCase())).take(16))
                ActionChip(label: Text(s), onPressed: () => setState(() => c('value').text = s)),
            ]),
          ],
        'port' => [grid([field('port', 'Port or range', hintText: 'e.g. 8080 or 3000-3010'), protoPick()])],
        'source' => [field('value', 'Source (everything from it uses this zone)', hintText: 'e.g. 10.0.0.0/8')],
        'protocol' => [field('value', 'Protocol', hintText: 'e.g. icmp, gre')],
        'forward-port' => [
            grid([field('port', 'Port', hintText: 'e.g. 80'), protoPick()]),
            grid([field('toport', 'To port', hintText: 'e.g. 8080'), field('toaddr', 'To address (empty: this server)')]),
          ],
        _ => [
            TextField(
              controller: c('value'),
              minLines: 3,
              maxLines: 6,
              autocorrect: false,
              style: const TextStyle(fontFamily: mono, fontSize: 13),
              decoration: const InputDecoration(labelText: 'Rich rule', alignLabelWithHint: true),
            ),
          ],
      },
      if (kind == 'rich-rule') _hint('e.g. rule family="ipv4" source address="203.0.113.0/24" service name="ssh" accept'),
      if (kind == 'forward-port') _hint('Forwarding to another address also needs Masquerade on.'),
    ];
  }

  List<Widget> _iptables() {
    final d = widget.data;
    final chainsList = mapList(d['chains']);
    final chains = chainsList.map((x) => '${x['name']}').toList();
    final custom = chainsList.where((x) => x['builtin'] != true).map((x) => '${x['name']}');
    final targets = {...?iptTargets[widget.table], ...custom, if (target.isNotEmpty) target}.toList();
    final protos = ['tcp', 'udp', widget.family == '6' ? 'ipv6-icmp' : 'icmp', 'any', if (!['tcp', 'udp', 'icmp', 'ipv6-icmp', 'any'].contains(iproto)) iproto];
    return [
      grid([
        Pick<String>(label: 'Chain', value: widget.chain ?? chain, items: [for (final x in chains) (x, x)], onChanged: edit || textOnly ? null : (x) => set(() => chain = x)),
        field('position', edit ? 'Position' : 'Position (empty: at the end)', hintText: 'e.g. 1 = first', enabled: !edit, keyboard: TextInputType.number),
        Pick<String>(label: 'Protocol', value: iproto, items: [for (final p in protos) (p, p)], onChanged: textOnly ? null : (x) => set(() => iproto = x)),
      ]),
      grid([
        field('src', 'Source (empty: any)', hintText: 'e.g. 10.0.0.0/8'),
        field('dst', 'Destination'),
        field('dport', 'Destination port(s)', hintText: '22, 80,443 or 6000:6007'),
      ]),
      grid([
        field('in', 'In interface', hintText: 'e.g. eth0'),
        field('out', 'Out interface'),
        field('sport', 'Source port(s)'),
      ]),
      Text('Connection state (empty: any)', style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5)),
      Wrap(spacing: 6, children: [
        for (final s in fwStates)
          FilterChip(label: Text(s), selected: states.contains(s), onSelected: textOnly ? null : (on) => set(() => on ? states.add(s) : states.remove(s))),
      ]),
      const Gap(10),
      grid([
        Pick<String>(label: 'Target', value: target, items: [for (final t in targets) (t, t)], onChanged: textOnly ? null : (x) => set(() => target = x)),
        field('targetOpts', 'Target options', hintText: 'e.g. --to-destination 10.0.0.5:80'),
        field('comment', 'Comment'),
      ]),
    ];
  }

  Widget _hint(String t) => Padding(padding: const EdgeInsets.only(top: 6), child: Text(t, style: TextStyle(color: Nx.of(context).muted, fontSize: 12.5)));

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final title = switch (widget.tab) {
      'ufw' => edit ? 'Edit ufw rule ${widget.rule!['index']}' : 'New ufw rule',
      'firewalld' => edit ? 'Edit ${kindLabel(kind).toLowerCase()} in ${widget.zone}' : 'Add to zone ${widget.zone}',
      _ => edit ? 'Edit ${widget.chain} rule ${widget.rule!['num']}' : 'New rule in ${widget.table}',
    };
    return NxPage(
      title: title,
      actions: [PageAction(Icons.check, 'Save', saving ? null : _save, primary: true)],
      body: ListView(
        padding: EdgeInsets.fromLTRB(pagePadding(context), 12, pagePadding(context), 32 + MediaQuery.viewInsetsOf(context).bottom),
        children: [
          MaxWidth(
            max: 820,
            child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
              ...switch (widget.tab) { 'ufw' => _ufw(), 'firewalld' => _firewalld(), _ => _iptables() },
              if (widget.tab != 'firewalld') ...[
                const Gap(6),
                TextField(
                  controller: text,
                  autocorrect: false,
                  enableSuggestions: false,
                  minLines: 1,
                  maxLines: 4,
                  style: const TextStyle(fontFamily: mono, fontSize: 13),
                  decoration: InputDecoration(
                    labelText: 'Rule',
                    helperText: widget.tab == 'ufw' ? 'What runs after ufw; you can also type it here' : 'The options after the chain; you can also type them here',
                  ),
                  onChanged: (_) => textEdited = true,
                ),
              ],
              if (hint != null && widget.tab != 'firewalld') _hint(hint!),
              if (error != null) ...[const Gap(10), Text(error!, style: TextStyle(color: nx.bad))],
              const Gap(16),
              FilledButton.icon(
                onPressed: saving ? null : _save,
                icon: saving ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2)) : const Icon(Icons.check),
                label: Text(saving ? 'Applying…' : 'Save'),
              ),
            ]),
          ),
        ],
      ),
    );
  }
}
