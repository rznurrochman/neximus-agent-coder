// Canned answers of the fake server: the shapes of the Rust handlers (src/server/), mostly empty but valid, so every
// menu's first screen loads. Paths not listed here answer 404 {"error": "Not found"}.
import 'fake_server.dart';

final _now = DateTime.now().millisecondsSinceEpoch;

/// Two agents (src/server/api.rs `agent_view`): a running one and a stopped one with a long name and folder (to
/// catch rows that overflow).
final List<Map<String, Object?>> agents = [
  {
    'id': 'a1', 'name': 'Web app', 'type': 'claude', 'folder': '/home/me/projects/web-app', 'color': '#6EA2FF',
    'resolvedCommand': 'claude', 'accountView': null,
    'status': {'state': 'running', 'activity': 'working', 'pid': 4242, 'command': 'claude', 'startedAt': _now - 60000, 'exitCode': null, 'hasOutput': true},
  },
  {
    'id': 'a2', 'name': 'A rather long agent name that should be ellipsized somewhere', 'type': 'shell',
    'folder': '/home/me/projects/some/deeply/nested/folder/with/a/very/long/path/to/check/wrapping', 'color': '#F472B6',
    'resolvedCommand': 'bash', 'accountView': null,
    'status': {'state': 'stopped', 'activity': null, 'hasOutput': false},
  },
];

/// A saved SSH server (src/server/api_remote.rs `server_view`).
final List<Map<String, Object?>> servers = [
  {
    'id': 's1', 'name': 'Production VPS', 'host': 'vps.example.com', 'port': 22, 'username': 'root', 'color': '#2dd4bf',
    'protocol': 'ssh', 'hasPassword': false, 'resolvedCommand': 'ssh root@vps.example.com',
    'status': {'state': 'stopped', 'activity': null, 'hasOutput': false},
    'files': {'connected': false},
  },
];

/// Notes and todos (src/server/api_workspace/notes.rs `summary`, the todos store).
final List<Map<String, Object?>> notes = [
  {
    'id': 'n1', 'agentId': 'a1', 'title': 'Release checklist', 'tags': ['release'], 'pinned': true, 'locked': false,
    'excerpt': '- [ ] bump the version\n- [x] changelog', 'size': 40, 'checklist': {'open': 1, 'done': 1}, 'attachments': 0,
    'sync': {'file': '', 'error': '', 'conflict': false, 'at': null},
    'createdAt': '2026-12-01T10:00:00Z', 'updatedAt': '2026-12-02T10:00:00Z',
  },
];
final List<Map<String, Object?>> todos = [
  {'id': 't1', 'agentId': 'a1', 'text': 'Fix the login page', 'done': false, 'createdAt': '2026-12-01T10:00:00Z'},
];

/// A folder listing (src/server/api_remote.rs `list_json` / `entry_json`).
final Map<String, Object?> localList = {
  'path': '/home/me',
  'parent': '/home',
  'entries': [
    {'name': 'projects', 'dir': true, 'link': false, 'size': 4096, 'mtime': _now ~/ 1000, 'mode': 16877, 'perms': 'rwxr-xr-x'},
    {'name': 'notes-with-a-really-long-file-name-to-see-how-the-row-copes.md', 'dir': false, 'link': false, 'size': 123456, 'mtime': _now ~/ 1000, 'mode': 33188, 'perms': 'rw-r--r--'},
  ],
};

/// The live lists of /ws/events (src/server/ws.rs): `{type: KIND, KIND: value}` for each.
final Map<String, Object?> eventLists = {
  'agents': agents,
  'publish': {'flows': <Object>[], 'running': <Object>[], 'agents': <Object>[], 'notices': <Object>[]},
  'linux': {'hosts': <String, Object>{}},
  'monitor': {'machines': <Object>[]},
  'docker': {'hosts': <String, Object>{}, 'sessions': <Object>[], 'pulls': <Object>[]},
  'podman': {'hosts': <String, Object>{}, 'sessions': <Object>[], 'pulls': <Object>[]},
  'sql': {'connections': <Object>[], 'jobs': <Object>[], 'work': <Object>[]},
  'vaultRequests': <Object>[],
  'tasks': {'running': 0, 'jobs': <Object>[], 'failed': <Object>[]},
  'todos': todos,
  'notes': notes,
  'clis': <String, Object>{},
  'konsole': <String, Object>{},
  'accounts': <String, Object>{},
  'local': {'user': 'me', 'root': false, 'hasSudo': true, 'sudoTyped': false},
  'servers': servers,
  'transfers': <Object>[],
};

