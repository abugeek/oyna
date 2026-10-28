import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.detekt)
    alias(libs.plugins.ktlint)
}


android {
    namespace = "dev.orchardpane.mobile"
    compileSdk = 37

    defaultConfig {
        applicationId = "dev.orchardpane.mobile"
        minSdk = 30
        targetSdk = 36
        versionCode = 1
        versionName = "0.2"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }

    lint {
        abortOnError = true
        baseline = file("lint-baseline.xml")
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
        allWarningsAsErrors.set(true)
    }
}

detekt {
    buildUponDefaultConfig.set(true)
    config.setFrom(files("$rootDir/detekt.yml"))
    baseline.set(file("$rootDir/detekt-baseline.xml"))
}

ktlint {
    ignoreFailures.set(true)
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.ktx)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.kotlinx.coroutines.android)
    testImplementation(libs.junit)
    testImplementation("org.json:json:20240303")
}

val copyConformanceVectors = tasks.register<Copy>("copyConformanceVectors") {
    from(file("$rootDir/../tests/conformance/opv1-vectors.json"))
    into(file("src/test/resources"))
}

tasks.matching {
    it.name.contains("UnitTest", ignoreCase = true)
}.configureEach {
    dependsOn(copyConformanceVectors)
}

