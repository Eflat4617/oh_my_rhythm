import java.io.File
import java.util.Properties
import org.gradle.api.GradleException
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// The personal APK's signing key (PHASE6-PLAN §2.8, docs/ANDROID.md "The
// personal APK"). It stays outside the repository: RHYTHM_ANDROID_SIGNING, or
// ~/.config/ohmyrhythm-android/signing.properties (scripts/android.mjs reads
// the same), names the keystore, its alias and a file holding its password,
// each relative to the properties file. Only a build that asks for a release
// task reads it, so debug builds and CI never need it; a release without it
// fails with this message instead of leaving an unsigned APK.
val releaseRequested = gradle.startParameter.taskNames.any { it.contains("Release") }
val releaseSigningPath: String = providers.environmentVariable("RHYTHM_ANDROID_SIGNING").orNull
    ?: "${System.getProperty("user.home")}/.config/ohmyrhythm-android/signing.properties"
val releaseSigningMissing = "A release APK is the personal APK, signed with its one key kept outside the repository, " +
    "and no signing properties are at $releaseSigningPath. Restore the key's folder from its backup, or run " +
    "`node scripts/android.mjs keygen` once if no key exists yet, then `node scripts/android.mjs build --release` " +
    "(docs/ANDROID.md \"The personal APK\")."

class ReleaseSigning(val storeFile: File, val password: String, val keyAlias: String)

fun readReleaseSigning(): ReleaseSigning {
    val properties = File(releaseSigningPath)
    if (!properties.isFile) throw GradleException(releaseSigningMissing)
    val values = Properties().apply { properties.inputStream().use { load(it) } }
    fun named(key: String): String = values.getProperty(key)?.trim()?.takeIf { it.isNotEmpty() }
        ?: throw GradleException("$properties does not name $key.")
    fun fileNamed(key: String): File = properties.absoluteFile.parentFile.resolve(named(key)).also {
        if (!it.isFile) throw GradleException("$properties names $it, which does not exist.")
    }
    // The first line, as keytool and apksigner read a password file.
    val password = fileNamed("storePasswordFile").useLines { it.firstOrNull() }?.takeIf { it.isNotEmpty() }
        ?: throw GradleException("The password file $properties names is empty.")
    return ReleaseSigning(fileNamed("storeFile"), password, named("keyAlias"))
}

android {
    compileSdk = 37
    namespace = "io.github.eflat4617.ohmyrhythm"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "io.github.eflat4617.ohmyrhythm"
        // The phone's validation build (DECISIONS U27, docs/ANDROID.md): its own
        // package and launcher name beside the personal APK, so a check never
        // touches the app and data a person uses. `scripts/android.mjs build
        // --validation` sets the property.
        if (project.findProperty("rhythmValidation") == "true") {
            applicationIdSuffix = ".validation"
            manifestPlaceholders["appLabel"] = "@string/validation_app_name"
        } else {
            manifestPlaceholders["appLabel"] = "@string/app_name"
        }
        minSdk = 26
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        if (releaseRequested) {
            val signing = readReleaseSigning()
            create("release") {
                storeFile = signing.storeFile
                storePassword = signing.password
                keyAlias = signing.keyAlias
                // A PKCS12 keystore keeps its key under the store's password.
                keyPassword = signing.password
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            signingConfig = signingConfigs.findByName("release")
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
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

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // Server push (FCM and PushService) when settings.gradle included it: only with the Firebase
    // app's values and without -PrhythmPush=false (docs/ANDROID.md "Server push").
    if (findProject(":push") != null) {
        implementation(project(":push"))
    }
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

// A release packaged without naming a release task (`gradlew build`) read no
// key above: refuse it rather than leave an unsigned APK.
if (!releaseRequested) {
    tasks.configureEach {
        if (name.startsWith("package") && name.endsWith("Release")) {
            val reason = "A release APK is built only by naming a release task, which signs it with the personal key: " +
                "`node scripts/android.mjs build --release` (docs/ANDROID.md \"The personal APK\")."
            doFirst { throw GradleException(reason) }
        }
    }
}

apply(from = file("tauri.build.gradle.kts"))
