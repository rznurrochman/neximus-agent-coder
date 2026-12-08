// The Notes tab of an agent (web: the agent window's NotesPanel scope 'agent'): the Notes menu's panel showing that
// agent's notes, and "Save output to a note" (the CLI's selection or text as a new note or appended to one).
import 'package:flutter/material.dart';

import '../../core/widgets.dart';
import '../notes/note_dialogs.dart' as notes;
import '../notes/notes_page.dart' show NotesPanel;
import 'ws_data.dart';

class AgentNotesTab extends StatelessWidget {
  const AgentNotesTab({super.key, required this.id, this.outputText});
  final String id;
  /// the CLI's selection or text, when its terminal is shown
  final String? Function()? outputText;

  @override
  Widget build(BuildContext context) {
    final a = Ws.instance.agent(id);
    return NotesPanel(key: ValueKey('notes-$id'), agentId: id, agentName: a?.name);
  }
}

/// Saves the CLI's output to a note of the agent (a new one, or added to the end of one).
Future<void> saveOutputToNote(BuildContext context, Agent a, String text) async {
  if (text.trim().isEmpty) {
    toast(context, 'The CLI shows nothing to save yet: open the CLI tab first.');
    return;
  }
  await notes.saveOutputToNote(context, {'id': a.id, 'name': a.name}, text);
}
