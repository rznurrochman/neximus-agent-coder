# the classes the native side reaches by name (JNI) and the ones the manifest names
-keep class id.neximus.agentcoder.app.** { *; }
-keep class id.neximus.agentcoder.plugin.** { *; }
-keep class raven.android.** { *; }
# ML Kit finds its parts by reflection (the Tauri app's release crashed without these)
-keep class com.google.mlkit.** { *; }
-keep class com.google.android.gms.internal.mlkit_** { *; }
-dontwarn com.google.mlkit.**
-dontwarn com.google.android.gms.internal.mlkit_**
