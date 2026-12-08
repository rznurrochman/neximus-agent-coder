// The Sites menu's forms (web/js/sites.js siteForm / deployForm / releasesHtml / databaseHtml): a site's settings,
// a deploy (a folder on the Neximus machine, git, or an archive from the phone), its releases (rollback) and its
// database.
import 'dart:io';

import 'package:flutter/material.dart';

import '../../core/phone_files.dart';
import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import '../proxy/common.dart';

/// What the forms read: the machine, the overview (presets, PHP, installs) and the list (certificates, access lists).
class SitesCtx {
  SitesCtx({required this.host, required this.overview, required this.data});
  final LinuxHost host;
  final Map<String, dynamic> overview;
  final Map<String, dynamic> data;
  String get base => host.base;
  Map<String, dynamic> get presets => asMap(overview['presets']);
  Map<String, dynamic> get php => asMap(overview['php']);
  List<Map<String, dynamic>> get certificates => asMaps(data['certificates']);

  List<(String, String)> certOptions(String value) {
    final certs = certificates;
    return [
      ('', 'None (HTTP only)'),
      for (final c in certs) (str(c['id']), '${str(c['name'])}  (${strs(c['domains']).take(3).join(', ')}${strs(c['domains']).length > 3 ? ', ...' : ''})'),
      if (value.isNotEmpty && !certs.any((c) => c['id'] == value)) (value, '$value (missing)'),
    ];
  }
}

/// A folder on the Neximus machine: typed, an agent's project folder, or browsed.
class LocalFolderField extends StatelessWidget {
  const LocalFolderField({super.key, required this.controller, required this.agents, this.label = 'Folder on the Neximus machine', this.help});
  final TextEditingController controller;
  final List<Map<String, dynamic>> agents;
  final String label;
  final String? help;
  @override
  Widget build(BuildContext context) {
    return Field(
      label,
      controller,
      mono: true,
      hint: '/home/me/projects/my-site',
      help: help,
      suffix: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (agents.isNotEmpty)
            PopupMenuButton<String>(
              tooltip: "An agent's project folder",
              icon: const Icon(Icons.smart_toy_outlined),
              onSelected: (f) => controller.text = f,
              itemBuilder: (_) => [
                for (final a in agents.where((a) => str(a['folder']).isNotEmpty))
                  PopupMenuItem(
                    value: str(a['folder']),
                    child: ListTile(
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      title: Text(str(a['name'])),
                      subtitle: Text(str(a['folder']), overflow: TextOverflow.ellipsis),
                    ),
                  ),
              ],
            ),
          IconButton(
            tooltip: 'Browse',
            icon: const Icon(Icons.folder_open),
            onPressed: () async {
              final p = await pickServerFolder(context, initial: controller.text);
              if (p != null && p.isNotEmpty) controller.text = p;
            },
          ),
        ],
      ),
    );
  }
}

// ---------------------------------------------------------------- a site's settings

class SiteForm extends StatefulWidget {
  const SiteForm({super.key, required this.ctx, this.site, this.agents = const []});
  final SitesCtx ctx;
  final Map<String, dynamic>? site;
  final List<Map<String, dynamic>> agents;
  @override
  State<SiteForm> createState() => _SiteFormState();
}

class _SiteFormState extends State<SiteForm> {
  late final Map<String, dynamic> s = widget.site ?? {};
  late final Map<String, dynamic> p = asMap(s['php']);
  final Map<String, TextEditingController> _c = {};
  final Map<String, dynamic> _v = {};

  bool get isNew => widget.site == null;
  SitesCtx get ctx => widget.ctx;

  TextEditingController c(String k, Object? initial) => _c.putIfAbsent(k, () => TextEditingController(text: str(initial)));

