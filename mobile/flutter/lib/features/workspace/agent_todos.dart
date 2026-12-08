// The Todo tab of an agent (web/js/todos.js): a short list of work for it, live from /ws/events "todos". Each todo
// has a title, notes (the full prompt), a priority, a due date and a status (todo, doing, done). "Send" types it into
// the running CLI and marks it doing. POST /api/agents/:id/todos, PUT/DELETE /api/todos/:id, POST .../send.
import 'package:flutter/material.dart';

import '../../core/responsive.dart';
import '../../core/theme.dart';
import '../../core/widgets.dart';
import 'ws_data.dart';

const _priority = {'high': 'High', 'normal': 'Normal', 'low': 'Low'};
const _status = {'todo': 'To do', 'doing': 'Doing', 'done': 'Done'};

class AgentTodosTab extends StatefulWidget {
  const AgentTodosTab({super.key, required this.id, this.onSent});
  final String id;
  final VoidCallback? onSent;
  @override
  State<AgentTodosTab> createState() => _AgentTodosTabState();
}

class _AgentTodosTabState extends State<AgentTodosTab> {
  final ws = Ws.instance;
  final _title = TextEditingController();
  String _filter = 'open';
  String _prio = 'normal';
  String _due = '';

  static final _filters = <String, (String, bool Function(Json))>{
    'open': ('Open', (t) => t['status'] != 'done'),
    'doing': ('Doing', (t) => t['status'] == 'doing'),
    'done': ('Done', (t) => t['status'] == 'done'),
    'all': ('All', (_) => true),
  };

  @override
  void dispose() {
    _title.dispose();
    super.dispose();
  }

  String _today() {
    final d = DateTime.now();
    return '${d.year}-${d.month.toString().padLeft(2, '0')}-${d.day.toString().padLeft(2, '0')}';
  }

  Future<String?> _pickDate(String current) async {
    final now = DateTime.now();
    final d = await showDatePicker(
      context: context,
      initialDate: DateTime.tryParse(current) ?? now,
      firstDate: DateTime(now.year - 5),
      lastDate: DateTime(now.year + 10),
    );
    if (d == null) return null;
    return '${d.year}-${d.month.toString().padLeft(2, '0')}-${d.day.toString().padLeft(2, '0')}';
  }

  Future<void> _add() async {
    final title = _title.text.trim();
    if (title.isEmpty) return;
    final r = await run(context, () => apiOf(context).post('/api/agents/${enc(widget.id)}/todos', {'title': title, 'priority': _prio, 'due': _due}));
    if (r != null && mounted) {
      setState(() {
        _title.clear();
        _prio = 'normal';
        _due = '';
        if (_filter == 'done') _filter = 'open';
      });
    }
  }

  Future<void> _save(Json t, Json changes) => run(context, () => apiOf(context).put('/api/todos/${enc(str(t['id']))}', changes));

  Future<void> _send(Json t) async {
    final r = await run(context, () => apiOf(context).post('/api/todos/${enc(str(t['id']))}/send'), done: 'Sent: ${t['title']}');
    if (r != null) widget.onSent?.call();
  }

  Future<void> _delete(Json t) async {
    if (!await confirm(context, 'Delete this todo?', message: str(t['title']), ok: 'Delete', danger: true)) return;
    if (mounted) await run(context, () => apiOf(context).delete('/api/todos/${enc(str(t['id']))}'));
  }

