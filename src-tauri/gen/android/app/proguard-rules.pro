# Add project specific ProGuard rules here.
# You can control the set of applied configuration files using the
# proguardFiles setting in build.gradle.
#
# For more details, see
#   http://developer.android.com/guide/developing/tools/proguard.html

# If your project uses WebView with JS, uncomment the following
# and specify the fully qualified class name to the JavaScript interface
# class:
#-keepclassmembers class fqcn.of.javascript.interface.for.webview {
#   public *;
#}

# Uncomment this to preserve the line number information for
# debugging stack traces.
#-keepattributes SourceFile,LineNumberTable

# If you keep the line number information, uncomment this to
# hide the original source file name.
#-renamesourcefileattribute SourceFile

# Rhythm's rules for the release APK, which R8 shrinks and optimizes
# (docs/ANDROID.md "The personal APK").
#
# The notification plugin's Kotlin half is driven from Rust
# (src-tauri/src/proactive/notifier_android.rs) and speaks Jackson by
# reflection: getPending answers with PendingNotification through its getters,
# which R8 removed as unused (the reminders' reconcile then reads no ids), and
# the alarm and boot receivers read stored notifications back into the
# plugin's model classes. Keep the plugin whole, as it was compiled.
-keep class app.tauri.notification.** { *; }