  @override
  void initState() {
    super.initState();
    bool b(Object? v, bool d) => v == null ? d : truthy(v);
    final preset = str(s['preset']).isEmpty ? 'static' : str(s['preset']);
    final fpm = asMaps(ctx.php['fpm']);
    _v.addAll({
      'preset': preset,
      'enabled': b(s['enabled'], true),
      'source': str(s['source']).isEmpty ? 'local' : str(s['source']),
      'maintenanceOnDeploy': b(s['maintenanceOnDeploy'], false),
      'phpVersion': str(p['version']).isNotEmpty ? str(p['version']) : (fpm.isNotEmpty ? str(fpm.last['version']) : '8.3'),
      'displayErrors': b(p['displayErrors'], false),
      'openBasedir': b(p['openBasedir'], false),
      'composer': b(s['composer'], true),
      'migrate': b(s['migrate'], true),
      'optimize': b(s['optimize'], true),
      'denyXmlrpc': b(s['denyXmlrpc'], true),
      'certificate': str(s['certificate']),
      'forceSsl': b(s['forceSsl'], true),
      'http2': b(s['http2'], true),
      'hsts': b(s['hsts'], false),
      'hstsSubdomains': b(s['hstsSubdomains'], false),
      'gzip': b(s['gzip'], true),
      'brotli': b(s['brotli'], false),
      'cacheAssets': b(s['cacheAssets'], true),
      'spaFallback': b(s['spaFallback'], false),
      'accessList': str(s['accessList']),
    });
    c('name', s['name']);
    c('domains', strs(s['domains']).join(', '));
    c('webroot', s['webroot']);
    c('keep', s['keep'] ?? 5);
    c('localFolder', s['localFolder']);
    c('buildDir', s['buildDir']);
    c('exclude', s['exclude'] ?? '.git\nnode_modules\n.env');
    c('repo', s['repo']);
    c('branch', s['branch'] ?? 'main');
    c('buildCommands', s['buildCommands']);
    c('afterCommands', s['afterCommands']);
    c('shared', (s['shared'] != null ? strs(s['shared']) : strs(asMap(ctx.presets[preset])['shared'])).join('\n'));
    c('maxExecutionTime', p['maxExecutionTime'] ?? 60);
    c('uploadMax', p['uploadMax'] ?? '64M');
    c('postMax', p['postMax'] ?? '64M');
    c('memoryLimit', p['memoryLimit'] ?? '256M');
    c('errorPage404', s['errorPage404']);
    c('errorPage50x', s['errorPage50x']);
    c('snippet', s['snippet']);
  }

  @override
  void dispose() {
    for (final x in _c.values) {
      x.dispose();
    }
    super.dispose();
  }

  void set(String k, Object v) => setState(() => _v[k] = v);
  bool v(String k) => truthy(_v[k]);
  Widget check(String k, String label, {String? help, bool enabled = true}) => Check(label, v(k), (x) => set(k, x), help: help, enabled: enabled);

  /// A new site takes the type's web root, shared paths and defaults.
  void _preset(String preset) {
    final info = asMap(ctx.presets[preset]);
    setState(() {
      _v['preset'] = preset;
      if (isNew) {
        c('webroot', '').text = str(info['webroot']);
        c('shared', '').text = strs(info['shared']).join('\n');
        _v['maintenanceOnDeploy'] = truthy(info['php']);
        _v['composer'] = preset != 'php';
      }
    });
  }

  Map<String, dynamic> _values() => {
    'name': isNew ? c('name', '').text.trim() : str(s['name']),
    'preset': _v['preset'],
    'domains': splitWords(c('domains', '').text),
    'webroot': c('webroot', '').text,
    'keep': c('keep', '').text,
    'enabled': v('enabled'),
    'source': _v['source'],
    'localFolder': c('localFolder', '').text,
    'buildDir': c('buildDir', '').text,
    'exclude': c('exclude', '').text,
    'repo': c('repo', '').text,
    'branch': c('branch', '').text,
    'buildCommands': c('buildCommands', '').text,
    'afterCommands': c('afterCommands', '').text,
    'shared': splitLines(c('shared', '').text),
    'maintenanceOnDeploy': v('maintenanceOnDeploy'),
    'phpVersion': _v['phpVersion'],
    'maxExecutionTime': c('maxExecutionTime', '').text,
    'uploadMax': c('uploadMax', '').text,
    'postMax': c('postMax', '').text,
    'memoryLimit': c('memoryLimit', '').text,
    'displayErrors': v('displayErrors'),
    'openBasedir': v('openBasedir'),
    'composer': v('composer'),
    'migrate': v('migrate'),
    'optimize': v('optimize'),
    'denyXmlrpc': v('denyXmlrpc'),
    'certificate': _v['certificate'],
    'forceSsl': v('forceSsl'),
    'http2': v('http2'),
    'hsts': v('hsts'),
    'hstsSubdomains': v('hstsSubdomains'),
    'gzip': v('gzip'),
    'brotli': v('brotli'),
    'cacheAssets': v('cacheAssets'),
    'spaFallback': v('spaFallback'),
    'errorPage404': c('errorPage404', '').text,
    'errorPage50x': c('errorPage50x', '').text,
    'accessList': _v['accessList'],
    'snippet': c('snippet', '').text,
  };

