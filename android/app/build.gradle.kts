import groovy.json.JsonSlurper
import org.gradle.api.GradleException
import org.gradle.api.tasks.Sync

plugins {
    id("com.android.application")
}

// The webOS frontend is the single source of truth for the WebView UI. It is copied at build
// time (never duplicated in git) and lands in the APK at assets/web/.
val webosDir = layout.projectDirectory.dir("../../webos")
val webAssetsExcludes = listOf("appinfo.json", "icon80.png", "icon130.png")

@Suppress("UNCHECKED_CAST")
val webosAppInfo = JsonSlurper().parseText(webosDir.file("appinfo.json").asFile.readText()) as Map<String, Any?>
val emberVersionName: String = webosAppInfo["version"]?.toString()
    ?: throw GradleException("webos/appinfo.json has no \"version\"")

// JSON string literal, matching Python json.dumps for the characters that can occur in a URL.
fun jsonString(value: String): String {
    val sb = StringBuilder("\"")
    for (ch in value) {
        when {
            ch == '"' -> sb.append("\\\"")
            ch == '\\' -> sb.append("\\\\")
            ch == '\n' -> sb.append("\\n")
            ch == '\r' -> sb.append("\\r")
            ch == '\t' -> sb.append("\\t")
            ch == '\b' -> sb.append("\\b")
            ch == '\u000C' -> sb.append("\\f")
            ch < ' ' -> sb.append(String.format("\\u%04x", ch.code))
            else -> sb.append(ch)
        }
    }
    return sb.append('"').toString()
}

android {
    namespace = "com.ember.tv"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.ember.tv"
        minSdk = 23
        targetSdk = 36
        versionCode = 1
        versionName = emberVersionName
    }

    buildFeatures {
        buildConfig = true
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("debug")
        }
    }
}

androidComponents {
    onVariants { variant ->
        val webOutDir = layout.buildDirectory.dir("generated/ember-web/${variant.name}")
        val emberServerProp = providers.gradleProperty("emberServer").orElse("")

        val bundleTask = tasks.register<Sync>("bundleWeb" + variant.name.replaceFirstChar { it.uppercase() }) {
            from(webosDir) {
                into("web")
                exclude(webAssetsExcludes)
            }
            into(webOutDir)
            // Changing -PemberServer must re-run this task.
            inputs.property("emberServer", emberServerProp)

            doLast {
                val server = emberServerProp.orNull?.trim()?.trimEnd('/')
                if (server.isNullOrEmpty()) return@doLast
                val indexFile = webOutDir.get().asFile.resolve("web/index.html")
                val html = indexFile.readText(Charsets.UTF_8)
                val match = Regex("<script\\b", RegexOption.IGNORE_CASE).find(html)
                    ?: throw GradleException("no <script> in $indexFile to inject the server URL before")
                val json = jsonString(server)
                val snippet = "<script>window.EMBER_DEFAULT_SERVER=$json;window.EMBER_SERVER_URL=$json;</script>"
                indexFile.writeText(
                    html.substring(0, match.range.first) + snippet + html.substring(match.range.first),
                    Charsets.UTF_8,
                )
            }
        }
        variant.sources.assets?.addGeneratedSourceDirectory(bundleTask) { it.destinationDirectory }
    }
}

dependencies {
    implementation("androidx.media3:media3-exoplayer:1.9.0")
    implementation("androidx.media3:media3-exoplayer-hls:1.9.0")
    implementation("androidx.media3:media3-ui:1.9.0")
    implementation("org.jellyfin.media3:media3-ffmpeg-decoder:1.9.0+1")
}
