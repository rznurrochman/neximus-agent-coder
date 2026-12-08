// A saved SSH server as the Linux menus see it, offline (port of src/linux/host.rs `Host`): what it is (the probe:
// user, distro, systemd, crontab, sudo, base64, time zone) and scripts run on it, as root through `sudo -S` with the
// password typed in the page (kept in memory until Disconnect) or the server's saved one. The commands go through a
// `Runner` (an SSH connection; a fake one in the tests).
import 'common.dart';

/// Runs one command on a machine (its exit code and output). [timeout] ends a command that takes too long.
abstract class Runner {
  Future<ExecOut> run(String command, {String? stdin, Duration timeout = const Duration(seconds: 60)});
  bool get alive;
}

class LinuxInfo {
  String user = '', hostname = '', distro = '', tzName = '', home = '';
  bool root = false, systemd = false, crontab = false, hasSudo = false, base64 = false;
  int tzOffset = 0;
}

const _notSudoer = ['not in the sudoers', 'is not allowed to run sudo', 'may not run sudo', 'is not allowed to execute'];

bool sudoComplained(String stderr) => stderr
    .split('\n')
    .where((l) => !l.startsWith('sudo: unable to resolve host'))
    .any((l) => l.startsWith('sudo: ') || l.contains('Sorry, try again') || l.contains('incorrect password'));

const probeScript =
    'echo "os=\$(uname -s)"; echo "uid=\$(id -u)"; echo "user=\$(id -un)"; echo "home=\$HOME"; echo "host=\$(hostname 2>/dev/null)"; echo "tz=\$(date +%z)"; echo "zone=\$(date +%Z)"; echo "distro=\$( (. /etc/os-release 2>/dev/null && echo "\$PRETTY_NAME") )"; command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd=1; command -v crontab >/dev/null 2>&1 && echo crontab=1; command -v sudo >/dev/null 2>&1 && echo hassudo=1; command -v base64 >/dev/null 2>&1 && echo base64=1';

class LinuxHost {
  LinuxHost(this.name, this.runner, {this.password = ''});
  final String name;
  final Runner runner;
  /// the saved password of the server (sudo tries it when nothing was typed)
  final String password;
  /// the sudo password typed in the page, until Disconnect
  String typed = '';
  final LinuxInfo info = LinuxInfo();

  bool get alive => runner.alive;
  bool get sudoTyped => typed.isNotEmpty;

  /// Learns what the machine is; refuses one that is not Linux. (In `sh -c`: a login shell that is not POSIX, such
  /// as fish, would not run it.)
  Future<void> probe() async {
    final out = await runner.run('sh -c ${shq(probeScript)}', timeout: const Duration(seconds: 60));
    final kv = kvLines(out.stdout);
    String g(String k) => kv[k] ?? '';
    if (g('os') != 'Linux') {
      final os = g('os');
      throw HostError('$name runs ${os.isEmpty ? 'an unknown system' : os}, not Linux. Services and Cron Jobs only work on Linux servers.');
    }
    info
      ..user = g('user')
      ..home = g('home')
      ..hostname = g('host')
      ..distro = g('distro').isEmpty ? 'Linux' : g('distro')
      ..root = g('uid') == '0'
      ..systemd = g('systemd') == '1'
      ..crontab = g('crontab') == '1'
      ..hasSudo = g('hassudo') == '1'
      ..base64 = g('base64') == '1'
      ..tzOffset = parseTz(g('tz'))
      ..tzName = g('zone').isEmpty ? g('tz') : g('zone');
  }

  /// What the bar of the pages shows (src/server/api_system/linux.rs `status_json`).
  Map<String, dynamic> statusJson() => {
        'connected': true,
        'user': info.user,
        'home': info.home,
        'hostname': info.hostname,
        'distro': info.distro,
        'root': info.root,
        'systemd': info.systemd,
        'crontab': info.crontab,
        'hasSudo': info.hasSudo,
        'base64': info.base64,
        'tzOffset': info.tzOffset,
        'tzName': info.tzName,
        'local': false,
        'sudoTyped': sudoTyped,
      };

  /// A POSIX sh script, as root when asked: directly for root, else through sudo with the known password.
  Future<ExecOut> sh(String script, {bool root = false, String? stdin, Duration timeout = const Duration(seconds: 60)}) async {
    if (!root || info.root) return runner.run('sh -c ${shq(script)}', stdin: stdin, timeout: timeout);
    if (!info.hasSudo) {
      throw HostError('${info.user} is not root and the server has no sudo. Log in as root (or install sudo) to change this.');
    }
    final had = typed;
    final pw = had.isEmpty ? password : had;
    // the script never reads stdin, so a password that sudo didn't need goes nowhere
    final inner = stdin == null ? 'exec </dev/null\n$script' : script;
    final res = pw.isNotEmpty
        ? await runner.run("sudo -S -p '' sh -c ${shq(inner)}", stdin: '$pw\n${stdin ?? ''}', timeout: timeout)
        : await runner.run('sudo -n sh -c ${shq(inner)}', stdin: stdin, timeout: timeout);
    if (res.code != 0 && sudoComplained(res.stderr)) {
      if (_notSudoer.any(res.stderr.contains)) {
        throw HostError('${info.user} may not use sudo on this server. Log in as root (or add the user to sudoers) to change this.');
      }
      // a typed password that stopped working: forget it and try the saved one once more
      if (had.isNotEmpty) {
        typed = '';
        if (password.isNotEmpty && password != had) return sh(script, root: root, stdin: stdin, timeout: timeout);
      }
      throw NeedsSudo(pw.isEmpty ? 'This needs root: type the sudo password of ${info.user}.' : 'sudo did not accept the password of ${info.user}. Type the sudo password.');
    }
    return res;
  }

  /// Like [sh], but a failing script is an error with the end of its output.
  Future<ExecOut> shOk(String script, {bool root = false, String? stdin, Duration timeout = const Duration(seconds: 60)}) async {
    final res = await sh(script, root: root, stdin: stdin, timeout: timeout);
    if (res.code != 0) {
      final t = tailLines(res.stderr.trim().isEmpty ? res.stdout : res.stderr, 6);
      throw HostError(t.isEmpty ? 'Failed (exit code ${res.code}).' : t);
    }
    return res;
  }

  /// The sudo password typed in the page, checked with `sudo -k` (no cached ticket) and kept in memory only.
  /// Throws [Fail] 401 for a wrong one (as the server answers).
  Future<void> setSudoPassword(String pw) async {
    if (info.root) return;
    if (pw.isEmpty) throw Fail.bad('Type the password.');
    final res = await runner.run("sudo -k -S -p '' true", stdin: '$pw\n', timeout: const Duration(seconds: 20));
    if (res.code != 0) {
      if (_notSudoer.any(res.stderr.contains)) throw Fail.bad('${info.user} may not use sudo on this server.');
      throw Fail(401, 'Wrong password.');
    }
    typed = pw;
  }
}
