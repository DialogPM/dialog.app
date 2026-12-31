import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

// Release signing key: android/key.properties (gitignored, never committed), see mobile/README.md:
//   storeFile=/absolute/path/to/dialog-release.jks
//   storePassword=...
//   keyAlias=dialog
//   keyPassword=...
val keystoreProperties = Properties().apply {
    val f = rootProject.file("key.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}
val hasReleaseKey = listOf("storeFile", "storePassword", "keyAlias", "keyPassword")
    .all { !keystoreProperties.getProperty(it).isNullOrBlank() }

android {
    namespace = "pm.dialog.chat"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
        // Required by flutter_local_notifications.
        isCoreLibraryDesugaringEnabled = true
    }

    defaultConfig {
        applicationId = "pm.dialog.chat"
        // You can update the following values to match your application needs.
        // For more information, see: https://flutter.dev/to/review-gradle-config.
        minSdk = maxOf(24, flutter.minSdkVersion)
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    signingConfigs {
        if (hasReleaseKey) {
            create("release") {
                storeFile = file(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }

    // Unit tests of the Kotlin code run on the computer, against an empty Android.
    testOptions { unitTests.isReturnDefaultValues = true }

    buildTypes {
        release {
            // Never signed with the debug key: without android/key.properties the release
            // build stops (see the check below).
            if (hasReleaseKey) signingConfig = signingConfigs.getByName("release")
            // The bundle carries the function names of the native libraries in its metadata, where
            // the Play Console reads them; the libraries that reach the phones are stripped.
            ndk { debugSymbolLevel = "SYMBOL_TABLE" }
            // Names asked for at run time (proguard-rules.pro says which and why).
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}

dependencies {
    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:2.1.5")
    // VoiceFx.kt plugs into flutter_webrtc's audio processing, whose types come from the WebRTC
    // SDK: the same version as flutter_webrtc's (pub cache, android/build.gradle), compile only
    // (the plugin ships it).
    compileOnly("io.github.webrtc-sdk:android:150.7871.01")
    // VideoShrink.kt: videos re-encoded with the phone's own encoder. Java only, no native
    // code; the same version as the media3 player video_player_android already brings (pub
    // cache, android/build.gradle.kts), so the shared modules are not doubled.
    val media3 = "1.9.2"
    implementation("androidx.media3:media3-transformer:$media3")
    implementation("androidx.media3:media3-effect:$media3")
    implementation("androidx.media3:media3-muxer:$media3")
    implementation("androidx.media3:media3-common:$media3")
    // Passkeys.kt: the system's passkey dialogs; the second one brings Google Password Manager
    // to phones before Android 14.
    val credentials = "1.6.0"
    implementation("androidx.credentials:credentials:$credentials")
    implementation("androidx.credentials:credentials-play-services-auth:$credentials")
    testImplementation("junit:junit:4.13.2")
}

// Push notifications are optional: the Google services plugin is applied only when a Firebase
// configuration (android/app/google-services.json) is present. See mobile/README.md.
if (file("google-services.json").exists()) {
    apply(plugin = "com.google.gms.google-services")
}

// A release build without the release key fails with an explanation instead of producing an
// unsigned (or debug-signed) package. Debug and profile builds are not affected.
gradle.taskGraph.whenReady {
    val releaseTasks = allTasks.filter { t ->
        t.project == project && (t.name.startsWith("assembleRelease") || t.name.startsWith("bundleRelease") ||
            t.name.startsWith("packageRelease") || t.name.startsWith("signRelease"))
    }
    if (releaseTasks.isNotEmpty() && !hasReleaseKey) {
        throw GradleException(
            "Release signing is not configured: create android/key.properties with storeFile, " +
                "storePassword, keyAlias and keyPassword (see mobile/README.md, \"Android release signing\").",
        )
    }
}

// After a release bundle: checks that it carries the symbols of the Rust library and keeps the
// unstripped library in dist/android/symbols/<version>-<code>/, for scripts/android-symbolicate.sh.
val keepNativeSymbols = tasks.register<Exec>("keepNativeSymbols") {
    val script = rootProject.file("../tool/keep-native-symbols.sh")
    val bundle = layout.buildDirectory.file("outputs/bundle/release/app-release.aab").get().asFile
    onlyIf { script.exists() && !System.getProperty("os.name").startsWith("Windows") }
    commandLine(
        "bash", script.path, bundle.path, "${flutter.versionName}-${flutter.versionCode}",
        "${android.sdkDirectory}/ndk/${android.ndkVersion}",
    )
}
tasks.matching { it.name == "bundleRelease" }.configureEach { finalizedBy(keepNativeSymbols) }
