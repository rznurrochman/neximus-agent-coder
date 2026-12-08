// Podman: the same engine page as Docker (../docker/engine/engine_page.dart), on /api/podman and /ws/podman.
import 'package:flutter/material.dart';

import '../docker/engine/engine_page.dart';

class PodmanPage extends StatelessWidget {
  const PodmanPage({super.key});

  @override
  Widget build(BuildContext context) => const EnginePage(engine: 'podman');
}
