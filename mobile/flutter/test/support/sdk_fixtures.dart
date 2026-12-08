// The Android SDK Manager's listing (GET /api/deps/android), shaped like src/vms/avd/pkgs.rs `Listing` (camelCase), for
// test/features/sdk_manager_test.dart and test/offline/sdk_manager_offline_test.dart. (ASCII only: the fake server
// writes its JSON as latin-1.)

Map<String, dynamic> pkg(String path, String name, String kind, String tab,
        {String api = '', int level = 0, String android = '', String installed = '', String available = '', bool update = false, int? disk, int? download, String licence = 'android-sdk-license', List<String> deps = const [], bool obsolete = false}) =>
    {
      'path': path,
      'name': name,
      'kind': kind,
      'tab': tab,
      'api': api,
      'apiLevel': level,
      'androidName': android,
      'installed': installed,
      'available': available,
      'update': update,
      'location': installed.isEmpty ? '' : path.replaceAll(';', '/'),
      'disk': disk,
      'download': download,
      'licence': licence,
      'deps': deps,
      'obsolete': obsolete,
      'channel': 0,
    };

const mb = 1000 * 1000;

/// A listing as GET /api/deps/android answers it (sorted as pkgs.rs sorts: tab, API level down, kind, revision down).
Map<String, dynamic> listing({bool canManage = true, String note = '', List<Map<String, dynamic>> jobs = const []}) => {
      'packages': [
        pkg('platforms;android-36', 'Android SDK Platform 36', 'platform', 'platforms', api: '36', level: 36, android: 'Android 16', installed: '2', available: '2', disk: 120 * mb, download: 65 * mb),
        pkg('sources;android-36', 'Sources for Android 36', 'sources', 'platforms', api: '36', level: 36, android: 'Android 16', available: '1', download: 50 * mb),
        pkg('system-images;android-36;google_apis;x86_64', 'Google APIs Intel x86_64 Atom System Image', 'system-image', 'platforms',
            api: '36', level: 36, android: 'Android 16', available: '7', download: 1500 * mb, licence: 'android-sdk-preview-license', deps: ['emulator']),
        pkg('platforms;android-35', 'Android SDK Platform 35', 'platform', 'platforms', api: '35', level: 35, android: 'Android 15', available: '2', download: 60 * mb),
        pkg('system-images;android-35;google_apis;x86_64', 'Google APIs Intel x86_64 Atom System Image', 'system-image', 'platforms',
            api: '35', level: 35, android: 'Android 15', installed: '9', available: '9', disk: 3000 * mb),
        pkg('platforms;android-9', 'Android SDK Platform 9', 'platform', 'platforms', api: '9', level: 9, android: 'Android 2.3', available: '2', obsolete: true),
        pkg('build-tools;36.0.0', 'Android SDK Build-Tools 36', 'build-tools', 'tools', available: '36.0.0', download: 60 * mb),
        pkg('build-tools;35.0.0', 'Android SDK Build-Tools 35', 'build-tools', 'tools', installed: '35.0.0', available: '35.0.0', disk: 140 * mb),
        pkg('platform-tools', 'Android SDK Platform-Tools', 'platform-tools', 'tools', installed: '35.0.2', available: '36.0.0', update: true, disk: 20 * mb, download: 7 * mb),
        pkg('cmdline-tools;latest', 'Android SDK Command-line Tools (latest)', 'cmdline-tools', 'tools', installed: '19.0', available: '19.0', disk: 150 * mb),
        pkg('emulator', 'Android Emulator', 'emulator', 'tools', installed: '35.5.10', available: '35.5.10', disk: 900 * mb),
        pkg('ndk;28.2.13676358', 'NDK (Side by side) 28.2.13676358', 'ndk', 'tools', available: '28.2.13676358'),
        pkg('extras;google;usb_driver', 'Google USB Driver', 'extra', 'tools', available: '13', download: 8 * mb),
      ],
      'licences': [
        {'id': 'android-sdk-license', 'text': 'Terms and Conditions\nThis is the Android Software Development Kit License Agreement', 'accepted': true},
        {'id': 'android-sdk-preview-license', 'text': 'Android SDK Preview License Agreement\n1. Introduction', 'accepted': false},
      ],
      'listedAt': DateTime.now().millisecondsSinceEpoch ~/ 1000 - 120,
      'note': note,
      'settings': {'sdkPath': '', 'channel': 0, 'proxy': 'none', 'proxyHost': '', 'proxyPort': 0, 'noHttps': false},
      'sdkRoot': '/home/me/Android/Sdk',
      'sdkExists': true,
      'canManage': canManage,
      'channels': ['Stable', 'Beta', 'Dev', 'Canary'],
      'jobs': jobs,
    };
