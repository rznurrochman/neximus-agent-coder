buildscript {
    repositories {
        google()
        mavenCentral()
    }
    dependencies {
        // (the versions of the Tauri app's build: already in the Gradle cache)
        classpath("com.android.tools.build:gradle:9.3.1")
        classpath("org.jetbrains.kotlin:kotlin-gradle-plugin:2.2.10")
    }
}

allprojects {
    repositories {
        google()
        mavenCentral()
    }
}
