plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.mozilla.rust-android-gradle.rust-android")
}

android {
    namespace = "dev.santawatch"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.santawatch"
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    buildTypes {
        release { isMinifyEnabled = false }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
    composeOptions { kotlinCompilerExtensionVersion = "1.5.14" }

    sourceSets["main"].java.srcDir(layout.buildDirectory.dir("generated/uniffi/kotlin"))
    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("rustJniLibs/android"))
}

// Builds crates/app-core for Android (needs the NDK and `rustup target add aarch64-linux-android x86_64-linux-android`).
cargo {
    module = "../.."
    libname = "santa_app_core"
    targets = listOf("arm64", "x86_64")
    profile = "release"
    extraCargoBuildArguments = listOf("-p", "santa-app-core", "--lib")
}

// Generates the Kotlin bindings from the compiled library's metadata.
val generateUniffiBindings by tasks.registering(Exec::class) {
    dependsOn("cargoBuild")
    val outDir = layout.buildDirectory.dir("generated/uniffi/kotlin")
    val lib = layout.buildDirectory.file("rustJniLibs/android/arm64-v8a/libsanta_app_core.so")
    workingDir = file("../..")
    commandLine(
        "cargo", "run", "-q", "-p", "santa-app-core", "--features", "bindgen", "--bin", "uniffi-bindgen", "--",
        "generate", "--library", lib.get().asFile.absolutePath, "--language", "kotlin",
        "--out-dir", outDir.get().asFile.absolutePath, "--no-format",
    )
    outputs.dir(outDir)
}

tasks.matching { it.name.startsWith("compile") && it.name.contains("Kotlin") }.configureEach {
    dependsOn(generateUniffiBindings)
}
tasks.matching { it.name.startsWith("merge") && it.name.endsWith("JniLibFolders") }.configureEach {
    dependsOn("cargoBuild")
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2024.06.00"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.activity:activity-compose:1.9.0")
    implementation("androidx.navigation:navigation-compose:2.7.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.3")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.3")
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.media3:media3-exoplayer:1.3.1")
    implementation("androidx.media3:media3-datasource-okhttp:1.3.1")
    implementation("androidx.media3:media3-ui:1.3.1")
    implementation("io.github.webrtc-sdk:android:125.6422.07")
    implementation("net.java.dev.jna:jna:5.14.0@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.8.1")
}