  Future<void> _save(FormPageState form) async {
    try {
      final path = isNew ? '${ctx.base}/sites' : '${ctx.base}/sites/${Uri.encodeComponent(str(s['id']))}';
      final res = asMap(await ctx.host.request(context, isNew ? 'POST' : 'PUT', path, body: _values()));
      if (mounted) Navigator.pop(context, str(res['message']).isEmpty ? 'Saved.' : str(res['message']));
    } catch (e) {
      form.setError('$e');
    }
  }

  Future<void> _deployKey() async {
    try {
      final r = asMap(await ctx.host.request(context, 'POST', '${ctx.base}/sites/${Uri.encodeComponent(str(s['id']))}/deploy-key'));
      if (!mounted) return;
      final b = await showTextDialog(
        context,
        'Deploy key of ${str(s['name'])}',
        message: 'Add this public key to the repository as a read-only deploy key (GitHub: Settings › Deploy keys).',
        text: str(r['key']),
        buttons: [('copy', 'Copy', false)],
      );
      if (b == 'copy' && mounted) copyText(context, str(r['key']));
    } catch (e) {
      if (mounted) toast(context, '$e', error: true);
    }
  }

  @override
  Widget build(BuildContext context) {
    final o = ctx.overview;
    final preset = str(_v['preset']);
    final info = asMap(ctx.presets[preset]);
    final fpm = asMaps(ctx.php['fpm']);
    final versions = [for (final x in strs(o['versions'])) (x, 'PHP $x${fpm.any((f) => str(f['version']) == x) ? '' : ' (not installed)'}')];
    final source = str(_v['source']);
    final brotli = truthy(ctx.php['brotli']);
    return FormPage(
      title: isNew ? 'New site' : 'Edit ${str(s['name'])}',
      saveLabel: isNew ? 'Create' : 'Save',
      onSave: _save,
      sections: [
        (
          'details',
          'Details',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Field('Name', c('name', ''), hint: 'my-site', enabled: isNew, help: isNew ? 'folder /var/www/<name> and user nx-<name>' : 'cannot change'),
              Pick<String>('Type', preset, [for (final e in ctx.presets.entries) (e.key, str(asMap(e.value)['label']))], _preset),
              Field('Domain names', c('domains', ''), lines: 2, mono: true, hint: 'example.com, www.example.com', help: 'comma or space separated'),
              Field('Web root', c('webroot', ''), hint: '(the release folder itself)', mono: true, help: 'folder inside the release that nginx serves, e.g. public'),
              Field('Releases to keep', c('keep', ''), number: true),
              check('enabled', 'On'),
            ],
          ),
        ),
        (
          'deploy',
          'Deploy',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Choice<String>(source, const [('local', 'Folder on the Neximus machine'), ('git', 'Git (cloned on the server)'), ('upload', 'Upload a ZIP each time')], (x) => set('source', x)),
              if (source == 'local') ...[
                LocalFolderField(controller: c('localFolder', ''), agents: widget.agents),
                Field('Build folder (optional)', c('buildDir', ''), hint: 'dist', help: 'only this subfolder is sent'),
                Field('Leave out', c('exclude', ''), lines: 3, mono: true, help: 'one pattern per line'),
              ],
              if (source == 'git') ...[
                Field('Repository', c('repo', ''), hint: 'git@github.com:me/site.git', mono: true),
                Field('Branch', c('branch', '')),
                Hint(
                  'A private repository needs the site\'s deploy key: ${isNew ? 'save the site first, then ' : ''}show the deploy key and add it to the repository (GitHub: Settings › Deploy keys, read-only).',
                ),
                Align(
                  alignment: Alignment.centerLeft,
                  child: OutlinedButton(onPressed: isNew ? null : _deployKey, child: const Text('Show the deploy key')),
                ),
                const Gap(10),
              ],
              Field(
                'Build commands (optional)',
                c('buildCommands', ''),
                lines: 3,
                mono: true,
                hint: 'npm ci\nnpm run build',
                help: 'run on the server in the new release, as the site user, before it goes live',
              ),
              Field('Commands after deploy (optional)', c('afterCommands', ''), lines: 2, mono: true, hint: 'php artisan queue:restart', help: 'run once the new release is live'),
              Field('Shared paths', c('shared', ''), lines: 3, mono: true, hint: 'storage/\n.env', help: 'kept across releases (a trailing / is a folder): uploads, .env, storage'),
              check('maintenanceOnDeploy', 'Maintenance page while migrations / commands run'),
            ],
          ),
        ),
        if (truthy(info['php']))
          (
            'php',
            'PHP',
            (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Pick<String>('PHP version', str(_v['phpVersion']), versions, (x) => set('phpVersion', x)),
                Field('Max execution time (s)', c('maxExecutionTime', ''), number: true),
                Field('Upload size', c('uploadMax', '')),
                Field('POST size', c('postMax', '')),
                Field('Memory limit', c('memoryLimit', '')),
                check('displayErrors', 'Show errors in pages', help: 'Only for development: visitors see PHP errors'),
                check('openBasedir', 'Lock PHP to the site folder (open_basedir)'),
                check('composer', 'composer install on deploy'),
                if (preset == 'laravel') ...[check('migrate', 'php artisan migrate --force'), check('optimize', 'Cache config, routes and views')],
                if (preset == 'wordpress') check('denyXmlrpc', 'Block xmlrpc.php', help: 'A common target of brute-force attacks; most sites do not need it'),
              ],
            ),
          ),
        (
          'ssl',
          'SSL',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Pick<String>('Certificate', str(_v['certificate']), ctx.certOptions(str(_v['certificate'])), (x) => set('certificate', x), help: 'made in the Proxy menu › Certificates'),
              check('forceSsl', 'Force HTTPS'),
              check('http2', 'HTTP/2'),
              check('hsts', 'HSTS', help: 'Browsers then only use HTTPS for 2 years. Hard to undo!'),
              check('hstsSubdomains', 'HSTS for subdomains'),
            ],
          ),
        ),
        (
          'performance',
          'Performance',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              check('gzip', 'gzip'),
              check('brotli', 'brotli${brotli ? '' : ' (no module on this server)'}', enabled: brotli),
              check('cacheAssets', 'Cache static files (30 days)'),
              if (preset != 'spa') check('spaFallback', 'Send unknown paths to index (front controller)'),
              Field('404 page', c('errorPage404', ''), hint: '404.html', help: 'in the web root'),
              Field('500 page', c('errorPage50x', ''), hint: '50x.html'),
            ],
          ),
        ),
        (
          'access',
          'Access',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Pick<String>(
                'Access list',
                str(_v['accessList']),
                [('', 'Public (no access list)'), for (final a in asMaps(ctx.data['accessLists'])) (str(a['id']), str(a['name']))],
                (x) => set('accessList', x),
                help: 'password or IP rules, made in the Proxy menu › Access lists',
              ),
              const Hint("Handy for a staging site. The maintenance page is switched from the site's ⋯ menu."),
            ],
          ),
        ),
        (
          'advanced',
          'Advanced',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Field('Custom nginx configuration', c('snippet', ''), lines: 6, mono: true, hint: 'add_header X-Frame-Options SAMEORIGIN;'),
              const Hint("These lines go into the site's server block as they are. Braces must be balanced; nginx -t checks the rest, and a failing test changes nothing.", warn: true),
            ],
          ),
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- deploy

