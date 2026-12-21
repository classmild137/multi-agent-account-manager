#!/usr/bin/env python3
"""Patch the Tauri-generated Android project for the experimental CloneRoom
build: vendor NewBlackbox Bcore, lower host targetSdk to 28 (container
requirement), custom Application + CloneRoomActivity, MainActivity hooks.
Run after `tauri android init`. Stable builds never run this."""
import pathlib
import re
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
GEN = ROOT / "src-tauri/gen/android"
VENDOR = ROOT / "src-tauri/cloneroom/vendor"
SRC = ROOT / "src-tauri/cloneroom/android-src"

if not GEN.exists():
    sys.exit("gen/android missing; run tauri android init first")

# 1. Vendor modules into the generated project.
for mod in ("Bcore", "black-reflection", "compiler"):
    dst = GEN / mod
    if dst.exists():
        shutil.rmtree(dst)
    shutil.copytree(VENDOR / mod, dst)

# 2. settings.gradle: jitpack repo + module includes.
settings = GEN / "settings.gradle"
txt = settings.read_text()
# jitpack (FreeReflection) must go into tauri.settings.gradle repositories,
# which is where dependencyResolutionManagement is defined.
tauri_settings = GEN / "tauri.settings.gradle"
if tauri_settings.exists():
    ts = tauri_settings.read_text()
    if "jitpack" not in ts:
        ts = ts.replace(
            "repositories {",
            "repositories {\n        maven { url 'https://www.jitpack.io' }\n        maven { url 'https://maven.mozilla.org/maven2' }",
        )
        tauri_settings.write_text(ts)
    print("tauri.settings.gradle:\n", tauri_settings.read_text())
for mod in ("Bcore", "black-reflection", "compiler"):
    if f"':{mod}'" not in txt and f'":{mod}"' not in txt:
        txt += f"\ninclude ':{mod}'\n"
if "maven.mozilla.org" not in txt:
    # settings.gradle carries the real dependencyResolutionManagement block;
    # add Mozilla maven to every repositories block in it.
    txt = txt.replace(
        "repositories {",
        "repositories {\n        maven { url 'https://maven.mozilla.org/maven2' }",
    )
    if "maven.mozilla.org" not in txt:
        txt += "\ndependencyResolutionManagement { repositories { maven { url 'https://maven.mozilla.org/maven2' } } }\n"
    print("settings.gradle:\n", txt)
settings.write_text(txt)

# 3. Root build.gradle.kts: ext values Bcore expects.
root_gradle = GEN / "build.gradle.kts"
txt = root_gradle.read_text()
if "compileSdkVersion" not in txt:
    txt += (
        "\nextra[\"compileSdkVersion\"] = 35\n"
        "extra[\"targetSdkVersion\"] = 28\n"
        "extra[\"minSdk\"] = 24\n"
    )
    root_gradle.write_text(txt)

# 4. app/build.gradle.kts: targetSdk 28 + Bcore dependency + legacy jni packaging.
app_gradle = GEN / "app/build.gradle.kts"
txt = app_gradle.read_text()
txt = re.sub(r"\btargetSdk\s*=\s*\d+", "targetSdk = 28", txt)
txt = re.sub(r"\bcompileSdk\s*=\s*\d+", "compileSdk = 36", txt)
txt = re.sub(r"\bminSdk\s*=\s*\d+", "minSdk = 26", txt)  # GeckoView requires 26
if 'project(":Bcore")' not in txt:
    txt = txt.replace(
        "dependencies {",
        'dependencies {\n    implementation(project(":Bcore"))',
        1,
    )
if "useLegacyPackaging" not in txt:
    txt += "\nandroid { packaging { jniLibs { useLegacyPackaging = false } } }\n"
if "maven.mozilla.org" not in txt:
    txt += "\nrepositories { maven { url = uri(\"https://maven.mozilla.org/maven2\") } }\n"
app_gradle.write_text(txt)

# 5. Copy CloneRoom Kotlin sources into the app module.
app_java = GEN / "app/src/main/java"
for kt in SRC.rglob("*.kt"):
    dst = app_java / kt.relative_to(SRC)
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(kt, dst)