  Future<void> _edit(Json t) async {
    final title = TextEditingController(text: str(t['title']));
    final notes = TextEditingController(text: str(t['notes']));
    var prio = _priority.containsKey(t['priority']) ? str(t['priority']) : 'normal';
    var status = _status.containsKey(t['status']) ? str(t['status']) : 'todo';
    var due = str(t['due']);
    final ok = await showForm<bool>(
      context,
      title: 'Edit todo',
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, set) => Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
          TextField(controller: title, maxLength: 300, decoration: const InputDecoration(labelText: 'Title')),
          const Gap(8),
          TextField(
            controller: notes,
            minLines: 3,
            maxLines: 8,
            decoration: const InputDecoration(labelText: 'Notes', hintText: 'The full prompt for the agent (optional). Sent after the title.'),
          ),
          const Gap(12),
          Wrap(spacing: 12, runSpacing: 12, children: [
            SizedBox(
              width: 150,
              child: DropdownButtonFormField<String>(
                initialValue: prio,
                decoration: const InputDecoration(labelText: 'Priority'),
                items: [for (final e in _priority.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
                onChanged: (v) => set(() => prio = v ?? 'normal'),
              ),
            ),
            SizedBox(
              width: 150,
              child: DropdownButtonFormField<String>(
                initialValue: status,
                decoration: const InputDecoration(labelText: 'Status'),
                items: [for (final e in _status.entries) DropdownMenuItem(value: e.key, child: Text(e.value))],
                onChanged: (v) => set(() => status = v ?? 'todo'),
              ),
            ),
            InputChip(
              avatar: const Icon(Icons.event, size: 18),
              label: Text(due.isEmpty ? 'No due date' : 'Due $due'),
              onPressed: () async {
                final d = await _pickDate(due);
                if (d != null) set(() => due = d);
              },
              onDeleted: due.isEmpty ? null : () => set(() => due = ''),
            ),
          ]),
          const Gap(16),
          OverflowBar(alignment: MainAxisAlignment.end, spacing: 8, children: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Save')),
          ]),
        ]),
      ),
    );
    if (ok == true && mounted) {
      await _save(t, {'title': title.text, 'notes': notes.text, 'priority': prio, 'due': due, 'status': status});
    }
  }

  ({String label, Color? color})? _dueInfo(BuildContext context, String due) {
    if (due.isEmpty) return null;
    final nx = Nx.of(context);
    final t = _today();
    if (due.compareTo(t) < 0) return (label: 'Overdue · $due', color: nx.bad);
    if (due == t) return (label: 'Due today', color: nx.warn);
    return (label: 'Due $due', color: null);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: ws,
      builder: (context, _) {
        final nx = Nx.of(context);
        final a = ws.agent(widget.id);
        if (a == null) return const SizedBox.shrink();
        final mine = ws.todosOf(widget.id);
        final f = _filters[_filter]!;
        final shown = mine.where(f.$2).toList();
        final running = a.state == 'running';
        final pad = pagePadding(context);
        return Column(children: [
          Padding(
            padding: EdgeInsets.fromLTRB(pad, 10, pad, 0),
            child: Column(children: [
              Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                Expanded(
                  child: TextField(
                    controller: _title,
                    maxLength: 300,
                    textInputAction: TextInputAction.done,
                    onSubmitted: (_) => _add(),
                    decoration: InputDecoration(hintText: 'Add a todo for ${a.name}…', counterText: ''),
                  ),
                ),
                const SizedBox(width: 6),
                IconButton.filled(tooltip: 'Add', onPressed: _add, icon: const Icon(Icons.add)),
              ]),
              Row(children: [
                PopupMenuButton<String>(
                  tooltip: 'Priority',
                  initialValue: _prio,
                  onSelected: (v) => setState(() => _prio = v),
                  itemBuilder: (_) => [for (final e in _priority.entries) PopupMenuItem(value: e.key, child: Text(e.value))],
                  child: Padding(
                    padding: const EdgeInsets.symmetric(vertical: 12, horizontal: 4),
                    child: Row(mainAxisSize: MainAxisSize.min, children: [
                      const Icon(Icons.flag_outlined, size: 18),
                      const SizedBox(width: 4),
                      Text(_priority[_prio]!),
                    ]),
                  ),
                ),
                const SizedBox(width: 8),
                TextButton.icon(
                  onPressed: () async {
                    final d = await _pickDate(_due);
                    if (d != null) setState(() => _due = d);
                  },
                  onLongPress: () => setState(() => _due = ''),
                  icon: const Icon(Icons.event, size: 18),
                  label: Text(_due.isEmpty ? 'Due date' : _due),
                ),
                if (_due.isNotEmpty) IconButton(tooltip: 'No due date', icon: const Icon(Icons.close, size: 18), onPressed: () => setState(() => _due = '')),
              ]),
            ]),
          ),
          SizedBox(
            height: 46,
            child: ListView(scrollDirection: Axis.horizontal, padding: EdgeInsets.symmetric(horizontal: pad), children: [
              for (final e in _filters.entries)
                Padding(
                  padding: const EdgeInsets.only(right: 6),
                  child: ChoiceChip(
                    label: Text('${e.value.$1} ${mine.where(e.value.$2).length}'),
                    selected: _filter == e.key,
                    onSelected: (_) => setState(() => _filter = e.key),
                  ),
                ),
            ]),
          ),
          Expanded(
            child: shown.isEmpty
                ? EmptyState(
                    icon: Icons.checklist,
                    title: _filter == 'done' ? 'Nothing done yet' : (mine.isEmpty ? 'No todos for ${a.name} yet' : 'No ${f.$1.toLowerCase()} todos'),
                    message: mine.isEmpty ? 'Type one above. Send types it into the CLI as a prompt.' : null,
                  )
                : ListView.builder(
                    padding: const EdgeInsets.only(bottom: 24),
                    itemCount: shown.length,
                    itemBuilder: (context, i) {
                      final t = shown[i];
                      final done = t['status'] == 'done';
                      final due = done ? null : _dueInfo(context, str(t['due']));
                      final prio = str(t['priority']);
                      return Dismissible(
                        key: ValueKey('todo-${t['id']}'),
                        confirmDismiss: (d) async {
                          if (d == DismissDirection.startToEnd) {
                            _save(t, {'status': done ? 'todo' : 'done'});
                          } else {
                            _delete(t);
                          }
                          return false;
                        },
                        background: Container(color: nx.good.withValues(alpha: 0.18), alignment: Alignment.centerLeft, padding: const EdgeInsets.only(left: 24), child: Icon(done ? Icons.undo : Icons.done, color: nx.good)),
                        secondaryBackground: Container(color: nx.bad.withValues(alpha: 0.18), alignment: Alignment.centerRight, padding: const EdgeInsets.only(right: 24), child: Icon(Icons.delete_outline, color: nx.bad)),
                        child: Card(
                          child: InkWell(
                            onTap: () => _edit(t),
                            onLongPress: () => showActions(context, title: str(t['title']), actions: [
                              if (!done) PageAction(Icons.send, 'Send to the CLI', running && a.live ? () => _send(t) : null),
                              PageAction(done ? Icons.undo : Icons.done, done ? 'Mark as not done' : 'Mark as done', () => _save(t, {'status': done ? 'todo' : 'done'})),
                              if (t['status'] == 'todo') PageAction(Icons.play_arrow, 'Mark as doing', () => _save(t, {'status': 'doing'})),
                              PageAction(Icons.edit_outlined, 'Edit', () => _edit(t)),
                              PageAction(Icons.copy, 'Copy', () => copyText(context, str(t['notes']).isEmpty ? str(t['title']) : '${t['title']}\n\n${t['notes']}')),
                              PageAction(Icons.delete_outline, 'Delete', () => _delete(t), primary: true),
                            ]),
                            child: Padding(
                              padding: const EdgeInsets.fromLTRB(4, 6, 8, 6),
                              child: Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
                                Checkbox(value: done, onChanged: (v) => _save(t, {'status': v == true ? 'done' : 'todo'})),
                                Expanded(
                                  child: Padding(
                                    padding: const EdgeInsets.only(top: 10),
                                    child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [
                                      Text(str(t['title']),
                                          style: TextStyle(fontWeight: FontWeight.w500, decoration: done ? TextDecoration.lineThrough : null, color: done ? nx.muted : nx.text)),
                                      if (str(t['notes']).isNotEmpty)
                                        Padding(
                                          padding: const EdgeInsets.only(top: 2),
                                          child: Text(str(t['notes']), maxLines: 3, overflow: TextOverflow.ellipsis, style: TextStyle(color: nx.text2, fontSize: 13)),
                                        ),
                                      const SizedBox(height: 4),
                                      Wrap(spacing: 6, runSpacing: 4, children: [
                                        if (t['status'] == 'doing') StatusChip('Doing', color: nx.accent2),
                                        if (prio == 'high') StatusChip('High', color: nx.bad),
                                        if (prio == 'low') StatusChip('Low', color: nx.muted),
                                        if (due != null) StatusChip(due.label, color: due.color ?? nx.text2),
                                        if (t['sentAt'] != null)
                                          Text('sent${intOf(t['sentCount']) > 1 ? ' ${t['sentCount']}×' : ''} ${ago(t['sentAt'])}', style: TextStyle(color: nx.muted, fontSize: 12)),
                                        if (done && t['doneAt'] != null) Text('done ${ago(t['doneAt'])}', style: TextStyle(color: nx.muted, fontSize: 12)),
                                      ]),
                                    ]),
                                  ),
                                ),
                                if (!done)
                                  IconButton(
                                    tooltip: running && a.live ? 'Type this todo into the CLI as a prompt and mark it Doing' : 'Switch the agent ON to send it',
                                    icon: Icon(Icons.send, color: running && a.live ? nx.accent : nx.muted),
                                    onPressed: running && a.live ? () => _send(t) : null,
                                  ),
                              ]),
                            ),
                          ),
                        ),
                      );
                    },
                  ),
          ),
        ]);
      },
    );
  }
}
