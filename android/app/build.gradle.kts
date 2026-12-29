import java.util.Properties

plugins {
    id("com.android.application")   // AGP 9: Kotlin support is built in
}

// One version for the app and the firmware: [workspace.package] in firmware/Cargo.toml.
val (major, minor, patch) = Regex("(?m)^version = \"(\\d+)\\.(\\d+)\\.(\\d+)\"")
    .find(rootProject.file("../firmware/Cargo.toml").readText())!!.destructured

// Signing key for published APKs (git-ignored): storeFile, storePassword, keyAlias, keyPassword.
val keystore = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
}

android {
    namespace = "de.wtzg.probewink"
    compileSdk = 36

    defaultConfig {
        applicationId = "de.wtzg.probewink"
        minSdk = 31            // Android 12: the BLUETOOTH_CONNECT/SCAN permission model
        targetSdk = 36
        versionCode = major.toInt() * 10000 + minor.toInt() * 100 + patch.toInt()
        versionName = "$major.$minor.$patch"
    }

    signingConfigs {
        if (!keystore.isEmpty) create("published") {
            storeFile = rootProject.file(keystore.getProperty("storeFile"))
            storePassword = keystore.getProperty("storePassword")
            keyAlias = keystore.getProperty("keyAlias")
            keyPassword = keystore.getProperty("keyPassword")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Without the publishing key: this machine's debug key, for your own phone.
            signingConfig = signingConfigs.findByName("published") ?: signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        // English-only personal app: hard-coded UI strings are fine.
        disable += setOf("HardcodedText", "SetTextI18n", "ObsoleteSdkInt")
        warningsAsErrors = false
        abortOnError = true
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20250517")   // android.jar only has stubs
}
