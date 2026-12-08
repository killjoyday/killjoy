plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

import java.util.Properties

// The one place the application id is set. It must never change once the app is
// on a phone: Android treats a different id as a different app, with none of the
// first one's rules or history. The Kotlin package name (`day.killjoy.app`) is
// separate and needn't match.
val killjoyApplicationId = "day.killjoy"

// The release signing key is kept outside the repository. This file names the
// keystore and its passwords (see android/README.md). Without it, release
// builds come out unsigned and can't be installed.
val signingFile = file(
    System.getenv("KILLJOY_ANDROID_SIGNING")
        ?: "${System.getProperty("user.home")}/.config/killjoy/android-signing.properties",
)
val signing = Properties().apply { if (signingFile.exists()) signingFile.inputStream().use(::load) }

// The Rust core: scripts/android-build-core.sh builds libkilljoy_ffi.so and
// generates its Kotlin bindings into build/rust/<profile>/. Neither is
// committed. Each variant has its own core: release uses Cargo's `release`
// profile, debug uses `android-debug`, which is the same with debug
// assertions on, so the core's debug-only hooks (`#[cfg(debug_assertions)]`,
// such as a shorter wait before a release of missing rules takes effect) are
// compiled into debug apps and left out of release ones.
val repoRoot: File = rootDir.parentFile
val rustProfiles = mapOf("debug" to "android-debug", "release" to "release")

fun rustOut(variant: String) = layout.buildDirectory.dir("rust/${rustProfiles.getValue(variant)}")

val buildRustCore = rustProfiles.mapValues { (variant, profile) ->
    tasks.register<Exec>("buildRustCore${variant.replaceFirstChar(Char::uppercase)}") {
        description = "Builds the Rust core ($profile profile) for Android and generates its Kotlin bindings."
        workingDir = repoRoot
        environment("KILLJOY_ANDROID_PROFILE", profile)
        commandLine("bash", "scripts/android-build-core.sh")
        inputs.file(repoRoot.resolve("scripts/android-build-core.sh"))
        inputs.files(repoRoot.resolve("Cargo.toml"), repoRoot.resolve("Cargo.lock"))
        // killjoy-ffi and every crate it is built from.
        inputs.dir(repoRoot.resolve("crates"))
        outputs.dir(rustOut(variant))
        // Earlier builds put the core in src/main/jniLibs, where Gradle
        // would package it beside this one and refuse the duplicate.
        doFirst { delete(file("src/main/jniLibs")) }
    }
}

android {
    namespace = "day.killjoy.app"
    compileSdk = 36

    defaultConfig {
        applicationId = killjoyApplicationId
        minSdk = 28
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
    }

    signingConfigs {
        if (signingFile.exists()) {
            create("release") {
                storeFile = file(signing.getProperty("storeFile"))
                storePassword = signing.getProperty("storePassword")
                keyAlias = signing.getProperty("keyAlias")
                keyPassword = signing.getProperty("keyPassword")
            }
        }
    }

    // scripts/android-build-core.sh builds the core for both ABIs. Debug builds
    // carry both, so they run on the x86_64 emulator; release builds are for
    // phones and carry arm64 only.
    buildTypes {
        debug {
            // -Pkilljoy.abis=x86_64 leaves the other ABI out: about half the
            // size, for an emulator that is short of space.
            val abis = (findProperty("killjoy.abis") as String?)?.split(",") ?: listOf("arm64-v8a", "x86_64")
            ndk { abiFilters += abis }
        }
        release {
            isMinifyEnabled = false
            ndk { abiFilters += "arm64-v8a" }
            signingConfig = signingConfigs.findByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }

    for (variant in rustProfiles.keys) {
        sourceSets[variant].java.srcDir(rustOut(variant).map { it.dir("kotlin") })
        sourceSets[variant].jniLibs.srcDir(rustOut(variant).map { it.dir("jniLibs") })
    }
}

kotlin {
    jvmToolchain(17)
}

// Each variant's tasks exist only once Android has configured it.
for ((variant, task) in buildRustCore) {
    tasks.matching { it.name == "pre${variant.replaceFirstChar(Char::uppercase)}Build" }
        .configureEach { dependsOn(task) }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.10.01")
    implementation(composeBom)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.activity:activity-compose:1.11.0")
    implementation("androidx.browser:browser:1.8.0")
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.4")
    // UniFFI's Kotlin bindings call the Rust library through JNA.
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.1")
}
