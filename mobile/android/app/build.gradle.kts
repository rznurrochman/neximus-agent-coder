import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// what scripts/build-mobile.sh passes: -Pnx.version=0.5.0 -Pnx.versionCode=5000 -Pnx.jniLibs=<dir> -Pnx.abi=arm64-v8a
fun prop(name: String, default: String) = (project.findProperty(name) as String?) ?: default
val repo = rootDir.resolve("../..").canonicalFile

android {
    compileSdk = 36
    namespace = "id.neximus.agentcoder"
    defaultConfig {
        applicationId = prop("nx.applicationId", "id.neximus.agentcoder")
        // Raven: Vulkan and the API level of its Android platform
        minSdk = 29
        targetSdk = 36
        versionCode = prop("nx.versionCode", "1").toInt()
        versionName = prop("nx.version", "0.0.0")
        ndk { abiFilters += listOf(prop("nx.abi", "arm64-v8a")) }
        manifestPlaceholders["usesCleartextTraffic"] = "true"
    }
    buildTypes {
        getByName("release") {
            isMinifyEnabled = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // (signed by scripts/build-mobile.sh with apksigner: the key's password never reaches a command line)
        }
    }
    sourceSets {
        getByName("main") {
            // the app's own Kotlin, the notification / lock / vault parts of the Tauri app (all but its plugin glue),
            // and Raven's text view (the on-screen keyboard's InputConnection)
            java.directories.addAll(
                listOf(
                    "src/main/java",
                    prop("nx.pluginSrc", repo.resolve("android/plugin/android/src/main/java").path),
                    repo.resolve("vendor/raven/src/platform/android/java").path,
                ),
            )
            jniLibs.directories.add(prop("nx.jniLibs", "jniLibs"))
            res.directories.addAll(listOf("src/main/res", repo.resolve("android/plugin/android/src/main/res").path))
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging {
        // (compressed in the APK: the library is the whole desktop program, a download over a tunnel; Android unpacks it
        // once at install)
        jniLibs.useLegacyPackaging = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_17
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.6.1")
    implementation("androidx.activity:activity-ktx:1.9.3")
    implementation("androidx.biometric:biometric:1.1.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    // the QR scanner: CameraX and ML Kit's bundled barcode model (works without Play services)
    val camerax = "1.5.1"
    implementation("androidx.camera:camera-core:$camerax")
    implementation("androidx.camera:camera-camera2:$camerax")
    implementation("androidx.camera:camera-lifecycle:$camerax")
    implementation("androidx.camera:camera-view:$camerax")
    implementation("com.google.mlkit:barcode-scanning:17.3.0")
}
