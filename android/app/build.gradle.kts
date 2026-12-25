plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

val wizardAbiProp = project.findProperty("wizardAbi")?.toString()
val wizardKeystoreFile = System.getenv("WIZARD_KEYSTORE")
    ?.takeIf { it.isNotBlank() }
    ?.let(::file)
    ?: file("../../build/android/debug.keystore")

android {
    namespace = "dev.theatlasteam.wizard"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.theatlasteam.wizard"
        minSdk = 28
        targetSdk = 35
        versionCode = 4
        versionName = "0.4.0"

        if (!wizardAbiProp.isNullOrBlank()) {
            ndk {
                abiFilters += wizardAbiProp
                    .split(",")
                    .map { it.trim() }
                    .filter { it.isNotEmpty() }
            }
        }
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("../../build/android/jniLibs")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    signingConfigs {
        if (wizardKeystoreFile.exists()) {
            create("release") {
                storeFile = wizardKeystoreFile
                storePassword = System.getenv("WIZARD_KEYSTORE_PASSWORD") ?: "android"
                keyAlias = System.getenv("WIZARD_KEY_ALIAS") ?: "androiddebugkey"
                keyPassword = System.getenv("WIZARD_KEY_PASSWORD") ?: "android"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            if (wizardKeystoreFile.exists()) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.02.00"))
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
}