/// Deploys a site: pops the answer `{job}` to follow.
class DeployForm extends StatefulWidget {
  const DeployForm({super.key, required this.ctx, required this.site, this.agents = const []});
  final SitesCtx ctx;
  final Map<String, dynamic> site;
  final List<Map<String, dynamic>> agents;
  @override
  State<DeployForm> createState() => _DeployFormState();
}

class _DeployFormState extends State<DeployForm> {
  late String source = str(widget.site['source']).isEmpty ? 'local' : str(widget.site['source']);
  late final _folder = TextEditingController(text: str(widget.site['localFolder']));
  PhoneFile? _file;
  String? _status;

  @override
  void dispose() {
    _folder.dispose();
    super.dispose();
  }

  Future<void> _pick() async {
    final f = await pickPhoneFile();
    if (f == null || !mounted) return;
    setState(() => _file = f);
  }

  Future<void> _deploy(FormPageState form) async {
    final s = widget.site;
    final ctx = widget.ctx;
    final id = Uri.encodeComponent(str(s['id']));
    try {
      dynamic res;
      if (source == 'upload') {
        final f = _file;
        if (f == null || f.path == null) throw Exception('Choose the archive to upload.');
        final file = File(f.path!);
        final size = await file.length();
        setState(() => _status = 'Uploading ${f.name} (${(size / 1048576).toStringAsFixed(1)} MB)…');
        if (!mounted) return;
        res = await ctx.host.request(context, 'POST', '${ctx.base}/sites/$id/upload', query: {'name': f.name}, stream: () => file.openRead(), length: size);
      } else {
        res = await ctx.host.request(context, 'POST', '${ctx.base}/sites/$id/deploy', body: {'type': source, if (source == 'local') 'folder': _folder.text});
      }
      if (mounted) Navigator.pop(context, asMap(res));
    } catch (e) {
      setState(() => _status = null);
      form.setError('$e'.replaceFirst('Exception: ', ''));
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = widget.site;
    final rt = asMap(s['runtime']);
    final repo = str(s['repo']);
    final shared = strs(s['shared']);
    final exclude = str(s['exclude']).split('\n').where((x) => x.trim().isNotEmpty).join(', ');
    final steps = [
      if (shared.isNotEmpty) 'shared: ${shared.join(', ')}',
      if (truthy(s['composer'])) 'composer install',
      if (str(s['buildCommands']).isNotEmpty) 'your build commands',
      if (truthy(s['migrate'])) 'artisan migrate',
    ];
    final current = str(rt['current']);
    return FormPage(
      title: 'Deploy ${str(s['name'])}',
      saveLabel: 'Deploy',
      onSave: _deploy,
      sections: [
        (
          'deploy',
          'Deploy',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Choice<String>(
                source,
                [('local', 'Folder on the Neximus machine'), ('git', 'Git${repo.isNotEmpty ? ' (${str(s['branch'])})' : ''}'), ('upload', 'ZIP / tar.gz from this phone')],
                (x) => setState(() => source = x),
                disabled: repo.isEmpty ? {'git'} : const {},
              ),
              if (repo.isEmpty) const Hint('Git: set the repository in the site settings first.'),
              if (source == 'local') ...[
                LocalFolderField(controller: _folder, agents: widget.agents),
                Hint('${str(s['buildDir']).isNotEmpty ? 'Only its ${str(s['buildDir'])} subfolder is sent. ' : ''}Left out: ${exclude.isEmpty ? 'nothing' : exclude}.'),
              ],
              if (source == 'git') Hint('Clones $repo (branch ${str(s['branch'])}) on the server as nx-${str(s['name'])}, with the site\'s deploy key.'),
              if (source == 'upload') ...[
                Wrap(
                  spacing: 10,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    OutlinedButton.icon(onPressed: _pick, icon: const Icon(Icons.attach_file), label: const Text('Choose the archive')),
                    if (_file != null) Text('${_file!.name} · ${humanBytes(_file!.size)}', style: TextStyle(color: nx.text2)),
                  ],
                ),
                const Hint('A .zip, .tar.gz, .tgz or .tar; one top folder inside it is unwrapped.'),
              ],
              if (_status != null)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Text(_status!, style: TextStyle(color: nx.accent2)),
                ),
              Hint(
                'A new release is made next to the live one${current.isNotEmpty ? ' (now ${releaseTimeOf(current)})' : ''}${steps.isEmpty ? '' : '; ${steps.join('; ')}'}. It goes live in one step, and only when everything worked. The last ${str(s['keep'])} releases are kept for rollback.',
              ),
            ],
          ),
        ),
      ],
    );
  }
}

