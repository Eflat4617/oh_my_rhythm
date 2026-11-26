import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

// Server push on the phone (PHASE8-PLAN §2.6, DECISIONS D88; docs/ANDROID.md "Server push"):
// Firebase Cloud Messaging, PushService and the bridge's PushPlugin. settings.gradle includes this
// module only with the Firebase app's values, read from outside the repository, and the app
// depends on it only then: without them the APK carries neither FCM nor the service.
@Suppress("UNCHECKED_CAST")
val firebase = (gradle as ExtensionAware).extra["rhythmFirebase"] as Map<String, String>

android {
    namespace = "io.github.eflat4617.ohmyrhythm.push"
    compileSdk = 37
    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")
        // FirebaseOptions, in place of the google-services plugin and its resources.
        fun value(name: String, key: String) = buildConfigField("String", name, "\"${firebase.getValue(key)}\"")
        value("FIREBASE_PROJECT_ID", "project_id")
        value("FIREBASE_APP_ID", "mobilesdk_app_id")
        value("FIREBASE_VALIDATION_APP_ID", "validation_mobilesdk_app_id")
        value("FIREBASE_API_KEY", "current_key")
        value("FIREBASE_SENDER_ID", "project_number")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

dependencies {
    // The bridge's plugin base class and annotations (PushPlugin), as every Tauri plugin has them.
    implementation(project(":tauri-android"))
    // Plugin.onDestroy's parameter; the app has the same version.
    implementation("androidx.appcompat:appcompat:1.7.1")
    // Apache-2.0, with Google Play services' client libraries under Google's own terms.
    implementation("com.google.firebase:firebase-messaging:26.0.2")
    testImplementation("junit:junit:4.13.2")
}
