// Opening the Files menu on a saved server from another menu (SSH's "Files" button, the web's openFiles(id)).
import 'package:flutter/widgets.dart';

import '../../shell/home.dart';

/// The saved server the Files page should show next (set before switching menu; the page reads and clears it).
final ValueNotifier<String?> filesOpenServer = ValueNotifier<String?>(null);

/// Switches to Files on the saved server [serverId] (SFTP/FTP).
void openServerFiles(BuildContext context, String serverId) {
  filesOpenServer.value = serverId;
  Shell.open(context, 'files');
}