/// The same kinds with nothing in them (a server with no agents, no servers...).
Map<String, Object?> get emptyEventLists => {
      for (final e in eventLists.entries) e.key: e.value is List ? <Object>[] : (e.key == 'tasks' ? {'running': 0, 'jobs': <Object>[], 'failed': <Object>[]} : <String, Object>{}),
    };

/// GET /api/meta (src/server/api.rs `meta`).
final Map<String, Object?> meta = {
  'types': [
    {'key': 'claude', 'label': 'Claude Code', 'command': 'claude', 'color': '#d97757'},
    {'key': 'shell', 'label': 'Shell', 'command': '', 'color': '#94a3b8'},
  ],
  'shells': {
    'bash': {'label': 'Bash'},
  },
  'availableShells': ['bash'],
  'settings': <String, Object>{},
  'platform': 'linux',
  'machine': 'this server',
  'hostname': 'testhost',
  'pathSep': '/',
  'user': 'me',
  'linuxLocal': true,
  'git': true,
  'ssh': true,
  'version': '9.9.9',
  'build': [
    {'label': 'Version', 'value': '9.9.9'},
  ],
  'web': true,
  'apiVersion': 1,
  'android': null,
};

void installFixtures(FakeServer s) {
  s.json('GET /api/meta', meta);
  s.json('GET /api/agents', agents);
  s.json('GET /api/servers', servers);
  s.json('GET /api/notes', notes);
  s.json('GET /api/todos', todos);
  s.json('GET /api/local/home', {'path': '/home/me'});
  s.json('GET /api/local/list', localList);
  // the VMs menu waits for its host's answer (lib/features/vms/vm_controller.dart poll)
  s.json('GET /api/vms/hosts', {'hosts': <Object>[]});
  s.json('GET /api/vms', {'host': {'id': '', 'name': 'This machine', 'connected': true}, 'vms': <Object>[], 'jobs': <Object>[]});
  // a note opened in the detail pane of a tablet (src/server/api_workspace/notes.rs `view`)
  s.json('GET /api/notes/n1', {
    ...notes.first,
    'body': '# Release\n\n- [ ] bump the version\n- [x] changelog\n',
    'sealed': false,
    'file': null,
    'attachments': <Object>[],
    'versions': 0,
  });
  s.json('GET /api/code/snippets', <Object>[]);
  // the agent CLIs (src/server/api_workspace.rs `clis_json`)
  s.json('GET /api/clis', {
    'claude': {'label': 'Claude Code', 'command': 'claude', 'docs': 'https://docs.anthropic.com', 'install': 'npm i -g @anthropic-ai/claude-code', 'path': '/usr/bin/claude', 'version': '2.0.0', 'installer': null},
    'codex': {'label': 'Codex', 'command': 'codex', 'docs': '', 'install': 'npm i -g @openai/codex', 'path': null, 'version': '', 'installer': null},
  });
  const empty = <String, Object>{};
  for (final p in [
    '/api/usage', '/api/ssh-keys', '/api/ssh-authorized', '/api/ssh-known-hosts', '/api/ssh-config-file', '/api/vault',
    '/api/access/state', '/api/tasks', '/api/code/projects',
    '/api/git/repos', '/api/sql/state', '/api/nosql/state', '/api/apiclient/state', '/api/devtoys/tools', '/api/tools/projects',
    '/api/tools/ports', '/api/publish/meta', '/api/sshhelp/catalog', '/api/sshhelp/servers', '/api/deps', '/api/debug/projects', '/api/debug/state', '/api/quality/projects',
  ]) {
    s.json('GET $p', empty);
  }
  s.json('POST /api/monitor/ping', empty);
  s.json('POST /api/docker/local/connect', empty);
  s.json('POST /api/podman/local/connect', empty);
}
