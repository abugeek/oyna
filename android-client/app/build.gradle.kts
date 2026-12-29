import org.jetbrains.kotlin.gradle.dsl.JvmTarget
import java.util.zip.ZipFile
plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}


android {
    namespace = "oyna.abugeek.mobile"
    compileSdk = 37

    defaultConfig {
        applicationId = "oyna.abugeek.android"
        minSdk = 30
        targetSdk = 36
        versionCode = 1
        versionName = "0.2"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        // The session and sharing screens take a host, port and settings as
        // extras, so only debug builds open them to other apps (the rig
        // scripts start them with adb). Release builds open them only from
        // inside the app.
        debug {
            manifestPlaceholders["rigExported"] = "true"
        }
        release {
            isMinifyEnabled = false
            manifestPlaceholders["rigExported"] = "false"
        }
    }

    buildFeatures {
        compose = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
    }
}

// AGP 9.4.1 ships built-in Kotlin support, so the `org.jetbrains.kotlin.android`
// plugin must NOT be applied to this module (the root build only pins its
// version with `apply false`); the `kotlin {}` block below is provided by AGP.
// Commit 81ff1b9d removed the `android.builtInKotlin=false` and
// `android.newDsl=false` opt-outs to move to those AGP defaults.
//
// Why ExtractResTransform exists: under those same AGP 9.4.1 defaults the
// resource-processing stage no longer collects resources out of plain AAR
// dependencies, so `com.google.android.material`'s `res/` entries are lost and
// the app fails to build. Mapping each AAR through this transform re-extracts
// its `res/` files so AGP sees the `android-res` artifact type again. Try
// deleting both blocks whenever AGP is upgraded: once AGP resolves AAR
// resources natively again this whole workaround can go.
abstract class ExtractResTransform : org.gradle.api.artifacts.transform.TransformAction<org.gradle.api.artifacts.transform.TransformParameters.None> {
    @get:org.gradle.api.artifacts.transform.InputArtifact
    abstract val inputArtifact: Provider<FileSystemLocation>

    override fun transform(outputs: org.gradle.api.artifacts.transform.TransformOutputs) {
        val aarFile = inputArtifact.get().asFile
        val outputDir = outputs.dir("res")
        ZipFile(aarFile).use { zip ->
            val entries = zip.entries()
            while (entries.hasMoreElements()) {
                val entry = entries.nextElement()
                if (entry.name.startsWith("res/") && !entry.isDirectory) {
                    val relativePath = entry.name.removePrefix("res/")
                    val dest = File(outputDir, relativePath)
                    dest.parentFile.mkdirs()
                    zip.getInputStream(entry).use { input ->
                        dest.outputStream().use { output ->
                            input.copyTo(output)
                        }
                    }
                }
            }
        }
    }
}

dependencies {
    registerTransform(ExtractResTransform::class.java) {
        from.attribute(org.gradle.api.artifacts.type.ArtifactTypeDefinition.ARTIFACT_TYPE_ATTRIBUTE, "aar")
        to.attribute(org.gradle.api.artifacts.type.ArtifactTypeDefinition.ARTIFACT_TYPE_ATTRIBUTE, "android-res")
    }
    constraints {
        implementation("androidx.concurrent:concurrent-futures:1.2.0") {
            because("The app and AndroidX Test share one runtime version of concurrent-futures")
        }
    }
    implementation("com.google.mlkit:text-recognition:16.0.1")
    implementation("com.google.android.material:material:1.14.0")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    // UniFFI's Kotlin bindings call the Rust core through JNA.
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    // ExploreByTouchHelper: the on-screen gamepad's virtual views (plan 06 M6).
    implementation(libs.androidx.customview)
    implementation(libs.kotlinx.coroutines.android)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.ui.tooling.preview)
    debugImplementation(libs.androidx.compose.ui.tooling)
    testImplementation(libs.junit)
    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test)
    androidTestImplementation(libs.androidx.test.junit)
    androidTestImplementation(libs.androidx.test.runner)
}