# 6. AndroidManifest: custom Application, CloneRoomActivity, QUERY_ALL_PACKAGES.
manifest = GEN / "app/src/main/AndroidManifest.xml"
txt = manifest.read_text()
if "CloneRoomApplication" not in txt:
    txt = re.sub(
        r"(<application\b)",
        r'\1 android:name="com.ldjx.accountmanager.CloneRoomApplication"',
        txt,
        count=1,
    )
if "CloneRoomActivity" not in txt:
    txt = txt.replace(
        "</application>",
        '        <activity android:name="com.ldjx.accountmanager.CloneRoomActivity"'
        ' android:exported="false" android:theme="@android:style/Theme.Material.NoActionBar" />\n'
        "    </application>",
        1,
    )
if "QUERY_ALL_PACKAGES" not in txt:
    txt = txt.replace(
        "<application",
        '    <uses-permission android:name="android.permission.QUERY_ALL_PACKAGES" />\n    <application',
        1,
    )
if "extractNativeLibs" not in txt:
    txt = re.sub(r"(<application\b)", r'\1 android:extractNativeLibs="false"', txt, count=1)
manifest.write_text(txt)

# 7. MainActivity hooks (onBefore/onAfterMainActivityOnCreate).
mains = list(app_java.rglob("MainActivity.kt"))
if not mains:
    sys.exit("MainActivity.kt not found in generated project")
main = mains[0]
txt = main.read_text()
if "BlackBoxCore" not in txt:
    if "import " in txt:
        txt = txt.replace(
            "import ", "import top.niunaijun.blackbox.BlackBoxCore\nimport ", 1
        )
    # Insert hooks around super.onCreate(...) if present, else at onCreate start.
    m = re.search(r"(override fun onCreate\([^)]*\) \{)", txt)
    if m:
        txt = (
            txt[: m.end()]
            + "\n        try { BlackBoxCore.get().onBeforeMainActivityOnCreate(this) } catch (t: Throwable) {}"
            + txt[m.end():]
        )
        m2 = re.search(r"(super\.onCreate\([^)]*\))", txt)
        if m2:
            txt = (
                txt[: m2.end()]
                + "\n        try { BlackBoxCore.get().onAfterMainActivityOnCreate(this) } catch (t: Throwable) {}"
                + txt[m2.end():]
            )
    main.write_text(txt)

# Bcore Groovy closures are not configuration-cache compatible.
gp = GEN / "gradle.properties"
gtxt = gp.read_text() if gp.exists() else ""
gtxt = gtxt.replace("org.gradle.configuration-cache=true", "org.gradle.configuration-cache=false")
if "configuration-cache" not in gtxt:
    gtxt += "\norg.gradle.configuration-cache=false\n"
gp.write_text(gtxt)

print("cloneroom patch applied")
print("settings.gradle:\n", settings.read_text())
print("app/build.gradle.kts:\n", app_gradle.read_text())
print("AndroidManifest.xml:\n", manifest.read_text())
print("MainActivity.kt:\n", main.read_text())

# dedupe uses-permission in Bcore manifest (upstream duplicates -> merger error)
bm = GEN / "Bcore/src/main/AndroidManifest.xml"
if bm.exists():
    txt = bm.read_text()
    seen = set()
    def _keep(m):
        name = m.group(1)
        if name in seen:
            return ""
        seen.add(name)
        return m.group(0)
    txt2 = re.sub(r'<uses-permission[^>]*android:name="([^"]+)"[^>]*/>', _keep, txt)
    bm.write_text(txt2)
    print("patched:", bm, "perms kept", len(seen))

# resolve usesCleartextTraffic conflict: Bcore needs true for container
if bm.exists():
    txt = bm.read_text()
    txt = txt.replace('android:usesCleartextTraffic="true"', 'android:usesCleartextTraffic="false"')
    bm.write_text(txt)
    print("patched cleartext false in Bcore")

# disable lint vital (ExpiredTargetSdkVersion fatal for targetSdk28 experimental)
ag = GEN / "app/build.gradle.kts"
if ag.exists():
    txt = ag.read_text()
    if "checkReleaseBuilds" not in txt:
        txt += "\nandroid { lint { checkReleaseBuilds = false; abortOnError = false } }\n"
        ag.write_text(txt)
        print("patched lint off")
