plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// The same package as the 0.4.x app (id.neximus.agentcoder): this one updates it in place. The version comes from
// pubspec.yaml (0.5.0+5000 → versionName 0.5.0, versionCode 5000; the 0.4.6 app is 4006, so it is an update).
// Release signing is done by scripts/build-flutter.sh (zipalign + apksigner with the key of the current app, its
// password read from a file, never put on a command line): Gradle leaves the release unsigned.
android {
    namespace = "id.neximus.agentcoder"
    // Android 17 QPR2 (API 37.2), the platform installed in the SDK (there is no plain android-37 there)
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    // the NDK installed in the SDK (the SDK is only read: Gradle must not download another one into it)
    ndkVersion = "28.2.13676358"

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }

    defaultConfig {
        applicationId = "id.neximus.agentcoder"
        // Android 7.0+
        minSdk = 24
        // (not 37 yet: an app targeting Android 17 needs the ACCESS_LOCAL_NETWORK runtime permission to reach a server
        // on the LAN, the pairing and the notification service included)
        targetSdk = 36
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    // A release (scripts/build-flutter.sh sets NX_ABI): the native libraries of the other ABIs that plugins carry
    // are left out (mobile_scanner's ML Kit brought x86_64 and armeabi-v7a copies: about 9 MB of the 0.5.2 APK;
    // the build type's abiFilters did not drop them). Debug builds keep everything.
    System.getenv("NX_ABI")?.let { abi ->
        packaging {
            jniLibs {
                excludes += listOf("arm64-v8a", "armeabi-v7a", "x86_64", "x86").filter { it != abi }.map { "lib/$it/**" }
            }
        }
    }

    buildTypes {
        release {
            // unsigned here: scripts/build-flutter.sh signs it (PROFILE=release)
            signingConfig = null
            // phones: arm64 only (the emulator's debug builds are x86_64)
            ndk {
                abiFilters.clear()
                // (arm64 for phones; NX_ABI=x86_64 from scripts/build-flutter.sh: a release for the emulator)
                abiFilters += listOf(System.getenv("NX_ABI") ?: "arm64-v8a")
            }
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_21
    }
}

dependencies {
    // the notification service (OkHttp's WebSocket to /ws/notify), NotificationCompat, AppCompat themes (local_auth)
    implementation("androidx.core:core-ktx:1.19.1")
    implementation("androidx.appcompat:appcompat:1.8.0")
    implementation("com.squareup.okhttp3:okhttp:5.5.1")
}

flutter {
    source = "../.."
}