String releaseTimeOf(String r) {
  final m = RegExp(r'^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})').firstMatch(r);
  if (m == null || r.startsWith('00000000')) return r;
  return when(DateTime.utc(int.parse(m[1]!), int.parse(m[2]!), int.parse(m[3]!), int.parse(m[4]!), int.parse(m[5]!), int.parse(m[6]!)).millisecondsSinceEpoch);
}

// ---------------------------------------------------------------- releases

/// The releases of a site; "Make live" switches back (instantly). Pops the server's message after a switch.
class ReleasesPage extends StatefulWidget {
  const ReleasesPage({super.key, required this.ctx, required this.site});
  final SitesCtx ctx;
  final Map<String, dynamic> site;
  @override
  State<ReleasesPage> createState() => _ReleasesPageState();
}

class _ReleasesPageState extends State<ReleasesPage> {
  String? _busy;

  Future<void> _switch(String release) async {
    setState(() => _busy = release);
    try {
      final r = asMap(await widget.ctx.host.request(context, 'POST', '${widget.ctx.base}/sites/${Uri.encodeComponent(str(widget.site['id']))}/rollback', body: {'release': release}));
      if (mounted) Navigator.pop(context, str(r['message']).isEmpty ? 'Done.' : str(r['message']));
    } catch (e) {
      if (mounted) {
        if ('$e'.contains('\n')) {
          await showTextDialog(context, 'Not changed', text: '$e');
        } else {
          toast(context, '$e', error: true);
        }
        setState(() => _busy = null);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final rt = asMap(widget.site['runtime']);
    final list = strs(rt['releases']).where((r) => !r.startsWith('00000000')).toList();
    final current = str(rt['current']);
    return FormPage(
      title: 'Releases of ${str(widget.site['name'])}',
      sections: [
        (
          'releases',
          'Releases',
          (_) => list.isEmpty
              ? const EmptyState(icon: Icons.history, title: 'No releases yet', message: 'Deploy the site first.')
              : Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final r in list)
                      Card(
                        margin: const EdgeInsets.only(bottom: 8),
                        color: r == current ? nx.accentSoft : null,
                        child: ListTile(
                          title: Text(releaseTimeOf(r)),
                          subtitle: Text(r, style: const TextStyle(fontFamily: mono, fontSize: 12)),
                          trailing: r == current
                              ? StatusChip('live', color: nx.good)
                              : _busy == r
                              ? const SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2))
                              : OutlinedButton(onPressed: _busy != null ? null : () => _switch(r), child: const Text('Make live')),
                        ),
                      ),
                    const Hint('Making an older release live is instant (only the current link changes). Shared files and the database are not rolled back.'),
                  ],
                ),
        ),
      ],
    );
  }
}

