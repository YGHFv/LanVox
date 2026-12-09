import { cpSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const marker = '// LANVOX RELEASE SIGNING';
export function patchGradle(source) {
  if (!source.includes('applicationId = "com.ygvlive.lanvox"') || !source.includes('namespace = "com.ygvlive.lanvox"')) {
    throw new Error('Android package differs; regenerate the Android project with the correct identifier.');
  }
  for (const pattern of [/compileSdk\s*=\s*\d+/, /targetSdk\s*=\s*\d+/, /android\s*\{/, /getByName\("release"\)\s*\{/]) {
    if (!pattern.test(source)) throw new Error(`Unsupported Tauri Gradle template: ${pattern}`);
  }
  source = source.replace(/compileSdk\s*=\s*\d+/, 'compileSdk = 36').replace(/targetSdk\s*=\s*\d+/, 'targetSdk = 36');
  if (source.includes(marker)) return source;
  if (/signingConfigs\s*\{|signingConfig\s*=|ndkVersion\s*=/.test(source)) {
    throw new Error('Existing custom signing/NDK settings require review before applying the release template.');
  }
  // Read credentials only when supplied by the release script. Debug builds remain usable.
  source = source.replace(/android\s*\{/, `android {
    ${marker}
    ndkVersion = "28.2.13676358"
    val releaseStore = System.getenv("ANDROID_KEYSTORE_FILE")
    if (!releaseStore.isNullOrBlank()) {
        signingConfigs {
            create("release") {
                storeFile = file(releaseStore)
                storePassword = requireNotNull(System.getenv("ANDROID_KEYSTORE_PASSWORD"))
                keyAlias = requireNotNull(System.getenv("ANDROID_KEY_ALIAS"))
                keyPassword = requireNotNull(System.getenv("ANDROID_KEY_PASSWORD"))
            }
        }
    }
`);
  return source.replace(/getByName\("release"\)\s*\{/, `getByName("release") {
            if (!releaseStore.isNullOrBlank()) {
                signingConfig = signingConfigs.getByName("release")
            }
`);
}

export function patchManifest(source) {
  if (!source.includes('android.permission.INTERNET')) throw new Error('Unexpected Android manifest template.');
  for (const permission of ['ACCESS_NETWORK_STATE', 'RECORD_AUDIO', 'MODIFY_AUDIO_SETTINGS', 'FOREGROUND_SERVICE', 'FOREGROUND_SERVICE_MICROPHONE', 'FOREGROUND_SERVICE_MEDIA_PROJECTION']) {
    if (!source.includes(`android.permission.${permission}`)) {
      source = source.replace(/(<uses-permission android:name="android.permission.INTERNET"\s*\/?>)/,
        `$1\n    <uses-permission android:name="android.permission.${permission}" />`);
    }
  }
  if (!source.includes('android:name=".LanVoxAudioService"')) {
    source = source.replace(/<application\b[^>]*\/>/, (tag) => tag.replace(/\/>$/, '></application>'));
    source = source.replace('</application>', '    <service android:name=".LanVoxAudioService" android:exported="false" android:stopWithTask="true" android:foregroundServiceType="microphone" />\n    </application>');
  }
  if (!source.includes('android:name=".LanVoxProjectionService"')) {
    source = source.replace(/<application\b[^>]*\/>/, (tag) => tag.replace(/\/>$/, '></application>'));
    if (!source.includes('</application>')) throw new Error('Missing Android application element.');
    source = source.replace('</application>', '    <service android:name=".LanVoxProjectionService" android:exported="false" android:stopWithTask="true" android:foregroundServiceType="mediaProjection" />\n    </application>');
  }
  return source;
}

export function patchProperties(source) {
  // The configuration cache can serialize signing passwords into project state.
  const property = 'org.gradle.configuration-cache=false';
  return /^org\.gradle\.configuration-cache=.*$/m.test(source)
    ? source.replace(/^org\.gradle\.configuration-cache=.*$/m, property)
    : `${source.trimEnd()}\n${property}\n`;
}

const projectionBridgeMethods = [
  'nativeOperationCurrent', 'nativeSurfaceReady', 'nativeReserveImage', 'nativeSubmitImage',
  'nativeDropImage', 'nativeBeginResize', 'nativeRevoke', 'nativeOwnerClosed',
];
export function assertProjectionBridgeContract(source) {
  if (!source.includes('import androidx.annotation.Keep') ||
      !/^@Keep\s+internal object ProjectionNativeBridge\b/m.test(source)) {
    throw new Error('Projection JNI bridge class must retain its exact name for native lookup.');
  }
  for (const method of projectionBridgeMethods) {
    const escaped = method.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    if (!new RegExp(`@Keep\\s+external\\s+fun\\s+${escaped}\\s*\\(`).test(source)) {
      throw new Error(`Projection JNI method must retain its exact name: ${method}`);
    }
  }
  if ((source.match(/\bexternal\s+fun\s+native\w+/g) || []).length !== projectionBridgeMethods.length) {
    throw new Error('Projection JNI bridge method set changed; review native symbol mapping.');
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL('../apps/desktop/src-tauri/gen/android/', import.meta.url));
  for (const [path, patch] of [['app/build.gradle.kts', patchGradle], ['app/src/main/AndroidManifest.xml', patchManifest], ['gradle.properties', patchProperties]]) {
    const file = resolve(root, path);
    writeFileSync(file, patch(readFileSync(file, 'utf8')), 'utf8');
  }
  // android init copies launcher resources only once. Replay the checked-in
  // desktop-derived icons on every build, including existing generated projects.
  cpSync(fileURLToPath(new URL('../apps/desktop/src-tauri/icons/android/', import.meta.url)),
    resolve(root, 'app/src/main/res'), { recursive: true });
  cpSync(fileURLToPath(new URL('../apps/desktop/src-tauri/android/', import.meta.url)),
    resolve(root, 'app/src/main/java/com/ygvlive/lanvox'), { recursive: true });
  assertProjectionBridgeContract(readFileSync(fileURLToPath(new URL(
    '../apps/desktop/src-tauri/android/ProjectionNativeBridge.kt', import.meta.url)), 'utf8'));
  console.log('Applied Android SDK 36 / NDK 28.2 / environment-only release signing configuration.');
}
