// Docker: the engine of the paired server or of a saved SSH server (web/js/docker.js); the page is shared with
// Podman (engine/engine_page.dart).
import 'package:flutter/material.dart';

import 'engine/engine_page.dart';

class DockerPage extends StatelessWidget {
  const DockerPage({super.key});

  @override
  Widget build(BuildContext context) => const EnginePage(engine: 'docker');
}