// ---------------------------------------------------------------- database

/// The site's MariaDB / MySQL database: create one, show its password, add it to the SQL menu, a new password.
/// Pops true when a database was made (the menu reads the site again and opens this page once more).
class DatabasePage extends StatefulWidget {
  const DatabasePage({super.key, required this.ctx, required this.site});
  final SitesCtx ctx;
  final Map<String, dynamic> site;
  @override
  State<DatabasePage> createState() => _DatabasePageState();
}

class _DatabasePageState extends State<DatabasePage> {
  late final String _fallback = str(widget.site['name']).replaceAll('-', '_');
  late final _name = TextEditingController(text: _fallback);
  late final _user = TextEditingController(text: _fallback);
  String? _password;
  String? _error;
  bool _busy = false;

  String get _path => '${widget.ctx.base}/sites/${Uri.encodeComponent(str(widget.site['id']))}/database';

  @override
  void dispose() {
    _name.dispose();
    _user.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() f) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await f();
    } catch (e) {
      if (mounted) setState(() => _error = '$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _create() async {
    final db = widget.site['database'] == null ? null : asMap(widget.site['database']);
    if (db != null && !await confirm(context, 'New database password?', message: "The password of ${str(db['user'])} changes: update your app's configuration afterwards.", ok: 'Change it')) return;
    if (!mounted) return;
    await _run(() async {
      final res = asMap(await widget.ctx.host.request(context, 'POST', _path, body: {'name': db == null ? _name.text : str(db['name']), 'user': db == null ? _user.text : str(db['user'])}));
      if (!mounted) return;
      toast(context, str(res['message']));
      Navigator.pop(context, true);
    });
  }

  Future<void> _reveal() => _run(() async {
    final r = asMap(await widget.ctx.host.request(context, 'POST', '$_path/reveal'));
    if (mounted) setState(() => _password = str(r['password']));
  });

  Future<void> _sql() => _run(() async {
    final r = asMap(await widget.ctx.host.request(context, 'POST', '$_path/sql'));
    if (mounted) toast(context, str(r['message']));
  });

  @override
  Widget build(BuildContext context) {
    final nx = Nx.of(context);
    final s = widget.site;
    final db = s['database'] == null ? null : asMap(s['database']);
    final o = asMap(asMap(widget.ctx.overview['php'])['db']);
    final hasPw = truthy(s['hasDbPassword']);
    Widget body;
    if (db != null) {
      final preset = str(s['preset']);
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          KV('Database', str(db['name']), mono: true, copy: true),
          KV('User', '${str(db['user'])}@localhost', mono: true, copy: true),
          const KV('Host', '127.0.0.1:3306 (on the server)', mono: true),
          KV('Password', _password ?? (hasPw ? '••••••••' : 'not known to Neximus'), mono: true, copy: _password != null),
          const Gap(8),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (hasPw) OutlinedButton(onPressed: _busy ? null : _reveal, child: const Text('Show password')),
              if (hasPw) OutlinedButton(onPressed: _busy ? null : _sql, child: const Text('Add to the SQL menu')),
              OutlinedButton(onPressed: _busy ? null : _create, child: const Text('New password')),
            ],
          ),
          const Gap(10),
          Hint(
            preset == 'laravel'
                ? 'Put these into the shared .env (DB_DATABASE, DB_USERNAME, DB_PASSWORD; DB_HOST=127.0.0.1).'
                : preset == 'wordpress'
                ? 'WordPress asks for these on its first visit (database host: 127.0.0.1).'
                : "Use these in your app's config.",
          ),
        ],
      );
    } else if (!truthy(o['installed'])) {
      body = const EmptyState(icon: Icons.storage, title: 'MariaDB / MySQL is not installed on this server.', message: 'Install it in the Setup tab.');
    } else if (!truthy(o['rootAccess'])) {
      body = const EmptyState(
        icon: Icons.storage,
        title: 'No root access',
        message: 'Neximus cannot log in to MariaDB / MySQL as root without a password on this server, so it cannot create databases. Create one by hand.',
      );
    } else {
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Field('Database name', _name, mono: true),
          Field('User', _user, mono: true),
          const Hint('A random password is made; Neximus keeps it encrypted on its server and shows it only when you ask.'),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton(onPressed: _busy ? null : _create, child: const Text('Create database')),
          ),
        ],
      );
    }
    return FormPage(
      title: 'Database of ${str(s['name'])}',
      sections: [
        (
          'db',
          'Database',
          (_) => Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (_error != null)
                Padding(
                  padding: const EdgeInsets.only(bottom: 10),
                  child: Text(_error!, style: TextStyle(color: nx.bad)),
                ),
              if (_busy) const LinearProgressIndicator(),
              body,
            ],
          ),
        ),
      ],
    );
  }
}
