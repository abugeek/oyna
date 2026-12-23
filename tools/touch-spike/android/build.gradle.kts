plugins { id("com.android.application") version "9.4.1" }

android {
    namespace = "oyna.abugeek.touchspike"
    compileSdk = 36
    defaultConfig {
        applicationId = "oyna.abugeek.touchspike"
        minSdk = 31 // Bluetooth scanning without the location permission
        targetSdk = 36
        versionCode = 1
        versionName = "1.0"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
