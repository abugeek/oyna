plugins { id("com.android.application") version "9.4.1" }

android {
    namespace = "oyna.abugeek.dropspike"
    compileSdk = 36
    defaultConfig {
        applicationId = "oyna.abugeek.dropspike"
        minSdk = 31
        targetSdk = 36
        versionCode = 1
        versionName = "1.0"
    }
    // One APK per idea; ReceiveService decides by package name.
    flavorDimensions += "idea"
    productFlavors {
        create("low") { manifestPlaceholders["label"] = "Drop low" }
        for (idea in listOf("normal", "wake", "exempt", "manual")) create(idea) {
            applicationIdSuffix = ".$idea"
            manifestPlaceholders["label"] = "Drop $idea"
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
