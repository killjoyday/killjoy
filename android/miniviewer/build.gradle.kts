// A test app, not part of Killjoy: one screen that shrinks into a floating mini
// viewer (picture-in-picture) when it is left, the way a video app does. The
// emulator's own video apps won't play, so this is what Killjoy's handling of
// mini viewers is tried against (see android/README.md).
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "day.killjoy.miniviewer"
    compileSdk = 36

    defaultConfig {
        applicationId = "day.killjoy.miniviewer"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        minSdk = 31
        targetSdk = 36
        versionCode = 1
        versionName = "1"
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    jvmToolchain(17)
}

dependencies {
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("junit:junit:4.13.2")
}
